//! In-process subagent provider (P5)
#![forbid(unsafe_code)]

mod presets;
mod schema;
mod tools;

pub use schema::{validate_instance, validate_object_schema, MAX_SCHEMA_BYTES};

pub use presets::{
    AgentCatalog, AgentPreset, DEFAULT_CHILD_STEPS, DEFAULT_PRESET, MAX_DESCRIPTION_CHARS,
    MAX_NAME_CHARS, MAX_PRESETS, MAX_PRESET_STEPS, MAX_PROMPT_BYTES, MAX_TOOLS,
};
pub use tools::{InterruptAgentTool, ListAgentsTool, SendMessageTool, WaitAgentTool};

/// Observes subagent lifecycle milestones (`started`, `progress`, `settled`).
pub trait SubagentLifecycleObserver: Send + Sync {
    fn event(&self, action: &str, view: &SubagentTaskView);
}

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aox_agent::{AbortReasonHandle, Agent, AgentSession, EventObserver, Inbox, TurnOutcome};
use aox_session::{
    try_derive_messages, NewSessionEvent, Projection, SessionEventData, SessionHeader,
    TurnEndReason, UsageProjection,
};
use aox_tools::{Tool, ToolCapabilities, ToolContext, ToolError, ToolSpec};
use aox_types::{
    AbortReason, ContentBlock, ErrorCode, Message, MessageId, MessageRole, MessageSource,
    SessionId, TokenUsage, ToolResult, ToolSchema,
};
use serde_json::{json, Value};
use tokio::sync::{oneshot, watch};
use tokio_util::sync::CancellationToken;

pub const DEFAULT_MAX_DEPTH: u32 = 2;
pub const DEFAULT_MAX_ACTIVE: usize = 8;
pub const NOTIFICATION_SOURCE: &str = "aox.subagent";
const MAX_PROMPT_CHARS: usize = 16_000;
pub const MAX_RESULT_CHARS: usize = 32_000;
pub const DEFAULT_CHILD_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Debug, thiserror::Error)]
pub enum SubagentError {
    #[error("subagent depth exceeded")]
    DepthExceeded,
    #[error("subagent capacity reached")]
    Capacity,
    #[error("invalid subagent request: {0}")]
    Invalid(String),
    #[error("child session failed: {0}")]
    Session(String),
    #[error("child agent failed: {0}")]
    Agent(String),
    #[error("subagent was cancelled")]
    Cancelled,
}

impl SubagentError {
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::DepthExceeded => ErrorCode::SubagentDepthExceeded,
            Self::Capacity => ErrorCode::SubagentCapacity,
            Self::Invalid(_) => ErrorCode::SubagentInvalid,
            Self::Session(_) => ErrorCode::SubagentSession,
            Self::Agent(_) => ErrorCode::SubagentFailed,
            Self::Cancelled => ErrorCode::Aborted,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Delivery {
    Parent,
    Caller,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SubagentIsolation {
    Worktree,
}

#[derive(Clone, Debug)]
pub struct SubagentStartRequest {
    pub prompt: String,
    pub name: Option<String>,
    pub preset: Option<AgentPreset>,
    pub delivery: Delivery,
    pub cancel: CancellationToken,
    /// Child directory override. `None` inherits the parent's live directory.
    pub cwd: Option<std::path::PathBuf>,
    /// Object-rooted JSON Schema the child's final text must parse into.
    pub output_schema: Option<Value>,
    /// Absolute delegation-depth cap for this activation.
    pub max_depth: Option<u32>,
    /// Optional model override for this activation.
    pub model: Option<String>,
    /// Optional workspace isolation mode for this activation.
    pub isolation: Option<SubagentIsolation>,
}

/// Start-time options a provider supports. The provider rejects a request that
/// asks for an unsupported option instead of silently ignoring it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SubagentCapabilities {
    pub agent_preset: bool,
    pub output_schema: bool,
    pub depth_limit: bool,
    pub isolation: bool,
}

impl Default for SubagentCapabilities {
    fn default() -> Self {
        Self {
            agent_preset: true,
            output_schema: true,
            depth_limit: true,
            isolation: true,
        }
    }
}

impl SubagentCapabilities {
    pub fn check(&self, request: &SubagentStartRequest) -> Result<(), SubagentError> {
        if request.preset.is_some() && !self.agent_preset {
            return Err(SubagentError::Invalid(
                "this subagent provider does not support agent presets".to_string(),
            ));
        }
        if request.output_schema.is_some() && !self.output_schema {
            return Err(SubagentError::Invalid(
                "this subagent provider does not support output schemas".to_string(),
            ));
        }
        if request.max_depth.is_some() && !self.depth_limit {
            return Err(SubagentError::Invalid(
                "this subagent provider does not support depth limits".to_string(),
            ));
        }
        if request.isolation.is_some() && !self.isolation {
            return Err(SubagentError::Invalid(
                "this subagent provider does not support worktree isolation".to_string(),
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct SubagentContinueRequest {
    pub child_id: SessionId,
    pub prompt: String,
    /// Fork the existing child into a new session before running.
    pub fork: bool,
    pub delivery: Delivery,
    pub cancel: CancellationToken,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SubagentStopReason {
    Completed,
    Aborted,
    Error { code: ErrorCode, message: String },
    Blocked(String),
    MaxTokens,
    MaxTurns,
}

impl SubagentStopReason {
    #[must_use]
    pub fn label(&self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Aborted => "aborted",
            Self::Error { .. } => "error",
            Self::Blocked(_) => "blocked",
            Self::MaxTokens => "max-tokens",
            Self::MaxTurns => "max-turns",
        }
    }

    #[must_use]
    pub fn is_completed(&self) -> bool {
        matches!(self, Self::Completed)
    }
}

#[derive(Clone, Debug)]
pub struct SubagentResult {
    pub child_id: SessionId,
    pub name: String,
    pub run_seq: u64,
    pub output: String,
    /// Parsed result when the request declared an output schema.
    pub structured: Option<Value>,
    pub usage: TokenUsage,
    pub tool_uses: usize,
    pub stop_reason: SubagentStopReason,
    pub duration: Duration,
}

pub struct SubagentRun {
    pub child_id: SessionId,
    pub name: String,
    pub cancel: CancellationToken,
    pub result: oneshot::Receiver<SubagentResult>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SubagentTaskStatus {
    Running,
    Completed,
    Aborted,
    Error,
    Blocked,
    MaxTokens,
    MaxTurns,
}

impl SubagentTaskStatus {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Aborted => "aborted",
            Self::Error => "error",
            Self::Blocked => "blocked",
            Self::MaxTokens => "max-tokens",
            Self::MaxTurns => "max-turns",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubagentTaskView {
    pub id: SessionId,
    pub name: String,
    pub run_seq: u64,
    pub prompt: String,
    pub status: SubagentTaskStatus,
    pub output: String,
    pub usage: TokenUsage,
    pub tool_uses: usize,
    pub duration_ms: u128,
    pub last_activity: Option<String>,
    pub recent_tools: Vec<String>,
    pub interrupted: bool,
}

#[derive(Clone, Debug)]
struct TaskRecord {
    name: String,
    run_seq: u64,
    prompt: String,
    status: SubagentTaskStatus,
    started: Instant,
    output: String,
    usage: TokenUsage,
    tool_uses: usize,
    duration: Option<Duration>,
    last_activity: Option<String>,
    recent_tools: Vec<String>,
    interrupted: bool,
}

pub struct ChildSession {
    pub agent: Agent,
    pub session: Box<dyn AgentSession>,
}

pub trait ChildFactory: Send + Sync {
    fn create(
        &self,
        parent: &SessionHeader,
        depth: u32,
        preset: Option<&AgentPreset>,
    ) -> Result<ChildSession, SubagentError>;

    /// Creates a child session carrying an explicit delegation depth ceiling.
    fn create_with_depth_cap(
        &self,
        parent: &SessionHeader,
        depth: u32,
        _depth_cap: Option<u32>,
        preset: Option<&AgentPreset>,
    ) -> Result<ChildSession, SubagentError> {
        self.create(parent, depth, preset)
    }

    /// Reopens an existing child session, optionally forking it first.
    fn resume(
        &self,
        _parent: &SessionHeader,
        child: SessionId,
        _fork: bool,
    ) -> Result<ChildSession, SubagentError> {
        Err(SubagentError::Invalid(format!(
            "subagent provider cannot resume {child}"
        )))
    }

    /// Durable child sessions known to the store.
    fn catalog(&self, _parent: &SessionHeader) -> Vec<SubagentTaskView> {
        Vec::new()
    }

    /// Validates an optional child `cwd` override before creating a session or worktree.
    fn validate_cwd(&self, parent: &SessionHeader, cwd: &Path) -> Result<(), SubagentError> {
        let parent_dir =
            std::fs::canonicalize(&parent.cwd).unwrap_or_else(|_| PathBuf::from(&parent.cwd));
        let candidate = std::fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
        if candidate.starts_with(&parent_dir) {
            Ok(())
        } else {
            Err(SubagentError::Invalid(format!(
                "subagent cwd {} escapes parent workspace {}",
                cwd.display(),
                parent.cwd
            )))
        }
    }
}

pub type SubagentFuture<'a> =
    Pin<Box<dyn Future<Output = Result<SubagentRun, SubagentError>> + Send + 'a>>;

pub trait SubagentProvider: Send + Sync {
    fn start<'a>(&'a self, request: SubagentStartRequest) -> SubagentFuture<'a>;

    /// Start-time options this provider supports.
    fn capabilities(&self) -> SubagentCapabilities {
        SubagentCapabilities::default()
    }

    fn continue_session<'a>(&'a self, _request: SubagentContinueRequest) -> SubagentFuture<'a> {
        Box::pin(async move {
            Err(SubagentError::Invalid(
                "subagent provider does not support continuation".to_string(),
            ))
        })
    }

    fn tasks(&self) -> Vec<SubagentTaskView> {
        Vec::new()
    }

    fn subscribe_updates(&self) -> Option<watch::Receiver<u64>> {
        None
    }

    fn stop_task(&self, _id: SessionId) -> bool {
        false
    }

    fn set_working_directory(&self, _cwd: String) {}

    fn shutdown_provider(
        &self,
        _timeout: Duration,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async {})
    }
}

pub struct InProcessSubagentProvider {
    factory: Arc<dyn ChildFactory>,
    parent: SessionHeader,
    working_directory: Mutex<Option<String>>,
    inbox: Arc<Mutex<Inbox>>,
    max_depth: u32,
    max_active: usize,
    active: Arc<AtomicUsize>,
    tasks: Arc<Mutex<HashMap<SessionId, CancellationToken>>>,
    active_inboxes: Arc<Mutex<HashMap<SessionId, Arc<Mutex<Inbox>>>>>,
    records: Arc<Mutex<HashMap<SessionId, TaskRecord>>>,
    state_tx: Arc<watch::Sender<u64>>,
    closed: Arc<AtomicBool>,
    runtime: Mutex<Option<tokio::runtime::Runtime>>,
    shared_runtime: Option<tokio::runtime::Handle>,
    lifecycle: Mutex<Option<Arc<dyn SubagentLifecycleObserver>>>,
    turn_timeout: Duration,
}

impl SubagentTaskView {
    fn from_record(id: SessionId, record: &TaskRecord) -> Self {
        Self {
            id,
            name: record.name.clone(),
            run_seq: record.run_seq,
            prompt: record.prompt.clone(),
            status: record.status,
            output: record.output.clone(),
            usage: record.usage,
            tool_uses: record.tool_uses,
            duration_ms: record
                .duration
                .unwrap_or_else(|| record.started.elapsed())
                .as_millis(),
            last_activity: record.last_activity.clone(),
            recent_tools: record.recent_tools.clone(),
            interrupted: record.interrupted,
        }
    }
}

impl InProcessSubagentProvider {
    #[must_use]
    pub fn new(
        factory: Arc<dyn ChildFactory>,
        parent: SessionHeader,
        inbox: Arc<Mutex<Inbox>>,
        max_depth: u32,
        max_active: usize,
    ) -> Self {
        let mut records = HashMap::new();
        for view in factory.catalog(&parent) {
            records.insert(
                view.id,
                TaskRecord {
                    name: view.name,
                    run_seq: view.run_seq.max(1),
                    prompt: view.prompt,
                    status: view.status,
                    started: Instant::now(),
                    output: view.output,
                    usage: view.usage,
                    tool_uses: view.tool_uses,
                    duration: Some(Duration::from_millis(
                        u64::try_from(view.duration_ms).unwrap_or(0),
                    )),
                    last_activity: view.last_activity,
                    recent_tools: view.recent_tools,
                    interrupted: view.interrupted,
                },
            );
        }
        let (state_tx, _state_rx) = watch::channel(0u64);
        Self {
            factory,
            parent,
            working_directory: Mutex::new(None),
            inbox,
            max_depth,
            max_active,
            active: Arc::new(AtomicUsize::new(0)),
            tasks: Arc::new(Mutex::new(HashMap::new())),
            active_inboxes: Arc::new(Mutex::new(HashMap::new())),
            records: Arc::new(Mutex::new(records)),
            state_tx: Arc::new(state_tx),
            closed: Arc::new(AtomicBool::new(false)),
            runtime: Mutex::new(None),
            shared_runtime: None,
            lifecycle: Mutex::new(None),
            turn_timeout: DEFAULT_CHILD_TIMEOUT,
        }
    }

    #[must_use]
    pub fn with_turn_timeout(mut self, timeout: Duration) -> Self {
        self.turn_timeout = timeout;
        self
    }

    #[must_use]
    pub fn with_runtime_handle(mut self, handle: tokio::runtime::Handle) -> Self {
        self.shared_runtime = Some(handle);
        self
    }

    #[must_use]
    pub fn runtime_handle(&self) -> Option<tokio::runtime::Handle> {
        if let Some(handle) = &self.shared_runtime {
            return Some(handle.clone());
        }
        let mut runtime = self
            .runtime
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if runtime.is_none() {
            *runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(self.max_active.clamp(2, 8))
                .enable_all()
                .build()
                .ok();
        }
        runtime.as_ref().map(|rt| rt.handle().clone())
    }

    fn notify_state_change(&self) {
        self.state_tx.send_modify(|seq| *seq = seq.wrapping_add(1));
    }

    pub fn set_lifecycle_observer(&self, observer: Arc<dyn SubagentLifecycleObserver>) {
        *self
            .lifecycle
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(observer);
    }

    fn lifecycle_observer(&self) -> Option<Arc<dyn SubagentLifecycleObserver>> {
        self.lifecycle
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    /// New children start in the parent's live directory, not its origin.
    pub fn set_working_directory(&self, cwd: impl Into<String>) {
        *self
            .working_directory
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(cwd.into());
    }

    fn parent_header(&self) -> SessionHeader {
        let mut header = self.parent.clone();
        if let Some(cwd) = self
            .working_directory
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
        {
            header.cwd = cwd;
        }
        header
    }

    #[must_use]
    pub fn active(&self) -> usize {
        self.active.load(Ordering::SeqCst)
    }

    pub fn cancel_all(&self) {
        let tasks = self
            .tasks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for token in tasks.values() {
            token.cancel();
        }
    }

    #[must_use]
    pub fn tasks(&self) -> Vec<SubagentTaskView> {
        let records = self
            .records
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut ordered: Vec<_> = records.iter().collect();
        ordered.sort_by_key(|(_, record)| std::cmp::Reverse(record.started));
        ordered
            .into_iter()
            .map(|(id, record)| SubagentTaskView::from_record(*id, record))
            .collect()
    }

    pub fn stop_task(&self, id: SessionId) -> bool {
        let tasks = self
            .tasks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        tasks.get(&id).is_some_and(|token| {
            token.cancel();
            true
        })
    }

    pub async fn shutdown(&self, timeout: Duration) {
        self.closed.store(true, Ordering::SeqCst);
        self.cancel_all();
        let deadline = Instant::now() + timeout;
        while self.active.load(Ordering::SeqCst) > 0 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let runtime = self
            .runtime
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(runtime) = runtime {
            runtime.shutdown_background();
        }
    }

    fn spawn(&self, future: impl Future<Output = ()> + Send + 'static) {
        if let Some(handle) = self.runtime_handle() {
            handle.spawn(future);
        } else {
            tokio::spawn(future);
        }
    }

    fn validate_name(name: &str) -> Result<(), SubagentError> {
        let valid = (1..=32).contains(&name.len())
            && name
                .chars()
                .next()
                .is_some_and(|character| character.is_ascii_alphabetic())
            && name.chars().all(|character| {
                character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-'
            });
        if valid {
            Ok(())
        } else {
            Err(SubagentError::Invalid(
                "name must be 1-32 lowercase letters, digits, or hyphens and start with a letter"
                    .to_string(),
            ))
        }
    }

    fn start_inner(&self, request: SubagentStartRequest) -> Result<SubagentRun, SubagentError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(SubagentError::Cancelled);
        }
        if request.prompt.trim().is_empty() || request.prompt.chars().count() > MAX_PROMPT_CHARS {
            return Err(SubagentError::Invalid(format!(
                "prompt must be 1-{MAX_PROMPT_CHARS} characters"
            )));
        }
        if let Some(name) = &request.name {
            Self::validate_name(name)?;
        }
        SubagentCapabilities::default().check(&request)?;
        if let Some(schema) = &request.output_schema {
            validate_object_schema(schema).map_err(|error| {
                SubagentError::Invalid(format!("invalid output schema: {error}"))
            })?;
        }
        let depth = self.parent.delegation_depth.saturating_add(1);
        let depth_cap = request
            .max_depth
            .map_or(self.max_depth, |cap| cap.min(self.max_depth));
        if depth > depth_cap {
            return Err(SubagentError::DepthExceeded);
        }
        let previous = self.active.fetch_add(1, Ordering::SeqCst);
        if previous >= self.max_active {
            self.active.fetch_sub(1, Ordering::SeqCst);
            return Err(SubagentError::Capacity);
        }
        let mut parent = self.parent_header();
        if let Some(cwd) = &request.cwd {
            let cwd = if cwd.is_absolute() {
                cwd.clone()
            } else {
                std::path::Path::new(&parent.cwd).join(cwd)
            };
            if let Err(error) = self.factory.validate_cwd(&parent, &cwd) {
                self.active.fetch_sub(1, Ordering::SeqCst);
                return Err(error);
            }
            parent.cwd = aox_types::display_path(&cwd);
        }
        let worktree = match request.isolation {
            Some(SubagentIsolation::Worktree) => {
                match create_git_worktree(Path::new(&parent.cwd)) {
                    Ok(handle) => {
                        parent.cwd = aox_types::display_path(&handle.worktree_path);
                        Some(handle)
                    }
                    Err(error) => {
                        self.active.fetch_sub(1, Ordering::SeqCst);
                        return Err(error);
                    }
                }
            }
            None => None,
        };
        let mut effective_preset = request.preset;
        if let Some(model) = request
            .model
            .as_deref()
            .map(str::trim)
            .filter(|model| !model.is_empty())
        {
            let mut preset = effective_preset.unwrap_or_else(|| AgentPreset {
                name: DEFAULT_PRESET.to_string(),
                description: String::new(),
                prompt: String::new(),
                ..AgentPreset::default()
            });
            preset.model = Some(model.to_string());
            effective_preset = Some(preset);
        }
        let child = match self.factory.create_with_depth_cap(
            &parent,
            depth,
            Some(depth_cap),
            effective_preset.as_ref(),
        ) {
            Ok(child) => child,
            Err(error) => {
                if let Some(handle) = worktree {
                    remove_git_worktree(&handle);
                }
                self.active.fetch_sub(1, Ordering::SeqCst);
                return Err(error);
            }
        };
        Ok(self.launch(
            child,
            request.prompt,
            request.name,
            request.delivery,
            request.cancel,
            request.output_schema,
            worktree,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn launch(
        &self,
        mut child: ChildSession,
        prompt: String,
        name: Option<String>,
        delivery: Delivery,
        request_cancel: CancellationToken,
        output_schema: Option<Value>,
        worktree: Option<WorktreeHandle>,
    ) -> SubagentRun {
        let child_id = child.session.header().id;
        let name = name.unwrap_or_else(|| generated_name(child_id));
        let _ = child
            .session
            .append(&[NewSessionEvent::new(SessionEventData::Custom {
                type_name: "aox.subagent".to_string(),
                payload: json!({"name": name}),
            })]);
        let cancel = match delivery {
            Delivery::Caller => request_cancel,
            Delivery::Parent => CancellationToken::new(),
        };
        let child_inbox = child.agent.inbox();
        let lifecycle = self.lifecycle_observer();
        let run_seq = {
            self.tasks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(child_id, cancel.clone());
            self.active_inboxes
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(child_id, child_inbox);
            let mut records = self
                .records
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let next_seq = records
                .get(&child_id)
                .map_or(1, |existing| existing.run_seq.saturating_add(1));
            let record = TaskRecord {
                name: name.clone(),
                run_seq: next_seq,
                prompt: truncate(&prompt, 2_000),
                status: SubagentTaskStatus::Running,
                started: Instant::now(),
                output: String::new(),
                usage: TokenUsage::default(),
                tool_uses: 0,
                duration: None,
                last_activity: None,
                recent_tools: Vec::new(),
                interrupted: false,
            };
            let started_view = SubagentTaskView::from_record(child_id, &record);
            records.insert(child_id, record);
            prune_records(&mut records);
            drop(records);
            self.notify_state_change();
            if let Some(observer) = &lifecycle {
                observer.event("started", &started_view);
            }
            next_seq
        };
        let (sender, receiver) = oneshot::channel();
        let inbox = self.inbox.clone();
        let guard = TaskGuard {
            active: self.active.clone(),
            tasks: self.tasks.clone(),
            active_inboxes: self.active_inboxes.clone(),
            records: self.records.clone(),
            state_tx: self.state_tx.clone(),
            id: child_id,
        };
        let run_name = name.clone();
        let run_cancel = cancel.clone();
        let records = self.records.clone();
        let state_tx = self.state_tx.clone();
        let turn_timeout = self.turn_timeout;
        let progress_records = records.clone();
        let progress_lifecycle = lifecycle.clone();
        let activity_notify = Arc::new(tokio::sync::Notify::new());
        let progress_activity = activity_notify.clone();
        let progress: EventObserver = Arc::new(move |event| {
            progress_activity.notify_waiters();
            let view = {
                let Ok(mut records) = progress_records.lock() else {
                    return;
                };
                let Some(record) = records.get_mut(&child_id) else {
                    return;
                };
                let mut changed = false;
                match &event.data {
                    SessionEventData::ToolCall { name, .. } => {
                        record.tool_uses = record.tool_uses.saturating_add(1);
                        record.last_activity = Some(format!("tool {name}"));
                        record.recent_tools.push(name.clone());
                        if record.recent_tools.len() > 5 {
                            record.recent_tools.remove(0);
                        }
                        changed = true;
                    }
                    SessionEventData::ToolResult { result, .. } => {
                        record.last_activity = Some(if result.is_error {
                            "tool failed".to_string()
                        } else {
                            "tool finished".to_string()
                        });
                        changed = true;
                    }
                    SessionEventData::AssistantMessage { message, usage, .. } => {
                        if let Some(usage) = usage {
                            record.usage.merge(*usage);
                            changed = true;
                        }
                        let text = message.text();
                        if !text.trim().is_empty() {
                            record.last_activity =
                                Some(truncate(&aox_types::redact_secrets(&text), 160));
                            changed = true;
                        }
                    }
                    _ => {}
                }
                changed.then(|| SubagentTaskView::from_record(child_id, record))
            };
            if let (Some(observer), Some(view)) = (&progress_lifecycle, view) {
                observer.event("progress", &view);
            }
        });
        let finish_lifecycle = lifecycle;
        self.spawn(async move {
            let result = run_child(
                child,
                prompt,
                run_cancel,
                delivery,
                inbox,
                child_id,
                run_name,
                run_seq,
                output_schema,
                Some(progress),
                turn_timeout,
                activity_notify,
                worktree,
            )
            .await;
            let settled_view = if let Some(record) = records
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .get_mut(&child_id)
            {
                record.status = status_for_result(&result);
                record.output = truncate(&result.output, MAX_RESULT_CHARS);
                record.usage = result.usage;
                record.tool_uses = result.tool_uses;
                record.duration = Some(result.duration);
                Some(SubagentTaskView::from_record(child_id, record))
            } else {
                None
            };
            state_tx.send_modify(|seq| *seq = seq.wrapping_add(1));
            drop(guard);
            if let (Some(observer), Some(view)) = (&finish_lifecycle, settled_view) {
                observer.event("settled", &view);
            }
            let _ = sender.send(result);
        });
        SubagentRun {
            child_id,
            name,
            cancel,
            result: receiver,
        }
    }

    fn continue_inner(
        &self,
        request: SubagentContinueRequest,
    ) -> Result<SubagentRun, SubagentError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(SubagentError::Cancelled);
        }
        if request.prompt.trim().is_empty() || request.prompt.chars().count() > MAX_PROMPT_CHARS {
            return Err(SubagentError::Invalid(format!(
                "prompt must be 1-{MAX_PROMPT_CHARS} characters"
            )));
        }
        if !request.fork {
            let running_inbox = self
                .active_inboxes
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .get(&request.child_id)
                .cloned();
            if let Some(child_inbox) = running_inbox {
                let steered_info = {
                    let mut records = self
                        .records
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    records.get_mut(&request.child_id).and_then(|record| {
                        (record.status == SubagentTaskStatus::Running).then(|| {
                            record.last_activity = Some("steered".to_string());
                            (record.name.clone(), record.run_seq)
                        })
                    })
                };
                if let Some((name, run_seq)) = steered_info {
                    child_inbox
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .submit_notice(Message::user(request.prompt));
                    self.notify_state_change();
                    let (sender, receiver) = oneshot::channel();
                    let _ = sender.send(SubagentResult {
                        child_id: request.child_id,
                        name: name.clone(),
                        run_seq,
                        output: format!(
                            "Delivered message to running subagent \"{name}\" (session {}).",
                            request.child_id
                        ),
                        structured: None,
                        usage: TokenUsage::default(),
                        tool_uses: 0,
                        stop_reason: SubagentStopReason::Completed,
                        duration: Duration::ZERO,
                    });
                    return Ok(SubagentRun {
                        child_id: request.child_id,
                        name,
                        cancel: CancellationToken::new(),
                        result: receiver,
                    });
                }
            }
        }
        let depth = self.parent.delegation_depth.saturating_add(1);
        if depth > self.max_depth {
            return Err(SubagentError::DepthExceeded);
        }
        let previous = self.active.fetch_add(1, Ordering::SeqCst);
        if previous >= self.max_active {
            self.active.fetch_sub(1, Ordering::SeqCst);
            return Err(SubagentError::Capacity);
        }
        let parent = self.parent_header();
        let child = match self.factory.resume(&parent, request.child_id, request.fork) {
            Ok(child) => child,
            Err(error) => {
                self.active.fetch_sub(1, Ordering::SeqCst);
                return Err(error);
            }
        };
        let name = self
            .records
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&request.child_id)
            .map(|record| record.name.clone());
        Ok(self.launch(
            child,
            request.prompt,
            name,
            request.delivery,
            request.cancel,
            None,
            None,
        ))
    }
}

struct TaskGuard {
    active: Arc<AtomicUsize>,
    tasks: Arc<Mutex<HashMap<SessionId, CancellationToken>>>,
    active_inboxes: Arc<Mutex<HashMap<SessionId, Arc<Mutex<Inbox>>>>>,
    records: Arc<Mutex<HashMap<SessionId, TaskRecord>>>,
    state_tx: Arc<watch::Sender<u64>>,
    id: SessionId,
}

impl Drop for TaskGuard {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::SeqCst);
        self.tasks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.id);
        self.active_inboxes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.id);
        let mut changed = false;
        if let Some(record) = self
            .records
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get_mut(&self.id)
        {
            if record.status == SubagentTaskStatus::Running {
                record.status = SubagentTaskStatus::Aborted;
                changed = true;
            }
        }
        if changed {
            self.state_tx.send_modify(|seq| *seq = seq.wrapping_add(1));
        }
    }
}

impl Drop for InProcessSubagentProvider {
    fn drop(&mut self) {
        let runtime = self
            .runtime
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(runtime) = runtime {
            runtime.shutdown_background();
        }
    }
}

impl SubagentProvider for InProcessSubagentProvider {
    fn start<'a>(&'a self, request: SubagentStartRequest) -> SubagentFuture<'a> {
        Box::pin(async move { self.start_inner(request) })
    }

    fn continue_session<'a>(&'a self, request: SubagentContinueRequest) -> SubagentFuture<'a> {
        Box::pin(async move { self.continue_inner(request) })
    }

    fn tasks(&self) -> Vec<SubagentTaskView> {
        Self::tasks(self)
    }

    fn subscribe_updates(&self) -> Option<watch::Receiver<u64>> {
        Some(self.state_tx.subscribe())
    }

    fn stop_task(&self, id: SessionId) -> bool {
        Self::stop_task(self, id)
    }

    fn set_working_directory(&self, cwd: String) {
        Self::set_working_directory(self, cwd);
    }

    fn shutdown_provider(
        &self,
        timeout: Duration,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(Self::shutdown(self, timeout))
    }
}

fn status_for_result(result: &SubagentResult) -> SubagentTaskStatus {
    match result.stop_reason {
        SubagentStopReason::Completed => SubagentTaskStatus::Completed,
        SubagentStopReason::Aborted => SubagentTaskStatus::Aborted,
        SubagentStopReason::Error { .. } => SubagentTaskStatus::Error,
        SubagentStopReason::Blocked(_) => SubagentTaskStatus::Blocked,
        SubagentStopReason::MaxTokens => SubagentTaskStatus::MaxTokens,
        SubagentStopReason::MaxTurns => SubagentTaskStatus::MaxTurns,
    }
}

fn prune_records(records: &mut HashMap<SessionId, TaskRecord>) {
    const MAX_RECORDS: usize = 64;
    while records.len() > MAX_RECORDS {
        let Some(oldest) = records
            .iter()
            .filter(|(_, record)| record.status != SubagentTaskStatus::Running)
            .min_by_key(|(_, record)| record.started)
            .map(|(id, _)| *id)
        else {
            break;
        };
        records.remove(&oldest);
    }
}

struct WorktreeHandle {
    git_root: PathBuf,
    worktree_path: PathBuf,
    branch: String,
    head_commit: String,
}

static WORKTREE_SEQ: AtomicU64 = AtomicU64::new(0);

fn git_command(cwd: &Path, args: &[&str]) -> std::io::Result<std::process::Output> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(cwd)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    command.output()
}

fn create_git_worktree(base_dir: &Path) -> Result<WorktreeHandle, SubagentError> {
    let top = git_command(base_dir, &["rev-parse", "--show-toplevel"]).map_err(|error| {
        SubagentError::Invalid(format!("isolation \"worktree\" failed to run git: {error}"))
    })?;
    if !top.status.success() {
        return Err(SubagentError::Invalid(
            "isolation \"worktree\" requires a git repository".to_string(),
        ));
    }
    let git_root = PathBuf::from(String::from_utf8_lossy(&top.stdout).trim());
    let head = git_command(&git_root, &["rev-parse", "HEAD"]).map_err(|error| {
        SubagentError::Invalid(format!(
            "isolation \"worktree\" failed to read HEAD: {error}"
        ))
    })?;
    if !head.status.success() {
        return Err(SubagentError::Invalid(
            "isolation \"worktree\" requires an initial git commit (HEAD)".to_string(),
        ));
    }
    let head_commit = String::from_utf8_lossy(&head.stdout).trim().to_string();
    let seq = WORKTREE_SEQ.fetch_add(1, Ordering::Relaxed);
    let slug = format!("agent-{}-{seq}", std::process::id());
    let branch = format!("worktree-{slug}");
    let worktrees_dir = git_root.join(".aox").join("worktrees");
    std::fs::create_dir_all(&worktrees_dir).map_err(|error| {
        SubagentError::Session(format!(
            "failed to create worktree parent directory: {error}"
        ))
    })?;
    let worktree_path = worktrees_dir.join(&slug);
    let wt_str = worktree_path.to_string_lossy().to_string();
    let added = git_command(
        &git_root,
        &["worktree", "add", "-b", &branch, &wt_str, "HEAD"],
    )
    .map_err(|error| SubagentError::Session(format!("failed to create git worktree: {error}")))?;
    if !added.status.success() {
        let stderr = String::from_utf8_lossy(&added.stderr);
        return Err(SubagentError::Session(format!(
            "failed to create git worktree: {}",
            stderr.trim()
        )));
    }
    Ok(WorktreeHandle {
        git_root,
        worktree_path,
        branch,
        head_commit,
    })
}

fn remove_git_worktree(handle: &WorktreeHandle) {
    let wt_str = handle.worktree_path.to_string_lossy().to_string();
    let _ = git_command(
        &handle.git_root,
        &["worktree", "remove", "--force", &wt_str],
    );
    let _ = git_command(&handle.git_root, &["branch", "-D", &handle.branch]);
}

fn finalize_git_worktree(handle: WorktreeHandle) -> Option<String> {
    let has_dirty = git_command(&handle.worktree_path, &["status", "--porcelain"])
        .map_or(true, |out| {
            !out.status.success() || !String::from_utf8_lossy(&out.stdout).trim().is_empty()
        });
    let range = format!("{}..HEAD", handle.head_commit);
    let has_commits =
        git_command(&handle.worktree_path, &["rev-list", "--count", &range]).map_or(true, |out| {
            !out.status.success()
                || String::from_utf8_lossy(&out.stdout)
                    .trim()
                    .parse::<u64>()
                    .unwrap_or(1)
                    > 0
        });
    if has_dirty || has_commits {
        Some(format!(
            "\n\n[Worktree kept with changes at {} (branch {})]",
            aox_types::display_path(&handle.worktree_path),
            handle.branch
        ))
    } else {
        remove_git_worktree(&handle);
        None
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_child(
    mut child: ChildSession,
    prompt: String,
    cancel: CancellationToken,
    delivery: Delivery,
    inbox: Arc<Mutex<Inbox>>,
    child_id: SessionId,
    name: String,
    run_seq: u64,
    output_schema: Option<Value>,
    observer: Option<EventObserver>,
    turn_timeout: Duration,
    activity: Arc<tokio::sync::Notify>,
    worktree: Option<WorktreeHandle>,
) -> SubagentResult {
    let start = Instant::now();
    let abort_reason: AbortReasonHandle = Arc::new(Mutex::new(AbortReason::UserCancel));
    let mut timed_out = false;
    let hard_deadline =
        tokio::time::Instant::now() + turn_timeout.saturating_mul(6).max(turn_timeout);
    let mut idle_deadline = tokio::time::Instant::now() + turn_timeout;
    let prompt_with_schema = match &output_schema {
        Some(schema) => build_schema_prompt(&prompt, schema),
        None => prompt,
    };
    let outcome = {
        let mut turn = std::pin::pin!(child.agent.run_turn_with_abort_reason(
            &mut *child.session,
            Message::user(prompt_with_schema),
            cancel.clone(),
            abort_reason,
            observer,
        ));
        loop {
            let deadline = idle_deadline.min(hard_deadline);
            tokio::select! {
                result = &mut turn => break Some(result),
                _ = activity.notified() => {
                    idle_deadline = (tokio::time::Instant::now() + turn_timeout).min(hard_deadline);
                }
                _ = tokio::time::sleep_until(deadline) => {
                    timed_out = true;
                    cancel.cancel();
                    break tokio::time::timeout(Duration::from_secs(2), &mut turn).await.ok();
                }
            }
        }
    };
    let _ = child.session.flush();
    let events = child.session.events().unwrap_or_default();
    drop(child);
    let mut stop_reason = if timed_out {
        SubagentStopReason::Error {
            code: ErrorCode::Timeout,
            message: format!("subagent timed out after {} ms", turn_timeout.as_millis()),
        }
    } else {
        match outcome.as_ref() {
            Some(Ok(TurnOutcome { reason, .. })) => stop_reason_for(reason),
            Some(Err(error)) => SubagentStopReason::Error {
                code: error.error_code(),
                message: error.to_string(),
            },
            None => SubagentStopReason::Aborted,
        }
    };
    let mut output = final_assistant_text(&events);
    let mut structured = None;
    if let (Some(schema), SubagentStopReason::Completed) = (&output_schema, &stop_reason) {
        match parse_structured_json(&output) {
            Ok(value) => match validate_instance(schema, &value) {
                Ok(()) => structured = Some(value),
                Err(error) => {
                    stop_reason = SubagentStopReason::Error {
                        code: ErrorCode::SubagentFailed,
                        message: format!(
                            "subagent output did not match the requested schema: {error}\nRaw output preview:\n{}",
                            raw_output_preview(&output)
                        ),
                    };
                }
            },
            Err(error) => {
                stop_reason = SubagentStopReason::Error {
                    code: ErrorCode::SubagentFailed,
                    message: format!(
                        "subagent output is not JSON: {error}\nRaw output preview:\n{}",
                        raw_output_preview(&output)
                    ),
                };
            }
        }
    }
    if let Some(handle) = worktree {
        if let Some(note) = finalize_git_worktree(handle) {
            output.push_str(&note);
        }
    }
    let usage = usage_for(&events);
    let tool_uses = events
        .iter()
        .filter(|event| matches!(event.data, SessionEventData::ToolCall { .. }))
        .count();
    let result = SubagentResult {
        child_id,
        name: name.clone(),
        run_seq,
        output,
        structured,
        usage,
        tool_uses,
        stop_reason,
        duration: start.elapsed(),
    };
    if delivery == Delivery::Parent {
        let message = notification_message(&result);
        inbox
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .submit_notice(message);
    }
    result
}

fn stop_reason_for(reason: &TurnEndReason) -> SubagentStopReason {
    match reason {
        TurnEndReason::Completed | TurnEndReason::Forked => SubagentStopReason::Completed,
        TurnEndReason::Interrupted | TurnEndReason::Aborted { .. } => SubagentStopReason::Aborted,
        TurnEndReason::Error { code, message } => SubagentStopReason::Error {
            code: ErrorCode::parse(code).unwrap_or(ErrorCode::SubagentFailed),
            message: message.clone(),
        },
        TurnEndReason::Blocked { reason } => SubagentStopReason::Blocked(reason.clone()),
        TurnEndReason::MaxTokens => SubagentStopReason::MaxTokens,
        TurnEndReason::MaxSteps | TurnEndReason::MaxTurns => SubagentStopReason::MaxTurns,
    }
}

fn final_assistant_text(events: &[aox_session::SessionEvent]) -> String {
    try_derive_messages(events)
        .unwrap_or_default()
        .iter()
        .rev()
        .filter(|message| message.role == MessageRole::Assistant)
        .find_map(|message| {
            let text = message
                .content
                .iter()
                .filter_map(ContentBlock::as_text)
                .collect::<Vec<_>>()
                .join("\n");
            (!text.trim().is_empty()).then_some(text)
        })
        .unwrap_or_default()
}

fn usage_for(events: &[aox_session::SessionEvent]) -> TokenUsage {
    let mut projection = UsageProjection::default();
    for event in events {
        projection.apply(event);
    }
    projection.total()
}

fn generated_name(id: SessionId) -> String {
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

/// Builds the durable settlement notice for a catalogued task. The message id
/// is stable, so a reopened core can requeue a notice exactly once.
#[must_use]
pub fn recovery_notice(view: &SubagentTaskView) -> Message {
    let stop_reason = match view.status {
        SubagentTaskStatus::Completed => SubagentStopReason::Completed,
        SubagentTaskStatus::Aborted | SubagentTaskStatus::Running => SubagentStopReason::Aborted,
        SubagentTaskStatus::Error => SubagentStopReason::Error {
            code: ErrorCode::SubagentFailed,
            message: "the child session did not settle".to_string(),
        },
        SubagentTaskStatus::Blocked => {
            SubagentStopReason::Blocked("the child session was blocked".to_string())
        }
        SubagentTaskStatus::MaxTokens => SubagentStopReason::MaxTokens,
        SubagentTaskStatus::MaxTurns => SubagentStopReason::MaxTurns,
    };
    let result = SubagentResult {
        child_id: view.id,
        name: view.name.clone(),
        run_seq: view.run_seq.max(1),
        output: view.output.clone(),
        structured: None,
        usage: view.usage,
        tool_uses: view.tool_uses,
        stop_reason,
        duration: Duration::from_millis(u64::try_from(view.duration_ms).unwrap_or(0)),
    };
    notification_message(&result)
}

fn notification_message(result: &SubagentResult) -> Message {
    let status = match &result.stop_reason {
        SubagentStopReason::Completed => format!("Subagent \"{}\" completed.", result.name),
        SubagentStopReason::Aborted => format!("Subagent \"{}\" was stopped.", result.name),
        SubagentStopReason::Error { message, .. } => {
            format!("Subagent \"{}\" failed: {message}", result.name)
        }
        SubagentStopReason::Blocked(reason) => {
            format!("Subagent \"{}\" was blocked: {reason}", result.name)
        }
        SubagentStopReason::MaxTokens => {
            format!("Subagent \"{}\" stopped at the output limit.", result.name)
        }
        SubagentStopReason::MaxTurns => {
            format!("Subagent \"{}\" stopped at the step limit.", result.name)
        }
    };
    let output = if result.output.trim().is_empty() {
        "It left no closing message.".to_string()
    } else {
        truncate(&result.output, MAX_RESULT_CHARS)
    };
    let usage = result.usage;
    let text = format!(
        "<task-notification>\n{status}\nSession: {}\nResult:\n{output}\nUsage: {} tokens processed ({} uncached input, {} cache read, {} cache write, {} output), {} tool calls, {} ms. Cache reads are reused context, not new work.\n</task-notification>",
        result.child_id,
        usage.total_tokens(),
        usage.input_tokens,
        usage.cache_read_input_tokens,
        usage.cache_creation_input_tokens,
        usage.output_tokens,
        result.tool_uses,
        result.duration.as_millis()
    );
    let text = aox_types::redact_secrets(&text);
    let mut message = Message::new(
        MessageRole::User,
        MessageSource::Plugin {
            name: NOTIFICATION_SOURCE.to_string(),
        },
        vec![ContentBlock::text(text)],
    );
    message.id = MessageId::from_seed(format!(
        "subagent-notice:{}:{}",
        result.child_id, result.run_seq
    ));
    message.is_error = !result.stop_reason.is_completed();
    message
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

fn build_schema_prompt(prompt: &str, schema: &Value) -> String {
    let schema_json = serde_json::to_string_pretty(schema).unwrap_or_else(|_| schema.to_string());
    format!(
        "{prompt}\n\n<output-schema-requirement>\n\
         Your final response MUST be a single valid JSON object conforming to this JSON Schema.\n\
         Output raw JSON only with no surrounding prose and no Markdown code fences.\n\
         Schema:\n{schema_json}\n\
         </output-schema-requirement>"
    )
}

fn strip_code_fence(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    let after_open = trimmed.strip_prefix("```")?;
    let newline = after_open.find('\n')?;
    let body = &after_open[newline + 1..];
    body.trim_end().strip_suffix("```").map(str::trim)
}

fn parse_structured_json(output: &str) -> Result<Value, serde_json::Error> {
    let trimmed = output.trim();
    match serde_json::from_str::<Value>(trimmed) {
        Ok(value) => Ok(value),
        Err(first_err) => {
            if let Some(inner) = strip_code_fence(trimmed) {
                if let Ok(value) = serde_json::from_str::<Value>(inner) {
                    return Ok(value);
                }
            }
            if let Some(last_fence) = trimmed.rfind("\n```") {
                let before_close = &trimmed[..last_fence];
                if let Some(open) = before_close.rfind("```") {
                    if let Some(nl) = before_close[open..].find('\n') {
                        let candidate = before_close[open + nl + 1..].trim();
                        if let Ok(value) = serde_json::from_str::<Value>(candidate) {
                            return Ok(value);
                        }
                    }
                }
            }
            Err(first_err)
        }
    }
}

fn raw_output_preview(output: &str) -> String {
    let trimmed = output.trim();
    if trimmed.is_empty() {
        return "(empty)".to_string();
    }
    let redacted = aox_types::redact_secrets(trimmed);
    truncate(&redacted, 500)
}

/// Named subagent providers. The default is used when `task` omits a
/// provider; unknown names are argument errors.
pub struct SubagentProviderRegistry {
    default: String,
    providers: BTreeMap<String, Arc<dyn SubagentProvider>>,
}

impl SubagentProviderRegistry {
    #[must_use]
    pub fn new(default: impl Into<String>, provider: Arc<dyn SubagentProvider>) -> Self {
        let default = default.into();
        let mut providers = BTreeMap::new();
        providers.insert(default.clone(), provider);
        Self { default, providers }
    }

    #[must_use]
    pub fn names(&self) -> Vec<String> {
        self.providers.keys().cloned().collect()
    }

    #[must_use]
    pub fn default_name(&self) -> &str {
        &self.default
    }

    pub fn register(&mut self, name: impl Into<String>, provider: Arc<dyn SubagentProvider>) {
        self.providers.insert(name.into(), provider);
    }

    fn resolve(&self, name: Option<&str>) -> Result<Arc<dyn SubagentProvider>, SubagentError> {
        let name = name.unwrap_or(&self.default);
        self.providers
            .get(name)
            .cloned()
            .ok_or_else(|| SubagentError::Invalid(format!("unknown subagent provider: {name}")))
    }
}

pub struct TaskTool {
    providers: Arc<SubagentProviderRegistry>,
    agents: Arc<AgentCatalog>,
}

impl TaskTool {
    #[must_use]
    pub fn new(provider: Arc<dyn SubagentProvider>) -> Self {
        Self {
            providers: Arc::new(SubagentProviderRegistry::new("in-process", provider)),
            agents: Arc::new(AgentCatalog::builtins()),
        }
    }

    #[must_use]
    pub fn with_catalog(provider: Arc<dyn SubagentProvider>, agents: Arc<AgentCatalog>) -> Self {
        Self {
            providers: Arc::new(SubagentProviderRegistry::new("in-process", provider)),
            agents,
        }
    }

    #[must_use]
    pub fn with_registry(
        providers: Arc<SubagentProviderRegistry>,
        agents: Arc<AgentCatalog>,
    ) -> Self {
        Self { providers, agents }
    }
}

impl Tool for TaskTool {
    fn spec(&self) -> ToolSpec {
        let mut description = String::from(
            "Delegate a task to a subagent with its own session. In-process presets may be read-only or scoped to workspace writes and allowed shell prefixes; other providers run an isolated child.",
        );
        let names = self
            .agents
            .presets()
            .iter()
            .map(|preset| preset.name.clone())
            .collect::<Vec<_>>();
        if !names.is_empty() {
            description.push_str(" Agent types: ");
            description.push_str(&self.agents.render_catalog());
            description.push('.');
        }
        let providers = self.providers.names();
        if providers.len() > 1 || providers.first().is_some_and(|name| name != "in-process") {
            description.push_str(" Providers: ");
            description.push_str(&providers.join(", "));
            description.push('.');
        }
        ToolSpec::new(
            ToolSchema::new(
                "task",
                description,
                json!({
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "prompt": {
                            "type": "string",
                            "description": "The task for the subagent. Available tools depend on the selected agent preset."
                        },
                        "name": {
                            "type": "string",
                            "description": "Optional 1-32 character lowercase label for the subagent."
                        },
                        "agent": {
                            "type": "string",
                            "enum": names,
                            "description": "Agent preset name; defaults to explore."
                        },
                        "provider": {
                            "type": "string",
                            "enum": self.providers.names(),
                            "description": "Subagent provider; defaults to in-process."
                        },
                        "wait": {
                            "type": "boolean",
                            "description": "Wait for the result (default true). Set false to run in the background and receive a task notification."
                        },
                        "model": {
                            "type": "string",
                            "description": "Optional model override for this subagent."
                        },
                        "cwd": {
                            "type": "string",
                            "description": "Optional working directory override for this subagent. Mutually exclusive with isolation: \"worktree\"."
                        },
                        "isolation": {
                            "type": "string",
                            "enum": ["worktree"],
                            "description": "Isolation mode. \"worktree\" runs the subagent in a temporary git worktree."
                        },
                        "output_schema": {
                            "type": "object",
                            "description": "Object-rooted JSON Schema the child's final message must parse into. The provider validates the schema and the result."
                        },
                        "max_depth": {
                            "type": "integer",
                            "minimum": 0,
                            "description": "Absolute delegation-depth cap for this child when the provider supports it."
                        }
                    },
                    "required": ["prompt"]
                }),
            ),
            false,
        )
        .with_capabilities(ToolCapabilities {
            read_only: false,
            concurrency_safe: true,
            destructive: false,
            open_world: false,
        })
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> futures_util::future::BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let prompt = input
                .get("prompt")
                .and_then(Value::as_str)
                .ok_or_else(|| ToolError::new("task requires a string 'prompt' field"))?
                .to_string();
            let name = input
                .get("name")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            let explicit_agent = input
                .get("agent")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty());
            let provider_name = input
                .get("provider")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(ToString::to_string);
            let provider = self
                .providers
                .resolve(provider_name.as_deref())
                .map_err(|error| {
                    ToolError::new(error.to_string()).with_code(ErrorCode::InvalidArguments)
                })?;
            let capabilities = provider.capabilities();
            let preset = if capabilities.agent_preset {
                match explicit_agent {
                    Some(agent) => Some(self.agents.get(agent).cloned().ok_or_else(|| {
                        ToolError::new(format!(
                            "unknown agent preset: {agent}; available: {}",
                            self.agents.render_catalog()
                        ))
                        .with_code(ErrorCode::InvalidArguments)
                    })?),
                    None => self.agents.get(DEFAULT_PRESET).cloned(),
                }
            } else {
                if let Some(agent) = explicit_agent {
                    return Err(ToolError::new(format!(
                        "this subagent provider does not support the agent preset: {agent}"
                    ))
                    .with_code(ErrorCode::InvalidArguments));
                }
                None
            };
            let output_schema = input.get("output_schema").cloned();
            if let Some(schema) = &output_schema {
                validate_object_schema(schema).map_err(|error| {
                    ToolError::new(format!("invalid output schema: {error}"))
                        .with_code(ErrorCode::InvalidArguments)
                })?;
                if !capabilities.output_schema {
                    return Err(ToolError::new(
                        "this subagent provider does not support output schemas",
                    )
                    .with_code(ErrorCode::InvalidArguments));
                }
            }
            let max_depth = input
                .get("max_depth")
                .and_then(Value::as_u64)
                .map(|depth| u32::try_from(depth).unwrap_or(u32::MAX));
            if max_depth.is_some() && !capabilities.depth_limit {
                return Err(
                    ToolError::new("this subagent provider does not support depth limits")
                        .with_code(ErrorCode::InvalidArguments),
                );
            }
            let agent_type = preset.as_ref().map(|preset| preset.name.clone());
            let wait = input.get("wait").and_then(Value::as_bool).unwrap_or(true);
            let model = input
                .get("model")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|model| !model.is_empty())
                .map(ToString::to_string);
            let cwd_override = input
                .get("cwd")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|cwd| !cwd.is_empty())
                .map(PathBuf::from);
            let isolation = match input.get("isolation") {
                None | Some(Value::Null) => None,
                Some(Value::String(mode)) if mode == "worktree" => {
                    Some(SubagentIsolation::Worktree)
                }
                Some(other) => {
                    return Err(ToolError::new(format!(
                        "unsupported isolation mode: {other}; expected \"worktree\""
                    ))
                    .with_code(ErrorCode::InvalidArguments));
                }
            };
            if cwd_override.is_some() && isolation.is_some() {
                return Err(ToolError::new(
                    "cwd and isolation: \"worktree\" are mutually exclusive",
                )
                .with_code(ErrorCode::InvalidArguments));
            }
            let cwd = cwd_override.map_or_else(
                || context.cwd.clone(),
                |path| {
                    if path.is_absolute() {
                        path
                    } else {
                        context.cwd.join(path)
                    }
                },
            );
            let request = SubagentStartRequest {
                prompt,
                name,
                preset,
                delivery: if wait {
                    Delivery::Caller
                } else {
                    Delivery::Parent
                },
                cancel: context.cancel.clone(),
                cwd: Some(cwd),
                output_schema,
                max_depth,
                model,
                isolation,
            };
            let run = provider
                .start(request)
                .await
                .map_err(|error| ToolError::new(error.to_string()).with_code(error.code()))?;
            if !wait {
                let text = format!(
                    "Subagent \"{}\" started in the background (session {}). Its completion will arrive as a task notification.",
                    run.name, run.child_id
                );
                let mut result = ToolResult::text(context.call_id, text, false);
                result.meta = Some(json!({
                    "subagent": {
                        "id": run.child_id,
                        "name": run.name,
                        "agent": agent_type,
                        "status": "running",
                    }
                }));
                return Ok(result);
            }
            let result = run.result.await.map_err(|_| {
                ToolError::new("subagent result channel closed")
                    .with_code(ErrorCode::SubagentFailed)
            })?;
            let mut tool_result = if result.stop_reason.is_completed() {
                let output = if let Some(structured) = &result.structured {
                    serde_json::to_string_pretty(structured).unwrap_or_default()
                } else if result.output.trim().is_empty() {
                    "(subagent returned no closing message)".to_string()
                } else {
                    truncate(&result.output, MAX_RESULT_CHARS)
                };
                let mut tool_result = ToolResult::text(context.call_id, output, false);
                tool_result.canonical = result.structured.clone();
                tool_result
            } else {
                let (code, message) = match &result.stop_reason {
                    SubagentStopReason::Aborted => {
                        (ErrorCode::Aborted, "subagent was stopped".to_string())
                    }
                    SubagentStopReason::Error { code, message } => (*code, message.clone()),
                    SubagentStopReason::Blocked(reason) => {
                        (ErrorCode::SubagentBlocked, reason.clone())
                    }
                    SubagentStopReason::MaxTokens | SubagentStopReason::MaxTurns => {
                        let partial = truncate(&result.output, MAX_RESULT_CHARS);
                        let message = if partial.trim().is_empty() {
                            "subagent stopped at a step or output limit".to_string()
                        } else {
                            format!(
                                "subagent stopped at a step or output limit\n\nPartial output:\n{partial}"
                            )
                        };
                        (ErrorCode::SubagentLimit, message)
                    }
                    SubagentStopReason::Completed => unreachable!(),
                };
                ToolResult::error(context.call_id, code, message)
            };
            tool_result.meta = Some(json!({
                "subagent": {
                    "id": result.child_id,
                    "name": result.name,
                    "agent": agent_type,
                    "status": result.stop_reason.label(),
                    "output": truncate(&result.output, MAX_RESULT_CHARS),
                    "structured": result.structured,
                    "usage": result.usage,
                    "tool_uses": result.tool_uses,
                    "duration_ms": result.duration.as_millis(),
                }
            }));
            Ok(tool_result)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct RecordingFactory {
        seen: Mutex<Vec<String>>,
    }

    impl ChildFactory for RecordingFactory {
        fn create(
            &self,
            parent: &SessionHeader,
            _depth: u32,
            _preset: Option<&AgentPreset>,
        ) -> Result<ChildSession, SubagentError> {
            self.seen
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(parent.cwd.clone());
            Err(SubagentError::Invalid("recording only".to_string()))
        }
    }

    #[test]
    fn recovery_notice_has_a_stable_message_id() {
        let id = SessionId::new();
        let view = SubagentTaskView {
            id,
            name: "scout".to_string(),
            run_seq: 1,
            prompt: "inspect".to_string(),
            status: SubagentTaskStatus::Completed,
            output: "done".to_string(),
            usage: TokenUsage::default(),
            tool_uses: 1,
            duration_ms: 25,
            last_activity: None,
            recent_tools: Vec::new(),
            interrupted: false,
        };
        let message = recovery_notice(&view);
        assert_eq!(
            message.id,
            MessageId::from_seed(format!("subagent-notice:{id}:1"))
        );
        assert!(message.text().contains(&id.to_string()));
    }

    #[tokio::test]
    async fn children_start_in_the_live_parent_directory() {
        let factory = Arc::new(RecordingFactory::default());
        let provider = InProcessSubagentProvider::new(
            factory.clone(),
            SessionHeader::new("E:/origin"),
            Arc::new(Mutex::new(aox_agent::Inbox::new())),
            1,
            2,
        );
        provider.set_working_directory("E:/origin/sub");
        let request = SubagentStartRequest {
            prompt: "work".to_string(),
            name: None,
            preset: None,
            delivery: Delivery::Parent,
            cancel: CancellationToken::new(),
            cwd: None,
            output_schema: None,
            max_depth: None,
            model: None,
            isolation: None,
        };
        assert!(provider.start(request).await.is_err());
        let seen = factory
            .seen
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        assert_eq!(seen, vec!["E:/origin/sub".to_string()]);
    }

    #[test]
    fn schema_prompt_fence_stripping_and_preview_behave_consistently() {
        let schema = json!({
            "type": "object",
            "properties": {"ok": {"type": "boolean"}},
            "required": ["ok"]
        });
        let injected = build_schema_prompt("Inspect repo", &schema);
        assert!(
            injected.contains("<output-schema-requirement>"),
            "{injected}"
        );
        assert!(injected.contains("Output raw JSON only"), "{injected}");

        let fenced = "```json\n{\"ok\": true}\n```";
        assert_eq!(parse_structured_json(fenced).unwrap(), json!({"ok": true}));

        let prose_plus_fence = "Here are the findings:\n```json\n{\"ok\": false}\n```";
        assert_eq!(
            parse_structured_json(prose_plus_fence).unwrap(),
            json!({"ok": false})
        );

        let err = parse_structured_json("## Findings\nNot JSON").unwrap_err();
        let preview = raw_output_preview("## Findings\nNot JSON");
        assert!(preview.contains("## Findings"), "{err}");
    }
}
