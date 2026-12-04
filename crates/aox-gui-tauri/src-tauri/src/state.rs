use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};

use aox_api::{
    ApprovalId, ApprovalOutcome, ContentBlock, Message, ModelSelection, PermissionMode,
    QuestionOutcome, SessionId, SessionOrigin, SessionSummary, SettingValue, SettingsView,
    ToolCallId, UserAnswer, UserAnswerBatch,
};
use aox_ui::SubmitPriority;
use serde::Serialize;

use crate::config;
use crate::events::{EventSink, GuiSnapshot};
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
            default_model: Some(config::default_model(&loaded.config)),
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
            message.content.push(ContentBlock::File {
                path,
                media_type: None,
            });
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
    ) -> Result<(), String> {
        let selection = ModelSelection {
            provider,
            model,
            reasoning_effort,
        };
        self.with_session(session_id, |handle| handle.select_model(selection))
    }

    pub fn set_permission_mode(
        &self,
        session_id: &str,
        mode: PermissionMode,
    ) -> Result<(), String> {
        self.with_session(session_id, |handle| handle.set_permission(mode))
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

    pub fn fork_session(&self, project: &str, session_id: &str) -> Result<SessionSummary, String> {
        let project_path = canonical_project(project)?;
        let loaded = config::load_for(&project_path)?;
        let root = config::session_root(&loaded.config, &project_path);
        let source: SessionId = session_id
            .parse::<SessionId>()
            .map_err(|error| error.to_string())?;
        let fork = aox_api::fork_session(&root, source).map_err(|error| error.to_string())?;
        let sessions = list_sessions_for(&project_path)?;
        sessions
            .into_iter()
            .find(|summary| summary.id == fork)
            .ok_or_else(|| "the forked session was not indexed".to_string())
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
