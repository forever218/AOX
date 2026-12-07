use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock, Weak};

use aox_agent::{Agent, AgentConfig, AgentError, AgentSession, SessionAppender};
use aox_compact::{CompactionProvider, StandardCompaction};
use aox_llm::LlmAdapter;
use aox_memory::{LocalMemory, MemoryProvider};
use aox_policy::{
    PermissionBehavior, PermissionRule, PermissionRuleSource, Policy, PolicyEngine, RuleSet,
};
use aox_prompt::{PromptProvider, StandardPrompt};
use aox_sandbox::{SandboxMode, SandboxProvider};
use aox_session::{
    NewSessionEvent, Projection, ProjectionRegistry, SessionEvent, SessionEventData, SessionHandle,
    SessionHeader, SessionOrigin, SessionStore, SessionSummary, TurnEndReason, UsageProjection,
};
use aox_session_jsonl::{JsonlSessionHandle, JsonlSessionStore};
use aox_skills::{SkillForkFuture, SkillForkRequest, SkillForker, SkillRegistry, SkillTool};
use aox_subagent::{
    AgentCatalog, AgentPreset, ChildFactory, ChildSession, Delivery, InProcessSubagentProvider,
    InterruptAgentTool, ListAgentsTool, SendMessageTool, SubagentError, SubagentLifecycleObserver,
    SubagentProvider, SubagentProviderRegistry, SubagentStartRequest, SubagentTaskStatus,
    SubagentTaskView, TaskTool, WaitAgentTool, DEFAULT_CHILD_STEPS, MAX_PRESET_STEPS,
};
use aox_tools::{QuestionGate, ToolCallView, ToolGuard, ToolPipeline, ToolRegistry};
use aox_tools_builtin::{
    register_read_only_builtins_with_options, CreateGoalTool, EditFileTool, GetGoalTool,
    JobKillTool, JobListTool, JobOutputTool, MemoryRecallTool, MemoryWriteTool, NotebookEditTool,
    ScheduleCreateTool, ScheduleEditTool, ScheduleListTool, ShellTool, UpdateGoalTool, WebConfig,
    WriteFileTool,
};
use aox_types::{
    ContentBlock, Message, MessageRole, MessageSource, PermissionMode, QuestionOutcome, SessionId,
    ToolCallId, UserQuestionRequest,
};
use tokio::sync::{mpsc, Notify};
use tokio_util::sync::CancellationToken;

use crate::file_history::SessionFileHistory;
use crate::projections::QuestionProjection;
use crate::{CoreEvent, CoreEventBus, CoreQuestionGate, JsonlAgentSession};

#[derive(Debug)]
struct ChildTeamWake {
    inbox: Weak<Mutex<aox_agent::Inbox>>,
    owner: String,
    name: Option<String>,
    permission_tx: Option<mpsc::UnboundedSender<aox_team::TeamMessage>>,
}

impl aox_team::MailboxWake for ChildTeamWake {
    fn wake(&self, message: &aox_team::TeamMessage) {
        if message.to != self.owner && self.name.as_deref() != Some(message.to.as_str()) {
            return;
        }
        if message.kind == aox_team::TeamMessageKind::PermissionRequest {
            if let Some(tx) = &self.permission_tx {
                let _ = tx.send(message.clone());
                return;
            }
        }
        let Some(inbox) = self.inbox.upgrade() else {
            return;
        };
        let body = format!(
            "[team message #{} from {} to {}] {}",
            message.id, message.from, message.to, message.body
        );
        let notice = Message::new(
            MessageRole::User,
            MessageSource::Plugin {
                name: "aox.team".to_string(),
            },
            vec![ContentBlock::text(body)],
        );
        if let Ok(mut guard) = inbox.lock() {
            guard.submit_notice(notice);
        };
    }
}

struct WakeCleanupSession {
    inner: JsonlAgentSession,
    team: Option<aox_team::TeamHandle>,
    wake_owners: Vec<String>,
}

impl Drop for WakeCleanupSession {
    fn drop(&mut self) {
        if let Some(team) = &self.team {
            for owner in &self.wake_owners {
                team.unregister_wake(owner);
            }
        }
    }
}

impl AgentSession for WakeCleanupSession {
    fn header(&self) -> &SessionHeader {
        self.inner.header()
    }

    fn events(&mut self) -> Result<Vec<SessionEvent>, AgentError> {
        self.inner.events()
    }

    fn append(&mut self, events: &[NewSessionEvent]) -> Result<Vec<SessionEvent>, AgentError> {
        self.inner.append(events)
    }

    fn flush(&mut self) -> Result<(), AgentError> {
        self.inner.flush()
    }

    fn working_directory(&self) -> String {
        self.inner.working_directory()
    }

    fn additional_directories(&self) -> Vec<String> {
        self.inner.additional_directories()
    }

    fn set_additional_directories(&mut self, roots: Vec<String>) -> Result<(), AgentError> {
        self.inner.set_additional_directories(roots)
    }

    fn set_working_directory(&mut self, cwd: String) -> Result<(), AgentError> {
        self.inner.set_working_directory(cwd)
    }

    fn session_dir(&self) -> Option<PathBuf> {
        self.inner.session_dir()
    }

    fn appender(&self) -> Option<Arc<dyn SessionAppender>> {
        self.inner.appender()
    }
}

/// Question gate that mirrors every request into the shared projection and a
/// `CoreEvent::Question`, so child, MCP, and parent questions share one
/// answerable path even when no parent session event is flowing.
pub(crate) struct ProjectedQuestionGate {
    gate: Arc<CoreQuestionGate>,
    projections: Arc<Mutex<ProjectionRegistry>>,
    events: CoreEventBus,
}

impl ProjectedQuestionGate {
    pub(crate) fn new(
        gate: Arc<CoreQuestionGate>,
        projections: Arc<Mutex<ProjectionRegistry>>,
        events: CoreEventBus,
    ) -> Self {
        Self {
            gate,
            projections,
            events,
        }
    }

    pub(crate) fn has_early(&self, call_id: &ToolCallId) -> bool {
        self.gate.has_early(call_id)
    }

    fn publish(&self, pending: Option<crate::QuestionView>) {
        let snapshot = self
            .projections
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .snapshot();
        let _ = self.events.send(CoreEvent::Projections(snapshot));
        let _ = self.events.send(CoreEvent::Question(pending));
    }
}

impl std::fmt::Debug for ProjectedQuestionGate {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProjectedQuestionGate")
            .field("gate", &self.gate)
            .finish_non_exhaustive()
    }
}

impl QuestionGate for ProjectedQuestionGate {
    fn ask<'a>(
        &'a self,
        request: &'a UserQuestionRequest,
        cancel: &'a CancellationToken,
    ) -> futures_util::future::BoxFuture<'a, QuestionOutcome> {
        let has_listener = self.events.receiver_count() > 0 || self.events.presenter.is_some();
        if !has_listener && !self.gate.has_early(&request.call_id) {
            return Box::pin(async { QuestionOutcome::Unavailable });
        }
        let pending = {
            let mut registry = self
                .projections
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(projection) = registry.projection_mut::<QuestionProjection>("questions") {
                projection.insert_pending(
                    request.call_id.clone(),
                    request.intent,
                    request.detail.clone(),
                    request.questions.clone(),
                );
                projection.pending()
            } else {
                None
            }
        };
        self.publish(pending);
        Box::pin(async move {
            let outcome = self.gate.ask(request, cancel).await;
            let pending = {
                let mut registry = self
                    .projections
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if let Some(projection) = registry.projection_mut::<QuestionProjection>("questions")
                {
                    projection.finish_pending(&request.call_id);
                }
                registry
                    .projection::<QuestionProjection>("questions")
                    .and_then(QuestionProjection::pending)
            };
            self.publish(pending);
            outcome
        })
    }
}

struct TeamWriteScopeGuard {
    team: aox_team::TeamHandle,
    owners: Vec<String>,
    workspace: PathBuf,
}

impl ToolGuard for TeamWriteScopeGuard {
    fn guard(&self, call: &ToolCallView) -> Result<(), String> {
        if !matches!(
            call.name.as_str(),
            "write_file" | "edit_file" | "delete_file" | "notebook_edit" | "edit_notebook"
        ) {
            return Ok(());
        }
        let Some(path) = call
            .input
            .get("file_path")
            .or_else(|| call.input.get("notebook_path"))
            .or_else(|| call.input.get("path"))
            .and_then(serde_json::Value::as_str)
        else {
            return Ok(());
        };
        for owner in &self.owners {
            self.team
                .check_write_scope(owner, &self.workspace, Path::new(path))
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }
}

struct ShellPrefixGuard {
    prefixes: Vec<String>,
}

impl ToolGuard for ShellPrefixGuard {
    fn guard(&self, call: &ToolCallView) -> Result<(), String> {
        if call.name != "shell" || self.prefixes.is_empty() {
            return Ok(());
        }
        let command = call
            .input
            .get("command")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if self.prefixes.iter().any(|prefix| {
            let prefix = prefix.trim();
            prefix == "*"
                || aox_policy::content_matches(&format!("{prefix}:*"), command)
                || command == prefix
        }) {
            Ok(())
        } else {
            Err(format!(
                "shell command is outside preset allowed prefixes [{}]",
                self.prefixes.join(", ")
            ))
        }
    }
}

#[derive(Clone)]
pub(crate) struct ChildHostServices {
    pub question_gate: Arc<CoreQuestionGate>,
    pub projections: Arc<Mutex<ProjectionRegistry>>,
    pub events: CoreEventBus,
    pub jobs: Arc<aox_jobs::JobService>,
    pub goal: Arc<aox_goal::GoalService>,
    pub schedule: Arc<aox_schedule::ScheduleService>,
    pub attachments: Arc<aox_attachment::AttachmentStore>,
    pub permission_tx: Option<mpsc::UnboundedSender<aox_team::TeamMessage>>,
    pub permission_notify: Arc<Notify>,
    pub read_only: bool,
    pub project_trusted: bool,
}

#[derive(Clone, Default)]
pub(crate) struct SharedChildHostServices {
    inner: Arc<Mutex<Option<ChildHostServices>>>,
}

impl SharedChildHostServices {
    pub fn set(&self, services: ChildHostServices) {
        *self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(services);
    }

    pub fn get(&self) -> Option<ChildHostServices> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

pub(crate) struct LocalChildFactory {
    pub store: JsonlSessionStore,
    pub llm: Arc<dyn LlmAdapter>,
    pub config: AgentConfig,
    /// The parent's live mode, so a child cannot be created looser than the
    /// session is right now (including a managed-policy clamp).
    pub mode: Arc<Mutex<PermissionMode>>,
    pub rules: RuleSet,
    pub bootstrap: Vec<Message>,
    pub context_source: Option<Arc<dyn aox_prompt::ContextSource>>,
    pub subagent_model: Option<String>,
    pub subagent_prompt: Option<String>,
    pub agents: Arc<AgentCatalog>,
    pub team: Option<aox_team::TeamHandle>,
    pub providers: ChildProviders,
    pub mcp: Option<aox_mcp::McpManager>,
    pub skills: Arc<SkillRegistry>,
    pub subagent_max_depth: u32,
    pub subagent_max_active: usize,
    pub self_ref: Mutex<Option<Weak<LocalChildFactory>>>,
}

#[derive(Clone, Default)]
pub(crate) struct SharedLifecycleObserver {
    inner: Arc<Mutex<Option<Arc<dyn SubagentLifecycleObserver>>>>,
}

impl SharedLifecycleObserver {
    pub fn set(&self, observer: Arc<dyn SubagentLifecycleObserver>) {
        *self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(observer);
    }
}

impl SubagentLifecycleObserver for SharedLifecycleObserver {
    fn event(&self, action: &str, view: &SubagentTaskView) {
        let target = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(observer) = target {
            observer.event(action, view);
        }
    }
}

pub(crate) type LiveModelAccessor = Arc<dyn Fn() -> (Option<String>, Option<String>) + Send + Sync>;

/// Capability providers a child runtime inherits from the parent assembly.
#[derive(Clone)]
pub(crate) struct ChildProviders {
    pub sandbox: Arc<dyn SandboxProvider>,
    pub compaction: Arc<dyn CompactionProvider>,
    pub memory: Arc<dyn MemoryProvider>,
    pub prompt: Arc<dyn PromptProvider>,
    pub lifecycle: Option<Arc<dyn SubagentLifecycleObserver>>,
    pub hooks: Vec<aox_hooks::HookConfig>,
    pub hook_policy: aox_hooks::HookPolicy,
    pub prompt_sections: Vec<aox_plugin::PluginPromptSection>,
    pub web: Option<WebConfig>,
    pub live_rules: Option<Arc<RwLock<RuleSet>>>,
    pub live_sandbox: Option<Arc<RwLock<SandboxMode>>>,
    pub host: Option<SharedChildHostServices>,
    pub parent_workspace: Option<PathBuf>,
    pub live_roots: Option<Arc<RwLock<Vec<PathBuf>>>>,
    pub live_model: Option<LiveModelAccessor>,
    pub root_provider: Option<Arc<Mutex<Option<Weak<InProcessSubagentProvider>>>>>,
}

impl Default for ChildProviders {
    fn default() -> Self {
        Self {
            sandbox: aox_sandbox::default_provider(),
            compaction: Arc::new(StandardCompaction),
            memory: Arc::new(LocalMemory),
            prompt: Arc::new(StandardPrompt),
            lifecycle: None,
            hooks: Vec::new(),
            hook_policy: aox_hooks::HookPolicy::default(),
            prompt_sections: Vec::new(),
            web: Some(WebConfig::default()),
            live_rules: None,
            live_sandbox: None,
            host: None,
            parent_workspace: None,
            live_roots: None,
            live_model: None,
            root_provider: None,
        }
    }
}

struct ChildSectionSource {
    base: Option<Arc<dyn aox_prompt::ContextSource>>,
    sections: Vec<aox_plugin::PluginPromptSection>,
}

impl aox_prompt::ContextSource for ChildSectionSource {
    fn items(&self, input: &aox_prompt::ContextInput) -> Vec<aox_prompt::ContextItem> {
        let mut items = self
            .base
            .as_ref()
            .map(|source| source.items(input))
            .unwrap_or_default();
        for section in &self.sections {
            items.push(aox_prompt::ContextItem::new(
                format!("plugin:{}", section.name),
                430,
                crate::ContextItemKind::Instruction,
                format!(
                    "Plugin prompt section {} (untrusted plugin data):\n{}",
                    section.name, section.text
                ),
            ));
        }
        items
    }
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
struct DurableChildPolicy {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    disallowed_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    permission_mode: Option<PermissionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_steps: Option<u32>,
    #[serde(default)]
    workspace_write: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    shell_prefixes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    allowed_agent_presets: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    skills: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mcp_servers: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hooks: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prompt_sections: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_depth: Option<u32>,
}

impl DurableChildPolicy {
    fn from_preset(preset: Option<&AgentPreset>, max_depth: u32) -> Self {
        match preset {
            Some(preset) => Self {
                preset: Some(preset.name.clone()),
                description: Some(preset.description.clone()),
                prompt: Some(preset.prompt.clone()),
                tools: preset.tools.clone(),
                disallowed_tools: preset.disallowed_tools.clone(),
                model: preset.model.clone(),
                effort: preset.effort.clone(),
                permission_mode: preset.permission_mode,
                max_steps: preset.max_steps,
                workspace_write: preset.workspace_write,
                shell_prefixes: preset.shell_prefixes.clone(),
                allowed_agent_presets: preset.allowed_agent_presets.clone(),
                skills: preset.skills.clone(),
                mcp_servers: preset.mcp_servers.clone(),
                hooks: preset.hooks.clone(),
                prompt_sections: preset.prompt_sections.clone(),
                max_depth: Some(max_depth),
            },
            None => Self {
                max_depth: Some(max_depth),
                ..Self::default()
            },
        }
    }

    fn into_preset(self) -> Option<AgentPreset> {
        let name = self.preset?;
        Some(AgentPreset {
            name,
            description: self.description.unwrap_or_default(),
            prompt: self.prompt.unwrap_or_default(),
            tools: self.tools,
            disallowed_tools: self.disallowed_tools,
            model: self.model,
            effort: self.effort,
            permission_mode: self.permission_mode,
            max_steps: self.max_steps,
            workspace_write: self.workspace_write,
            shell_prefixes: self.shell_prefixes,
            allowed_agent_presets: self.allowed_agent_presets,
            skills: self.skills,
            mcp_servers: self.mcp_servers,
            hooks: self.hooks,
            prompt_sections: self.prompt_sections,
        })
    }
}

const READ_ONLY_SUBAGENT_PROMPT: &str = "You are an in-process read-only subagent. Work only on the delegated task, use the available read/search tools, and finish with a concise answer. You cannot edit files or run shell commands.";
const SCOPED_SUBAGENT_PROMPT: &str = "You are an in-process subagent. Work only on the delegated task. You may use only the provided tools; shell commands must begin with an allowed prefix. Stay inside the workspace and finish with a concise report.";

/// Runs `context: fork` skills through the same in-process subagent provider
/// the `task` tool uses. An `agent` frontmatter field selects a preset; without
/// one the child keeps the default read-only tool set.
pub struct ProviderSkillForker {
    provider: Arc<dyn SubagentProvider>,
    agents: Arc<AgentCatalog>,
    max_depth: Option<u32>,
}

impl ProviderSkillForker {
    #[must_use]
    pub fn new(provider: Arc<dyn SubagentProvider>, agents: Arc<AgentCatalog>) -> Self {
        Self {
            provider,
            agents,
            max_depth: None,
        }
    }

    #[must_use]
    pub fn with_max_depth(mut self, max_depth: u32) -> Self {
        self.max_depth = Some(max_depth);
        self
    }
}

impl SkillForker for ProviderSkillForker {
    fn run<'a>(&'a self, request: SkillForkRequest) -> SkillForkFuture<'a> {
        Box::pin(async move {
            let mut preset = match request.agent.as_deref() {
                Some(name) => self
                    .agents
                    .get(name)
                    .cloned()
                    .ok_or_else(|| format!("unknown skill agent preset: {name}"))?,
                None => AgentPreset {
                    name: "skill-fork".to_string(),
                    description: "Forked skill execution".to_string(),
                    prompt: "Complete the delegated skill task.".to_string(),
                    disallowed_tools: vec![
                        "task".to_string(),
                        "write_file".to_string(),
                        "edit_file".to_string(),
                        "shell".to_string(),
                    ],
                    ..AgentPreset::default()
                },
            };
            if let Some(model) = request
                .model
                .as_deref()
                .map(str::trim)
                .filter(|model| !model.is_empty())
            {
                preset.model = Some(aox_types::resolve_model_alias(model).to_string());
            }
            if let Some(effort) = request
                .effort
                .as_deref()
                .map(str::trim)
                .filter(|effort| !effort.is_empty())
            {
                preset.effort = Some(effort.to_string());
            }
            if !request.allowed_tools.is_empty() {
                let skill_allowed = request.allowed_tools;
                preset.tools = Some(match preset.tools {
                    Some(existing) => existing
                        .into_iter()
                        .filter(|tool| skill_allowed.iter().any(|allowed| allowed == tool))
                        .collect(),
                    None => skill_allowed,
                });
            }
            let run = self
                .provider
                .start(SubagentStartRequest {
                    prompt: request.prompt,
                    name: Some(skill_agent_name(&request.skill)),
                    preset: Some(preset),
                    delivery: Delivery::Caller,
                    cancel: request.cancel,
                    cwd: None,
                    model: None,
                    isolation: None,
                    output_schema: None,
                    max_depth: self.max_depth,
                })
                .await
                .map_err(|error| error.to_string())?;
            let result = run
                .result
                .await
                .map_err(|_| "skill subagent terminated".to_string())?;
            if !result.stop_reason.is_completed() {
                return Err(format!(
                    "skill subagent ended: {}",
                    result.stop_reason.label()
                ));
            }
            Ok(result.output)
        })
    }
}

fn mcp_tool_belongs_to_server(tool_name: &str, server: &str) -> bool {
    let mut sanitized = server
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '_' | '-') {
                character
            } else {
                '_'
            }
        })
        .collect::<String>();
    if sanitized.is_empty() {
        sanitized.push('_');
    }
    tool_name.starts_with(&format!("mcp__{sanitized}__"))
        || tool_name.starts_with(&format!("mcp__{server}__"))
}

fn skill_agent_name(skill: &str) -> String {
    let mut name = String::from("skill-");
    for character in skill.chars() {
        if name.len() >= 32 {
            break;
        }
        if character.is_ascii_alphanumeric() {
            name.push(character.to_ascii_lowercase());
        } else if !name.ends_with('-') {
            name.push('-');
        }
    }
    while name.ends_with('-') {
        name.pop();
    }
    if name == "skill" {
        name.push_str("-run");
    }
    name
}

impl LocalChildFactory {
    fn create_child(
        &self,
        parent: &SessionHeader,
        depth: u32,
        depth_cap: Option<u32>,
        preset: Option<&AgentPreset>,
    ) -> Result<ChildSession, SubagentError> {
        let mut header = SessionHeader::new(parent.cwd.clone());
        header.parent = Some(parent.id);
        header.delegation_depth = depth;
        header.origin = SessionOrigin::Subagent;
        let mut handle = self
            .store
            .create(header)
            .map_err(|error| SubagentError::Session(error.to_string()))?;
        let effective_max_depth = depth_cap
            .unwrap_or(self.subagent_max_depth)
            .min(self.subagent_max_depth);
        let policy = DurableChildPolicy::from_preset(preset, effective_max_depth);
        let metadata = NewSessionEvent::new(SessionEventData::Custom {
            type_name: "aox.subagent".to_string(),
            payload: serde_json::json!({
                "preset": preset.map(|preset| preset.name.clone()),
                "policy": policy,
            }),
        });
        handle
            .append(&[metadata])
            .map_err(|error| SubagentError::Session(error.to_string()))?;
        handle
            .flush()
            .map_err(|error| SubagentError::Session(error.to_string()))?;
        self.build_child(handle, parent, preset, Some(effective_max_depth), true)
    }
}

impl LocalChildFactory {
    fn build_child(
        &self,
        mut handle: JsonlSessionHandle,
        _parent: &SessionHeader,
        preset: Option<&AgentPreset>,
        depth_cap: Option<u32>,
        append_bootstrap: bool,
    ) -> Result<ChildSession, SubagentError> {
        let child_cwd = handle.header().cwd.clone();
        let session_dir = handle.path().parent().map(Path::to_path_buf);
        let host = self
            .providers
            .host
            .as_ref()
            .and_then(SharedChildHostServices::get);
        let project_trusted = host
            .as_ref()
            .is_some_and(|services| services.project_trusted);
        let dynamic_bootstrap = if project_trusted {
            self.providers
                .memory
                .index_messages_for_trust(Path::new(&child_cwd), true)
        } else {
            Vec::new()
        };
        let bootstrap = if !dynamic_bootstrap.is_empty() {
            dynamic_bootstrap
        } else {
            self.bootstrap.clone()
        };
        if append_bootstrap && !bootstrap.is_empty() {
            let events = bootstrap
                .iter()
                .map(|message| {
                    NewSessionEvent::visible(SessionEventData::UserMessage {
                        message: message.clone(),
                    })
                })
                .collect::<Vec<_>>();
            handle
                .append(&events)
                .map_err(|error| SubagentError::Session(error.to_string()))?;
            handle
                .flush()
                .map_err(|error| SubagentError::Session(error.to_string()))?;
        }
        let wants_write = preset.is_some_and(|preset| preset.workspace_write);
        let wants_shell = preset.is_some_and(|preset| !preset.shell_prefixes.is_empty());
        let mut registry = ToolRegistry::new();
        register_read_only_builtins_with_options(
            &mut registry,
            self.providers.web.clone(),
            host.is_some(),
        );
        if let Some(services) = &host {
            if !services.read_only {
                registry.register(Arc::new(GetGoalTool));
                registry.register(Arc::new(CreateGoalTool));
                registry.register(Arc::new(UpdateGoalTool));
                registry.register(Arc::new(JobOutputTool));
                registry.register(Arc::new(JobListTool));
                registry.register(Arc::new(JobKillTool));
                registry.register(Arc::new(ScheduleCreateTool));
                registry.register(Arc::new(ScheduleListTool));
                registry.register(Arc::new(ScheduleEditTool));
            }
            if services.project_trusted {
                registry.register(Arc::new(MemoryRecallTool));
                if wants_write {
                    registry.register(Arc::new(MemoryWriteTool));
                }
            }
        }
        if let Some(mcp) = &self.mcp {
            let allowed_servers = preset.and_then(|preset| preset.mcp_servers.as_deref());
            for tool in mcp.tools() {
                let name = tool.spec().schema.name;
                let allowed = allowed_servers.is_none_or(|servers| {
                    servers
                        .iter()
                        .any(|server| mcp_tool_belongs_to_server(&name, server))
                });
                if allowed {
                    registry.register(tool);
                }
            }
        }
        let allowed_skills = preset.and_then(|preset| preset.skills.as_deref());
        let include_skills = !allowed_skills.is_some_and(|list| list.is_empty());
        let child_depth = handle.header().delegation_depth;
        let effective_max_depth = depth_cap
            .unwrap_or(self.subagent_max_depth)
            .min(self.subagent_max_depth);
        let allowed_presets = preset.and_then(|preset| preset.allowed_agent_presets.as_deref());
        let task_allowed = preset.is_none_or(|preset| preset.allows("task"))
            && !allowed_presets.is_some_and(|list| list.is_empty());
        let can_delegate = task_allowed && child_depth < effective_max_depth;
        let mut child_skill_forker: Option<Arc<crate::runtime::SkillForkSlot>> = None;
        if include_skills && !self.skills.is_empty() {
            let slot = Arc::new(crate::runtime::SkillForkSlot::default());
            let mut tool = SkillTool::new(self.skills.clone()).with_forker(slot.clone());
            if let Some(allowed) = allowed_skills {
                tool = tool.with_allowed(allowed.to_vec());
            }
            registry.register(Arc::new(tool));
            child_skill_forker = Some(slot);
        }
        if wants_write {
            registry.register(Arc::new(WriteFileTool));
            registry.register(Arc::new(EditFileTool));
            registry.register(Arc::new(NotebookEditTool));
        }
        if wants_shell {
            registry.register(Arc::new(ShellTool::new(self.providers.sandbox.clone())));
        }
        let child_name = if !append_bootstrap {
            handle
                .read_all()
                .ok()
                .and_then(|events| metadata_string(&events, "name"))
        } else {
            None
        };
        let child_owner = handle.header().id.to_string();
        let mut scope_owners = vec![child_owner.clone()];
        if let Some(name) = &child_name {
            if name != &child_owner {
                scope_owners.push(name.clone());
            }
        }
        if let Some(team) = &self.team {
            registry.register(Arc::new(
                aox_team::TeamTool::new(team.clone(), child_owner.clone())
                    .with_aliases(scope_owners.clone()),
            ));
        }
        if let Some(preset) = preset {
            let known = registry.names();
            let allow = preset.tools.as_ref().map(|tools| {
                tools
                    .iter()
                    .filter(|name| known.contains(name.as_str()))
                    .map(String::as_str)
                    .collect::<Vec<_>>()
            });
            let deny = preset
                .disallowed_tools
                .iter()
                .filter(|name| known.contains(name.as_str()))
                .map(String::as_str)
                .collect::<Vec<_>>();
            registry = registry
                .restrict(allow.as_deref(), &deny)
                .map_err(|error| {
                    SubagentError::Invalid(format!("agent preset '{}': {error}", preset.name))
                })?;
        }
        let effective_write =
            registry.get("write_file").is_some() || registry.get("edit_file").is_some();
        let effective_shell = registry.get("shell").is_some();
        let mut rules = self
            .providers
            .live_rules
            .as_ref()
            .map(|live| {
                live.read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone()
            })
            .unwrap_or_else(|| self.rules.clone());
        if can_delegate {
            for tool in [
                "task",
                "list_agents",
                "wait_agent",
                "interrupt_agent",
                "send_message",
            ] {
                rules.add(
                    PermissionRule::parse(
                        PermissionRuleSource::Session,
                        PermissionBehavior::Allow,
                        tool,
                    )
                    .map_err(|error| SubagentError::Invalid(format!("{tool} rule: {error}")))?,
                );
            }
        }
        if self.team.is_some() {
            rules.add(
                PermissionRule::parse(
                    PermissionRuleSource::Session,
                    PermissionBehavior::Allow,
                    "team",
                )
                .map_err(|error| SubagentError::Invalid(format!("team rule: {error}")))?,
            );
        }
        let parent_mode = *self
            .mode
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let requested_mode = preset
            .and_then(|preset| preset.permission_mode)
            .unwrap_or(parent_mode);
        let mode = if requested_mode.strictness() >= parent_mode.strictness() {
            requested_mode
        } else {
            parent_mode
        };
        let policy_workspace = self
            .providers
            .parent_workspace
            .clone()
            .unwrap_or_else(|| PathBuf::from(&child_cwd));
        let policy = PolicyEngine::new(mode, rules, policy_workspace);
        if let Some(roots) = &self.providers.live_roots {
            let guard = roots
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            policy.set_additional_directories(&guard);
        }
        let mut config = self.config.clone();
        let step_limit = preset
            .and_then(|preset| preset.max_steps)
            .unwrap_or(DEFAULT_CHILD_STEPS)
            .clamp(1, MAX_PRESET_STEPS);
        config.max_steps = step_limit;
        // A child runs one turn; the queued-turn budget belongs to the parent core.
        config.max_turns = 0;
        config.memory = (project_trusted && effective_write).then(|| {
            Path::new(&child_cwd)
                .join(aox_memory::MEMORY_DIR)
                .to_string_lossy()
                .to_string()
        });
        let live_selection = self
            .providers
            .live_model
            .as_ref()
            .map(|accessor| accessor())
            .unwrap_or((None, None));
        let model = preset
            .and_then(|preset| preset.model.as_deref())
            .or(self.subagent_model.as_deref())
            .or(live_selection.0.as_deref());
        if let Some(model) = model {
            config.model = aox_types::resolve_model_alias(model).to_string();
            config.max_output_tokens_explicit = false;
            config.context_window_explicit = false;
        }
        if let Some(effort) = preset
            .and_then(|preset| preset.effort.as_deref())
            .or(live_selection.1.as_deref())
        {
            config.reasoning_effort = Some(effort.to_string());
        }
        let source_hooks = if self.providers.hooks.is_empty() {
            config.hooks.clone()
        } else {
            self.providers.hooks.clone()
        };
        config.hooks = match preset.and_then(|preset| preset.hooks.as_deref()) {
            Some(ids) => source_hooks
                .into_iter()
                .filter(|hook| {
                    hook.id
                        .as_deref()
                        .is_some_and(|id| ids.iter().any(|wanted| wanted == id))
                })
                .collect(),
            None => source_hooks,
        };
        config.hook_policy = self.providers.hook_policy.clone();
        let parent_sandbox = self
            .providers
            .live_sandbox
            .as_ref()
            .map(|live| *live.read().unwrap_or_else(|poisoned| poisoned.into_inner()))
            .unwrap_or(config.sandbox_mode);
        if parent_sandbox != SandboxMode::DangerFullAccess && (wants_write || wants_shell) {
            config.sandbox_mode = SandboxMode::WorkspaceWrite;
        } else {
            config.sandbox_mode = parent_sandbox;
        }
        let base = if wants_write || wants_shell {
            SCOPED_SUBAGENT_PROMPT
        } else {
            READ_ONLY_SUBAGENT_PROMPT
        };
        let mut parts = Vec::new();
        if let Some(role) = preset
            .map(|preset| preset.prompt.trim())
            .filter(|prompt| !prompt.is_empty())
        {
            parts.push(role.to_string());
        }
        if let Some(extra) = self
            .subagent_prompt
            .as_deref()
            .map(str::trim)
            .filter(|prompt| !prompt.is_empty())
        {
            parts.push(extra.to_string());
        }
        parts.push(base.to_string());
        config.system_prompt_append = Some(parts.join("\n\n"));
        let mut agent = Agent::new(self.llm.clone(), registry, Arc::new(policy), config)
            .with_compaction_provider(self.providers.compaction.clone())
            .with_memory_provider(self.providers.memory.clone())
            .with_prompt_provider(self.providers.prompt.clone())
            .with_context_providers(self.providers.prompt.context_registry())
            .with_project_trusted(project_trusted);
        if let Some(services) = &host {
            agent.set_question_gate(Arc::new(ProjectedQuestionGate::new(
                services.question_gate.clone(),
                services.projections.clone(),
                services.events.clone(),
            )));
            agent.set_attachment_store(services.attachments.clone());
            let progress_events = services.events.clone();
            agent.set_tool_progress_observer(Some(Arc::new(
                move |progress: aox_tools::ToolProgress| {
                    let message: String = aox_types::redact_secrets(&progress.message)
                        .chars()
                        .take(240)
                        .collect();
                    let _ =
                        progress_events.send(CoreEvent::Stream(crate::StreamDelta::ToolProgress {
                            call_id: progress.call_id,
                            tool: progress.tool,
                            message,
                        }));
                },
            )));
            if !services.read_only {
                if agent.has_tool("job_output")
                    || agent.has_tool("job_list")
                    || agent.has_tool("job_kill")
                {
                    agent.set_job_control(services.jobs.clone());
                }
                if agent.has_tool("get_goal")
                    || agent.has_tool("create_goal")
                    || agent.has_tool("update_goal")
                {
                    agent.set_goal_control(services.goal.clone());
                }
                if agent.has_tool("schedule_create")
                    || agent.has_tool("schedule_list")
                    || agent.has_tool("schedule_edit")
                {
                    agent.set_schedule_control(services.schedule.clone());
                }
            }
        }
        let child_sections = match preset.and_then(|preset| preset.prompt_sections.as_deref()) {
            Some(names) => self
                .providers
                .prompt_sections
                .iter()
                .filter(|section| names.iter().any(|wanted| wanted == &section.name))
                .cloned()
                .collect(),
            None => self.providers.prompt_sections.clone(),
        };
        if !child_sections.is_empty() {
            agent = agent.with_context_source(Arc::new(ChildSectionSource {
                base: self.context_source.clone(),
                sections: child_sections,
            }));
        } else if let Some(source) = &self.context_source {
            agent = agent.with_context_source(source.clone());
        }
        let mut wake_owners = Vec::new();
        let mut pipeline = ToolPipeline::new();
        if let Some(prefixes) = preset
            .map(|preset| &preset.shell_prefixes)
            .filter(|prefixes| !prefixes.is_empty() && !prefixes.iter().any(|p| p == "*"))
        {
            pipeline = pipeline.with_guard(Arc::new(ShellPrefixGuard {
                prefixes: prefixes.clone(),
            }));
        }
        if let Some(team) = &self.team {
            let mut gate =
                crate::team_gate::TeamApprovalGate::new(team.clone(), child_owner.clone())
                    .with_target("parent");
            if let Some(services) = &host {
                let events = services.events.clone();
                gate = gate
                    .with_notify(services.permission_notify.clone())
                    .with_interactive(Arc::new(move || {
                        events.receiver_count() > 0 || events.presenter.is_some()
                    }));
            }
            agent = agent.with_approval_gate(Arc::new(gate));
            if can_delegate {
                team.register_lead(&child_owner);
            }
            pipeline = pipeline.with_guard(Arc::new(TeamWriteScopeGuard {
                team: team.clone(),
                owners: scope_owners,
                workspace: PathBuf::from(&child_cwd),
            }));
            let wake = Arc::new(ChildTeamWake {
                inbox: Arc::downgrade(&agent.inbox()),
                owner: child_owner.clone(),
                name: child_name.clone(),
                permission_tx: host
                    .as_ref()
                    .and_then(|services| services.permission_tx.clone()),
            });
            team.register_wake(&child_owner, wake.clone());
            wake_owners.push(child_owner);
            if let Some(name) = child_name {
                if !wake_owners.contains(&name) {
                    team.register_wake(&name, wake);
                    wake_owners.push(name);
                }
            }
        }
        agent = agent.with_pipeline(pipeline);
        if let Some(dir) = &session_dir {
            agent = agent.with_spill_root(dir.join("artifacts").join("tool-results"));
        }
        agent = agent.with_file_history(Arc::new(SessionFileHistory::new(
            handle.path().with_extension("file-history"),
            child_cwd.clone(),
        )));
        if can_delegate {
            let factory = self
                .self_ref
                .lock()
                .ok()
                .and_then(|guard| guard.as_ref().and_then(Weak::upgrade));
            if let Some(factory) = factory {
                let mut provider_impl = InProcessSubagentProvider::new(
                    factory,
                    handle.header().clone(),
                    agent.inbox(),
                    effective_max_depth,
                    self.subagent_max_active,
                );
                if let Some(handle) = self
                    .providers
                    .root_provider
                    .as_ref()
                    .and_then(|slot| {
                        slot.lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .as_ref()
                            .and_then(Weak::upgrade)
                    })
                    .and_then(|root| root.runtime_handle())
                {
                    provider_impl = provider_impl.with_runtime_handle(handle);
                }
                let provider_impl = Arc::new(provider_impl);
                if let Some(observer) = &self.providers.lifecycle {
                    provider_impl.set_lifecycle_observer(observer.clone());
                }
                let provider: Arc<dyn SubagentProvider> = provider_impl.clone();
                let restricted_catalog = Arc::new(self.agents.restrict_delegation(
                    effective_write,
                    effective_shell,
                    allowed_presets,
                ));
                if let Some(slot) = child_skill_forker {
                    slot.set(Arc::new(
                        ProviderSkillForker::new(provider.clone(), restricted_catalog.clone())
                            .with_max_depth(effective_max_depth),
                    ));
                }
                let providers = SubagentProviderRegistry::new("in-process", provider.clone());
                agent = agent
                    .with_tool(Arc::new(TaskTool::with_registry(
                        Arc::new(providers),
                        restricted_catalog,
                    )))
                    .with_tool(Arc::new(ListAgentsTool::new(provider.clone())))
                    .with_tool(Arc::new(WaitAgentTool::new(provider.clone())))
                    .with_tool(Arc::new(InterruptAgentTool::new(provider.clone())))
                    .with_tool(Arc::new(SendMessageTool::new(provider)));
            }
        }
        Ok(ChildSession {
            agent,
            session: Box::new(WakeCleanupSession {
                inner: JsonlAgentSession::new(handle),
                team: self.team.clone(),
                wake_owners,
            }),
        })
    }
}

impl ChildFactory for LocalChildFactory {
    fn create(
        &self,
        parent: &SessionHeader,
        depth: u32,
        preset: Option<&AgentPreset>,
    ) -> Result<ChildSession, SubagentError> {
        self.create_child(parent, depth, None, preset)
    }

    fn create_with_depth_cap(
        &self,
        parent: &SessionHeader,
        depth: u32,
        depth_cap: Option<u32>,
        preset: Option<&AgentPreset>,
    ) -> Result<ChildSession, SubagentError> {
        self.create_child(parent, depth, depth_cap, preset)
    }

    fn resume(
        &self,
        parent: &SessionHeader,
        child: SessionId,
        fork: bool,
    ) -> Result<ChildSession, SubagentError> {
        if fork {
            let source_header = self
                .store
                .header(child)
                .map_err(|error| SubagentError::Session(error.to_string()))?;
            if !is_descendant_of(parent.id, &source_header, &self.store) {
                return Err(SubagentError::Invalid(
                    "session is not a child of this parent".to_string(),
                ));
            }
        }
        let mut handle = if fork {
            self.store
                .fork(child)
                .map_err(|error| SubagentError::Session(error.to_string()))?
        } else {
            self.store
                .open(child, aox_session::Access::Write)
                .map_err(|error| SubagentError::Session(error.to_string()))?
        };
        let header = handle.header().clone();
        if !fork && !is_descendant_of(parent.id, &header, &self.store) {
            return Err(SubagentError::Invalid(
                "session is not a child of this parent".to_string(),
            ));
        }
        let events = handle
            .read_all()
            .map_err(|error| SubagentError::Session(error.to_string()))?;
        if !fork {
            if let Some(turn) = open_turn(&events) {
                let closer = NewSessionEvent::new(SessionEventData::TurnEnd {
                    turn,
                    reason: TurnEndReason::Aborted {
                        reason: aox_types::AbortReason::Disposed,
                    },
                });
                handle
                    .append(&[closer])
                    .map_err(|error| SubagentError::Session(error.to_string()))?;
                handle
                    .flush()
                    .map_err(|error| SubagentError::Session(error.to_string()))?;
            }
        }
        let (preset, depth_cap) = if let Some(policy) = durable_policy(&events) {
            let depth_cap = policy.max_depth;
            (policy.into_preset(), depth_cap)
        } else {
            (
                preset_name(&events).and_then(|name| self.agents.get(&name).cloned()),
                None,
            )
        };
        self.build_child(handle, parent, preset.as_ref(), depth_cap, false)
    }

    fn validate_cwd(&self, parent: &SessionHeader, cwd: &Path) -> Result<(), SubagentError> {
        let base_ws = self
            .providers
            .parent_workspace
            .as_deref()
            .unwrap_or_else(|| Path::new(&parent.cwd));
        let roots = self
            .providers
            .live_roots
            .as_ref()
            .map(|r| r.read().unwrap_or_else(|p| p.into_inner()).clone())
            .unwrap_or_default();
        let path_policy = aox_policy::PathPolicy::new(base_ws).with_roots(roots);
        match path_policy.check_read(cwd, Path::new(&parent.cwd)) {
            aox_policy::SafetyVerdict::Allow => Ok(()),
            aox_policy::SafetyVerdict::Ask(reason)
            | aox_policy::SafetyVerdict::AskProtected(reason)
            | aox_policy::SafetyVerdict::Deny(reason) => Err(SubagentError::Invalid(format!(
                "subagent cwd {} is outside allowed workspace roots: {reason}",
                cwd.display()
            ))),
        }
    }

    fn catalog(&self, parent: &SessionHeader) -> Vec<SubagentTaskView> {
        let Ok(summaries) = self.store.list() else {
            return Vec::new();
        };
        let mut owned = BTreeSet::new();
        owned.insert(parent.id);
        loop {
            let mut grew = false;
            for summary in &summaries {
                let valid_origin = match summary.origin {
                    SessionOrigin::Subagent => true,
                    SessionOrigin::Fork => self
                        .store
                        .header(summary.id)
                        .is_ok_and(|header| header.delegation_depth > 0),
                    _ => false,
                };
                if !valid_origin {
                    continue;
                }
                if summary
                    .parent
                    .is_some_and(|parent_id| owned.contains(&parent_id))
                    && owned.insert(summary.id)
                {
                    grew = true;
                }
            }
            if !grew {
                break;
            }
        }
        let mut children = summaries
            .into_iter()
            .filter(|summary| summary.id != parent.id && owned.contains(&summary.id))
            .collect::<Vec<_>>();
        children.sort_by_key(|summary| std::cmp::Reverse(summary.updated_at));
        children.truncate(64);
        children
            .into_iter()
            .filter_map(|summary| self.catalog_entry(&summary))
            .collect()
    }
}

impl LocalChildFactory {
    fn catalog_entry(&self, summary: &SessionSummary) -> Option<SubagentTaskView> {
        let mut handle = self
            .store
            .open(summary.id, aox_session::Access::Read)
            .ok()?;
        let events = handle.read_all().ok()?;
        drop(handle);
        let prompt = events
            .iter()
            .find_map(|event| match &event.data {
                SessionEventData::UserMessage { message }
                    if !matches!(message.source, aox_types::MessageSource::Plugin { .. }) =>
                {
                    Some(message.text())
                }
                _ => None,
            })
            .filter(|text| !text.trim().is_empty())
            .unwrap_or_else(|| "(durable child)".to_string());
        let output = events
            .iter()
            .rev()
            .find_map(|event| match &event.data {
                SessionEventData::AssistantMessage { message, .. } => Some(message.text()),
                _ => None,
            })
            .filter(|text| !text.trim().is_empty())
            .unwrap_or_default();
        let status = durable_status(&events);
        let name = metadata_string(&events, "name").unwrap_or_else(|| durable_name(summary.id));
        let mut usage = UsageProjection::default();
        for event in &events {
            usage.apply(event);
        }
        let tool_uses = events
            .iter()
            .filter(|event| matches!(event.data, SessionEventData::ToolCall { .. }))
            .count();
        let mut recent_tools = events
            .iter()
            .filter_map(|event| match &event.data {
                SessionEventData::ToolCall { name, .. } => Some(name.clone()),
                _ => None,
            })
            .collect::<Vec<_>>();
        if recent_tools.len() > 5 {
            recent_tools.drain(..recent_tools.len() - 5);
        }
        let last_activity = events.iter().rev().find_map(|event| match &event.data {
            SessionEventData::ToolCall { name, .. } => Some(format!("tool {name}")),
            SessionEventData::ToolResult { result, .. } => Some(if result.is_error {
                "tool failed".to_string()
            } else {
                "tool finished".to_string()
            }),
            SessionEventData::AssistantMessage { message, .. } => {
                let text = message.text();
                (!text.trim().is_empty()).then(|| truncate(&aox_types::redact_secrets(&text), 160))
            }
            _ => None,
        });
        let interrupted = events
            .iter()
            .rev()
            .find_map(|event| match &event.data {
                SessionEventData::TurnStart { .. } => Some(true),
                SessionEventData::TurnEnd { .. } => Some(false),
                _ => None,
            })
            .unwrap_or(false);
        Some(SubagentTaskView {
            id: summary.id,
            name,
            prompt: truncate(&prompt, 2_000),
            status,
            output: truncate(&output, 8_000),
            usage: usage.total(),
            tool_uses,
            duration_ms: 0,
            last_activity,
            recent_tools,
            interrupted,
            run_seq: 1,
        })
    }
}

fn is_descendant_of(root: SessionId, child: &SessionHeader, store: &JsonlSessionStore) -> bool {
    let is_child_origin = child.origin == SessionOrigin::Subagent
        || (child.origin == SessionOrigin::Fork && child.delegation_depth > 0);
    if !is_child_origin {
        return false;
    }
    let mut visited = BTreeSet::new();
    let mut cursor = child.parent;
    for _ in 0..32 {
        let Some(parent_id) = cursor else {
            return false;
        };
        if parent_id == root {
            return true;
        }
        if !visited.insert(parent_id) {
            return false;
        }
        let Ok(header) = store.header(parent_id) else {
            return false;
        };
        let valid_ancestor = header.origin == SessionOrigin::Subagent
            || (header.origin == SessionOrigin::Fork && header.delegation_depth > 0);
        if !valid_ancestor {
            return false;
        }
        cursor = header.parent;
    }
    false
}

fn durable_policy(events: &[SessionEvent]) -> Option<DurableChildPolicy> {
    events.iter().rev().find_map(|event| match &event.data {
        SessionEventData::Custom { type_name, payload } if type_name == "aox.subagent" => payload
            .get("policy")
            .cloned()
            .and_then(|value| serde_json::from_value(value).ok()),
        _ => None,
    })
}

fn preset_name(events: &[SessionEvent]) -> Option<String> {
    metadata_string(events, "preset")
}

fn metadata_string(events: &[SessionEvent], key: &str) -> Option<String> {
    events.iter().rev().find_map(|event| match &event.data {
        SessionEventData::Custom { type_name, payload } if type_name == "aox.subagent" => payload
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(ToString::to_string),
        _ => None,
    })
}

fn durable_name(id: SessionId) -> String {
    let compact = id.to_string().replace('-', "");
    let tail = compact
        .chars()
        .rev()
        .take(8)
        .collect::<String>()
        .chars()
        .rev()
        .collect::<String>();
    format!("agent-{tail}")
}

fn open_turn(events: &[SessionEvent]) -> Option<aox_types::TurnId> {
    let last_start = events
        .iter()
        .rposition(|event| matches!(event.data, SessionEventData::TurnStart { .. }));
    let last_end = events
        .iter()
        .rposition(|event| matches!(event.data, SessionEventData::TurnEnd { .. }));
    if last_start <= last_end {
        return None;
    }
    let index = last_start?;
    match &events[index].data {
        SessionEventData::TurnStart { turn } => Some(*turn),
        _ => None,
    }
}

fn durable_status(events: &[SessionEvent]) -> SubagentTaskStatus {
    let last_start = events
        .iter()
        .rposition(|event| matches!(event.data, SessionEventData::TurnStart { .. }));
    let last_end = events
        .iter()
        .rposition(|event| matches!(event.data, SessionEventData::TurnEnd { .. }));
    match (last_start, last_end) {
        (Some(start), Some(end)) if end > start => match &events[end].data {
            SessionEventData::TurnEnd { reason, .. } => status_for_turn(reason),
            _ => SubagentTaskStatus::Completed,
        },
        (Some(_), _) => SubagentTaskStatus::Aborted,
        (None, Some(end)) => match &events[end].data {
            SessionEventData::TurnEnd { reason, .. } => status_for_turn(reason),
            _ => SubagentTaskStatus::Completed,
        },
        (None, None) => SubagentTaskStatus::Completed,
    }
}

fn status_for_turn(reason: &TurnEndReason) -> SubagentTaskStatus {
    match reason {
        TurnEndReason::Completed | TurnEndReason::Forked => SubagentTaskStatus::Completed,
        TurnEndReason::Interrupted | TurnEndReason::Aborted { .. } => SubagentTaskStatus::Aborted,
        TurnEndReason::Error { .. } => SubagentTaskStatus::Error,
        TurnEndReason::Blocked { .. } => SubagentTaskStatus::Blocked,
        TurnEndReason::MaxTokens => SubagentTaskStatus::MaxTokens,
        TurnEndReason::MaxSteps | TurnEndReason::MaxTurns => SubagentTaskStatus::MaxTurns,
    }
}

fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let cut = text
        .char_indices()
        .nth(limit)
        .map_or(text.len(), |(index, _)| index);
    format!("{}\n[truncated]", &text[..cut])
}

#[cfg(test)]
mod tests {
    use super::*;
    use aox_agent::AgentConfig;
    use aox_llm::{MockAdapter, MockResponse};
    use aox_types::PermissionMode;

    #[test]
    fn a_child_session_is_isolated_and_read_only() {
        let temp = tempfile::TempDir::new().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let store = JsonlSessionStore::new(temp.path().join("sessions"));
        let parent = SessionHeader::new(workspace.to_string_lossy());
        let factory = LocalChildFactory {
            store,
            llm: Arc::new(MockAdapter::new(vec![MockResponse::text("child")])),
            config: AgentConfig::default(),
            mode: Arc::new(Mutex::new(PermissionMode::Default)),
            rules: RuleSet::default(),
            bootstrap: Vec::new(),
            context_source: None,
            subagent_model: None,
            subagent_prompt: None,
            agents: Arc::new(AgentCatalog::builtins()),
            team: None,
            providers: ChildProviders::default(),
            mcp: None,
            skills: Arc::new(SkillRegistry::discover(std::path::Path::new("."), false)),
            subagent_max_depth: 1,
            subagent_max_active: 4,
            self_ref: Mutex::new(None),
        };
        let child = factory.create(&parent, 1, None).unwrap();
        let header = child.session.header();
        assert_eq!(header.parent, Some(parent.id));
        assert_eq!(header.delegation_depth, 1);
        assert_eq!(header.origin, aox_session::SessionOrigin::Subagent);
        assert!(child.agent.has_tool("read_file"));
        assert!(!child.agent.has_tool("task"));
        assert!(!child.agent.has_tool("write_file"));
        assert!(!child.agent.has_tool("shell"));
        drop(child);
        assert!(!store_dir(&temp).is_empty());
    }

    #[test]
    fn a_preset_narrows_tools_and_applies_model_and_limits() {
        let temp = tempfile::TempDir::new().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let store = JsonlSessionStore::new(temp.path().join("sessions"));
        let parent = SessionHeader::new(workspace.to_string_lossy());
        let config = AgentConfig {
            max_steps: 20,
            ..AgentConfig::default()
        };
        let factory = LocalChildFactory {
            store,
            llm: Arc::new(MockAdapter::new(vec![MockResponse::text("child")])),
            config,
            mode: Arc::new(Mutex::new(PermissionMode::Default)),
            rules: RuleSet::default(),
            bootstrap: Vec::new(),
            context_source: None,
            subagent_model: None,
            subagent_prompt: None,
            agents: Arc::new(AgentCatalog::builtins()),
            team: None,
            providers: ChildProviders::default(),
            mcp: None,
            skills: Arc::new(SkillRegistry::discover(std::path::Path::new("."), false)),
            subagent_max_depth: 1,
            subagent_max_active: 4,
            self_ref: Mutex::new(None),
        };
        let preset = AgentPreset {
            name: "audit".to_string(),
            description: "Audit the module".to_string(),
            prompt: "Audit carefully.".to_string(),
            tools: Some(vec!["read_file".to_string(), "shell".to_string()]),
            disallowed_tools: vec!["list_dir".to_string()],
            model: Some("claude-sonnet-5-5".to_string()),
            permission_mode: Some(PermissionMode::Plan),
            max_steps: Some(12),
            workspace_write: false,
            shell_prefixes: Vec::new(),
            ..AgentPreset::default()
        };
        let child = factory.create(&parent, 1, Some(&preset)).unwrap();
        assert!(child.agent.has_tool("read_file"));
        assert!(!child.agent.has_tool("shell"));
        assert!(!child.agent.has_tool("grep"));
        assert!(!child.agent.has_tool("list_dir"));
        assert_eq!(child.agent.config().model, "claude-sonnet-5-5");
        assert!(!child.agent.config().max_output_tokens_explicit);
        assert!(!child.agent.config().context_window_explicit);
        assert_eq!(child.agent.config().max_steps, 12);
        let prompt = child
            .agent
            .config()
            .system_prompt_append
            .as_deref()
            .unwrap();
        assert!(prompt.starts_with("Audit carefully."));
        assert!(prompt.contains("read-only subagent"));
    }

    #[test]
    fn children_share_the_parent_team_board() {
        let temp = tempfile::TempDir::new().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let team = aox_team::TeamHandle::new();
        team.add("build", "Build it", "", &[]).unwrap();
        let factory = LocalChildFactory {
            store: JsonlSessionStore::new(temp.path().join("sessions")),
            llm: Arc::new(MockAdapter::new(vec![MockResponse::text("child")])),
            config: AgentConfig::default(),
            mode: Arc::new(Mutex::new(PermissionMode::Default)),
            rules: RuleSet::default(),
            bootstrap: Vec::new(),
            context_source: None,
            subagent_model: None,
            subagent_prompt: None,
            agents: Arc::new(AgentCatalog::builtins()),
            team: Some(team.clone()),
            providers: ChildProviders::default(),
            mcp: None,
            skills: Arc::new(SkillRegistry::discover(std::path::Path::new("."), false)),
            subagent_max_depth: 1,
            subagent_max_active: 4,
            self_ref: Mutex::new(None),
        };
        let parent = SessionHeader::new(workspace.to_string_lossy());
        let child = factory.create(&parent, 1, None).unwrap();
        assert!(child.agent.has_tool("team"));
        assert_eq!(team.tasks().len(), 1);
    }

    #[test]
    fn a_preset_can_grant_scoped_writes_and_shell() {
        let temp = tempfile::TempDir::new().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let store = JsonlSessionStore::new(temp.path().join("sessions"));
        let parent = SessionHeader::new(workspace.to_string_lossy());
        let factory = LocalChildFactory {
            store,
            llm: Arc::new(MockAdapter::new(vec![MockResponse::text("child")])),
            config: AgentConfig::default(),
            mode: Arc::new(Mutex::new(PermissionMode::Default)),
            rules: RuleSet::default(),
            bootstrap: Vec::new(),
            context_source: None,
            subagent_model: None,
            subagent_prompt: Some("Follow the repository conventions.".to_string()),
            agents: Arc::new(AgentCatalog::builtins()),
            team: None,
            providers: ChildProviders::default(),
            mcp: None,
            skills: Arc::new(SkillRegistry::discover(std::path::Path::new("."), false)),
            subagent_max_depth: 1,
            subagent_max_active: 4,
            self_ref: Mutex::new(None),
        };
        let preset = AgentPreset {
            name: "fixer".to_string(),
            description: "Apply a scoped fix".to_string(),
            prompt: "Fix the failing test.".to_string(),
            tools: Some(vec![
                "read_file".to_string(),
                "write_file".to_string(),
                "shell".to_string(),
            ]),
            disallowed_tools: Vec::new(),
            model: None,
            permission_mode: None,
            max_steps: Some(10),
            workspace_write: true,
            shell_prefixes: vec!["cargo test".to_string()],
            ..AgentPreset::default()
        };
        let child = factory.create(&parent, 1, Some(&preset)).unwrap();
        assert!(child.agent.has_tool("read_file"));
        assert!(child.agent.has_tool("write_file"));
        assert!(child.agent.has_tool("shell"));
        assert!(!child.agent.has_tool("edit_file"));
        assert_eq!(
            child.agent.config().sandbox_mode,
            SandboxMode::WorkspaceWrite
        );
        let prompt = child
            .agent
            .config()
            .system_prompt_append
            .as_deref()
            .unwrap();
        assert!(prompt.contains("Fix the failing test."));
        assert!(prompt.contains("Follow the repository conventions."));
        assert!(prompt.contains("allowed prefix"));
        assert!(!prompt.contains("read-only subagent"));
    }

    fn store_dir(temp: &tempfile::TempDir) -> Vec<std::path::PathBuf> {
        std::fs::read_dir(temp.path().join("sessions"))
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .collect()
    }
}

#[cfg(test)]
mod provider_tests {
    use super::*;
    use aox_llm::{MockAdapter, MockResponse};
    use aox_prompt::{
        ContextInput, ContextProvider, ContextRegistry, Prompt, PromptFacts, PromptProvider,
    };
    use aox_types::AbortReason;
    use tokio_util::sync::CancellationToken;

    struct MarkerContext;

    impl ContextProvider for MarkerContext {
        fn name(&self) -> &str {
            "child-marker"
        }

        fn order(&self) -> u32 {
            1
        }

        fn collect(&self, _input: &ContextInput) -> Result<Option<String>, String> {
            Ok(Some("MOCK CHILD CONTEXT".to_string()))
        }
    }

    struct MarkerPrompt;

    impl PromptProvider for MarkerPrompt {
        fn system_prompt(&self, _facts: &PromptFacts<'_>) -> Prompt {
            Prompt {
                sections: Vec::new(),
                text: "CHILD SYSTEM PROMPT".to_string(),
                cache_boundary: None,
            }
        }

        fn context_registry(&self) -> ContextRegistry {
            ContextRegistry::new(vec![Arc::new(MarkerContext)])
        }
    }

    #[tokio::test]
    async fn a_child_uses_the_injected_prompt_context_registry() {
        let temp = tempfile::TempDir::new().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let store = JsonlSessionStore::new(temp.path().join("sessions"));
        let parent = SessionHeader::new(workspace.to_string_lossy());
        let factory = LocalChildFactory {
            store,
            llm: Arc::new(MockAdapter::new(vec![MockResponse::text("child")])),
            config: AgentConfig::default(),
            mode: Arc::new(Mutex::new(PermissionMode::Default)),
            rules: RuleSet::default(),
            bootstrap: Vec::new(),
            context_source: None,
            subagent_model: None,
            subagent_prompt: None,
            agents: Arc::new(AgentCatalog::builtins()),
            team: None,
            providers: ChildProviders {
                prompt: Arc::new(MarkerPrompt),
                ..ChildProviders::default()
            },
            mcp: None,
            skills: Arc::new(SkillRegistry::discover(std::path::Path::new("."), false)),
            subagent_max_depth: 1,
            subagent_max_active: 4,
            self_ref: Mutex::new(None),
        };
        let mut child = factory.create(&parent, 1, None).unwrap();
        child
            .agent
            .run_turn_with_abort_reason(
                &mut *child.session,
                Message::user("work"),
                CancellationToken::new(),
                Arc::new(std::sync::Mutex::new(AbortReason::UserCancel)),
                None,
            )
            .await
            .unwrap();
        let events = child.session.events().unwrap();
        assert!(
            events.iter().any(|event| matches!(
                &event.data,
                SessionEventData::ContextSnapshot { message, .. }
                    if message.text().contains("MOCK CHILD CONTEXT")
            )),
            "the child used the prompt provider's context registry"
        );
    }
}

#[cfg(test)]
mod scope_tests {
    use super::*;
    use aox_agent::AgentConfig;
    use aox_llm::{MockAdapter, MockResponse};
    use aox_types::{AbortReason, ToolCallId};
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn a_scoped_write_preset_actually_writes_inside_the_workspace() {
        let temp = tempfile::TempDir::new().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let store = JsonlSessionStore::new(temp.path().join("sessions"));
        let parent = SessionHeader::new(workspace.to_string_lossy());
        let factory = LocalChildFactory {
            store,
            llm: Arc::new(MockAdapter::new(vec![
                MockResponse::tool_call(
                    ToolCallId::new("write-1").unwrap(),
                    "write_file",
                    r#"{"file_path":"result.txt","content":"ok"}"#,
                ),
                MockResponse::text("done"),
            ])),
            config: AgentConfig::default(),
            mode: Arc::new(Mutex::new(PermissionMode::Default)),
            rules: RuleSet::default(),
            bootstrap: Vec::new(),
            context_source: None,
            subagent_model: None,
            subagent_prompt: None,
            agents: Arc::new(AgentCatalog::builtins()),
            team: None,
            providers: ChildProviders::default(),
            mcp: None,
            skills: Arc::new(SkillRegistry::discover(std::path::Path::new("."), false)),
            subagent_max_depth: 1,
            subagent_max_active: 4,
            self_ref: Mutex::new(None),
        };
        let preset = AgentPreset {
            name: "fixer".to_string(),
            description: "Apply a scoped fix".to_string(),
            prompt: "Write the result.".to_string(),
            tools: Some(vec!["write_file".to_string()]),
            disallowed_tools: Vec::new(),
            model: None,
            permission_mode: None,
            max_steps: Some(4),
            workspace_write: true,
            shell_prefixes: Vec::new(),
            ..AgentPreset::default()
        };
        // In Default mode with no approval gate, preset writes are NOT auto-allowed.
        let mut denied_child = factory.create(&parent, 1, Some(&preset)).unwrap();
        let denied_outcome = denied_child
            .agent
            .run_turn_with_abort_reason(
                &mut *denied_child.session,
                Message::user("write result.txt"),
                CancellationToken::new(),
                Arc::new(std::sync::Mutex::new(AbortReason::UserCancel)),
                None,
            )
            .await
            .unwrap();
        assert_eq!(denied_outcome.reason, aox_session::TurnEndReason::Completed);
        assert!(!workspace.join("result.txt").exists());

        // In AcceptEdits mode, the scoped write preset writes inside the workspace.
        let accept_factory = LocalChildFactory {
            store: JsonlSessionStore::new(temp.path().join("sessions-accept")),
            llm: Arc::new(MockAdapter::new(vec![
                MockResponse::tool_call(
                    ToolCallId::new("write-2").unwrap(),
                    "write_file",
                    r#"{"file_path":"result.txt","content":"ok"}"#,
                ),
                MockResponse::text("done"),
            ])),
            config: AgentConfig::default(),
            mode: Arc::new(Mutex::new(PermissionMode::AcceptEdits)),
            rules: RuleSet::default(),
            bootstrap: Vec::new(),
            context_source: None,
            subagent_model: None,
            subagent_prompt: None,
            agents: Arc::new(AgentCatalog::builtins()),
            team: None,
            providers: ChildProviders::default(),
            mcp: None,
            skills: Arc::new(SkillRegistry::discover(std::path::Path::new("."), false)),
            subagent_max_depth: 1,
            subagent_max_active: 4,
            self_ref: Mutex::new(None),
        };
        let mut child = accept_factory.create(&parent, 1, Some(&preset)).unwrap();
        let outcome = child
            .agent
            .run_turn_with_abort_reason(
                &mut *child.session,
                Message::user("write result.txt"),
                CancellationToken::new(),
                Arc::new(std::sync::Mutex::new(AbortReason::UserCancel)),
                None,
            )
            .await
            .unwrap();
        assert_eq!(outcome.reason, aox_session::TurnEndReason::Completed);
        assert_eq!(
            std::fs::read_to_string(workspace.join("result.txt")).unwrap(),
            "ok"
        );
    }
}

#[cfg(test)]
mod resume_tests {
    use super::*;
    use aox_agent::{AgentConfig, Inbox};
    use aox_llm::{MockAdapter, MockResponse};
    use aox_subagent::{
        Delivery, InProcessSubagentProvider, SubagentProvider, SubagentStartRequest,
    };
    use aox_types::{AbortReason, TurnId};
    use tokio_util::sync::CancellationToken;

    pub(super) fn factory(
        temp: &tempfile::TempDir,
        responses: Vec<MockResponse>,
    ) -> LocalChildFactory {
        LocalChildFactory {
            store: JsonlSessionStore::new(temp.path().join("sessions")),
            llm: Arc::new(MockAdapter::new(responses)),
            config: AgentConfig::default(),
            mode: Arc::new(Mutex::new(PermissionMode::Default)),
            rules: RuleSet::default(),
            bootstrap: Vec::new(),
            context_source: None,
            subagent_model: None,
            subagent_prompt: None,
            agents: Arc::new(AgentCatalog::builtins()),
            team: None,
            providers: ChildProviders::default(),
            mcp: None,
            skills: Arc::new(SkillRegistry::discover(std::path::Path::new("."), false)),
            subagent_max_depth: 1,
            subagent_max_active: 4,
            self_ref: Mutex::new(None),
        }
    }

    #[tokio::test]
    async fn skill_forks_run_through_the_provider_and_report_the_child_output() {
        let temp = tempfile::TempDir::new().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let parent = SessionHeader::new(workspace.to_string_lossy());
        let provider = Arc::new(InProcessSubagentProvider::new(
            Arc::new(factory(&temp, vec![MockResponse::text("child report")])),
            parent,
            Arc::new(std::sync::Mutex::new(Inbox::new())),
            1,
            4,
        ));
        let forker = ProviderSkillForker::new(provider.clone(), Arc::new(AgentCatalog::builtins()));
        let report = forker
            .run(SkillForkRequest {
                skill: "deploy".to_string(),
                prompt: "Ship it.".to_string(),
                agent: None,
                cancel: CancellationToken::new(),
                ..SkillForkRequest::default()
            })
            .await
            .unwrap();
        assert_eq!(report, "child report");
        let tasks = provider.tasks();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].name, "skill-deploy");
        assert!(tasks[0].prompt.contains("Ship it."));
    }

    pub(super) async fn run(child: &mut ChildSession, prompt: &str) -> aox_agent::TurnOutcome {
        child
            .agent
            .run_turn_with_abort_reason(
                &mut *child.session,
                Message::user(prompt),
                CancellationToken::new(),
                Arc::new(std::sync::Mutex::new(AbortReason::UserCancel)),
                None,
            )
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn a_child_resumes_from_its_durable_session_and_forks() {
        let temp = tempfile::TempDir::new().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let factory = factory(
            &temp,
            vec![
                MockResponse::text("first"),
                MockResponse::text("second"),
                MockResponse::text("forked"),
            ],
        );
        let parent = SessionHeader::new(workspace.to_string_lossy());
        let mut child = factory.create(&parent, 1, None).unwrap();
        let id = child.session.header().id;
        let outcome = run(&mut child, "one").await;
        assert!(outcome.reason == aox_session::TurnEndReason::Completed);
        drop(child);

        let mut resumed = factory.resume(&parent, id, false).unwrap();
        assert_eq!(resumed.session.header().id, id);
        let outcome = run(&mut resumed, "two").await;
        assert!(outcome.reason == aox_session::TurnEndReason::Completed);
        drop(resumed);

        let catalog = factory.catalog(&parent);
        assert_eq!(catalog.len(), 1);
        assert_eq!(catalog[0].id, id);
        assert_eq!(catalog[0].status, SubagentTaskStatus::Completed);
        assert_eq!(catalog[0].prompt, "one");
        assert_eq!(catalog[0].output, "second");

        let mut forked = factory.resume(&parent, id, true).unwrap();
        let fork_id = forked.session.header().id;
        assert_ne!(fork_id, id);
        let outcome = run(&mut forked, "fork it").await;
        assert!(outcome.reason == aox_session::TurnEndReason::Completed);
        drop(forked);
        let catalog = factory.catalog(&parent);
        assert_eq!(catalog.len(), 2);
    }

    #[tokio::test]
    async fn a_crashed_child_is_marked_aborted_and_resumes() {
        let temp = tempfile::TempDir::new().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let factory = factory(&temp, vec![MockResponse::text("after crash")]);
        let parent = SessionHeader::new(workspace.to_string_lossy());
        let mut child = factory.create(&parent, 1, None).unwrap();
        let id = child.session.header().id;
        child
            .session
            .append(&[NewSessionEvent::new(SessionEventData::TurnStart {
                turn: TurnId::new(1),
            })])
            .unwrap();
        child.session.flush().unwrap();
        drop(child);

        let catalog = factory.catalog(&parent);
        assert_eq!(catalog[0].status, SubagentTaskStatus::Aborted);

        let resumed = factory.resume(&parent, id, false).unwrap();
        drop(resumed);
        let catalog = factory.catalog(&parent);
        assert_eq!(catalog[0].status, SubagentTaskStatus::Aborted);
        let events = factory
            .store
            .open(id, aox_session::Access::Read)
            .unwrap()
            .read_all()
            .unwrap();
        assert!(
            events.iter().any(|event| matches!(
                event.data,
                SessionEventData::TurnEnd {
                    reason: TurnEndReason::Aborted { .. } | TurnEndReason::Interrupted,
                    ..
                }
            )),
            "{events:?}"
        );
    }

    #[tokio::test]
    async fn the_provider_continues_a_child_and_reports_it_once() {
        let temp = tempfile::TempDir::new().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let factory = Arc::new(factory(
            &temp,
            vec![MockResponse::text("first"), MockResponse::text("second")],
        ));
        let parent = SessionHeader::new(workspace.to_string_lossy());
        let provider = Arc::new(InProcessSubagentProvider::new(
            factory,
            parent.clone(),
            Arc::new(std::sync::Mutex::new(Inbox::new())),
            1,
            4,
        ));
        let run = provider
            .start(SubagentStartRequest {
                prompt: "one".to_string(),
                name: Some("worker".to_string()),
                preset: None,
                delivery: Delivery::Caller,
                cancel: CancellationToken::new(),
                cwd: None,
                model: None,
                isolation: None,
                output_schema: None,
                max_depth: None,
            })
            .await
            .unwrap();
        let id = run.child_id;
        let first = run.result.await.unwrap();
        assert_eq!(first.output, "first");

        let run = provider
            .continue_session(aox_subagent::SubagentContinueRequest {
                child_id: id,
                prompt: "two".to_string(),
                fork: false,
                delivery: Delivery::Caller,
                cancel: CancellationToken::new(),
            })
            .await
            .unwrap();
        assert_eq!(run.child_id, id);
        let second = run.result.await.unwrap();
        assert_eq!(second.output, "second");
        let tasks = provider.tasks();
        assert_eq!(tasks.iter().filter(|task| task.id == id).count(), 1);
        assert_eq!(
            tasks.iter().find(|task| task.id == id).unwrap().status,
            SubagentTaskStatus::Completed
        );
    }
}

#[cfg(test)]
mod nested_tests {
    use super::resume_tests::{factory, run};
    use super::*;
    use aox_agent::{AgentConfig, Inbox};
    use aox_llm::{MockAdapter, MockResponse};
    use aox_types::{AbortReason, ToolCallId};
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn a_child_can_delegate_one_level_when_max_depth_allows_it() {
        let temp = tempfile::TempDir::new().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let mock = Arc::new(MockAdapter::new(vec![
            MockResponse::tool_call(
                ToolCallId::new("nested-1").unwrap(),
                "task",
                r#"{"prompt":"grandchild work","name":"grand"}"#,
            ),
            MockResponse::text("grand result"),
            MockResponse::text("child done"),
        ]));
        let factory = Arc::new(LocalChildFactory {
            store: JsonlSessionStore::new(temp.path().join("sessions")),
            llm: mock,
            config: AgentConfig::default(),
            mode: Arc::new(Mutex::new(PermissionMode::Auto)),
            rules: RuleSet::default(),
            bootstrap: Vec::new(),
            context_source: None,
            subagent_model: None,
            subagent_prompt: None,
            agents: Arc::new(AgentCatalog::builtins()),
            team: None,
            providers: ChildProviders::default(),
            mcp: None,
            skills: Arc::new(SkillRegistry::discover(std::path::Path::new("."), false)),
            subagent_max_depth: 2,
            subagent_max_active: 4,
            self_ref: Mutex::new(None),
        });
        *factory.self_ref.lock().unwrap() = Some(Arc::downgrade(&factory));
        let parent = SessionHeader::new(workspace.to_string_lossy());
        let mut child = factory.create(&parent, 1, None).unwrap();
        let outcome = child
            .agent
            .run_turn_with_abort_reason(
                &mut *child.session,
                Message::user("child work"),
                CancellationToken::new(),
                Arc::new(std::sync::Mutex::new(AbortReason::UserCancel)),
                None,
            )
            .await
            .unwrap();
        assert_eq!(outcome.reason, aox_session::TurnEndReason::Completed);
        let events = child.session.events().unwrap();
        assert!(events.iter().any(|event| matches!(
            &event.data,
            SessionEventData::ToolResult { result, .. }
                if result.text_content().contains("grand result")
        )));
    }

    #[tokio::test]
    async fn allowed_agent_presets_and_durable_resume_policy_survive_catalog_removal() {
        let temp = tempfile::TempDir::new().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let store = JsonlSessionStore::new(temp.path().join("sessions"));
        let agents_dir = workspace.join(".aox/agents");
        std::fs::create_dir_all(&agents_dir).unwrap();
        std::fs::write(
            agents_dir.join("delegate.md"),
            "---\nname: delegate\ndescription: Delegates only to explore\ntools: [read_file, task]\nallowed_agent_presets: [explore]\n---\nDelegate carefully.\n",
        )
        .unwrap();
        let catalog = AgentCatalog::discover(&workspace, true);
        let delegate = catalog.get("delegate").unwrap().clone();
        assert_eq!(
            delegate.allowed_agent_presets,
            Some(vec!["explore".to_string()])
        );

        let mock = Arc::new(MockAdapter::new(vec![
            MockResponse::tool_call(
                ToolCallId::new("nested-denied").unwrap(),
                "task",
                r#"{"prompt":"plan work","agent":"plan"}"#,
            ),
            MockResponse::tool_call(
                ToolCallId::new("nested-ok").unwrap(),
                "task",
                r#"{"prompt":"explore work","agent":"explore","name":"grand-explore"}"#,
            ),
            MockResponse::text("grand explore done"),
            MockResponse::text("delegate finished"),
        ]));
        let lifecycle_events = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
        #[derive(Clone)]
        struct Obs(Arc<Mutex<Vec<(String, String)>>>);
        impl SubagentLifecycleObserver for Obs {
            fn event(&self, action: &str, view: &SubagentTaskView) {
                self.0
                    .lock()
                    .unwrap()
                    .push((action.to_string(), view.name.clone()));
            }
        }
        let factory = Arc::new(LocalChildFactory {
            store: store.clone(),
            llm: mock.clone(),
            config: AgentConfig::default(),
            mode: Arc::new(Mutex::new(PermissionMode::Auto)),
            rules: RuleSet::default(),
            bootstrap: Vec::new(),
            context_source: None,
            subagent_model: None,
            subagent_prompt: None,
            agents: Arc::new(catalog),
            team: None,
            providers: ChildProviders {
                lifecycle: Some(Arc::new(Obs(lifecycle_events.clone()))),
                ..ChildProviders::default()
            },
            mcp: None,
            skills: Arc::new(SkillRegistry::discover(std::path::Path::new("."), false)),
            subagent_max_depth: 2,
            subagent_max_active: 4,
            self_ref: Mutex::new(None),
        });
        *factory.self_ref.lock().unwrap() = Some(Arc::downgrade(&factory));
        let parent = SessionHeader::new(workspace.to_string_lossy());
        let mut child = factory
            .create_with_depth_cap(&parent, 1, Some(2), Some(&delegate))
            .unwrap();
        let child_id = child.session.header().id;
        child
            .agent
            .run_turn_with_abort_reason(
                &mut *child.session,
                Message::user("start delegate"),
                CancellationToken::new(),
                Arc::new(std::sync::Mutex::new(AbortReason::UserCancel)),
                None,
            )
            .await
            .unwrap();
        let child_events = child.session.events().unwrap();
        assert!(child_events.iter().any(|event| matches!(
            &event.data,
            SessionEventData::ToolResult { result, .. }
                if result.is_error
                    && result
                        .text_content()
                        .contains("not one of the allowed values")
        )));
        assert!(child_events.iter().any(|event| matches!(
            &event.data,
            SessionEventData::ToolResult { result, .. }
                if !result.is_error && result.text_content().contains("grand explore done")
        )));
        drop(child);

        // Catalog recovers nested grandchild AND populates recent tools/activity.
        let catalog_views = factory.catalog(&parent);
        let grand = catalog_views
            .iter()
            .find(|view| view.name == "grand-explore")
            .expect("nested grandchild recovered");
        assert!(grand.id != child_id);
        assert!(lifecycle_events
            .lock()
            .unwrap()
            .iter()
            .any(|(action, name)| action == "settled" && name == "grand-explore"));

        // Even after removing delegate preset from disk catalog, resuming both child & grandchild keeps policy.
        let bare_factory = LocalChildFactory {
            store: store.clone(),
            llm: mock,
            config: AgentConfig::default(),
            mode: Arc::new(Mutex::new(PermissionMode::Auto)),
            rules: RuleSet::default(),
            bootstrap: Vec::new(),
            context_source: None,
            subagent_model: None,
            subagent_prompt: None,
            agents: Arc::new(AgentCatalog::builtins()),
            team: None,
            providers: ChildProviders::default(),
            mcp: None,
            skills: Arc::new(SkillRegistry::discover(std::path::Path::new("."), false)),
            subagent_max_depth: 2,
            subagent_max_active: 4,
            self_ref: Mutex::new(None),
        };
        let resumed_child = bare_factory.resume(&parent, child_id, false).unwrap();
        assert!(resumed_child
            .agent
            .config()
            .system_prompt_append
            .as_deref()
            .unwrap_or_default()
            .contains("Delegate carefully."));
        assert!(bare_factory.resume(&parent, grand.id, false).is_ok());
    }

    #[tokio::test]
    async fn g3_preset_composes_skills_hooks_and_prompt_sections_intersected_with_parent() {
        let temp = tempfile::TempDir::new().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let skills_root = workspace.join(".aox/skills");
        for (name, desc) in [("alpha", "Alpha skill"), ("beta", "Beta skill")] {
            std::fs::create_dir_all(skills_root.join(name)).unwrap();
            std::fs::write(
                skills_root.join(name).join("SKILL.md"),
                format!("---\nname: {name}\ndescription: {desc}\n---\nRun {name}.\n"),
            )
            .unwrap();
        }
        let skills = Arc::new(SkillRegistry::discover(&workspace, true));
        let hook_a = aox_hooks::HookConfig {
            event: aox_hooks::HookEvent::PreToolUse,
            id: Some("hook-a".to_string()),
            matcher: None,
            command: "echo hook".to_string(),
            http: None,
            prompt: None,
            timeout_ms: 1_000,
        };
        let hook_b = aox_hooks::HookConfig {
            event: aox_hooks::HookEvent::PreToolUse,
            id: Some("hook-b".to_string()),
            matcher: None,
            command: "echo hook".to_string(),
            http: None,
            prompt: None,
            timeout_ms: 1_000,
        };
        let sec_a = aox_plugin::PluginPromptSection {
            name: "sec-a".to_string(),
            text: "ONLY_SEC_A".to_string(),
        };
        let sec_b = aox_plugin::PluginPromptSection {
            name: "sec-b".to_string(),
            text: "SECRET_SEC_B".to_string(),
        };
        let mock = Arc::new(MockAdapter::new(vec![
            MockResponse::tool_call(
                ToolCallId::new("skill-beta").unwrap(),
                "skill",
                r#"{"name":"beta"}"#,
            ),
            MockResponse::text("child ok"),
        ]));
        let mut rules = RuleSet::default();
        rules.add(
            PermissionRule::parse(
                PermissionRuleSource::Session,
                PermissionBehavior::Allow,
                "skill",
            )
            .unwrap(),
        );
        let factory = LocalChildFactory {
            store: JsonlSessionStore::new(temp.path().join("sessions")),
            llm: mock.clone(),
            config: AgentConfig::default(),
            mode: Arc::new(Mutex::new(PermissionMode::Auto)),
            rules,
            bootstrap: Vec::new(),
            context_source: None,
            subagent_model: None,
            subagent_prompt: None,
            agents: Arc::new(AgentCatalog::builtins()),
            team: None,
            providers: ChildProviders {
                hooks: vec![hook_a, hook_b],
                prompt_sections: vec![sec_a, sec_b],
                ..ChildProviders::default()
            },
            mcp: None,
            skills,
            subagent_max_depth: 1,
            subagent_max_active: 4,
            self_ref: Mutex::new(None),
        };
        let preset = AgentPreset {
            name: "composed".to_string(),
            description: "Composed child".to_string(),
            prompt: "Follow composed rules.".to_string(),
            skills: Some(vec!["alpha".to_string()]),
            mcp_servers: Some(vec![]),
            hooks: Some(vec!["hook-a".to_string()]),
            prompt_sections: Some(vec!["sec-a".to_string()]),
            model: Some("sonnet".to_string()),
            ..AgentPreset::default()
        };
        let parent = SessionHeader::new(workspace.to_string_lossy());
        let mut child = factory.create(&parent, 1, Some(&preset)).unwrap();
        assert_eq!(child.agent.config().model, "claude-sonnet-5-5");
        assert_eq!(child.agent.config().hooks.len(), 1);
        assert_eq!(child.agent.config().hooks[0].id.as_deref(), Some("hook-a"));
        assert!(child.agent.has_tool("skill"));
        run(&mut child, "invoke beta").await;
        let events = child.session.events().unwrap();
        assert!(
            events.iter().any(|event| matches!(
                &event.data,
                SessionEventData::ToolResult { result, .. }
                    if result.is_error && result.text_content().contains("not available")
            )),
            "expected 'not available' ToolResult, got: {events:?}"
        );
        let reqs = mock.requests();
        let req_text = format!(
            "{}\n{}",
            reqs[0].system.as_deref().unwrap_or_default(),
            reqs[0]
                .messages
                .iter()
                .map(|msg| msg.text())
                .collect::<Vec<_>>()
                .join("\n")
        );
        assert!(req_text.contains("ONLY_SEC_A"), "{req_text}");
        assert!(!req_text.contains("SECRET_SEC_B"), "{req_text}");
    }

    #[tokio::test]
    async fn c5_forked_skill_forwards_model_alias_effort_and_allowed_tools() {
        let temp = tempfile::TempDir::new().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let store = JsonlSessionStore::new(temp.path().join("sessions"));
        let parent = SessionHeader::new(workspace.to_string_lossy());
        let provider = Arc::new(InProcessSubagentProvider::new(
            Arc::new(factory(&temp, vec![MockResponse::text("fork ok")])),
            parent.clone(),
            Arc::new(std::sync::Mutex::new(Inbox::new())),
            1,
            4,
        ));
        let forker = ProviderSkillForker::new(provider.clone(), Arc::new(AgentCatalog::builtins()));
        let report = forker
            .run(SkillForkRequest {
                skill: "audit".to_string(),
                prompt: "Audit src.".to_string(),
                agent: None,
                model: Some("opus".to_string()),
                effort: Some("high".to_string()),
                allowed_tools: vec!["read_file".to_string()],
                cancel: CancellationToken::new(),
            })
            .await
            .unwrap();
        assert_eq!(report, "fork ok");
        let task = provider.tasks().into_iter().next().unwrap();
        let mut handle = store.open(task.id, aox_session::Access::Read).unwrap();
        let events = handle.read_all().unwrap();
        let policy = durable_policy(&events).unwrap();
        assert_eq!(policy.model.as_deref(), Some("claude-opus-5-5"));
        assert_eq!(policy.effort.as_deref(), Some("high"));
        assert_eq!(policy.tools, Some(vec!["read_file".to_string()]));
    }
}
