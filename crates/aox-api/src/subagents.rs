use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};

use aox_agent::{Agent, AgentConfig};
use aox_compact::{CompactionProvider, StandardCompaction};
use aox_llm::LlmAdapter;
use aox_memory::{LocalMemory, MemoryProvider};
use aox_policy::{PermissionBehavior, PermissionRule, PermissionRuleSource, PolicyEngine, RuleSet};
use aox_prompt::{PromptProvider, StandardPrompt};
use aox_sandbox::{SandboxMode, SandboxProvider};
use aox_session::{
    NewSessionEvent, Projection, SessionEvent, SessionEventData, SessionHandle, SessionHeader,
    SessionOrigin, SessionStore, SessionSummary, TurnEndReason, UsageProjection,
};
use aox_session_jsonl::{JsonlSessionHandle, JsonlSessionStore};
use aox_skills::{SkillForkFuture, SkillForkRequest, SkillForker, SkillRegistry, SkillTool};
use aox_subagent::{
    AgentCatalog, AgentPreset, ChildFactory, ChildSession, Delivery, InProcessSubagentProvider,
    InterruptAgentTool, ListAgentsTool, SendMessageTool, SubagentError, SubagentProvider,
    SubagentProviderRegistry, SubagentStartRequest, SubagentTaskStatus, SubagentTaskView, TaskTool,
    WaitAgentTool, DEFAULT_CHILD_STEPS, MAX_PRESET_STEPS,
};
use aox_tools::ToolRegistry;
use aox_tools_builtin::{register_read_only_builtins, EditFileTool, ShellTool, WriteFileTool};
use aox_types::{Message, PermissionMode, SessionId};

use crate::file_history::SessionFileHistory;
use crate::JsonlAgentSession;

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
    pub skill_forks: Arc<crate::runtime::SkillForkSlot>,
    pub subagent_max_depth: u32,
    pub subagent_max_active: usize,
    pub self_ref: Mutex<Option<Weak<LocalChildFactory>>>,
}

/// Capability providers a child runtime inherits from the parent assembly.
#[derive(Clone)]
pub(crate) struct ChildProviders {
    pub sandbox: Arc<dyn SandboxProvider>,
    pub compaction: Arc<dyn CompactionProvider>,
    pub memory: Arc<dyn MemoryProvider>,
    pub prompt: Arc<dyn PromptProvider>,
}

impl Default for ChildProviders {
    fn default() -> Self {
        Self {
            sandbox: aox_sandbox::default_provider(),
            compaction: Arc::new(StandardCompaction),
            memory: Arc::new(LocalMemory),
            prompt: Arc::new(StandardPrompt),
        }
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
}

impl ProviderSkillForker {
    #[must_use]
    pub fn new(provider: Arc<dyn SubagentProvider>, agents: Arc<AgentCatalog>) -> Self {
        Self { provider, agents }
    }
}

impl SkillForker for ProviderSkillForker {
    fn run<'a>(&'a self, request: SkillForkRequest) -> SkillForkFuture<'a> {
        Box::pin(async move {
            let preset = match request.agent.as_deref() {
                Some(name) => Some(
                    self.agents
                        .get(name)
                        .cloned()
                        .ok_or_else(|| format!("unknown skill agent preset: {name}"))?,
                ),
                None => None,
            };
            let run = self
                .provider
                .start(SubagentStartRequest {
                    prompt: request.prompt,
                    name: Some(skill_agent_name(&request.skill)),
                    preset,
                    delivery: Delivery::Caller,
                    cancel: request.cancel,
                    cwd: None,
                    output_schema: None,
                    max_depth: None,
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
        let metadata = NewSessionEvent::new(SessionEventData::Custom {
            type_name: "aox.subagent".to_string(),
            payload: serde_json::json!({"preset": preset.map(|preset| preset.name.clone())}),
        });
        handle
            .append(&[metadata])
            .map_err(|error| SubagentError::Session(error.to_string()))?;
        handle
            .flush()
            .map_err(|error| SubagentError::Session(error.to_string()))?;
        self.build_child(handle, parent, preset, true)
    }
}

impl LocalChildFactory {
    fn build_child(
        &self,
        mut handle: JsonlSessionHandle,
        parent: &SessionHeader,
        preset: Option<&AgentPreset>,
        append_bootstrap: bool,
    ) -> Result<ChildSession, SubagentError> {
        let session_dir = handle.path().parent().map(Path::to_path_buf);
        if append_bootstrap && !self.bootstrap.is_empty() {
            let events = self
                .bootstrap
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
        register_read_only_builtins(&mut registry);
        if let Some(mcp) = &self.mcp {
            for tool in mcp.tools() {
                registry.register(tool);
            }
        }
        if !self.skills.is_empty() {
            registry.register(Arc::new(
                SkillTool::new(self.skills.clone()).with_forker(self.skill_forks.clone()),
            ));
        }
        let child_depth = handle.header().delegation_depth;
        let task_allowed = preset.is_none_or(|preset| preset.allows("task"));
        let can_delegate = task_allowed && child_depth < self.subagent_max_depth;
        if wants_write {
            registry.register(Arc::new(WriteFileTool));
            registry.register(Arc::new(EditFileTool));
        }
        if wants_shell {
            registry.register(Arc::new(ShellTool::new(self.providers.sandbox.clone())));
        }
        let child_owner = handle.header().id.to_string();
        if let Some(team) = &self.team {
            registry.register(Arc::new(aox_team::TeamTool::new(
                team.clone(),
                child_owner.clone(),
            )));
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
        let mut rules = self.rules.clone();
        if can_delegate {
            rules.add(
                PermissionRule::parse(
                    PermissionRuleSource::Session,
                    PermissionBehavior::Allow,
                    "task",
                )
                .map_err(|error| SubagentError::Invalid(format!("task rule: {error}")))?,
            );
        }
        if let Some(preset) = preset {
            for tool in ["write_file", "edit_file"] {
                if registry.get(tool).is_some() {
                    rules.add(
                        PermissionRule::parse(
                            PermissionRuleSource::Session,
                            PermissionBehavior::Allow,
                            tool,
                        )
                        .map_err(|error| {
                            SubagentError::Invalid(format!(
                                "agent preset '{}': {error}",
                                preset.name
                            ))
                        })?,
                    );
                }
            }
            if registry.get("shell").is_some() {
                for prefix in &preset.shell_prefixes {
                    rules.add(
                        PermissionRule::parse(
                            PermissionRuleSource::Session,
                            PermissionBehavior::Allow,
                            &format!("shell({prefix}:*)"),
                        )
                        .map_err(|error| {
                            SubagentError::Invalid(format!(
                                "agent preset '{}': {error}",
                                preset.name
                            ))
                        })?,
                    );
                }
            }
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
        let policy = PolicyEngine::new(mode, rules, parent.cwd.clone());
        let mut config = self.config.clone();
        let step_limit = preset
            .and_then(|preset| preset.max_steps)
            .unwrap_or(DEFAULT_CHILD_STEPS)
            .clamp(1, MAX_PRESET_STEPS);
        config.max_steps = config.max_steps.min(step_limit);
        // A child runs one turn; the queued-turn budget belongs to the parent core.
        config.max_turns = 0;
        config.memory = None;
        let model = preset
            .and_then(|preset| preset.model.as_deref())
            .or(self.subagent_model.as_deref());
        if let Some(model) = model {
            config.model = model.to_string();
            config.max_output_tokens_explicit = false;
            config.context_window_explicit = false;
        }
        if wants_write || wants_shell {
            config.sandbox_mode = SandboxMode::WorkspaceWrite;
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
            .with_context_providers(self.providers.prompt.context_registry());
        if let Some(source) = &self.context_source {
            agent = agent.with_context_source(source.clone());
        }
        if let Some(team) = &self.team {
            agent = agent.with_approval_gate(Arc::new(crate::team_gate::TeamApprovalGate::new(
                team.clone(),
                child_owner.clone(),
            )));
        }
        if let Some(dir) = &session_dir {
            agent = agent.with_spill_root(dir.join("artifacts").join("tool-results"));
        }
        agent = agent.with_file_history(Arc::new(SessionFileHistory::new(
            handle.path().with_extension("file-history"),
            parent.cwd.clone(),
        )));
        if can_delegate {
            let factory = self
                .self_ref
                .lock()
                .ok()
                .and_then(|guard| guard.as_ref().and_then(Weak::upgrade));
            if let Some(factory) = factory {
                let provider: Arc<dyn SubagentProvider> = Arc::new(InProcessSubagentProvider::new(
                    factory,
                    handle.header().clone(),
                    agent.inbox(),
                    self.subagent_max_depth,
                    self.subagent_max_active,
                ));
                let providers = SubagentProviderRegistry::new("in-process", provider.clone());
                agent = agent
                    .with_tool(Arc::new(TaskTool::with_registry(
                        Arc::new(providers),
                        Arc::new(
                            self.agents
                                .restrict_capabilities(effective_write, effective_shell),
                        ),
                    )))
                    .with_tool(Arc::new(ListAgentsTool::new(provider.clone())))
                    .with_tool(Arc::new(WaitAgentTool::new(provider.clone())))
                    .with_tool(Arc::new(InterruptAgentTool::new(provider.clone())))
                    .with_tool(Arc::new(SendMessageTool::new(provider)));
            }
        }
        Ok(ChildSession {
            agent,
            session: Box::new(JsonlAgentSession::new(handle)),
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
        self.create_child(parent, depth, preset)
    }

    fn resume(
        &self,
        parent: &SessionHeader,
        child: SessionId,
        fork: bool,
    ) -> Result<ChildSession, SubagentError> {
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
        if !fork {
            let same_parent = match header.origin {
                SessionOrigin::Subagent => header.parent == Some(parent.id),
                SessionOrigin::Fork => header
                    .parent
                    .and_then(|child| self.store.header(child).ok())
                    .is_some_and(|child| {
                        child.origin == SessionOrigin::Subagent && child.parent == Some(parent.id)
                    }),
                SessionOrigin::User => false,
            };
            // The parent may have changed directory since this child started,
            // so identity is the parent id, not the recorded directory.
            if !same_parent {
                return Err(SubagentError::Invalid(
                    "session is not a child of this parent".to_string(),
                ));
            }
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
        let preset = preset_name(&events).and_then(|name| self.agents.get(&name).cloned());
        self.build_child(handle, parent, preset.as_ref(), false)
    }

    fn catalog(&self, parent: &SessionHeader) -> Vec<SubagentTaskView> {
        let Ok(summaries) = self.store.list() else {
            return Vec::new();
        };
        let root_children = summaries
            .iter()
            .filter(|summary| {
                summary.origin == SessionOrigin::Subagent && summary.parent == Some(parent.id)
            })
            .map(|summary| summary.id)
            .collect::<BTreeSet<_>>();
        let mut children = summaries
            .into_iter()
            .filter(|summary| match summary.origin {
                SessionOrigin::Subagent => summary.parent == Some(parent.id),
                SessionOrigin::Fork => summary
                    .parent
                    .is_some_and(|parent| root_children.contains(&parent)),
                SessionOrigin::User => false,
            })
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
            last_activity: None,
            recent_tools: Vec::new(),
            interrupted,
        })
    }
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
            skill_forks: Arc::new(crate::runtime::SkillForkSlot::default()),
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
            skill_forks: Arc::new(crate::runtime::SkillForkSlot::default()),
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
            skill_forks: Arc::new(crate::runtime::SkillForkSlot::default()),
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
            skill_forks: Arc::new(crate::runtime::SkillForkSlot::default()),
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
            skill_forks: Arc::new(crate::runtime::SkillForkSlot::default()),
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
            skill_forks: Arc::new(crate::runtime::SkillForkSlot::default()),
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
        };
        let mut child = factory.create(&parent, 1, Some(&preset)).unwrap();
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

    fn factory(temp: &tempfile::TempDir, responses: Vec<MockResponse>) -> LocalChildFactory {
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
            skill_forks: Arc::new(crate::runtime::SkillForkSlot::default()),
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
            })
            .await
            .unwrap();
        assert_eq!(report, "child report");
        let tasks = provider.tasks();
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].name, "skill-deploy");
        assert!(tasks[0].prompt.contains("Ship it."));
    }

    async fn run(child: &mut ChildSession, prompt: &str) -> aox_agent::TurnOutcome {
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
    use super::*;
    use aox_agent::AgentConfig;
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
            skill_forks: Arc::new(crate::runtime::SkillForkSlot::default()),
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
}
