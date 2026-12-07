//! Tool contracts, registry, pipeline, scheduler, and result governance.
#![forbid(unsafe_code)]

mod file_state;
mod pipeline;
mod scheduler;
mod schema;
mod search;
mod spill;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use aox_sandbox::{NetworkPolicy, ReadPolicy, SandboxMode};
use aox_types::{
    AttachmentError, ErrorCode, FileAttachmentRef, GoalAuthority, GoalBlockReason, GoalError,
    GoalMutation, GoalRef, GoalView, ImageAttachmentRef, JobError, JobId, JobKillOutcome, JobRead,
    JobView, PermissionDecision, PermissionMode, QuestionOutcome, ScheduleCreateRequest,
    ScheduleError, ScheduleId, SchedulePatch, ScheduleView, SessionId, ToolCallId, ToolResult,
    ToolSchema, TurnId, UserQuestionRequest,
};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
pub use tokio_util::sync::CancellationToken;

pub use file_state::{
    digest_bytes, digest_file, FileReadRecord, FileState, FileStateError, SharedFileState,
    MAX_FILE_STATE_ENTRIES,
};
pub use pipeline::{
    PostToolDecision, PreToolDecision, ToolCallView, ToolGuard, ToolPipeline, ToolPostHook,
    ToolPreHook,
};
pub use scheduler::{ToolInvocation, ToolScheduler};
pub use search::{LoadToolsTool, ToolAdmission, ToolSearchTool, MAX_SEARCH_RESULTS};
pub use spill::{
    ContentReplacementState, SpillError, SpillOutcome, SpillPolicy, ToolResultSpiller,
    DEFAULT_AGGREGATE_BUDGET, DEFAULT_PREVIEW_BYTES, DEFAULT_RESULT_THRESHOLD,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ToolCapabilities {
    pub read_only: bool,
    pub concurrency_safe: bool,
    pub destructive: bool,
    pub open_world: bool,
}

impl Default for ToolCapabilities {
    fn default() -> Self {
        Self {
            read_only: false,
            concurrency_safe: false,
            destructive: true,
            open_world: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum InterruptBehavior {
    /// Cancel the running tool when the turn is interrupted.
    #[default]
    Cancel,
    /// Let the tool finish before the turn ends.
    Wait,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolSpec {
    pub schema: ToolSchema,
    pub capabilities: ToolCapabilities,
    pub interrupt_behavior: InterruptBehavior,
    /// Maximum model-visible result size before spill.
    pub max_result_size: usize,
    /// Keywords used by deferred tool search; deferred tools stay hidden
    /// until searched.
    pub search_hint: Option<String>,
    pub deferred: bool,
}

impl ToolSpec {
    #[must_use]
    pub fn new(schema: ToolSchema, concurrency_safe: bool) -> Self {
        Self {
            schema,
            capabilities: ToolCapabilities {
                concurrency_safe,
                ..ToolCapabilities::default()
            },
            interrupt_behavior: InterruptBehavior::Cancel,
            max_result_size: DEFAULT_RESULT_THRESHOLD,
            search_hint: None,
            deferred: false,
        }
    }

    #[must_use]
    pub fn with_capabilities(mut self, capabilities: ToolCapabilities) -> Self {
        self.capabilities = capabilities;
        self
    }

    #[must_use]
    pub fn with_output_schema(mut self, output: Value) -> Self {
        self.schema.output = output;
        self
    }

    #[must_use]
    pub fn with_interrupt_behavior(mut self, behavior: InterruptBehavior) -> Self {
        self.interrupt_behavior = behavior;
        self
    }

    #[must_use]
    pub fn with_max_result_size(mut self, max: usize) -> Self {
        self.max_result_size = max;
        self
    }

    #[must_use]
    pub fn with_search_hint(mut self, hint: impl Into<String>) -> Self {
        self.search_hint = Some(hint.into());
        self
    }

    #[must_use]
    pub fn deferred(mut self) -> Self {
        self.deferred = true;
        self
    }
}

/// One progress update from a running tool. Progress is ephemeral: it is
/// delivered to the host as it happens and never enters the session log.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ToolProgress {
    pub call_id: ToolCallId,
    pub tool: String,
    pub message: String,
}

pub type ToolProgressObserver = Arc<dyn Fn(ToolProgress) + Send + Sync>;

/// Host-owned answerer for structured user questions. The gate blocks until an
/// answer, cancellation, or unavailability; it never synthesizes an answer.
pub trait QuestionGate: Send + Sync + std::fmt::Debug {
    fn ask<'a>(
        &'a self,
        request: &'a UserQuestionRequest,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, QuestionOutcome>;
}

#[derive(Clone, Default)]
struct ProgressSink(Option<ToolProgressObserver>);

impl std::fmt::Debug for ProgressSink {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_tuple("ProgressSink")
            .field(&self.0.is_some())
            .finish()
    }
}

#[derive(Clone, Debug)]
pub struct ToolContext {
    pub call_id: ToolCallId,
    pub tool_name: String,
    /// The open turn that dispatched this call, when one is known.
    pub turn: Option<TurnId>,
    pub cwd: PathBuf,
    pub workspace: PathBuf,
    /// Extra directories granted the same access as the workspace.
    pub additional_roots: Vec<PathBuf>,
    pub sandbox_mode: SandboxMode,
    /// The permission mode at dispatch time. Tools that exist only in one mode
    /// check it here as well as in `is_active`.
    pub permission_mode: PermissionMode,
    /// The owning session, for sandbox audit and per-session backend state.
    pub session_id: Option<SessionId>,
    pub sandbox_read: ReadPolicy,
    pub sandbox_network: NetworkPolicy,
    pub cancel: CancellationToken,
    pub file_state: SharedFileState,
    /// The host answerer for `ask_user`. Absent means no answerer is attached.
    pub question_gate: Option<Arc<dyn QuestionGate>>,
    /// The host goal service. Absent means goal tools fail closed.
    pub goal_control: Option<Arc<dyn GoalControl>>,
    /// The host background-job service. Absent means background work and the
    /// job tools are unavailable.
    pub job_control: Option<Arc<dyn JobControl>>,
    /// The host durable-schedule service. Absent means schedule tools are
    /// unavailable.
    pub schedule_control: Option<Arc<dyn ScheduleControl>>,
    /// The host content-addressed attachment sink. Tools that receive images
    /// store them here instead of logging inline bytes.
    pub attachment_sink: Option<Arc<dyn AttachmentSink>>,
    /// The host file-history sink. Mutating text tools record the prior bytes.
    pub file_history: Option<Arc<dyn FileHistorySink>>,
    /// Authority observed in the open turn for goal mutations.
    pub goal_authority: GoalAuthority,
    /// Optional durable persistence hook for goal mutations.
    pub goal_change_sink: Option<Arc<dyn GoalChangeSink>>,
    progress: ProgressSink,
}

impl ToolContext {
    #[must_use]
    pub fn new(call_id: ToolCallId, cwd: impl Into<PathBuf>) -> Self {
        let cwd = cwd.into();
        let cwd = cwd.canonicalize().unwrap_or(cwd);
        Self {
            call_id,
            tool_name: String::new(),
            turn: None,
            workspace: cwd.clone(),
            cwd,
            additional_roots: Vec::new(),
            sandbox_mode: SandboxMode::WorkspaceWrite,
            permission_mode: PermissionMode::Auto,
            session_id: None,
            sandbox_read: ReadPolicy::Unrestricted,
            sandbox_network: NetworkPolicy::Unconfined,
            cancel: CancellationToken::new(),
            file_state: Arc::new(std::sync::Mutex::new(FileState::new())),
            question_gate: None,
            goal_control: None,
            job_control: None,
            schedule_control: None,
            attachment_sink: None,
            file_history: None,
            goal_authority: GoalAuthority::None,
            goal_change_sink: None,
            progress: ProgressSink::default(),
        }
    }

    #[must_use]
    pub fn with_tool_name(mut self, name: impl Into<String>) -> Self {
        self.tool_name = name.into();
        self
    }

    #[must_use]
    pub fn with_progress(mut self, observer: ToolProgressObserver) -> Self {
        self.progress = ProgressSink(Some(observer));
        self
    }

    /// Reports progress for this call. Without a host observer this is a
    /// no-op, so tools can call it unconditionally. Progress is diagnostic
    /// text, so it is redacted before any observer sees it.
    pub fn report_progress(&self, message: impl Into<String>) {
        if let Some(observer) = &self.progress.0 {
            let message = message.into();
            observer(ToolProgress {
                call_id: self.call_id.clone(),
                tool: self.tool_name.clone(),
                message: aox_types::redact_secrets(&message),
            });
        }
    }

    #[must_use]
    pub fn with_workspace(mut self, workspace: impl Into<PathBuf>) -> Self {
        self.workspace = workspace.into();
        self
    }

    #[must_use]
    pub fn with_additional_roots(mut self, roots: Vec<PathBuf>) -> Self {
        self.additional_roots = roots;
        self
    }

    #[must_use]
    pub fn with_sandbox_mode(mut self, mode: SandboxMode) -> Self {
        self.sandbox_mode = mode;
        self
    }

    #[must_use]
    pub fn with_permission_mode(mut self, mode: PermissionMode) -> Self {
        self.permission_mode = mode;
        self
    }

    #[must_use]
    pub fn with_session_id(mut self, session: SessionId) -> Self {
        self.session_id = Some(session);
        self
    }

    #[must_use]
    pub fn with_turn(mut self, turn: TurnId) -> Self {
        self.turn = Some(turn);
        self
    }

    #[must_use]
    pub fn with_sandbox_read(mut self, read: ReadPolicy) -> Self {
        self.sandbox_read = read;
        self
    }

    #[must_use]
    pub fn with_sandbox_network(mut self, network: NetworkPolicy) -> Self {
        self.sandbox_network = network;
        self
    }

    #[must_use]
    pub fn with_cancel(mut self, cancel: CancellationToken) -> Self {
        self.cancel = cancel;
        self
    }

    #[must_use]
    pub fn with_file_state(mut self, file_state: SharedFileState) -> Self {
        self.file_state = file_state;
        self
    }

    #[must_use]
    pub fn with_question_gate(mut self, gate: Arc<dyn QuestionGate>) -> Self {
        self.question_gate = Some(gate);
        self
    }

    #[must_use]
    pub fn with_goal_control(mut self, control: Arc<dyn GoalControl>) -> Self {
        self.goal_control = Some(control);
        self
    }

    #[must_use]
    pub fn with_job_control(mut self, control: Arc<dyn JobControl>) -> Self {
        self.job_control = Some(control);
        self
    }

    #[must_use]
    pub fn with_schedule_control(mut self, control: Arc<dyn ScheduleControl>) -> Self {
        self.schedule_control = Some(control);
        self
    }

    #[must_use]
    pub fn with_attachment_sink(mut self, sink: Arc<dyn AttachmentSink>) -> Self {
        self.attachment_sink = Some(sink);
        self
    }

    #[must_use]
    pub fn with_file_history(mut self, sink: Arc<dyn FileHistorySink>) -> Self {
        self.file_history = Some(sink);
        self
    }

    #[must_use]
    pub fn with_goal_authority(mut self, authority: GoalAuthority) -> Self {
        self.goal_authority = authority;
        self
    }

    #[must_use]
    pub fn with_goal_change_sink(mut self, sink: Arc<dyn GoalChangeSink>) -> Self {
        self.goal_change_sink = Some(sink);
        self
    }
}

#[derive(Clone, Debug)]
pub struct ToolScopeContext {
    pub cwd: PathBuf,
    pub workspace: PathBuf,
    pub sandbox_mode: SandboxMode,
    pub permission_mode: PermissionMode,
    /// Whether the owning agent has a goal service attached.
    pub goal_available: bool,
    /// Whether the owning agent has a background-job service attached.
    pub jobs_available: bool,
    /// Whether the owning agent has a durable-schedule service attached.
    pub schedules_available: bool,
    /// Whether the owning agent has an interactive question gate attached.
    pub question_available: bool,
}

impl ToolScopeContext {
    #[must_use]
    pub fn new(cwd: impl Into<PathBuf>) -> Self {
        let cwd = cwd.into();
        Self {
            workspace: cwd.clone(),
            cwd,
            sandbox_mode: SandboxMode::WorkspaceWrite,
            permission_mode: PermissionMode::Auto,
            goal_available: false,
            jobs_available: false,
            schedules_available: false,
            question_available: true,
        }
    }

    #[must_use]
    pub fn with_jobs_available(mut self, available: bool) -> Self {
        self.jobs_available = available;
        self
    }

    #[must_use]
    pub fn with_schedules_available(mut self, available: bool) -> Self {
        self.schedules_available = available;
        self
    }

    #[must_use]
    pub fn with_workspace(mut self, workspace: impl Into<PathBuf>) -> Self {
        self.workspace = workspace.into();
        self
    }

    #[must_use]
    pub fn with_permission_mode(mut self, mode: PermissionMode) -> Self {
        self.permission_mode = mode;
        self
    }

    #[must_use]
    pub fn with_goal_available(mut self, available: bool) -> Self {
        self.goal_available = available;
        self
    }

    #[must_use]
    pub fn with_question_available(mut self, available: bool) -> Self {
        self.question_available = available;
        self
    }
}

/// Host goal service behind the model-facing goal tools. A tool receives the
/// exact live service; mutations update its view and return the durable change
/// the agent appends.
/// One process a background-job service should start. The shell resolves the
/// sandbox argv and the environment before the job is registered, so policy
/// and confinement are fixed at start.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JobRequest {
    pub kind: String,
    pub label: String,
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(OsString, OsString)>,
}

/// The host background-job service behind the shell's `run_in_background` and
/// the `job_output`, `job_list`, and `job_kill` tools.
pub trait JobControl: Send + Sync + std::fmt::Debug {
    fn start(&self, request: JobRequest) -> Result<JobView, JobError>;
    /// Starts a command whose caller is already waiting for settlement, so
    /// fast completions must not emit background notices or consume the cursor.
    fn start_foreground(&self, request: JobRequest) -> Result<JobView, JobError> {
        self.start(request)
    }
    fn get(&self, id: JobId) -> Result<JobView, JobError>;
    fn list(&self) -> Vec<JobView>;
    /// Consumes the output appended since the previous read.
    fn read(&self, id: JobId) -> Result<JobRead, JobError>;
    /// Blocks until settlement or the timeout, without cancelling the job.
    fn wait(&self, id: JobId, timeout: Duration) -> Result<JobView, JobError>;
    fn kill(&self, id: JobId, reason: Option<&str>) -> Result<JobKillOutcome, JobError>;

    /// Forgets a settled job whose result was already returned inline.
    fn remove(&self, _id: JobId) -> Result<(), JobError> {
        Err(JobError::new(
            ErrorCode::JobUnavailable,
            "this job service cannot forget records",
        ))
    }
}

/// The pre-write state of a file. `Unavailable` records that the file exists
/// but its bytes could not be captured, so a rewind must refuse it rather than
/// treat it as absent and delete it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileSnapshot<'a> {
    Absent,
    Bytes(&'a [u8]),
    Unavailable,
}

/// Captures a file's bytes before a mutating tool changes it.
pub trait FileHistorySink: Send + Sync + std::fmt::Debug {
    fn record(&self, turn: Option<TurnId>, path: &Path, before: FileSnapshot<'_>);
    /// Records the bytes the tool just wrote, so a later rewind can refuse to
    /// overwrite a file that changed outside AOX.
    fn record_after(&self, turn: Option<TurnId>, path: &Path, after: Option<&[u8]>);
}

/// Host storage for attachments produced by tools, such as images returned by
/// an MCP server. Implementations normalize images and return a durable
/// content-addressed reference.
pub trait AttachmentSink: Send + Sync + std::fmt::Debug {
    fn save_image(
        &self,
        data: &[u8],
        media_type: Option<&str>,
        name: Option<&str>,
    ) -> Result<ImageAttachmentRef, AttachmentError>;
    fn save_file(&self, data: &[u8], name: &str) -> Result<FileAttachmentRef, AttachmentError>;
}

/// The host durable-schedule service behind the model schedule tools and the
/// TUI schedule panel. Actors are the session that submitted a human request;
/// the service resolves a missing target to that session.
pub trait ScheduleControl: Send + Sync + std::fmt::Debug {
    fn create(
        &self,
        request: ScheduleCreateRequest,
        actor: Option<SessionId>,
    ) -> Result<ScheduleView, ScheduleError>;
    fn list(&self) -> Vec<ScheduleView>;
    /// Like [`Self::list`], but reports an unavailable store instead of
    /// returning an empty list.
    fn list_result(&self) -> Result<Vec<ScheduleView>, ScheduleError> {
        Ok(self.list())
    }
    fn view(&self, id: ScheduleId) -> Result<ScheduleView, ScheduleError>;
    fn edit(
        &self,
        id: ScheduleId,
        patch: SchedulePatch,
        expected_updated_at_ms: Option<i64>,
    ) -> Result<ScheduleView, ScheduleError>;
    fn delete(
        &self,
        id: ScheduleId,
        expected_updated_at_ms: Option<i64>,
    ) -> Result<(), ScheduleError>;
    fn set_active(
        &self,
        id: ScheduleId,
        active: bool,
        expected_updated_at_ms: Option<i64>,
    ) -> Result<ScheduleView, ScheduleError>;
    fn run_now(&self, id: ScheduleId) -> Result<ScheduleView, ScheduleError>;
}

pub trait GoalChangeSink: Send + Sync + std::fmt::Debug {
    fn persist(&self, change: &aox_types::GoalChange) -> Result<(), GoalError>;
    fn rollback(&self);
}

pub trait GoalControl: Send + Sync + std::fmt::Debug {
    fn view(&self) -> Option<GoalView>;
    fn create(
        &self,
        objective: &str,
        max_goal_rounds: Option<u32>,
    ) -> Result<GoalMutation, GoalError>;
    fn edit(
        &self,
        reference: GoalRef,
        objective: Option<&str>,
        max_goal_rounds: Option<u32>,
    ) -> Result<GoalMutation, GoalError>;
    fn pause(&self, reference: GoalRef) -> Result<GoalMutation, GoalError>;
    fn resume(&self, reference: GoalRef) -> Result<GoalMutation, GoalError>;
    fn complete(&self, reference: GoalRef) -> Result<GoalMutation, GoalError>;
    fn block(&self, reference: GoalRef, reason: GoalBlockReason)
        -> Result<GoalMutation, GoalError>;
    fn clear(&self, reference: GoalRef) -> Result<GoalMutation, GoalError>;
}

pub trait Tool: Send + Sync {
    fn spec(&self) -> ToolSpec;

    fn is_active(&self, _context: &ToolScopeContext) -> bool {
        true
    }

    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        self.spec().capabilities.concurrency_safe
    }

    /// Whether the tool blocks on a host interaction. At most one interactive
    /// tool runs per step because the host surfaces one pending question.
    fn is_interactive(&self) -> bool {
        false
    }

    fn check_permissions(&self, _input: &Value, _context: &ToolContext) -> PermissionDecision {
        PermissionDecision::Passthrough
    }

    fn finalize_content(&self, result: ToolResult) -> ToolResult {
        result
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>>;
}

#[derive(Default, Clone)]
pub struct ToolRegistry {
    global: BTreeMap<String, Arc<dyn Tool>>,
    scoped: BTreeMap<String, Arc<dyn Tool>>,
    deferred: BTreeSet<String>,
}

impl ToolRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, tool: Arc<dyn Tool>) {
        self.global.insert(tool.spec().schema.name, tool);
    }

    /// Registers a tool whose schema stays hidden until a search admits it.
    pub fn register_deferred(&mut self, tool: Arc<dyn Tool>) {
        let name = tool.spec().schema.name;
        self.deferred.insert(name.clone());
        self.global.insert(name, tool);
    }

    fn is_deferred(&self, spec: &ToolSpec) -> bool {
        spec.deferred || self.deferred.contains(&spec.schema.name)
    }

    pub fn register_scoped(&mut self, tool: Arc<dyn Tool>) {
        self.scoped.insert(tool.spec().schema.name, tool);
    }

    pub fn clear_scoped(&mut self) {
        self.scoped.clear();
    }

    #[must_use]
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.scoped
            .get(name)
            .or_else(|| self.global.get(name))
            .cloned()
    }

    #[must_use]
    pub fn get_for(&self, name: &str, context: &ToolScopeContext) -> Option<Arc<dyn Tool>> {
        self.get(name).filter(|tool| tool.is_active(context))
    }

    #[must_use]
    pub fn specs(&self) -> Vec<ToolSchema> {
        self.names()
            .into_iter()
            .filter_map(|name| self.get(name).map(|tool| tool.spec().schema))
            .collect()
    }

    #[must_use]
    pub fn specs_for(&self, context: &ToolScopeContext) -> Vec<ToolSchema> {
        self.names()
            .into_iter()
            .filter_map(|name| self.get(name))
            .filter(|tool| tool.is_active(context))
            .map(|tool| tool.spec().schema)
            .collect()
    }

    /// Every registered spec, including deferred tools; used to build the
    /// search tool's catalog.
    #[must_use]
    pub fn all_specs(&self) -> Vec<ToolSpec> {
        self.names()
            .into_iter()
            .filter_map(|name| self.get(name))
            .map(|tool| {
                let mut spec = tool.spec();
                if self.deferred.contains(&spec.schema.name) {
                    spec.deferred = true;
                }
                spec
            })
            .collect()
    }

    /// The per-step admitted schema set. A deferred tool is included only
    /// after a search admitted it.
    #[must_use]
    pub fn specs_for_admitted(
        &self,
        context: &ToolScopeContext,
        admission: &ToolAdmission,
    ) -> Vec<ToolSchema> {
        self.names()
            .into_iter()
            .filter_map(|name| self.get(name))
            .filter(|tool| tool.is_active(context))
            .filter(|tool| {
                let spec = tool.spec();
                !self.is_deferred(&spec) || admission.is_admitted(&spec.schema.name)
            })
            .map(|tool| tool.spec().schema)
            .collect()
    }

    /// Dispatch-side check matching `specs_for_admitted`.
    #[must_use]
    pub fn get_admitted_for(
        &self,
        name: &str,
        context: &ToolScopeContext,
        admission: &ToolAdmission,
    ) -> Option<Arc<dyn Tool>> {
        self.get_for(name, context).filter(|tool| {
            let spec = tool.spec();
            !self.is_deferred(&spec) || admission.is_admitted(&spec.schema.name)
        })
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.global.is_empty() && self.scoped.is_empty()
    }

    pub fn restrict(
        &self,
        allow: Option<&[&str]>,
        deny: &[&str],
    ) -> Result<Self, ToolRegistryError> {
        let known = self.names();
        if let Some(allow) = allow {
            for name in allow {
                if !known.contains(*name) {
                    return Err(ToolRegistryError::UnknownTool((*name).to_string()));
                }
            }
        }
        for name in deny {
            if !known.contains(*name) {
                return Err(ToolRegistryError::UnknownTool((*name).to_string()));
            }
        }
        let allow = allow.map(|names| names.iter().copied().collect::<BTreeSet<_>>());
        let deny = deny.iter().copied().collect::<BTreeSet<_>>();
        let keep = |name: &String| match &allow {
            Some(allow) => allow.contains(name.as_str()) && !deny.contains(name.as_str()),
            None => !deny.contains(name.as_str()),
        };
        let global = self
            .global
            .iter()
            .filter(|(name, _)| keep(name))
            .map(|(name, tool)| (name.clone(), tool.clone()))
            .collect();
        let scoped = self
            .scoped
            .iter()
            .filter(|(name, _)| keep(name))
            .map(|(name, tool)| (name.clone(), tool.clone()))
            .collect();
        let deferred = self
            .deferred
            .iter()
            .filter(|name| keep(name))
            .cloned()
            .collect();
        Ok(Self {
            global,
            scoped,
            deferred,
        })
    }

    #[must_use]
    pub fn names(&self) -> BTreeSet<&str> {
        self.global
            .keys()
            .chain(self.scoped.keys())
            .map(String::as_str)
            .collect()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ToolRegistryError {
    #[error("unknown tool: {0}")]
    UnknownTool(String),
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct ToolError {
    pub code: ErrorCode,
    pub message: String,
    pub retryable: bool,
}

impl ToolError {
    #[must_use]
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            code: ErrorCode::ToolError,
            message: message.into(),
            retryable: false,
        }
    }

    #[must_use]
    pub fn with_code(mut self, code: ErrorCode) -> Self {
        self.code = code;
        self
    }

    #[must_use]
    pub fn retryable(mut self) -> Self {
        self.retryable = true;
        self
    }
}

#[derive(Debug, Default)]
pub struct EchoTool;

impl Tool for EchoTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec::new(
            ToolSchema::new(
                "echo",
                "Echo the provided text back.",
                json!({
                    "type": "object",
                    "properties": {"text": {"type": "string"}},
                    "required": ["text"],
                    "additionalProperties": false
                }),
            ),
            true,
        )
        .with_capabilities(ToolCapabilities {
            read_only: true,
            concurrency_safe: true,
            destructive: false,
            open_world: false,
        })
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let text = input
                .get("text")
                .and_then(Value::as_str)
                .ok_or_else(|| ToolError::new("echo requires a string 'text' field"))?;
            Ok(ToolResult::text(context.call_id, text, false))
        })
    }
}
