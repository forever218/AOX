use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};

use base64::Engine;

use aox_api::{
    ApprovalId, ApprovalOutcome, ContentBlock, Message, ModelSelection, PermissionMode,
    ProviderCatalogView, QuestionOutcome, SessionId, SessionOrigin, SessionSummary, SettingValue,
    SettingsView, ToolCallId, UserAnswer, UserAnswerBatch,
};
use aox_ui::SubmitPriority;
use serde::Serialize;

use crate::config;
use crate::events::{EventSink, GuiSnapshot};

fn image_media_type(path: &Path) -> Option<&'static str> {
    match path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("png") => Some("image/png"),
        Some("jpg" | "jpeg") => Some("image/jpeg"),
        Some("gif") => Some("image/gif"),
        Some("webp") => Some("image/webp"),
        _ => None,
    }
}
use crate::pty::PtyHandle;
use crate::session::{self, SessionHandle};

#[derive(Clone, Debug, Serialize)]
pub struct ProjectInfo {
    pub path: String,
    pub name: String,
    pub sessions: Vec<SessionSummary>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Bootstrap {
    pub cwd: String,
    pub projects: Vec<ProjectInfo>,
    pub locale: String,
    pub theme: String,
    pub version: String,
    pub session_root: String,
    pub default_model: Option<ModelSelection>,
    pub default_mode: PermissionMode,
    pub catalog: Option<ProviderCatalogView>,
}

#[derive(Clone, Debug, Serialize)]
pub struct OpenSessionResult {
    pub session_id: String,
    pub snapshot: GuiSnapshot,
}

pub struct AppState {
    pub(crate) sink: Arc<EventSink>,
    sessions: Mutex<HashMap<String, SessionHandle>>,
    pub(crate) ptys: Mutex<HashMap<u64, PtyHandle>>,
    pub(crate) next_pty: AtomicU64,
}

impl AppState {
    #[must_use]
    pub fn new() -> Self {
        Self {
            sink: Arc::new(EventSink::new()),
            sessions: Mutex::new(HashMap::new()),
            ptys: Mutex::new(HashMap::new()),
            next_pty: AtomicU64::new(1),
        }
    }

    pub fn bootstrap(&self, known_projects: &[String]) -> Result<Bootstrap, String> {
        let mut paths: Vec<PathBuf> = known_projects
            .iter()
            .filter_map(|project| canonical_project(project).ok())
            .collect();
        let mut seen = HashSet::new();
        paths.retain(|path| seen.insert(project_key(path)));
        let cwd = paths
            .first()
            .cloned()
            .or_else(|| std::env::current_dir().ok())
            .ok_or_else(|| "no working directory is available".to_string())?;
        if paths.is_empty() {
            paths.push(cwd.clone());
        }
        let loaded = config::load_for(&cwd)?;
        let root = config::session_root(&loaded.config, &cwd);
        let settings = config::core_settings(&loaded, &cwd);
        let catalog = settings.provider_catalog;
        let default_model = bootstrap_default_model(catalog.as_ref(), &loaded.config);

        let mut projects = Vec::new();
        for path in paths {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| display_path(&path));
            let sessions = list_sessions_for(&path).unwrap_or_default();
            projects.push(ProjectInfo {
                path: display_path(&path),
                name,
                sessions,
            });
        }

        Ok(Bootstrap {
            cwd: display_path(&cwd),
            projects,
            locale: loaded.config.ui.locale.clone(),
            theme: config::theme_mode(&loaded.config).to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            session_root: display_path(&root),
            default_model: Some(default_model),
            default_mode: settings.permission_mode,
            catalog,
        })
    }

    pub fn list_project_sessions(&self, project: &str) -> Result<Vec<SessionSummary>, String> {
        let path = canonical_project(project)?;
        list_sessions_for(&path)
    }

    pub fn open_session(
        &self,
        project: &str,
        session_id: Option<&str>,
        read_only: bool,
    ) -> Result<OpenSessionResult, String> {
        let project_path = canonical_project(project)?;
        let requested = session_id
            .map(|id| id.parse::<SessionId>().map_err(|error| error.to_string()))
            .transpose()?;

        if let Some(id) = requested {
            let sessions = self
                .sessions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(handle) = sessions.get(&id.to_string()) {
                let snapshot = handle.snapshot()?;
                return Ok(OpenSessionResult {
                    session_id: id.to_string(),
                    snapshot,
                });
            }
        }

        let loaded = config::load_for(&project_path)?;
        let root = config::session_root(&loaded.config, &project_path);
        let settings = config::core_settings(&loaded, &project_path);
        let (handle, snapshot) = session::open(
            project_path.clone(),
            requested,
            root,
            settings,
            self.sink.clone(),
            read_only,
        )?;

        let key = snapshot.session_id.clone();
        let mut sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(existing) = sessions.get(&key) {
            let existing = existing.snapshot()?;
            drop(sessions);
            handle.shutdown();
            return Ok(OpenSessionResult {
                session_id: key,
                snapshot: existing,
            });
        }
        sessions.insert(key.clone(), handle);
        Ok(OpenSessionResult {
            session_id: key,
            snapshot,
        })
    }

    pub fn close_session(&self, session_id: &str) {
        let handle = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(session_id);
        if let Some(handle) = handle {
            handle.shutdown();
        }
    }

    pub fn send_message(
        &self,
        session_id: &str,
        text: String,
        mode: &str,
        attachments: Vec<String>,
    ) -> Result<(), String> {
        let mut message = Message::user(text);
        for path in attachments {
            // Image attachments reach the provider as image bytes; everything
            // else is either inlined text or a path block for tools.
            if let Some(media_type) = image_media_type(Path::new(&path)) {
                let readable = std::fs::metadata(&path)
                    .ok()
                    .is_some_and(|metadata| metadata.len() <= 10 * 1024 * 1024);
                if readable {
                    if let Ok(bytes) = std::fs::read(&path) {
                        message.content.push(ContentBlock::Image {
                            source: base64::engine::general_purpose::STANDARD.encode(bytes),
                            media_type: media_type.to_string(),
                        });
                        continue;
                    }
                }
            }
            let inline = std::fs::metadata(&path)
                .ok()
                .filter(|metadata| metadata.len() <= 64 * 1024)
                .and_then(|_| std::fs::read(&path).ok())
                .and_then(|bytes| String::from_utf8(bytes).ok());
            if let Some(text) = inline {
                let name = std::path::Path::new(&path)
                    .file_name()
                    .map(|value| value.to_string_lossy().to_string())
                    .unwrap_or_else(|| path.clone());
                message
                    .content
                    .push(ContentBlock::text(format!("\n[file: {name}]\n{text}\n")));
            } else {
                message.content.push(ContentBlock::File {
                    path,
                    media_type: None,
                });
            }
        }
        let priority = if mode == "queue" {
            SubmitPriority::Later
        } else {
            SubmitPriority::Now
        };
        self.with_session(session_id, |handle| handle.submit(message, priority))
    }

    pub fn interrupt(&self, session_id: &str) -> Result<(), String> {
        self.with_session(session_id, SessionHandle::cancel)
    }

    pub fn respond_approval(
        &self,
        session_id: &str,
        request_id: &str,
        decision: &str,
    ) -> Result<(), String> {
        let id: ApprovalId = request_id
            .parse::<ApprovalId>()
            .map_err(|error| error.to_string())?;
        let outcome = match decision {
            "allow_once" => ApprovalOutcome::AllowedOnce,
            "allow_always" => ApprovalOutcome::AllowedAlways,
            "cancel" => ApprovalOutcome::Cancelled,
            _ => ApprovalOutcome::Rejected,
        };
        self.with_session(session_id, |handle| handle.approve(id, outcome))
    }

    pub fn respond_question(
        &self,
        session_id: &str,
        call_id: &str,
        answers: Option<Vec<UserAnswer>>,
    ) -> Result<(), String> {
        let call: ToolCallId = call_id
            .parse::<ToolCallId>()
            .map_err(|error| error.to_string())?;
        let outcome = answers.map_or(QuestionOutcome::Cancelled, |answers| {
            QuestionOutcome::Answered(UserAnswerBatch { answers })
        });
        self.with_session(session_id, |handle| handle.answer(call, outcome))
    }

    pub fn select_model(
        &self,
        session_id: &str,
        provider: String,
        model: String,
        reasoning_effort: Option<String>,
        scope: aox_api::SelectionScope,
    ) -> Result<(), String> {
        let selection = ModelSelection {
            provider,
            model,
            reasoning_effort,
        };
        self.with_session(session_id, |handle| handle.select_model(selection, scope))
    }

    pub fn rewind(&self, session_id: &str) -> Result<usize, String> {
        self.with_session(session_id, SessionHandle::rewind)
    }

    pub fn compact(&self, session_id: &str) -> Result<(), String> {
        self.with_session(session_id, SessionHandle::compact)
    }

    pub fn edit_queued(
        &self,
        session_id: &str,
        message_id: &str,
        text: String,
    ) -> Result<(), String> {
        let id: aox_api::MessageId = message_id
            .parse::<aox_api::MessageId>()
            .map_err(|error| error.to_string())?;
        self.with_session(session_id, |handle| handle.edit_queued(id, text))
    }

    pub fn remove_queued(&self, session_id: &str, message_id: &str) -> Result<(), String> {
        let id: aox_api::MessageId = message_id
            .parse::<aox_api::MessageId>()
            .map_err(|error| error.to_string())?;
        self.with_session(session_id, |handle| handle.remove_queued(id))
    }

    pub fn stop_task(&self, session_id: &str, task_id: &str) -> Result<bool, String> {
        let id: SessionId = task_id
            .parse::<SessionId>()
            .map_err(|error| error.to_string())?;
        self.with_session(session_id, |handle| handle.stop_task(id))
    }

    pub fn continue_interrupted(&self, session_id: &str) -> Result<Option<String>, String> {
        self.with_session(session_id, SessionHandle::continue_interrupted)
    }

    pub fn export_diagnostics(&self, session_id: &str) -> Result<String, String> {
        self.with_session(session_id, SessionHandle::export_diagnostics)
    }

    pub fn set_working_directory(&self, session_id: &str, path: String) -> Result<String, String> {
        self.with_session(session_id, |handle| handle.set_working_directory(path))
    }

    pub fn set_additional_directories(
        &self,
        session_id: &str,
        roots: Vec<String>,
    ) -> Result<Vec<String>, String> {
        self.with_session(session_id, |handle| {
            handle.set_additional_directories(roots)
        })
    }

    pub fn set_credential(
        &self,
        session_id: &str,
        provider: String,
        secret: String,
    ) -> Result<(), String> {
        self.with_session(session_id, |handle| handle.set_credential(provider, secret))
    }

    pub fn clear_credential(&self, session_id: &str, provider: String) -> Result<(), String> {
        self.with_session(session_id, |handle| handle.clear_credential(provider))
    }

    pub fn test_provider(
        &self,
        session_id: &str,
        provider: String,
    ) -> Result<aox_api::ProviderTestView, String> {
        self.with_session(session_id, |handle| handle.test_provider(provider))
    }

    pub fn reload_catalog(&self, session_id: &str) -> Result<Option<ProviderCatalogView>, String> {
        self.with_session(session_id, SessionHandle::reload_catalog)
    }

    pub fn leave_plan_mode(&self, session_id: &str) -> Result<PermissionMode, String> {
        self.with_session(session_id, SessionHandle::leave_plan_mode)
    }

    pub fn jobs(&self, session_id: &str) -> Result<Vec<aox_api::JobView>, String> {
        self.with_session(session_id, SessionHandle::jobs)
    }

    pub fn kill_job(&self, session_id: &str, job_id: &str) -> Result<(), String> {
        let id: aox_api::JobId = job_id
            .parse::<aox_api::JobId>()
            .map_err(|error| error.to_string())?;
        self.with_session(session_id, |handle| handle.kill_job(id))
    }

    pub fn schedules(&self, session_id: &str) -> Result<Vec<aox_api::ScheduleView>, String> {
        self.with_session(session_id, SessionHandle::schedules)
    }

    pub fn set_schedule_active(
        &self,
        session_id: &str,
        schedule_id: &str,
        active: bool,
    ) -> Result<aox_api::ScheduleView, String> {
        let id: aox_api::ScheduleId = schedule_id
            .parse::<aox_api::ScheduleId>()
            .map_err(|error| error.to_string())?;
        self.with_session(session_id, |handle| handle.set_schedule_active(id, active))
    }

    pub fn run_schedule(
        &self,
        session_id: &str,
        schedule_id: &str,
    ) -> Result<aox_api::ScheduleView, String> {
        let id: aox_api::ScheduleId = schedule_id
            .parse::<aox_api::ScheduleId>()
            .map_err(|error| error.to_string())?;
        self.with_session(session_id, |handle| handle.run_schedule(id))
    }

    pub fn delete_schedule(&self, session_id: &str, schedule_id: &str) -> Result<(), String> {
        let id: aox_api::ScheduleId = schedule_id
            .parse::<aox_api::ScheduleId>()
            .map_err(|error| error.to_string())?;
        self.with_session(session_id, |handle| handle.delete_schedule(id))
    }

    pub fn create_schedule(
        &self,
        session_id: &str,
        title: String,
        prompt: String,
        after_seconds: Option<u64>,
        every_seconds: Option<u64>,
    ) -> Result<aox_api::ScheduleView, String> {
        self.with_session(session_id, |handle| {
            handle.create_schedule(title, prompt, after_seconds, every_seconds)
        })
    }

    pub fn mcp_servers(&self, session_id: &str) -> Result<Vec<aox_api::McpServerView>, String> {
        self.with_session(session_id, SessionHandle::mcp_servers)
    }

    pub fn mcp_set_enabled(
        &self,
        session_id: &str,
        name: String,
        enabled: bool,
    ) -> Result<(), String> {
        self.with_session(session_id, |handle| handle.mcp_set_enabled(name, enabled))
    }

    pub fn mcp_restart(&self, session_id: &str, name: String) -> Result<(), String> {
        self.with_session(session_id, |handle| handle.mcp_restart(name))
    }

    pub fn mcp_begin_oauth(
        &self,
        session_id: &str,
        name: String,
    ) -> Result<crate::events::McpOAuthView, String> {
        self.with_session(session_id, |handle| handle.mcp_begin_oauth(name))
    }

    pub fn mcp_cancel_oauth(&self, session_id: &str, name: String) -> Result<(), String> {
        self.with_session(session_id, |handle| handle.mcp_cancel_oauth(name))
    }

    pub fn goal_command(
        &self,
        session_id: &str,
        command: aox_api::GoalCommand,
    ) -> Result<Option<aox_api::GoalView>, String> {
        self.with_session(session_id, |handle| handle.goal_command(command))
    }

    pub fn set_goal_round_driver(&self, session_id: &str, enabled: bool) -> Result<(), String> {
        self.with_session(session_id, |handle| handle.set_goal_round_driver(enabled))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_provider(
        &self,
        session_id: &str,
        id: String,
        kind: String,
        display_name: Option<String>,
        base_url: Option<String>,
        credential: Option<String>,
        model_key: String,
        model: String,
        make_default: bool,
    ) -> Result<(), String> {
        self.with_session(session_id, |handle| {
            handle.add_provider(
                id,
                kind,
                display_name,
                base_url,
                credential,
                model_key,
                model,
                make_default,
            )
        })
    }

    pub fn remove_provider(&self, session_id: &str, id: String) -> Result<(), String> {
        self.with_session(session_id, |handle| handle.remove_provider(id))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_model(
        &self,
        session_id: &str,
        provider: String,
        key: String,
        model: String,
        display_name: Option<String>,
        context_window: Option<u64>,
        max_output_tokens: Option<u32>,
    ) -> Result<(), String> {
        self.with_session(session_id, |handle| {
            handle.update_model(
                provider,
                key,
                model,
                display_name,
                context_window,
                max_output_tokens,
            )
        })
    }

    pub fn configure_plugin(
        &self,
        session_id: &str,
        id: String,
        values: std::collections::BTreeMap<String, String>,
    ) -> Result<(), String> {
        self.with_session(session_id, |handle| handle.configure_plugin(id, values))
    }

    pub fn market_search(
        &self,
        session_id: &str,
        query: String,
    ) -> Result<Vec<aox_api::MarketPluginView>, String> {
        self.with_session(session_id, |handle| handle.market_search(query))
    }

    pub fn market_install(
        &self,
        session_id: &str,
        id: String,
        version: String,
    ) -> Result<Vec<aox_api::PluginView>, String> {
        self.with_session(session_id, |handle| handle.market_install(id, version))
    }

    pub fn market_rollback(
        &self,
        session_id: &str,
        id: String,
    ) -> Result<aox_api::PluginView, String> {
        self.with_session(session_id, |handle| handle.market_rollback(id))
    }

    pub fn permission_rules(
        &self,
        session_id: &str,
    ) -> Result<Vec<aox_api::PermissionRuleView>, String> {
        self.with_session(session_id, SessionHandle::permission_rules)
    }

    pub fn add_permission_rule(
        &self,
        session_id: &str,
        behavior: aox_types::PermissionBehavior,
        text: String,
    ) -> Result<(), String> {
        self.with_session(session_id, |handle| {
            handle.add_permission_rule(behavior, text)
        })
    }

    pub fn remove_permission_rule(&self, session_id: &str, text: String) -> Result<bool, String> {
        self.with_session(session_id, |handle| handle.remove_permission_rule(text))
    }

    pub fn set_permission_mode(
        &self,
        session_id: &str,
        mode: PermissionMode,
        acknowledged: bool,
    ) -> Result<SettingsView, String> {
        self.with_session(session_id, |handle| {
            handle.set_permission(mode, acknowledged)
        })
    }

    pub fn snapshot(&self, session_id: &str) -> Result<GuiSnapshot, String> {
        self.with_session(session_id, SessionHandle::snapshot)
    }

    pub fn settings(&self, session_id: &str) -> Result<SettingsView, String> {
        self.with_session(session_id, SessionHandle::settings)
    }

    pub fn update_setting(
        &self,
        session_id: &str,
        key: String,
        value: SettingValue,
    ) -> Result<SettingsView, String> {
        self.with_session(session_id, |handle| handle.update_setting(key, value))
    }

    pub fn save_agent_defaults(&self, session_id: &str) -> Result<(), String> {
        self.with_session(session_id, SessionHandle::save_agent_defaults)
    }

    pub fn fork_session(&self, project: &str, session_id: &str) -> Result<SessionSummary, String> {
        let project_path = canonical_project(project)?;
        let loaded = config::load_for(&project_path)?;
        let root = config::session_root(&loaded.config, &project_path);
        let source: SessionId = session_id
            .parse::<SessionId>()
            .map_err(|error| error.to_string())?;
        // Fork acquires the source writer lock; an open session holds it until
        // it is closed, so close here and let the caller reopen if needed.
        self.close_session(session_id);
        let fork = aox_api::fork_session(&root, source).map_err(|error| error.to_string())?;
        let sessions = list_sessions_for(&project_path)?;
        sessions
            .into_iter()
            .find(|summary| summary.id == fork)
            .ok_or_else(|| "the forked session was not indexed".to_string())
    }

    pub fn fork_session_at(
        &self,
        project: &str,
        session_id: &str,
        message_id: &str,
    ) -> Result<SessionSummary, String> {
        let project_path = canonical_project(project)?;
        let loaded = config::load_for(&project_path)?;
        let root = config::session_root(&loaded.config, &project_path);
        let source: SessionId = session_id
            .parse::<SessionId>()
            .map_err(|error| error.to_string())?;
        let message: aox_api::MessageId = message_id
            .parse::<aox_api::MessageId>()
            .map_err(|error| error.to_string())?;
        self.close_session(session_id);
        let fork =
            aox_api::fork_session_at(&root, source, message).map_err(|error| error.to_string())?;
        let sessions = list_sessions_for(&project_path)?;
        sessions
            .into_iter()
            .find(|summary| summary.id == fork)
            .ok_or_else(|| "the forked session was not indexed".to_string())
    }

    pub fn delete_session(
        &self,
        project: &str,
        session_id: &str,
    ) -> Result<Vec<SessionSummary>, String> {
        let project_path = canonical_project(project)?;
        let loaded = config::load_for(&project_path)?;
        let root = config::session_root(&loaded.config, &project_path);
        let id: SessionId = session_id
            .parse::<SessionId>()
            .map_err(|error| error.to_string())?;
        self.close_session(session_id);
        aox_api::delete_session(&root, id).map_err(|error| error.to_string())?;
        list_sessions_for(&project_path)
    }

    pub fn rename_session(
        &self,
        project: &str,
        session_id: &str,
        title: Option<String>,
    ) -> Result<Vec<SessionSummary>, String> {
        let project_path = canonical_project(project)?;
        let loaded = config::load_for(&project_path)?;
        let root = config::session_root(&loaded.config, &project_path);
        let id: SessionId = session_id
            .parse::<SessionId>()
            .map_err(|error| error.to_string())?;
        aox_api::rename_session(&root, id, title).map_err(|error| error.to_string())?;
        list_sessions_for(&project_path)
    }

    pub fn archive_session(
        &self,
        project: &str,
        session_id: &str,
        archived: bool,
    ) -> Result<Vec<SessionSummary>, String> {
        let project_path = canonical_project(project)?;
        let loaded = config::load_for(&project_path)?;
        let root = config::session_root(&loaded.config, &project_path);
        let id: SessionId = session_id
            .parse::<SessionId>()
            .map_err(|error| error.to_string())?;
        aox_api::set_session_archived(&root, id, archived).map_err(|error| error.to_string())?;
        list_sessions_for(&project_path)
    }

    pub fn pin_session(
        &self,
        project: &str,
        session_id: &str,
        pinned: bool,
    ) -> Result<Vec<SessionSummary>, String> {
        let project_path = canonical_project(project)?;
        let loaded = config::load_for(&project_path)?;
        let root = config::session_root(&loaded.config, &project_path);
        let id: SessionId = session_id
            .parse::<SessionId>()
            .map_err(|error| error.to_string())?;
        aox_api::set_session_pinned(&root, id, pinned).map_err(|error| error.to_string())?;
        list_sessions_for(&project_path)
    }

    pub fn search_sessions(
        &self,
        project: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<aox_api::SessionSearchHit>, String> {
        let project_path = canonical_project(project)?;
        let loaded = config::load_for(&project_path)?;
        let root = config::session_root(&loaded.config, &project_path);
        aox_api::search_sessions(&root, query, limit).map_err(|error| error.to_string())
    }

    pub fn prune_sessions(
        &self,
        project: &str,
        keep: Option<String>,
        retention_days: u32,
        dry_run: bool,
    ) -> Result<aox_api::PrunePreview, String> {
        let project_path = canonical_project(project)?;
        let loaded = config::load_for(&project_path)?;
        let root = config::session_root(&loaded.config, &project_path);
        let keep = keep
            .map(|value| value.parse::<SessionId>())
            .transpose()
            .map_err(|error| error.to_string())?;
        aox_api::prune_sessions(&root, keep, retention_days, dry_run)
            .map_err(|error| error.to_string())
    }

    pub fn shutdown_all(&self) {
        let handles: Vec<SessionHandle> = {
            let mut sessions = self
                .sessions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            sessions.drain().map(|(_, handle)| handle).collect()
        };
        for handle in handles {
            handle.shutdown();
        }
        self.ptys
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
    }

    fn with_session<T>(
        &self,
        session_id: &str,
        run: impl FnOnce(&SessionHandle) -> Result<T, String>,
    ) -> Result<T, String> {
        let sessions = self
            .sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let handle = sessions
            .get(session_id)
            .ok_or_else(|| "the session is not open".to_string())?;
        run(handle)
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

/// The catalog resolves the configured route to provider and model keys; the
/// legacy provider/model names are not selectable identifiers.
fn bootstrap_default_model(
    catalog: Option<&ProviderCatalogView>,
    config: &aox_config::AoxConfig,
) -> ModelSelection {
    catalog
        .and_then(|catalog| catalog.default.clone())
        .unwrap_or_else(|| config::default_model(config))
}

pub(crate) fn canonical_project(project: &str) -> Result<PathBuf, String> {
    let path = std::fs::canonicalize(project)
        .map_err(|error| format!("invalid project folder: {error}"))?;
    if !path.is_dir() {
        return Err("the project path is not a folder".to_string());
    }
    Ok(path)
}

/// Windows canonical paths carry a `\\?\` verbatim prefix. Keep it for file
/// operations, but never show it in the UI: users and the frontend identify
/// projects by the path they chose.
pub(crate) fn display_path(path: &Path) -> String {
    let value = path.to_string_lossy();
    if let Some(rest) = value.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = value.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        value.to_string()
    }
}

fn project_key(path: &Path) -> String {
    display_path(path).replace('/', "\\").to_lowercase()
}

fn list_sessions_for(project: &Path) -> Result<Vec<SessionSummary>, String> {
    let loaded = config::load_for(project)?;
    let root = config::session_root(&loaded.config, project);
    let mut sessions = match aox_api::list_sessions(&root) {
        Ok(sessions) => sessions,
        Err(_) if !root.exists() => return Ok(Vec::new()),
        Err(error) => return Err(error.to_string()),
    };
    sessions.retain(|session| {
        session.origin != SessionOrigin::Subagent && session.delegation_depth == 0
    });
    sessions.sort_by(|left, right| right.updated_at.cmp(&left.updated_at));
    Ok(sessions)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog_with_default() -> ProviderCatalogView {
        ProviderCatalogView {
            default: Some(ModelSelection {
                provider: "legacy-anthropic".to_string(),
                model: "mistral/deepseek-v4".to_string(),
                reasoning_effort: Some("max".to_string()),
            }),
            fallback: None,
            providers: Vec::new(),
            failures: Vec::new(),
        }
    }

    #[test]
    fn bootstrap_prefers_the_resolved_catalog_route() {
        let config = aox_config::AoxConfig::default();
        let selection = bootstrap_default_model(Some(&catalog_with_default()), &config);
        assert_eq!(selection.provider, "legacy-anthropic");
        assert_eq!(selection.model, "mistral/deepseek-v4");
        assert_eq!(selection.reasoning_effort.as_deref(), Some("max"));
    }

    #[test]
    fn bootstrap_falls_back_to_the_legacy_config_route() {
        let config = aox_config::AoxConfig::default();
        let selection = bootstrap_default_model(None, &config);
        assert_eq!(selection.provider, config.provider.name);
        assert_eq!(selection.model, config.provider.model);
    }
}
