//! Turn/step agent loop, inbox, cancellation, and tool orchestration.
#![forbid(unsafe_code)]

mod attachments;
mod budget;
mod inbox;
mod memory;
mod step_inbox;
mod workspace;

use workspace::WorkspaceRecorder;

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime};

use aox_attachment::AttachmentStore;
use aox_compact::{
    checkpoint_blocks, context_tokens, estimate_message, last_usage_anchor, static_tokens,
    summary_from_blocks, summary_request, CompactionPolicy, CompactionProvider, ContextEstimator,
    StandardCompaction, MAX_CONSECUTIVE_FAILURES,
};
use aox_llm::{
    collect_stream_with, finalize_collected, Assembler, CollectionFailure, FinishReason,
    LlmAdapter, LlmError, ModelRequest, StreamChunk,
};
use aox_memory::{LocalMemory, MemoryProvider};
use aox_policy::{
    session_rule, suggest_rule, ApprovalService, Policy, PolicyRequest, PolicyToolCapabilities,
};
use aox_prompt::{
    render_context_snapshot, tool_set_change_message, ContextInput, ContextItem, ContextRegistry,
    ContextSnapshotMode, ContextSource, PromptFacts, PromptProvider, StandardPrompt,
    ToolHistoryProjection, DEFAULT_CONTEXT_BUDGET,
};
use aox_sandbox::{NetworkPolicy, ReadPolicy, SandboxMode};
use aox_session::{
    normalize_for_request, text_digest, ContextItemKind, ContextItemRecord, NewSessionEvent,
    RequestAssembler, RequestContext, RequestHeader, RequestHeaderReason, SessionEvent,
    SessionEventData, SessionHeader, SessionOrigin, StoreError, StreamRecord, StreamRecordKind,
    SurfaceCache, SurfaceRow, ToolSetChange, TurnEndReason,
};
use aox_tools::{
    ContentReplacementState, FileState, GoalControl, JobControl, PreToolDecision, QuestionGate,
    ScheduleControl, SharedFileState, ToolCallView, ToolContext, ToolError, ToolInvocation,
    ToolPipeline, ToolRegistry, ToolResultSpiller, ToolScheduler, ToolScopeContext,
};
use aox_types::{
    display_path, redact_secrets, AbortReason, ApiErrorClass, ApprovalOutcome, ApprovalRequest,
    ContentBlock, ErrorCode, GoalAuthority, GoalChange, Message, MessageKey, MessageRole,
    MessageSource, PermissionDecision, PermissionMode, PresentedFile, StepId, TodoItem, ToolCallId,
    ToolResult, ToolSchema, TurnId, EXIT_PLAN_MODE_TOOL,
};
use futures_util::{pin_mut, StreamExt};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

pub use inbox::Inbox;
pub use memory::MemorySession;
pub use step_inbox::{LocalStepInbox, StepInbox};

/// Plugin source of the single meta user message that carries the durable
/// context snapshot.
pub const CONTEXT_SNAPSHOT_SOURCE: &str = "aox.context.snapshot";

/// Plugin source of the post-compaction reminder that re-states invoked skill
/// instructions. The `aox.context.` prefix keeps it out of client transcripts.
pub const INVOKED_SKILLS_SOURCE: &str = "aox.context.skills";

const MAX_INVOKED_SKILLS: usize = 16;
const MAX_INVOKED_SKILL_CHARS: usize = 8_000;
const MAX_INVOKED_SKILLS_CHARS: usize = 32_000;
const MAX_SKILL_ALLOWED_TOOLS: usize = 32;
const MAX_HOOK_CONTEXT_CHARS: usize = 16_000;
const MAX_HOOK_ASYNC_INJECTIONS: usize = 8;
const MAX_WATCHED_FILES: usize = 64;
const HOOK_PROMPT_SYSTEM: &str = "You evaluate a lifecycle hook condition. Respond with only a JSON object: {\"ok\": true} when the condition is met, or {\"ok\": false, \"reason\": \"short reason\"} otherwise. Do not use tools.";
const SESSION_START_MARKER: &str = "hook_session_start";
const HOOK_CONTEXT_SOURCE: &str = "aox.context.hook";

/// Model-visible notice appended when the user approves leaving plan mode.
const PLAN_APPROVED_MESSAGE: &str = "Plan mode is off. The user approved the plan shown in the previous tool result; start implementing it now. Do not repeat the plan or ask for approval again.";

/// A content block type a provider route rejected as unsupported. The block
/// stays in the session log, but later requests degrade it to text or drop it
/// instead of replaying a request that always fails.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum UnsupportedContent {
    Document,
    Image,
    Thinking,
}

impl UnsupportedContent {
    fn from_error(message: &str) -> Option<Self> {
        let message = message.to_ascii_lowercase();
        let rejects_block = message.contains("unsupported content block")
            || message.contains("unsupported content type")
            || message.contains("unsupported block type")
            || message.contains("content block is not supported")
            || message.contains("invalid content block")
            || message.contains("does not support this content")
            || ((message.contains("document") || message.contains("image"))
                && (message.contains("not supported") || message.contains("unsupported")));
        // A stale signature from another route cannot be repaired; dropping
        // the reasoning blocks is the only way to continue the conversation.
        if message.contains("signature") && message.contains("thinking") {
            return Some(Self::Thinking);
        }
        // PDF failures are not phrased as an unsupported block type, but the
        // stored document is still the reason every replay fails.
        let document_failure = (message.contains("pdf") || message.contains("document"))
            && (message.contains("page")
                || message.contains("password protected")
                || message.contains("not valid")
                || message.contains("too large")
                || message.contains("maximum")
                || message.contains("size"));
        if document_failure {
            return Some(Self::Document);
        }
        if !rejects_block {
            return None;
        }
        if message.contains("document") {
            Some(Self::Document)
        } else if message.contains("image") {
            Some(Self::Image)
        } else if message.contains("thinking") {
            Some(Self::Thinking)
        } else {
            None
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Document => "document",
            Self::Image => "image",
            Self::Thinking => "thinking",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        match name {
            "document" => Some(Self::Document),
            "image" => Some(Self::Image),
            "thinking" => Some(Self::Thinking),
            _ => None,
        }
    }
}

/// Replaces or drops the blocks a route rejected. Returns whether anything
/// changed, so an error naming a block this request does not carry does not
/// trigger a pointless retry.
fn degrade_unsupported_content(messages: &mut [Message], kind: UnsupportedContent) -> bool {
    let mut changed = false;
    for message in messages {
        let mut content = Vec::with_capacity(message.content.len());
        for block in std::mem::take(&mut message.content) {
            match (kind, block) {
                (UnsupportedContent::Document, ContentBlock::Document { name, .. }) => {
                    changed = true;
                    content.push(ContentBlock::text(format!(
                        "[document {} omitted: the provider rejected document content]",
                        name.as_deref().unwrap_or("attachment")
                    )));
                }
                (
                    UnsupportedContent::Image,
                    ContentBlock::Image { .. } | ContentBlock::ImageRef { .. },
                ) => {
                    changed = true;
                    content.push(ContentBlock::text(
                        "[image omitted: the provider rejected image content]",
                    ));
                }
                (UnsupportedContent::Thinking, ContentBlock::Reasoning { .. }) => {
                    changed = true;
                }
                (_, block) => content.push(block),
            }
        }
        message.content = content;
    }
    changed
}

pub trait AgentSession: Send {
    fn header(&self) -> &SessionHeader;
    fn events(&mut self) -> Result<Vec<SessionEvent>, AgentError>;
    fn append(&mut self, events: &[NewSessionEvent]) -> Result<Vec<SessionEvent>, AgentError>;
    fn flush(&mut self) -> Result<(), AgentError>;

    fn working_directory(&self) -> String {
        self.header().cwd.clone()
    }

    fn additional_directories(&self) -> Vec<String> {
        Vec::new()
    }

    fn set_additional_directories(&mut self, roots: Vec<String>) -> Result<(), AgentError> {
        self.append(&[NewSessionEvent::new(
            SessionEventData::AdditionalDirectoriesChanged { roots },
        )])
        .map(|_| ())
    }

    fn set_working_directory(&mut self, cwd: String) -> Result<(), AgentError> {
        self.append(&[NewSessionEvent::new(
            SessionEventData::WorkingDirectoryChanged { cwd },
        )])
        .map(|_| ())
    }

    fn session_dir(&self) -> Option<PathBuf> {
        None
    }

    /// A thread-safe append path for queue events. It must write to the same
    /// log as `append`, so the core can record inbox splices while a turn owns
    /// the mutable session.
    fn appender(&self) -> Option<Arc<dyn SessionAppender>> {
        None
    }
}

pub trait SessionAppender: Send + Sync {
    fn append(&self, events: &[NewSessionEvent]) -> Result<Vec<SessionEvent>, String>;
}

pub trait TurnInput: Send {
    fn into_message(self) -> Message;
}

impl TurnInput for Message {
    fn into_message(self) -> Message {
        self
    }
}

impl TurnInput for String {
    fn into_message(self) -> Message {
        Message::user(self)
    }
}

impl TurnInput for &str {
    fn into_message(self) -> Message {
        Message::user(self)
    }
}

/// Closed recovery protocol for the step loop. Every recoverable condition
/// maps to one action; `Surface` ends the turn with its typed reason.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecoveryAction {
    /// Prompt overflow: drain staged context, then compact and retry.
    Compact,
    /// Output cap hit at the default budget: retry the same request larger.
    EscalateOutput,
    /// Output cap hit again: ask the model to resume mid-thought.
    ResumeOutput { attempt: u32 },
    /// A stream ended without a finish or another retryable transport error.
    TruncateRetry,
    /// Recovery is unavailable or exhausted.
    Surface,
}

pub const ESCALATED_MAX_OUTPUT_TOKENS: u32 = 64_000;
pub const MAX_OUTPUT_RESUMES: u32 = 3;

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error("session error: {0}")]
    Session(String),
    #[error(transparent)]
    Store(StoreError),
    #[error(transparent)]
    Llm(#[from] LlmError),
    #[error("derive error: {0}")]
    Derive(String),
    #[error("invalid input: {0}")]
    InvalidInput(String),
}

impl AgentError {
    #[must_use]
    pub fn error_code(&self) -> ErrorCode {
        match self {
            Self::Session(_) => ErrorCode::SessionError,
            Self::Store(error) => error.error_code(),
            Self::Llm(error) => error.code,
            Self::Derive(_) => ErrorCode::SessionDerive,
            Self::InvalidInput(_) => ErrorCode::InvalidInput,
        }
    }

    #[must_use]
    pub fn message_key(&self) -> MessageKey {
        self.error_code().message_key()
    }

    /// The provider's own wording stays in the detail; the user-facing code
    /// is the classified condition.
    #[must_use]
    pub fn detail_text(&self) -> String {
        match self {
            Self::Llm(error) => error.message.clone(),
            other => other.to_string(),
        }
    }
}

/// Runtime-adjustable agent options. Changes apply at the next turn or step
/// boundary; an in-flight request keeps the values it started with.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentOptionsPatch {
    pub max_steps: Option<u32>,
    pub max_retries: Option<u32>,
    pub idle_timeout_ms: Option<u64>,
    pub compaction: Option<CompactionPolicy>,
    pub prompt_override: Option<Option<String>>,
    pub sandbox_mode: Option<SandboxMode>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AgentOptionsView {
    pub max_steps: u32,
    pub max_retries: u32,
    pub idle_timeout_ms: u64,
    pub compaction: CompactionPolicy,
    pub prompt_override: Option<String>,
    pub sandbox_mode: SandboxMode,
}

struct RuntimeOptions {
    max_steps: AtomicU32,
    max_retries: AtomicU32,
    idle_timeout_ms: AtomicU64,
    compaction: RwLock<CompactionPolicy>,
    prompt_override: RwLock<Option<String>>,
    sandbox_mode: RwLock<SandboxMode>,
}

impl RuntimeOptions {
    fn from_config(config: &AgentConfig) -> Self {
        Self {
            max_steps: AtomicU32::new(config.max_steps),
            max_retries: AtomicU32::new(config.max_retries),
            idle_timeout_ms: AtomicU64::new(config.idle_timeout.as_millis() as u64),
            compaction: RwLock::new(config.compaction.clone()),
            prompt_override: RwLock::new(config.system_prompt.clone()),
            sandbox_mode: RwLock::new(config.sandbox_mode),
        }
    }

    fn view(&self) -> AgentOptionsView {
        AgentOptionsView {
            max_steps: self.max_steps.load(Ordering::Relaxed),
            max_retries: self.max_retries.load(Ordering::Relaxed),
            idle_timeout_ms: self.idle_timeout_ms.load(Ordering::Relaxed),
            compaction: self
                .compaction
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone(),
            prompt_override: self
                .prompt_override
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone(),
            sandbox_mode: *self
                .sandbox_mode
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        }
    }

    fn apply(&self, patch: AgentOptionsPatch) -> Result<(), String> {
        if let Some(steps) = patch.max_steps {
            if steps > 10_000 {
                return Err("max_steps must be at most 10000".to_string());
            }
        }
        if let Some(retries) = patch.max_retries {
            if retries > 100 {
                return Err("max_retries must be at most 100".to_string());
            }
        }
        if let Some(compaction) = &patch.compaction {
            if !(1..=99).contains(&compaction.retain_percent) {
                return Err("compaction retain_percent must be between 1 and 99".to_string());
            }
            if compaction.max_summary_tokens == 0 {
                return Err("compaction max_summary_tokens must be positive".to_string());
            }
            if compaction.trigger_tokens == Some(0) {
                return Err("compaction trigger_tokens must be positive".to_string());
            }
        }
        if let Some(steps) = patch.max_steps {
            self.max_steps.store(steps, Ordering::Relaxed);
        }
        if let Some(retries) = patch.max_retries {
            self.max_retries.store(retries, Ordering::Relaxed);
        }
        if let Some(timeout) = patch.idle_timeout_ms {
            self.idle_timeout_ms.store(timeout, Ordering::Relaxed);
        }
        if let Some(compaction) = patch.compaction {
            *self
                .compaction
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = compaction;
        }
        if let Some(prompt) = patch.prompt_override {
            *self
                .prompt_override
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = prompt;
        }
        if let Some(mode) = patch.sandbox_mode {
            *self
                .sandbox_mode
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = mode;
        }
        Ok(())
    }

    fn max_steps(&self) -> u32 {
        self.max_steps.load(Ordering::Relaxed)
    }

    fn max_retries(&self) -> u32 {
        self.max_retries.load(Ordering::Relaxed)
    }

    fn idle_timeout(&self) -> Duration {
        Duration::from_millis(self.idle_timeout_ms.load(Ordering::Relaxed))
    }

    fn sandbox_mode(&self) -> SandboxMode {
        *self
            .sandbox_mode
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn compaction(&self) -> CompactionPolicy {
        self.compaction
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn prompt_override(&self) -> Option<String> {
        self.prompt_override
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

/// A resolved catalog route captured at step preparation. It is immutable for
/// one request: retries and running streams keep the route they started with.
#[derive(Clone, Debug, PartialEq)]
pub struct ActiveRoute {
    pub provider_id: String,
    pub provider_kind: String,
    pub model_key: String,
    pub upstream_model: String,
    pub context_window: u64,
    pub max_output_tokens: u32,
    pub image_input: bool,
    pub reasoning_effort: Option<String>,
    pub price: Option<aox_types::ModelPrice>,
}

impl ActiveRoute {
    #[must_use]
    pub fn record(&self) -> aox_session::ModelSelectionRecord {
        aox_session::ModelSelectionRecord {
            provider_id: self.provider_id.clone(),
            provider_kind: self.provider_kind.clone(),
            model_key: self.model_key.clone(),
            upstream_model: self.upstream_model.clone(),
            reasoning_effort: self.reasoning_effort.clone(),
        }
    }

    #[must_use]
    pub fn header_route(&self) -> aox_session::ModelRoute {
        aox_session::ModelRoute {
            provider_id: self.provider_id.clone(),
            provider_kind: self.provider_kind.clone(),
            model_key: self.model_key.clone(),
            upstream_model: self.upstream_model.clone(),
            reasoning_effort: self.reasoning_effort.clone(),
            price: self.price,
        }
    }
}

/// A validated selection waiting for the next step boundary.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingSelection {
    pub route: ActiveRoute,
    pub reason: aox_session::SelectionReason,
    pub source: aox_session::SelectionSource,
}

#[derive(Clone, Debug)]
pub struct AgentConfig {
    pub provider: String,
    pub model: String,
    /// A resolved named route. `None` keeps the legacy provider/model fields
    /// and synthesizes a route from them.
    pub route: Option<ActiveRoute>,
    /// The resolved configured fallback route.
    pub fallback_route: Option<ActiveRoute>,
    pub system_prompt: Option<String>,
    /// Internal suffix used by embedded agents such as subagents; not config.
    pub system_prompt_append: Option<String>,
    pub max_turns: u32,
    pub max_steps: u32,
    pub max_retries: u32,
    pub max_output_tokens: u32,
    /// Continue a finished turn while it stays below this token budget.
    /// `None` or zero disables continuation.
    pub token_budget: Option<u64>,
    /// Whether `max_output_tokens` is an explicit user value rather than a
    /// model-catalog default.
    pub max_output_tokens_explicit: bool,
    pub context_window: u64,
    /// Whether `context_window` is an explicit user value.
    pub context_window_explicit: bool,
    /// Explicit reasoning effort; unset uses the catalog default per model.
    pub reasoning_effort: Option<String>,
    pub idle_timeout: Duration,
    pub fallback_model: Option<String>,
    pub fallback_provider: Option<String>,
    pub compaction: CompactionPolicy,
    pub sandbox_mode: SandboxMode,
    /// Read confinement requested for tool calls. Windows cannot enforce it,
    /// so a strict value fails closed; the default is explicitly unconfined.
    pub sandbox_read: ReadPolicy,
    /// Network confinement requested for tool calls; see `sandbox_read`.
    pub sandbox_network: NetworkPolicy,
    pub hooks: Vec<aox_hooks::HookConfig>,
    /// Managed HTTP hook constraints enforced by `HookRegistry`.
    pub hook_policy: aox_hooks::HookPolicy,
    /// Host-provided prompt hook execution; unset uses the session model.
    pub hook_prompt_runner: Option<Arc<dyn aox_hooks::PromptHookRunner>>,
    /// Absolute memory directory when memory capture is enabled.
    pub memory: Option<String>,
    /// When true (or when `AOX_LOG_REQUESTS` is truthy), records full
    /// request and compaction envelopes (`request_log`, `compaction_request`)
    /// into the session JSONL log for byte-for-byte replay.
    pub log_requests: bool,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            provider: "mock".to_string(),
            model: "mock-1".to_string(),
            route: None,
            fallback_route: None,
            system_prompt: None,
            system_prompt_append: None,
            max_turns: 0,
            max_steps: 100,
            max_retries: 4,
            max_output_tokens: aox_types::DEFAULT_MAX_OUTPUT_TOKENS,
            token_budget: None,
            max_output_tokens_explicit: false,
            context_window: aox_types::DEFAULT_CONTEXT_WINDOW,
            context_window_explicit: true,
            reasoning_effort: None,
            idle_timeout: Duration::from_secs(90),
            fallback_model: None,
            fallback_provider: None,
            compaction: CompactionPolicy::default(),
            sandbox_mode: SandboxMode::WorkspaceWrite,
            sandbox_read: ReadPolicy::Unrestricted,
            sandbox_network: NetworkPolicy::Unconfined,
            hooks: Vec::new(),
            hook_policy: aox_hooks::HookPolicy::default(),
            hook_prompt_runner: None,
            memory: None,
            log_requests: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TurnOutcome {
    pub turn: TurnId,
    pub reason: TurnEndReason,
}

pub type EventObserver = Arc<dyn Fn(&SessionEvent) + Send + Sync>;
pub type AbortReasonHandle = Arc<Mutex<AbortReason>>;
pub type ApprovalFuture<'a> = Pin<Box<dyn Future<Output = ApprovalOutcome> + Send + 'a>>;

/// Supplies project context to restore after a successful compaction.
pub trait PostCompactContext: Send + Sync {
    /// Messages to re-append when they are missing from the current surface.
    fn messages(&self, events: &[SessionEvent], surface: &[SurfaceRow]) -> Vec<Message>;
}

/// Receives file paths touched by successful read/write/edit calls so
/// path-conditional skills can enter the catalog.
pub trait SkillPathActivator: Send + Sync {
    fn activate_for_paths(&self, paths: &[PathBuf]) -> Vec<String>;
}

/// One skill body loaded by the model or the user. Bodies stay here so a
/// compaction can re-state the instructions the session is still following.
#[derive(Clone, Debug)]
struct InvokedSkill {
    name: String,
    body: String,
}

pub trait ApprovalGate: Send + Sync {
    fn request<'a>(
        &'a self,
        request: &'a ApprovalRequest,
        cancel: &'a CancellationToken,
    ) -> ApprovalFuture<'a>;
}

struct PreparedTool {
    call_id: ToolCallId,
    view: ToolCallView,
    input: Value,
    context: ToolContext,
    tool: Arc<dyn aox_tools::Tool>,
}

struct PendingTool {
    call_id: ToolCallId,
    turn: TurnId,
    step: StepId,
    view: ToolCallView,
    input: Value,
    context: ToolContext,
    tool: Arc<dyn aox_tools::Tool>,
    decision: PermissionDecision,
    protected_ask: bool,
    policy_ask: bool,
    hook_ask_reason: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct StreamTiming {
    ttft_ms: u64,
    decode_ms: u64,
    total_ms: u64,
}

struct PrepareFailure {
    call_id: ToolCallId,
    code: ErrorCode,
    message: String,
}

impl PrepareFailure {
    fn new(call_id: &ToolCallId, code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            call_id: call_id.clone(),
            code,
            message: message.into(),
        }
    }

    fn into_result(self) -> ToolResult {
        ToolResult::error(self.call_id, self.code, self.message)
    }
}

struct EventSink<'a> {
    session: &'a mut dyn AgentSession,
    observer: Option<&'a EventObserver>,
    events: &'a mut Vec<SessionEvent>,
}

impl EventSink<'_> {
    fn append(&mut self, batch: Vec<NewSessionEvent>) -> Result<(), AgentError> {
        append(self.session, self.observer, self.events, batch).map(|_| ())
    }

    #[allow(clippy::too_many_arguments)]
    fn append_request_header(
        &mut self,
        tool_history: &mut ToolHistoryProjection,
        turn: TurnId,
        step: StepId,
        header: RequestHeader,
        reason: RequestHeaderReason,
        context: Option<RequestContext>,
        system: Option<&str>,
    ) -> Result<(), AgentError> {
        append_request_header(
            self.session,
            self.observer,
            self.events,
            tool_history,
            turn,
            step,
            header,
            reason,
            context,
            system,
        )
    }

    fn flush(&mut self) -> Result<(), AgentError> {
        self.session.flush()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct CompactionOutcome {
    pruned: bool,
    summarized: bool,
}

impl CompactionOutcome {
    fn changed(self) -> bool {
        self.pruned || self.summarized
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum DiscardReason {
    StreamFailed,
    Truncated,
    Interrupted,
    Unused,
}

impl DiscardReason {
    fn message(self) -> &'static str {
        match self {
            Self::StreamFailed => "discarded after the model stream failed; the call was reissued",
            Self::Truncated => "discarded after a truncated model response",
            Self::Interrupted => "discarded after the turn was interrupted",
            Self::Unused => "discarded because the response contained no matching tool call",
        }
    }
}

type EarlyTask = (
    PreparedTool,
    tokio::task::JoinHandle<Result<ToolResult, ToolError>>,
);

/// Owns early bodies that have not been awaited. Dropping the set on any error
/// path aborts them, so a failed turn cannot leave detached tool work running.
#[derive(Default)]
struct EarlyTasks {
    tasks: Vec<Option<EarlyTask>>,
}

impl EarlyTasks {
    fn new(len: usize) -> Self {
        Self {
            tasks: (0..len).map(|_| None).collect(),
        }
    }

    fn put(&mut self, index: usize, task: EarlyTask) {
        self.tasks[index] = Some(task);
    }
}

impl Drop for EarlyTasks {
    fn drop(&mut self) {
        for (_, task) in self.tasks.iter_mut().flatten() {
            task.abort();
        }
    }
}

enum EarlyState {
    Running {
        prepared: PreparedTool,
        task: tokio::task::JoinHandle<Result<ToolResult, ToolError>>,
    },
    Pending(PendingTool),
    Failed(PrepareFailure),
}

/// Tool calls admitted from completed stream blocks. Admission follows the
/// leading run of concurrency-safe calls; the first call that needs approval,
/// is denied, or is not concurrency-safe stops admission for the rest.
#[derive(Default)]
struct StreamingTools {
    states: Vec<(ToolCallId, EarlyState)>,
    seen: Vec<ToolCallId>,
    /// Tool blocks in BlockStart order. A completion is admitted only when
    /// every earlier block has been admitted, so a later interleaved index
    /// cannot cross an earlier exclusive barrier.
    order: Vec<u32>,
    pending: BTreeMap<u32, aox_llm::ToolCall>,
    next_order: usize,
    stopped: bool,
}

impl Drop for StreamingTools {
    fn drop(&mut self) {
        for (_, state) in &mut self.states {
            if let EarlyState::Running { task, .. } = state {
                task.abort();
            }
        }
    }
}

impl StreamingTools {
    fn new() -> Self {
        Self::default()
    }

    fn take(&mut self, call_id: &ToolCallId) -> Option<EarlyState> {
        let index = self.states.iter().position(|(id, _)| id == call_id)?;
        Some(self.states.remove(index).1)
    }

    fn start_block(&mut self, index: u32) {
        if !self.order.contains(&index) {
            self.order.push(index);
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn complete_block(
        &mut self,
        index: u32,
        call: aox_llm::ToolCall,
        agent: &Agent,
        cwd: &str,
        scope: &ToolScopeContext,
        cancel: &CancellationToken,
        sink: &mut EventSink<'_>,
        turn: TurnId,
        step: StepId,
        limit: Arc<tokio::sync::Semaphore>,
    ) -> Result<(), AgentError> {
        if self.stopped || !self.order.contains(&index) {
            return Ok(());
        }
        self.pending.insert(index, call);
        while !self.stopped {
            let Some(index) = self.order.get(self.next_order).copied() else {
                break;
            };
            let Some(call) = self.pending.remove(&index) else {
                break;
            };
            self.admit(
                &call,
                agent,
                cwd,
                scope,
                cancel,
                sink,
                turn,
                step,
                limit.clone(),
            )
            .await?;
            self.next_order = self.next_order.saturating_add(1);
        }
        Ok(())
    }

    fn discard(
        &mut self,
        sink: &mut EventSink<'_>,
        turn: TurnId,
        step: StepId,
        reason: DiscardReason,
        visible: bool,
    ) -> Result<(), AgentError> {
        self.pending.clear();
        self.order.clear();
        self.next_order = 0;
        // Abort every body before appending closers: a failed append must not
        // leave a later task running.
        let mut states = std::mem::take(&mut self.states);
        for (_, state) in &mut states {
            if let EarlyState::Running { task, .. } = state {
                task.abort();
            }
        }
        for (_, state) in states {
            let result = match state {
                EarlyState::Running { prepared, .. } => ToolResult::error(
                    prepared.call_id.clone(),
                    ErrorCode::ToolOutcomeUnknown,
                    reason.message(),
                ),
                EarlyState::Pending(pending) => ToolResult::error(
                    pending.call_id.clone(),
                    ErrorCode::AbortedBeforeDispatch,
                    reason.message(),
                ),
                EarlyState::Failed(failure) => failure.into_result(),
            };
            let event = SessionEventData::ToolResult { turn, step, result };
            sink.append(vec![if visible {
                NewSessionEvent::visible(event)
            } else {
                NewSessionEvent::new(event)
            }])?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn admit(
        &mut self,
        call: &aox_llm::ToolCall,
        agent: &Agent,
        cwd: &str,
        scope: &ToolScopeContext,
        cancel: &CancellationToken,
        sink: &mut EventSink<'_>,
        turn: TurnId,
        step: StepId,
        limit: Arc<tokio::sync::Semaphore>,
    ) -> Result<(), AgentError> {
        if self.stopped || self.seen.iter().any(|id| id == &call.id) {
            return Ok(());
        }
        self.seen.push(call.id.clone());
        let Ok(input) = serde_json::from_str::<Value>(&call.arguments) else {
            self.stopped = true;
            return Ok(());
        };
        let Some(tool) = agent
            .tools
            .get_admitted_for(&call.name, scope, &agent.admission)
        else {
            self.stopped = true;
            return Ok(());
        };
        let spec = tool.spec();
        // Only idempotent reads start before the response is durable: a retry
        // can reissue an early call, and a side-effecting "concurrency-safe"
        // tool (for example subagent delegation) must not run twice.
        if !spec.capabilities.read_only
            || !tool.is_concurrency_safe(&input)
            || spec.interrupt_behavior != aox_tools::InterruptBehavior::Cancel
            || tool.is_interactive()
        {
            self.stopped = true;
            return Ok(());
        }
        // The call is durable before preparation or dispatch, matching the
        // post-stream path. The assistant message follows at stream end.
        sink.append(vec![NewSessionEvent::new(SessionEventData::ToolCall {
            turn,
            step,
            call_id: call.id.clone(),
            name: call.name.clone(),
            arguments: call.arguments.clone(),
        })])?;
        let pending = match agent
            .prepare_tool_pending(call, cwd, scope, cancel, sink, turn, step)
            .await
        {
            Ok(pending) => pending,
            Err(failure) => {
                self.states
                    .push((call.id.clone(), EarlyState::Failed(failure)));
                self.stopped = true;
                return Ok(());
            }
        };
        match &pending.decision {
            PermissionDecision::Allow { .. } | PermissionDecision::Passthrough => {
                match agent.authorize_tool(pending, sink).await {
                    Ok(prepared) => {
                        sink.append(vec![NewSessionEvent::new(SessionEventData::ToolStarted {
                            turn,
                            step,
                            call_id: prepared.call_id.clone(),
                        })])?;
                        sink.flush()?;
                        let permit = limit;
                        let tool = prepared.tool.clone();
                        let input = prepared.input.clone();
                        let context = prepared.context.clone();
                        let task = tokio::spawn(async move {
                            let _permit = match permit.acquire_owned().await {
                                Ok(permit) => permit,
                                Err(_) => {
                                    return Err(ToolError::new("tool scheduler is closed")
                                        .with_code(ErrorCode::ToolTaskFailed));
                                }
                            };
                            tool.execute(input, context).await
                        });
                        self.states
                            .push((call.id.clone(), EarlyState::Running { prepared, task }));
                    }
                    Err(failure) => {
                        self.states
                            .push((call.id.clone(), EarlyState::Failed(failure)));
                        self.stopped = true;
                    }
                }
            }
            PermissionDecision::Ask { .. } | PermissionDecision::Deny { .. } => {
                self.states
                    .push((call.id.clone(), EarlyState::Pending(pending)));
                self.stopped = true;
            }
        }
        Ok(())
    }
}

enum TurnStreamFailure {
    Collection(CollectionFailure),
    Agent(AgentError),
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct FileFingerprint {
    modified: Option<SystemTime>,
    len: u64,
}

impl FileFingerprint {
    fn read(path: &Path) -> Self {
        let metadata = std::fs::metadata(path).ok();
        Self {
            modified: metadata
                .as_ref()
                .and_then(|metadata| metadata.modified().ok()),
            len: metadata.map_or(0, |metadata| metadata.len()),
        }
    }
}

/// Evaluates prompt hooks with the agent's own adapter on a dedicated runtime.
/// The registry runs inside a blocking task, so blocking on a fresh runtime is
/// safe and keeps the hook off the async worker threads.
struct ModelPromptHookRunner {
    adapter: Arc<dyn LlmAdapter>,
    provider: String,
    model: String,
}

impl std::fmt::Debug for ModelPromptHookRunner {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ModelPromptHookRunner")
            .field("provider", &self.provider)
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

impl aox_hooks::PromptHookRunner for ModelPromptHookRunner {
    fn run(&self, model: Option<&str>, condition: &str, payload: &Value) -> Result<Value, String> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| format!("prompt hook runtime failed: {error}"))?;
        let model = model.unwrap_or(&self.model).to_string();
        runtime.block_on(async {
            let request = ModelRequest {
                provider: self.provider.clone(),
                model,
                system: Some(HOOK_PROMPT_SYSTEM.to_string()),
                cache_boundary: None,
                messages: vec![Message::user(format!(
                    "{condition}\n\nHook input:\n{payload}"
                ))]
                .into(),
                tools: Vec::new(),
                max_output_tokens: 512,
                reasoning_effort: None,
            };
            let cancel = CancellationToken::new();
            let stream = self.adapter.stream(&request, cancel.clone());
            let collected =
                collect_stream_with(stream, &cancel, Some(Duration::from_secs(30)), None)
                    .await
                    .map_err(|failure| failure.error.to_string())?;
            let text = collected
                .output
                .content
                .iter()
                .filter_map(ContentBlock::as_text)
                .collect::<String>();
            serde_json::from_str(text.trim())
                .map_err(|error| format!("prompt hook returned invalid JSON: {error}"))
        })
    }
}

pub type ModeGate = Arc<dyn Fn(PermissionMode) -> bool + Send + Sync>;

pub struct Agent {
    llm: Arc<dyn LlmAdapter>,
    tools: ToolRegistry,
    policy: Arc<dyn Policy>,
    config: AgentConfig,
    options: RuntimeOptions,
    model_override: Mutex<Option<String>>,
    effort_override: Mutex<Option<String>>,
    turn_model_override: Mutex<Option<String>>,
    turn_effort_override: Mutex<Option<String>>,
    route_override: Mutex<Option<ActiveRoute>>,
    pending_selection: Mutex<Option<PendingSelection>>,
    approval: Option<Arc<ApprovalService>>,
    approval_gate: Option<Arc<dyn ApprovalGate>>,
    question_gate: Option<Arc<dyn QuestionGate>>,
    goal_control: Option<Arc<dyn GoalControl>>,
    job_control: Option<Arc<dyn JobControl>>,
    schedule_control: Option<Arc<dyn ScheduleControl>>,
    attachments: Option<Arc<AttachmentStore>>,
    file_history: Option<Arc<dyn aox_tools::FileHistorySink>>,
    pipeline: ToolPipeline,
    spiller: Option<Arc<ToolResultSpiller>>,
    /// One replacement decision ledger per conversation. A result's fate is
    /// frozen once a request containing it has been dispatched.
    content_state: Mutex<ContentReplacementState>,
    inbox: Arc<Mutex<Inbox>>,
    step_inbox: Arc<dyn StepInbox>,
    file_state: SharedFileState,
    compaction_failures: AtomicU32,
    stream_observer: Option<aox_llm::ChunkObserver>,
    tool_progress: Option<aox_tools::ToolProgressObserver>,
    context: Option<ContextRegistry>,
    context_source: Option<Arc<dyn ContextSource>>,
    post_compact: Option<Arc<dyn PostCompactContext>>,
    skill_activator: Option<Arc<dyn SkillPathActivator>>,
    invoked_skills: Arc<Mutex<Vec<InvokedSkill>>>,
    pending_hook_context: Arc<Mutex<Vec<String>>>,
    last_cwd: Mutex<Option<String>>,
    /// Surface and request messages carried between turns; taken for a turn
    /// and restored when it returns.
    surface_cache: Mutex<Option<SurfaceCache>>,
    request_assembler: Mutex<Option<RequestAssembler>>,
    watched_files: Mutex<BTreeMap<PathBuf, FileFingerprint>>,
    watch_restored: Mutex<bool>,
    workspace: WorkspaceRecorder,
    hooks: aox_hooks::HookRegistry,
    admission: std::sync::Arc<aox_tools::ToolAdmission>,
    compaction_provider: Arc<dyn CompactionProvider>,
    memory_provider: Arc<dyn MemoryProvider>,
    prompt_provider: Arc<dyn PromptProvider>,
    /// The mode to return to when plan mode exits by approval.
    pre_plan_mode: Mutex<Option<PermissionMode>>,
    /// Managed-policy gate installed by the host. Modes it rejects can never
    /// be entered, including through plan approval or a resume.
    mode_gate: Mutex<Option<ModeGate>>,
    /// Provider routes that rejected a content type. Keyed by provider id so
    /// switching routes in the same session does not inherit the limitation.
    unsupported_content: Mutex<BTreeMap<String, BTreeSet<UnsupportedContent>>>,
    project_trusted: std::sync::atomic::AtomicBool,
}

impl Agent {
    pub fn policy(&self) -> Arc<dyn Policy> {
        self.policy.clone()
    }

    #[must_use]
    pub fn pending_async_hooks(&self) -> usize {
        self.hooks.async_len()
    }

    #[must_use]
    pub fn with_project_trusted(self, trusted: bool) -> Self {
        self.project_trusted.store(trusted, Ordering::Release);
        self
    }

    pub fn set_project_trusted(&self, trusted: bool) {
        self.project_trusted.store(trusted, Ordering::Release);
    }

    pub fn replace_policy_rules(&self, rules: Vec<aox_policy::PermissionRule>) {
        self.policy.replace_policy_rules(rules);
    }

    /// Installs the host's managed-mode gate. A rejected mode is never
    /// entered, even when plan approval or a recorded resume asks for it.
    pub fn set_mode_gate(&self, gate: Option<Arc<dyn Fn(PermissionMode) -> bool + Send + Sync>>) {
        *self
            .mode_gate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = gate;
    }

    #[must_use]
    pub fn mode_allowed(&self, mode: PermissionMode) -> bool {
        self.mode_gate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .is_none_or(|gate| gate(mode))
    }

    pub fn set_permission_mode(&self, mode: PermissionMode) {
        if !self.mode_allowed(mode) {
            return;
        }
        let current = self.policy.mode().unwrap_or(PermissionMode::Auto);
        let mut pre_plan = self
            .pre_plan_mode
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if mode == PermissionMode::Plan {
            if current != PermissionMode::Plan {
                *pre_plan = Some(current);
            }
        } else {
            *pre_plan = None;
        }
        drop(pre_plan);
        self.policy.set_mode(mode);
    }

    /// Applies a command-scoped model and effort override. `None` restores the
    /// configured model. The durable request header records whichever model
    /// each request actually used.
    pub fn set_model_override(&self, model: Option<String>, effort: Option<String>) {
        *self
            .model_override
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) =
            model.filter(|model| !model.is_empty());
        *self
            .effort_override
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) =
            effort.filter(|effort| !effort.is_empty());
    }

    /// Sets the named route for subsequent steps. `None` restores the
    /// configured route or legacy provider/model fallback.
    pub fn set_route_override(&self, route: Option<ActiveRoute>) {
        *self
            .route_override
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = route;
    }

    /// Queues a validated selection for the next step boundary. A running
    /// stream and its request keep the route they started with.
    pub fn set_pending_selection(&self, selection: PendingSelection) {
        *self
            .pending_selection
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(selection);
    }

    /// Clears a queued selection, for example when a turn is cancelled before
    /// the next step starts.
    pub fn clear_pending_selection(&self) {
        self.pending_selection
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
    }

    #[must_use]
    pub fn current_route(&self) -> ActiveRoute {
        let mut route = self
            .route_override
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .unwrap_or_else(|| {
                self.config.route.clone().unwrap_or_else(|| {
                    self.legacy_route_for(&self.config.provider, &self.config.model)
                })
            });
        let turn_model = self
            .turn_model_override
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let override_model = turn_model.or_else(|| {
            self.model_override
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
        });
        let turn_effort = self
            .turn_effort_override
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let override_effort = turn_effort.or_else(|| {
            self.effort_override
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
        });
        self.apply_route_overrides(
            &mut route,
            override_model.as_deref(),
            override_effort.as_deref(),
        );
        route
    }

    fn requests_logged(&self) -> bool {
        self.config.log_requests
            || std::env::var("AOX_LOG_REQUESTS")
                .map(|raw| {
                    matches!(
                        raw.trim().to_ascii_lowercase().as_str(),
                        "1" | "true" | "yes" | "on"
                    )
                })
                .unwrap_or(false)
    }

    fn apply_route_overrides(
        &self,
        route: &mut ActiveRoute,
        model: Option<&str>,
        effort: Option<&str>,
    ) {
        if let Some(model) = model {
            let resolved = aox_types::resolve_model_alias(model);
            if resolved != route.upstream_model && resolved != route.model_key {
                *route = self
                    .configured_route_for(resolved)
                    .unwrap_or_else(|| self.legacy_route_for(&route.provider_id, resolved));
            }
        }
        if let Some(effort) = effort.and_then(normalize_effort) {
            route.reasoning_effort = Some(effort);
        }
    }

    fn clear_turn_skill_overrides(&self) {
        *self
            .turn_model_override
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        *self
            .turn_effort_override
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        self.policy.clear_turn_rules();
    }

    fn configured_route_for(&self, model: &str) -> Option<ActiveRoute> {
        if let Some(route) = &self.config.route {
            if route.model_key == model || route.upstream_model == model {
                return Some(route.clone());
            }
        }
        if let Some(route) = &self.config.fallback_route {
            if route.model_key == model || route.upstream_model == model {
                return Some(route.clone());
            }
        }
        None
    }

    fn legacy_route_for(&self, provider: &str, model: &str) -> ActiveRoute {
        let (context_window, max_output_tokens) = self.legacy_model_limits(model);
        ActiveRoute {
            provider_id: provider.to_string(),
            provider_kind: provider.to_string(),
            model_key: model.to_string(),
            upstream_model: model.to_string(),
            context_window,
            max_output_tokens,
            image_input: aox_types::model_info(model).is_none_or(|info| info.image_input),
            reasoning_effort: self.legacy_reasoning_effort(model),
            price: aox_types::model_price(model),
        }
    }

    fn route_for_used(&self, previous: &ActiveRoute, provider: &str, model: &str) -> ActiveRoute {
        if provider == previous.provider_id && model == previous.upstream_model {
            return previous.clone();
        }
        if let Some(route) = &self.config.fallback_route {
            if route.provider_id == provider && route.upstream_model == model {
                return route.clone();
            }
        }
        self.legacy_route_for(provider, model)
    }

    /// Applies a queued selection at a step boundary and records the durable
    /// event through the turn sink.
    fn apply_pending_selection(
        &self,
        session: &mut dyn AgentSession,
        observer: Option<&EventObserver>,
        events: &mut Vec<SessionEvent>,
        active_route: &mut ActiveRoute,
    ) -> Result<(), AgentError> {
        let Some(pending) = self
            .pending_selection
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        else {
            return Ok(());
        };
        let from = (pending.route != *active_route).then(|| active_route.record());
        append(
            session,
            observer,
            events,
            vec![NewSessionEvent::new(
                SessionEventData::ModelSelectionChanged {
                    from,
                    to: pending.route.record(),
                    reason: pending.reason,
                    source: pending.source,
                },
            )],
        )?;
        *self
            .route_override
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(pending.route.clone());
        *active_route = pending.route;
        Ok(())
    }

    #[must_use]
    pub fn permission_mode(&self) -> Option<PermissionMode> {
        self.policy.mode()
    }

    /// The mode a resumed plan-mode session returns to on approval.
    #[must_use]
    pub fn plan_restore_mode(&self) -> Option<PermissionMode> {
        *self
            .pre_plan_mode
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Restores the durable pre-plan mode after opening a session in plan mode.
    pub fn set_plan_resume_mode(&self, previous: Option<PermissionMode>) {
        if self.policy.mode() == Some(PermissionMode::Plan) {
            *self
                .pre_plan_mode
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                previous.filter(|mode| *mode != PermissionMode::Plan && self.mode_allowed(*mode));
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn prompt_facts<'a>(
        &'a self,
        cwd: &'a str,
        route: &'a ActiveRoute,
        mode: PermissionMode,
        plan_tool: bool,
        goal_tools: bool,
        job_tools: bool,
        schedule_tools: bool,
        override_prompt: Option<&'a str>,
        append_prompt: Option<&'a str>,
    ) -> PromptFacts<'a> {
        PromptFacts {
            workspace: cwd,
            platform: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            shell: if cfg!(windows) { "PowerShell" } else { "sh" },
            provider: &route.provider_id,
            model: &route.model_key,
            override_prompt,
            append_prompt,
            memory_dir: self.config.memory.as_deref(),
            permission_mode: mode,
            plan_tool,
            goal_tools,
            job_tools,
            schedule_tools,
        }
    }

    fn plan_review_available(&self, scope: &ToolScopeContext) -> bool {
        self.question_gate.is_some()
            && self
                .tools
                .get_admitted_for(EXIT_PLAN_MODE_TOOL, scope, &self.admission)
                .is_some()
    }

    fn goal_tools_available(&self, scope: &ToolScopeContext) -> bool {
        self.goal_control.is_some()
            && self
                .tools
                .get_admitted_for("get_goal", scope, &self.admission)
                .is_some()
    }

    fn job_tools_available(&self, scope: &ToolScopeContext) -> bool {
        self.job_control.is_some()
            && self
                .tools
                .get_admitted_for("job_list", scope, &self.admission)
                .is_some()
    }

    fn schedule_tools_available(&self, scope: &ToolScopeContext) -> bool {
        self.schedule_control.is_some()
            && self
                .tools
                .get_admitted_for("schedule_list", scope, &self.admission)
                .is_some()
    }

    fn tool_scope(&self, cwd: &str) -> ToolScopeContext {
        ToolScopeContext::new(cwd.to_string())
            .with_workspace(cwd.to_string())
            .with_permission_mode(self.policy.mode().unwrap_or(PermissionMode::Auto))
            .with_question_available(self.question_gate.is_some())
            .with_goal_available(self.goal_control.is_some())
            .with_jobs_available(self.job_control.is_some())
            .with_schedules_available(self.schedule_control.is_some())
    }

    /// Rebuilds the mode-dependent request state after a live mode change.
    fn refresh_mode_context(
        &self,
        scope: &mut ToolScopeContext,
        tool_specs: &mut Vec<ToolSchema>,
        system_prompt: &mut Option<String>,
        cache_boundary: &mut Option<usize>,
        mode: PermissionMode,
    ) {
        if scope.permission_mode == mode {
            return;
        }
        scope.permission_mode = mode;
        *tool_specs = self.tools.specs_for_admitted(scope, &self.admission);
        let cwd = scope.cwd.to_string_lossy().to_string();
        let plan_tool = self.plan_review_available(scope);
        let goal_tools = self.goal_tools_available(scope);
        let job_tools = self.job_tools_available(scope);
        let schedule_tools = self.schedule_tools_available(scope);
        let prompt_override = self.options.prompt_override();
        let route = self.current_route();
        let prompt = self.prompt_provider.system_prompt(&self.prompt_facts(
            &cwd,
            &route,
            mode,
            plan_tool,
            goal_tools,
            job_tools,
            schedule_tools,
            prompt_override.as_deref(),
            self.config.system_prompt_append.as_deref(),
        ));
        let boundary = prompt.cache_boundary;
        *system_prompt = (!prompt.text.is_empty()).then_some(prompt.text);
        *cache_boundary = boundary;
    }

    pub fn set_working_directory(&self, workspace: &std::path::Path) {
        self.policy.set_working_directory(workspace);
    }

    pub fn set_additional_directories(&self, roots: &[std::path::PathBuf]) {
        self.policy.set_additional_directories(roots);
    }

    #[must_use]
    pub fn additional_directories(&self) -> Vec<std::path::PathBuf> {
        self.policy.additional_directories()
    }

    #[must_use]
    pub fn new(
        llm: Arc<dyn LlmAdapter>,
        tools: ToolRegistry,
        policy: Arc<dyn Policy>,
        config: AgentConfig,
    ) -> Self {
        let prompt_hook_runner = config.hook_prompt_runner.clone().unwrap_or_else(|| {
            Arc::new(ModelPromptHookRunner {
                adapter: llm.clone(),
                provider: config.provider.clone(),
                model: config.model.clone(),
            })
        });
        let hooks = aox_hooks::HookRegistry::new(config.hooks.clone())
            .with_policy(config.hook_policy.clone())
            .with_prompt_runner(prompt_hook_runner);
        let options = RuntimeOptions::from_config(&config);
        Self {
            llm,
            tools,
            policy,
            config,
            options,
            model_override: Mutex::new(None),
            effort_override: Mutex::new(None),
            turn_model_override: Mutex::new(None),
            turn_effort_override: Mutex::new(None),
            route_override: Mutex::new(None),
            pending_selection: Mutex::new(None),
            approval: None,
            approval_gate: None,
            question_gate: None,
            goal_control: None,
            job_control: None,
            schedule_control: None,
            attachments: None,
            file_history: None,
            pipeline: ToolPipeline::new(),
            spiller: None,
            content_state: Mutex::new(ContentReplacementState::default()),
            unsupported_content: Mutex::new(BTreeMap::new()),
            inbox: Arc::new(Mutex::new(Inbox::new())),
            step_inbox: Arc::new(LocalStepInbox::new()),
            file_state: Arc::new(Mutex::new(FileState::new())),
            compaction_failures: AtomicU32::new(0),
            stream_observer: None,
            tool_progress: None,
            context: None,
            context_source: None,
            post_compact: None,
            skill_activator: None,
            invoked_skills: Arc::new(Mutex::new(Vec::new())),
            pending_hook_context: Arc::new(Mutex::new(Vec::new())),
            last_cwd: Mutex::new(None),
            surface_cache: Mutex::new(None),
            request_assembler: Mutex::new(None),
            watched_files: Mutex::new(BTreeMap::new()),
            watch_restored: Mutex::new(false),
            workspace: WorkspaceRecorder::default(),
            hooks,
            admission: std::sync::Arc::new(aox_tools::ToolAdmission::new()),
            compaction_provider: Arc::new(StandardCompaction),
            memory_provider: Arc::new(LocalMemory),
            prompt_provider: Arc::new(StandardPrompt),
            pre_plan_mode: Mutex::new(None),
            mode_gate: Mutex::new(None),
            project_trusted: std::sync::atomic::AtomicBool::new(false),
        }
    }

    #[must_use]
    pub fn with_tool_admission(
        mut self,
        admission: std::sync::Arc<aox_tools::ToolAdmission>,
    ) -> Self {
        self.admission = admission;
        self
    }

    pub fn set_step_inbox(&mut self, inbox: Arc<dyn StepInbox>) {
        self.step_inbox = inbox;
    }

    pub fn set_stream_observer(&mut self, observer: Option<aox_llm::ChunkObserver>) {
        self.stream_observer = observer;
    }

    pub fn set_tool_progress_observer(
        &mut self,
        observer: Option<aox_tools::ToolProgressObserver>,
    ) {
        self.tool_progress = observer;
    }

    #[must_use]
    pub fn with_approval(mut self, approval: Arc<ApprovalService>) -> Self {
        self.approval = Some(approval);
        self
    }

    #[must_use]
    pub fn with_approval_gate(mut self, gate: Arc<dyn ApprovalGate>) -> Self {
        self.approval_gate = Some(gate);
        self
    }

    pub fn set_approval_gate(&mut self, gate: Arc<dyn ApprovalGate>) {
        self.approval_gate = Some(gate);
    }

    #[must_use]
    pub fn with_question_gate(mut self, gate: Arc<dyn QuestionGate>) -> Self {
        self.question_gate = Some(gate);
        self
    }

    pub fn set_question_gate(&mut self, gate: Arc<dyn QuestionGate>) {
        self.question_gate = Some(gate);
    }

    #[must_use]
    pub fn with_goal_control(mut self, control: Arc<dyn GoalControl>) -> Self {
        self.goal_control = Some(control);
        self
    }

    pub fn set_goal_control(&mut self, control: Arc<dyn GoalControl>) {
        self.goal_control = Some(control);
    }

    #[must_use]
    pub fn with_job_control(mut self, control: Arc<dyn JobControl>) -> Self {
        self.job_control = Some(control);
        self
    }

    pub fn set_job_control(&mut self, control: Arc<dyn JobControl>) {
        self.job_control = Some(control);
    }

    #[must_use]
    pub fn with_schedule_control(mut self, control: Arc<dyn ScheduleControl>) -> Self {
        self.schedule_control = Some(control);
        self
    }

    pub fn set_schedule_control(&mut self, control: Arc<dyn ScheduleControl>) {
        self.schedule_control = Some(control);
    }

    #[must_use]
    pub fn with_attachment_store(mut self, store: Arc<AttachmentStore>) -> Self {
        self.attachments = Some(store);
        self
    }

    pub fn set_attachment_store(&mut self, store: Arc<AttachmentStore>) {
        self.attachments = Some(store);
    }

    #[must_use]
    pub fn with_file_history(mut self, sink: Arc<dyn aox_tools::FileHistorySink>) -> Self {
        self.file_history = Some(sink);
        self
    }

    pub fn set_file_history(&mut self, sink: Arc<dyn aox_tools::FileHistorySink>) {
        self.file_history = Some(sink);
    }

    pub fn add_session_rule(&self, rule: &str) {
        if let Ok(rule) = session_rule(rule) {
            self.policy.add_rule(rule);
        }
    }

    pub fn add_turn_rule(&self, rule: &str) {
        if let Ok(rule) = aox_policy::turn_rule(rule) {
            self.policy.add_rule(rule);
        }
    }

    pub fn add_skill_turn_rule(&self, rule: &str) {
        self.add_turn_rule(rule);
    }

    pub fn clear_skill_turn_rules(&self) {
        self.policy.clear_turn_rules();
    }

    #[must_use]
    pub fn with_pipeline(mut self, pipeline: ToolPipeline) -> Self {
        self.pipeline = pipeline;
        self
    }

    #[must_use]
    pub fn with_tool(mut self, tool: Arc<dyn aox_tools::Tool>) -> Self {
        self.tools.register(tool);
        self
    }

    #[must_use]
    pub fn with_spill_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.spiller = Some(Arc::new(ToolResultSpiller::with_defaults(root)));
        self
    }

    pub fn set_spill_root(&mut self, root: impl Into<PathBuf>) {
        self.spiller = Some(Arc::new(ToolResultSpiller::with_defaults(root)));
    }

    #[must_use]
    pub fn with_spiller(mut self, spiller: Arc<ToolResultSpiller>) -> Self {
        self.spiller = Some(spiller);
        self
    }

    fn spiller(&self, _cwd: &str) -> Arc<ToolResultSpiller> {
        self.spiller.clone().unwrap_or_else(|| {
            Arc::new(ToolResultSpiller::with_defaults(
                std::env::temp_dir().join("aox-tool-results"),
            ))
        })
    }

    /// Enforces the aggregate result budget over the current surface before a
    /// request is built. Running here (not only after appending a batch) means
    /// a crash that lost the replacements is repaired before the next request,
    /// and the whole request, not just the newest batch, stays bounded.
    fn enforce_result_budget(
        &self,
        session: &mut dyn AgentSession,
        observer: Option<&EventObserver>,
        events: &mut Vec<SessionEvent>,
        surface: &mut SurfaceCache,
        spiller: &ToolResultSpiller,
    ) -> Result<bool, AgentError> {
        let mut tool_names = std::collections::BTreeMap::new();
        let results = events
            .iter()
            .filter_map(|event| match &event.data {
                SessionEventData::ToolCall { call_id, name, .. } => {
                    tool_names.insert(call_id.clone(), name.clone());
                    None
                }
                SessionEventData::ToolResult { turn, step, result }
                | SessionEventData::ToolResultPruned { turn, step, result }
                | SessionEventData::ToolResultReplaced {
                    turn, step, result, ..
                } => Some((event.seq, (*turn, *step, result.clone()))),
                _ => None,
            })
            .collect::<std::collections::BTreeMap<_, _>>();
        let rows = surface
            .rows()
            .iter()
            .filter_map(|row| {
                results
                    .get(&row.seq)
                    .map(|(turn, step, result)| (row.seq, *turn, *step, result.clone()))
            })
            .collect::<Vec<_>>();
        if rows.is_empty() {
            return Ok(false);
        }
        let mut state = self
            .content_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !state.initialized() {
            // On resume every result in the loaded log was already dispatched;
            // seed the frozen set once, then keep it for the conversation.
            let latest_header = events.iter().rev().find_map(|event| {
                matches!(event.data, SessionEventData::RequestHeader { .. }).then_some(event.seq)
            });
            if let Some(header) = latest_header {
                for (seq, _, _, result) in &rows {
                    if *seq < header {
                        state.freeze(result.call_id.clone());
                    }
                }
            }
            state.mark_initialized();
        }
        // Enforce budget independently per API step/message group (`(turn, step)`)
        // so prior frozen message groups do not shrink a subsequent normal step,
        // and exempt `read_file` whose own limit governs its output.
        let mut groups: std::collections::BTreeMap<(u32, u32), Vec<usize>> =
            std::collections::BTreeMap::new();
        for (idx, (_, turn, step, _)) in rows.iter().enumerate() {
            groups
                .entry((turn.get(), step.get()))
                .or_default()
                .push(idx);
        }
        let mut replacements = Vec::new();
        for (_, group_indices) in groups {
            let group_results = group_indices
                .iter()
                .map(|idx| rows[*idx].3.clone())
                .collect::<Vec<_>>();
            let skip_indices = group_indices
                .iter()
                .enumerate()
                .filter(|(_, row_idx)| {
                    tool_names
                        .get(&rows[**row_idx].3.call_id)
                        .is_some_and(|name| name == "read_file")
                })
                .map(|(pos, _)| pos)
                .collect::<std::collections::BTreeSet<_>>();
            for (pos, replacement) in
                spiller.plan_batch_filtered(&group_results, &state, &skip_indices)
            {
                replacements.push((group_indices[pos], replacement));
            }
        }
        if replacements.is_empty() {
            for (_, _, _, result) in &rows {
                state.freeze(result.call_id.clone());
            }
            return Ok(false);
        }
        let batch = replacements
            .into_iter()
            .map(|(index, replacement)| {
                let (seq, turn, step, _) = &rows[index];
                NewSessionEvent::replace(
                    SessionEventData::ToolResultReplaced {
                        turn: *turn,
                        step: *step,
                        result: replacement,
                        reason: Some("aggregate result budget".to_string()),
                    },
                    *seq,
                    *seq,
                )
            })
            .collect::<Vec<_>>();
        append(session, observer, events, batch)?;
        session.flush()?;
        surface
            .sync(events)
            .map_err(|error| AgentError::Derive(error.to_string()))?;
        // The next request now contains these results (or their replacements);
        // their fate must not change again.
        for (_, _, _, result) in &rows {
            state.freeze(result.call_id.clone());
        }
        Ok(true)
    }

    /// Snips every pruneable tool result on the surface, without a model call.
    /// This is the first recovery stage after a context overflow; a summary
    /// runs only when the snipped request still overflows.
    fn collapse_context(
        &self,
        session: &mut dyn AgentSession,
        observer: Option<&EventObserver>,
        events: &mut Vec<SessionEvent>,
        surface: &mut SurfaceCache,
        turn: TurnId,
    ) -> Result<bool, AgentError> {
        let candidates = self
            .compaction_provider
            .prune_candidates(events, surface.rows());
        if candidates.is_empty() {
            return Ok(false);
        }
        append(
            session,
            observer,
            events,
            vec![NewSessionEvent::new(SessionEventData::CompactionStart {
                turn,
            })],
        )?;
        for candidate in candidates {
            append(
                session,
                observer,
                events,
                vec![NewSessionEvent::replace(
                    SessionEventData::ToolResultPruned {
                        turn: candidate.turn,
                        step: candidate.step,
                        result: candidate.result,
                    },
                    candidate.seq,
                    candidate.seq,
                )],
            )?;
        }
        append(
            session,
            observer,
            events,
            vec![NewSessionEvent::new(SessionEventData::CompactionEnd {
                turn,
                error: None,
                usage: None,
            })],
        )?;
        session.flush()?;
        surface
            .sync(events)
            .map_err(|error| AgentError::Derive(error.to_string()))?;
        Ok(true)
    }

    #[must_use]
    pub fn with_sandbox_mode(mut self, mode: SandboxMode) -> Self {
        self.config.sandbox_mode = mode;
        self
    }

    #[must_use]
    pub fn with_sandbox_read(mut self, read: ReadPolicy) -> Self {
        self.config.sandbox_read = read;
        self
    }

    #[must_use]
    pub fn with_sandbox_network(mut self, network: NetworkPolicy) -> Self {
        self.config.sandbox_network = network;
        self
    }

    #[must_use]
    pub fn has_tool(&self, name: &str) -> bool {
        self.tools.get(name).is_some()
    }

    #[must_use]
    pub fn inbox(&self) -> Arc<Mutex<Inbox>> {
        self.inbox.clone()
    }

    pub fn steer(&self, input: impl Into<String>) -> Result<(), AgentError> {
        self.steer_message(Message::user(input))
    }

    pub fn steer_message(&self, message: Message) -> Result<(), AgentError> {
        if message.role != MessageRole::User || message.text().trim().is_empty() {
            return Err(AgentError::InvalidInput(
                "steer message is empty".to_string(),
            ));
        }
        self.step_inbox.push(message).map_err(AgentError::Session)
    }

    #[must_use]
    pub fn take_next_message(&self) -> Option<Message> {
        self.inbox
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take_next_message()
    }

    #[must_use]
    pub fn inbox_notifier(&self) -> Arc<tokio::sync::Notify> {
        self.inbox
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .notifier()
    }

    fn has_pending_step_input(&self) -> bool {
        !self.step_inbox.is_empty()
            || !self
                .inbox
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .is_empty()
    }

    fn drain_inbox_messages(&self) -> Vec<Message> {
        let mut inbox = self
            .inbox
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut messages = Vec::new();
        while let Some(message) = inbox.take_next_message() {
            messages.push(message);
        }
        messages
    }

    fn drain_step_inputs(
        &self,
        session: &mut dyn AgentSession,
        observer: Option<&EventObserver>,
        events: &mut Vec<SessionEvent>,
    ) -> Result<(), AgentError> {
        let steers = self.step_inbox.claim().map_err(AgentError::Session)?;
        let notices = self.drain_inbox_messages();
        let batch = steers
            .into_iter()
            .chain(notices)
            .map(|message| NewSessionEvent::visible(SessionEventData::UserMessage { message }))
            .collect::<Vec<_>>();
        if !batch.is_empty() {
            append(session, observer, events, batch)?;
        }
        Ok(())
    }

    /// Snapshot of the runtime-adjustable options.
    #[must_use]
    pub fn options(&self) -> AgentOptionsView {
        self.options.view()
    }

    /// Applies runtime options. Values are validated before any field changes;
    /// a running request keeps the values it started with.
    pub fn update_options(&self, patch: AgentOptionsPatch) -> Result<AgentOptionsView, String> {
        self.options.apply(patch)?;
        Ok(self.options.view())
    }

    pub fn config(&self) -> &AgentConfig {
        &self.config
    }

    /// Fires SessionEnd hooks once during a clean shutdown. The host owns the
    /// shutdown boundary; decisions and context are not actionable here.
    pub async fn session_end_hook(&self) {
        if self.hooks.is_empty() {
            return;
        }
        let _ = self
            .run_hooks(aox_hooks::HookEvent::SessionEnd, None, json!({}))
            .await;
    }

    /// Replaces the runtime-context providers refreshed before each turn.
    #[must_use]
    pub fn with_post_compact_context(mut self, context: Arc<dyn PostCompactContext>) -> Self {
        self.post_compact = Some(context);
        self
    }

    #[must_use]
    pub fn with_context_source(mut self, source: Arc<dyn ContextSource>) -> Self {
        self.context_source = Some(source);
        self
    }

    #[must_use]
    pub fn with_skill_activator(mut self, activator: Arc<dyn SkillPathActivator>) -> Self {
        self.skill_activator = Some(activator);
        self
    }

    /// Records a skill whose instructions this session is following. The body
    /// is re-stated after compaction while the cap allows.
    pub fn record_invoked_skill(&self, name: &str, body: &str) {
        let name = name.trim();
        if name.is_empty() || body.trim().is_empty() {
            return;
        }
        let body = body
            .chars()
            .take(MAX_INVOKED_SKILL_CHARS)
            .collect::<String>();
        let mut skills = self
            .invoked_skills
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        skills.retain(|skill| skill.name != name);
        skills.push(InvokedSkill {
            name: name.to_string(),
            body,
        });
        while skills.len() > MAX_INVOKED_SKILLS {
            skills.remove(0);
        }
    }

    pub fn with_context_providers(mut self, registry: ContextRegistry) -> Self {
        self.context = Some(registry);
        self
    }

    #[must_use]
    pub fn with_compaction_provider(mut self, provider: Arc<dyn CompactionProvider>) -> Self {
        self.compaction_provider = provider;
        self
    }

    #[must_use]
    pub fn with_memory_provider(mut self, provider: Arc<dyn MemoryProvider>) -> Self {
        self.memory_provider = provider;
        self
    }

    #[must_use]
    pub fn with_prompt_provider(mut self, provider: Arc<dyn PromptProvider>) -> Self {
        self.prompt_provider = provider;
        self
    }

    /// The memory provider this agent reads session memory through. The core
    /// handle reuses it for memory maintenance so a host agent and its handle
    /// never disagree about where memory comes from.
    #[must_use]
    pub fn memory_provider(&self) -> Arc<dyn MemoryProvider> {
        self.memory_provider.clone()
    }

    pub async fn run_turn(
        &self,
        session: &mut dyn AgentSession,
        input: impl TurnInput,
        cancel: CancellationToken,
        observer: Option<EventObserver>,
    ) -> Result<TurnOutcome, AgentError> {
        self.run_turn_with_reason(session, input, cancel, AbortReason::UserCancel, observer)
            .await
    }

    pub async fn run_turn_with_reason(
        &self,
        session: &mut dyn AgentSession,
        input: impl TurnInput,
        cancel: CancellationToken,
        abort_reason: AbortReason,
        observer: Option<EventObserver>,
    ) -> Result<TurnOutcome, AgentError> {
        let reason = Arc::new(Mutex::new(abort_reason));
        self.run_turn_with_abort_reason(session, input, cancel, reason, observer)
            .await
    }

    pub async fn run_turn_with_abort_reason(
        &self,
        session: &mut dyn AgentSession,
        input: impl TurnInput,
        cancel: CancellationToken,
        abort_reason: AbortReasonHandle,
        observer: Option<EventObserver>,
    ) -> Result<TurnOutcome, AgentError> {
        self.run_turn_inner(session, input, cancel, abort_reason, observer, None)
            .await
    }

    /// Runs a turn against events the caller already read, so the core and the
    /// agent share one log read per turn.
    pub async fn run_turn_with_events(
        &self,
        session: &mut dyn AgentSession,
        input: impl TurnInput,
        cancel: CancellationToken,
        abort_reason: AbortReasonHandle,
        observer: Option<EventObserver>,
        events: Vec<SessionEvent>,
    ) -> Result<TurnOutcome, AgentError> {
        self.run_turn_inner(session, input, cancel, abort_reason, observer, Some(events))
            .await
    }

    fn append_context_snapshot(
        &self,
        session: &mut dyn AgentSession,
        observer: Option<&EventObserver>,
        events: &mut Vec<SessionEvent>,
        surface: &SurfaceCache,
        cwd: &str,
        todo: &str,
    ) -> Result<(), AgentError> {
        let route = self.current_route();
        let input = ContextInput {
            workspace: cwd.to_string(),
            additional_directories: session
                .additional_directories()
                .iter()
                .map(|root| display_path(Path::new(root)))
                .collect(),
            provider: route.provider_kind.clone(),
            model: route.upstream_model.clone(),
            todo: todo.to_string(),
            now: aox_prompt::unix_now(),
        };
        let mut items = Vec::new();
        if let Some(registry) = &self.context {
            let outcome = registry.collect(&input);
            items.extend(outcome.failure_item());
            items.extend(outcome.items);
        }
        if let Some(source) = &self.context_source {
            items.extend(source.items(&input));
        }
        if let Some(plan) = plan_context_item(events) {
            items.push(plan);
        }
        if let Some(text) = self.jobs_context_text() {
            items.push(ContextItem {
                name: "jobs".to_string(),
                order: 45,
                kind: ContextItemKind::Fact,
                text,
            });
        }
        let scope = self.tool_scope(cwd);
        for spec in self.tools.specs_for_admitted(&scope, &self.admission) {
            items.push(ContextItem {
                name: format!("tool:{}", spec.name),
                order: 200,
                kind: ContextItemKind::Tool,
                text: format!("- {}", spec.name),
            });
        }
        if items.is_empty() {
            return Ok(());
        }
        let retained = retained_context_items(events, surface);
        let mode = match &retained {
            None => ContextSnapshotMode::Full,
            Some(records) => {
                let cwd_changed = context_cwd_digest(&items)
                    != records
                        .iter()
                        .find(|record| record.name == "cwd")
                        .map(|record| record.digest.clone());
                if cwd_changed {
                    // A move invalidates origin-anchored context as well as the
                    // runtime facts, so re-announce the whole snapshot.
                    ContextSnapshotMode::Full
                } else {
                    ContextSnapshotMode::Delta {
                        retained: records.as_slice(),
                    }
                }
            }
        };
        let Some(rendered) = render_context_snapshot(&items, mode, DEFAULT_CONTEXT_BUDGET) else {
            return Ok(());
        };
        let message = Message::new(
            MessageRole::User,
            MessageSource::Plugin {
                name: CONTEXT_SNAPSHOT_SOURCE.to_string(),
            },
            vec![ContentBlock::text(rendered.text)],
        );
        append(
            session,
            observer,
            events,
            vec![NewSessionEvent::visible(
                SessionEventData::ContextSnapshot {
                    message,
                    items: rendered.items,
                },
            )],
        )?;
        Ok(())
    }

    fn jobs_context_text(&self) -> Option<String> {
        let jobs = self.job_control.as_ref()?;
        let mut views = jobs.list();
        if views.is_empty() {
            return None;
        }
        views.sort_by_key(|view| {
            (
                view.status.is_terminal(),
                std::cmp::Reverse(view.started_at),
            )
        });
        let text = views
            .iter()
            .take(8)
            .map(|view| {
                let detail = view
                    .status_detail()
                    .map(|detail| format!(" {detail}"))
                    .unwrap_or_default();
                format!("- {} [{}]{detail}", view.label_line(), view.status.as_str())
            })
            .collect::<Vec<_>>()
            .join("\n");
        Some(format!("Background jobs:\n{text}"))
    }

    fn invoked_skills_message(&self) -> Option<Message> {
        let skills = self
            .invoked_skills
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if skills.is_empty() {
            return None;
        }
        let mut text = String::from(
            "The following skills were invoked earlier in this session. Their instructions remain in force; follow them unless a later user or developer instruction conflicts.\n",
        );
        let mut used = 0usize;
        for skill in skills.iter().rev() {
            let entry = format!("\n## Skill: {}\n\n{}\n", skill.name, skill.body);
            if used + entry.len() > MAX_INVOKED_SKILLS_CHARS {
                break;
            }
            used += entry.len();
            text.push_str(&entry);
        }
        Some(Message::new(
            MessageRole::User,
            MessageSource::Plugin {
                name: INVOKED_SKILLS_SOURCE.to_string(),
            },
            vec![ContentBlock::text(text)],
        ))
    }

    /// Pre-approves the tools an inline skill declared and keeps its body for
    /// post-compaction restoration. Forked skills keep their own context and
    /// never widen the parent.
    fn apply_skill_result(&self, result: &ToolResult, active_route: &mut ActiveRoute) {
        if result.is_error {
            return;
        }
        let Some(skill) = result.meta.as_ref().and_then(|meta| meta.get("skill")) else {
            return;
        };
        if skill
            .get("forked")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return;
        }
        if let Some(tools) = skill.get("allowed_tools").and_then(Value::as_array) {
            for tool in tools
                .iter()
                .filter_map(Value::as_str)
                .take(MAX_SKILL_ALLOWED_TOOLS)
            {
                self.add_turn_rule(tool);
            }
        }
        let mut resolved_model = None;
        if let Some(model) = skill
            .get("model")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|model| !model.is_empty())
        {
            let canonical = aox_types::resolve_model_alias(model).to_string();
            *self
                .turn_model_override
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(canonical.clone());
            resolved_model = Some(canonical);
        }
        let mut applied_effort = None;
        if let Some(effort) = skill
            .get("effort")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|effort| !effort.is_empty())
        {
            *self
                .turn_effort_override
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(effort.to_string());
            applied_effort = Some(effort.to_string());
        }
        self.apply_route_overrides(
            active_route,
            resolved_model.as_deref(),
            applied_effort.as_deref(),
        );
        if let (Some(name), Some(body)) = (
            skill.get("name").and_then(Value::as_str),
            skill.get("body").and_then(Value::as_str),
        ) {
            self.record_invoked_skill(name, body);
        }
    }

    fn activate_skill_paths(&self, name: Option<&str>, input: &Value, cwd: &str) {
        let Some(activator) = &self.skill_activator else {
            return;
        };
        if !matches!(
            name,
            Some(
                "read_file"
                    | "write_file"
                    | "edit_file"
                    | "delete_file"
                    | "read_notebook"
                    | "edit_notebook"
                    | "read_pdf"
                    | "lsp"
            )
        ) {
            return;
        }
        let Some(path) = input
            .get("file_path")
            .or_else(|| input.get("path"))
            .and_then(Value::as_str)
        else {
            return;
        };
        let path = Path::new(path);
        let absolute = if path.is_absolute() {
            path.to_path_buf()
        } else {
            Path::new(cwd).join(path)
        };
        activator.activate_for_paths(&[absolute]);
    }

    #[allow(clippy::too_many_arguments)]
    fn inject_conditional_rules(
        &self,
        session: &mut dyn AgentSession,
        observer: Option<&EventObserver>,
        events: &mut Vec<SessionEvent>,
        surface: &mut SurfaceCache,
        workspace: &Path,
        name: Option<&str>,
        input: &Value,
    ) -> Result<(), AgentError> {
        if !self.project_trusted.load(Ordering::Acquire)
            || !matches!(
                name,
                Some(
                    "read_file"
                        | "write_file"
                        | "edit_file"
                        | "delete_file"
                        | "read_notebook"
                        | "edit_notebook"
                        | "read_pdf"
                        | "list_dir"
                        | "glob"
                        | "grep"
                        | "lsp"
                )
            )
        {
            return Ok(());
        }
        let Some(raw) = input
            .get("file_path")
            .or_else(|| input.get("path"))
            .and_then(Value::as_str)
        else {
            return Ok(());
        };
        let touched_path = Path::new(raw);
        let abs = if touched_path.is_absolute() {
            touched_path.to_path_buf()
        } else {
            workspace.join(touched_path)
        };
        let rel = abs
            .strip_prefix(workspace)
            .unwrap_or(touched_path)
            .to_string_lossy()
            .replace('\\', "/");
        let candidate_rules = self
            .memory_provider
            .conditional_rules(workspace, &[rel, raw.to_string()]);
        if candidate_rules.is_empty() {
            return Ok(());
        }
        surface
            .sync(events)
            .map_err(|error| AgentError::Derive(error.to_string()))?;
        let missing = candidate_rules
            .into_iter()
            .filter(|message| !surface_contains(surface, message))
            .map(|message| NewSessionEvent::visible(SessionEventData::UserMessage { message }))
            .collect::<Vec<_>>();
        if !missing.is_empty() {
            append(session, observer, events, missing)?;
        }
        Ok(())
    }

    /// Restores runtime context and project context that a compaction may
    /// have shadowed. Runs inside the same turn so the next request keeps its
    /// project constraints.
    fn rebuild_context_after_compaction(
        &self,
        session: &mut dyn AgentSession,
        observer: Option<&EventObserver>,
        events: &mut Vec<SessionEvent>,
        surface: &mut SurfaceCache,
    ) -> Result<(), AgentError> {
        surface
            .sync(events)
            .map_err(|error| AgentError::Derive(error.to_string()))?;
        let cwd = display_path(Path::new(&session.working_directory()));
        self.append_context_snapshot(
            session,
            observer,
            events,
            surface,
            &cwd,
            &projection_todos(events),
        )?;
        self.flush_hook_context(session, observer, events)?;
        if let Some(rebuilder) = &self.post_compact {
            surface
                .sync(events)
                .map_err(|error| AgentError::Derive(error.to_string()))?;
            let missing = rebuilder
                .messages(events, surface.rows())
                .into_iter()
                .filter(|message| !surface_contains(surface, message))
                .map(|message| NewSessionEvent::visible(SessionEventData::UserMessage { message }))
                .collect::<Vec<_>>();
            if !missing.is_empty() {
                append(session, observer, events, missing)?;
            }
        }
        surface
            .sync(events)
            .map_err(|error| AgentError::Derive(error.to_string()))?;
        if let Some(message) = self.invoked_skills_message() {
            if !surface_contains(surface, &message) {
                append(
                    session,
                    observer,
                    events,
                    vec![NewSessionEvent::visible(SessionEventData::UserMessage {
                        message,
                    })],
                )?;
            }
        }
        Ok(())
    }

    async fn run_turn_inner(
        &self,
        session: &mut dyn AgentSession,
        input: impl TurnInput,
        cancel: CancellationToken,
        abort_reason: AbortReasonHandle,
        observer: Option<EventObserver>,
        preloaded: Option<Vec<SessionEvent>>,
    ) -> Result<TurnOutcome, AgentError> {
        let mut surface = self
            .surface_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
            .unwrap_or_default();
        let mut assembler = self
            .request_assembler
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
            .unwrap_or_default();
        struct SkillTurnRuleGuard<'a>(&'a Agent);
        impl Drop for SkillTurnRuleGuard<'_> {
            fn drop(&mut self) {
                self.0.clear_skill_turn_rules();
            }
        }
        let _skill_turn_guard = SkillTurnRuleGuard(self);
        let result = self
            .run_turn_body(
                session,
                input,
                cancel,
                abort_reason,
                observer,
                preloaded,
                &mut surface,
                &mut assembler,
            )
            .await;
        self.clear_turn_skill_overrides();
        *self
            .surface_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(surface);
        *self
            .request_assembler
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(assembler);
        result
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_turn_body(
        &self,
        session: &mut dyn AgentSession,
        input: impl TurnInput,
        cancel: CancellationToken,
        abort_reason: AbortReasonHandle,
        observer: Option<EventObserver>,
        preloaded: Option<Vec<SessionEvent>>,
        surface: &mut SurfaceCache,
        assembler: &mut RequestAssembler,
    ) -> Result<TurnOutcome, AgentError> {
        let message = input.into_message();
        if message.role != MessageRole::User || message.text().trim().is_empty() {
            return Err(AgentError::InvalidInput("message is empty".to_string()));
        }
        self.compaction_failures.store(0, Ordering::Relaxed);
        let observer = observer;
        let mut events = match preloaded {
            Some(events) => events,
            None => session.events()?,
        };
        surface
            .sync(&events)
            .map_err(|error| AgentError::Derive(error.to_string()))?;
        let mut tool_history = ToolHistoryProjection::from_events(&events);
        let turn = next_turn(&events);
        let resumed = events
            .iter()
            .any(|event| matches!(event.data, SessionEventData::TurnStart { .. }));
        self.restore_discovered_tools(&events);
        let mut admission_generation = self.admission.generation();
        let cwd = display_path(Path::new(&session.working_directory()));
        let mut scope = self.tool_scope(&cwd);
        let turn_spiller = self.spiller(&cwd);
        // Runtime context is refreshed before the turn; the todo projection
        // clears on TurnStart, so capture the carried list first.
        let carried_todos = projection_todos(&events);

        append(
            session,
            observer.as_ref(),
            &mut events,
            vec![NewSessionEvent::new(SessionEventData::TurnStart { turn })],
        )?;
        let records_changes = self.options.sandbox_mode() != SandboxMode::ReadOnly
            || session.header().origin != SessionOrigin::Subagent;
        self.workspace
            .start(records_changes.then_some(turn), cwd.as_str());
        // Pending steers are admitted before the new prompt, matching DSH's
        // claim order. This runs after TurnStart and the input validation, so
        // an invalid input never consumes them.
        let prelude = self.step_inbox.claim().map_err(AgentError::Session)?;
        for message in prelude {
            append(
                session,
                observer.as_ref(),
                &mut events,
                vec![NewSessionEvent::visible(SessionEventData::UserMessage {
                    message,
                })],
            )?;
        }
        self.append_context_snapshot(
            session,
            observer.as_ref(),
            &mut events,
            surface,
            &cwd,
            &carried_todos,
        )?;
        let prompt_text = message.text();
        self.run_early_session_hooks(session, observer.as_ref(), &mut events, &cwd, resumed)
            .await?;
        let submit = self
            .run_hooks(
                aox_hooks::HookEvent::UserPromptSubmit,
                None,
                json!({"prompt": prompt_text, "cwd": cwd}),
            )
            .await;
        self.record_hook_report(
            session,
            observer.as_ref(),
            &mut events,
            aox_hooks::HookEvent::UserPromptSubmit,
            &submit,
        )?;
        if submit.is_deny() {
            return self
                .end_turn(
                    session,
                    observer.as_ref(),
                    &mut events,
                    turn,
                    TurnEndReason::Blocked {
                        reason: submit
                            .reason
                            .unwrap_or_else(|| "blocked by a UserPromptSubmit hook".to_string()),
                    },
                )
                .await;
        }
        append(
            session,
            observer.as_ref(),
            &mut events,
            vec![NewSessionEvent::visible(SessionEventData::UserMessage {
                message,
            })],
        )?;

        let mut tool_specs = self.tools.specs_for_admitted(&scope, &self.admission);
        let plan_tool = self.plan_review_available(&scope);
        let goal_tools = self.goal_tools_available(&scope);
        let job_tools = self.job_tools_available(&scope);
        let schedule_tools = self.schedule_tools_available(&scope);
        let mut active_route = self.current_route();
        let prompt_override = self.options.prompt_override();
        let prompt = self.prompt_provider.system_prompt(&self.prompt_facts(
            &cwd,
            &active_route,
            self.policy.mode().unwrap_or(PermissionMode::Auto),
            plan_tool,
            goal_tools,
            job_tools,
            schedule_tools,
            prompt_override.as_deref(),
            self.config.system_prompt_append.as_deref(),
        ));
        let mut cache_boundary = prompt.cache_boundary;
        let mut system_prompt = (!prompt.text.is_empty()).then(|| prompt.text.clone());
        let mut step = StepId::new(1);
        let mut stop_blocks: u32 = 0;
        let mut turn_tokens = 0u64;
        let mut budget_tracker = budget::BudgetTracker::default();
        // Seed cache-break state from the last persisted header so system,
        // per-tool schema, model, effort, and cache-read drops are attributed.
        let mut last_header = events.iter().rev().find_map(|event| match &event.data {
            SessionEventData::RequestHeader { header, .. } => Some(header.clone()),
            _ => None,
        });
        let (mut last_usage, mut usage_anchor) = {
            let start = events
                .iter()
                .rposition(|event| {
                    matches!(
                        &event.data,
                        SessionEventData::CompactionEnd { error: None, .. }
                    )
                })
                .map_or(0, |index| index.saturating_add(1));
            last_usage_anchor(&events[start..])
                .map_or((None, None), |(seq, usage)| (Some(usage), Some(seq)))
        };
        let mut cache_break_state = last_header.as_ref().map(|header| {
            let mut tracker = CacheBreakTracker::from_header(header, cache_boundary);
            if let Some(prev_cache_read) = last_usage.map(|usage| usage.cache_read_input_tokens) {
                if prev_cache_read > 0 {
                    tracker.prev_cache_read_tokens = Some(prev_cache_read);
                }
            }
            tracker
        });
        let mut compaction_succeeded = false;
        let mut next_header_reason: Option<RequestHeaderReason> = None;
        let mut estimator = ContextEstimator::new();
        let mut max_output_override: Option<u32> = None;
        let mut output_escalated = false;
        let mut output_resumes: u32 = 0;
        let mut media_offloaded = false;
        let mut collapsed = false;

        loop {
            if cancel.is_cancelled() {
                return self
                    .end_turn(
                        session,
                        observer.as_ref(),
                        &mut events,
                        turn,
                        TurnEndReason::Aborted {
                            reason: current_abort_reason(&abort_reason),
                        },
                    )
                    .await;
            }
            self.apply_pending_selection(
                session,
                observer.as_ref(),
                &mut events,
                &mut active_route,
            )?;
            self.flush_hook_context(session, observer.as_ref(), &mut events)?;
            let max_steps = self.options.max_steps();
            if max_steps > 0 && step.get() > max_steps {
                return self
                    .end_turn(
                        session,
                        observer.as_ref(),
                        &mut events,
                        turn,
                        TurnEndReason::MaxSteps,
                    )
                    .await;
            }

            let live_mode = self.policy.mode().unwrap_or(PermissionMode::Auto);
            self.refresh_mode_context(
                &mut scope,
                &mut tool_specs,
                &mut system_prompt,
                &mut cache_boundary,
                live_mode,
            );
            let current_generation = self.admission.generation();
            if current_generation != admission_generation {
                admission_generation = current_generation;
                tool_specs = self.tools.specs_for_admitted(&scope, &self.admission);
            }

            append(
                session,
                observer.as_ref(),
                &mut events,
                vec![NewSessionEvent::new(SessionEventData::StepStart {
                    turn,
                    step,
                })],
            )?;

            self.drain_step_inputs(session, observer.as_ref(), &mut events)?;

            surface
                .sync(&events)
                .map_err(|error| AgentError::Derive(error.to_string()))?;
            if self.enforce_result_budget(
                session,
                observer.as_ref(),
                &mut events,
                surface,
                &turn_spiller,
            )? {
                // The request was rewritten after the last measured response;
                // a usage-anchored estimate would double-count it.
                last_usage = None;
                usage_anchor = None;
            }
            let context_window = active_route.context_window;
            let max_output_tokens =
                max_output_override.unwrap_or(active_route.max_output_tokens.max(1));
            let effort = active_route.reasoning_effort.clone();
            let mut header_override = next_header_reason.take();
            let failures = self.compaction_failures.load(Ordering::Relaxed);
            if !compaction_succeeded && failures < MAX_CONSECUTIVE_FAILURES {
                surface
                    .sync(&events)
                    .map_err(|error| AgentError::Derive(error.to_string()))?;
                let estimate = estimator.estimate(
                    surface.rows(),
                    last_usage,
                    usage_anchor,
                    system_prompt.as_deref(),
                    &tool_specs,
                );
                if self.compaction_provider.should_compact(
                    &self.options.compaction(),
                    estimate.tokens,
                    context_window,
                    u64::from(max_output_tokens),
                ) {
                    let base = ModelRequest {
                        provider: active_route.provider_id.clone(),
                        model: active_route.upstream_model.clone(),
                        system: system_prompt.clone(),
                        cache_boundary,
                        messages: Vec::new().into(),
                        tools: tool_specs.clone(),
                        max_output_tokens,
                        reasoning_effort: None,
                    };
                    match self
                        .compact_context(
                            session,
                            observer.as_ref(),
                            &mut events,
                            surface,
                            turn,
                            &base,
                            &cancel,
                            true,
                        )
                        .await
                    {
                        Ok(outcome) => {
                            if outcome.summarized {
                                compaction_succeeded = true;
                            }
                            if outcome.changed() {
                                last_usage = None;
                                usage_anchor = None;
                                header_override = Some(RequestHeaderReason::Compaction);
                            } else {
                                self.compaction_failures.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        Err(error) => {
                            self.compaction_failures.fetch_add(1, Ordering::Relaxed);
                            let _ = record_recovery(
                                session,
                                observer.as_ref(),
                                &mut events,
                                "compact_failed",
                                json!({
                                    "error": redact_secrets(&error.detail_text()),
                                    "phase": "proactive",
                                }),
                            );
                        }
                    }
                }
            }

            if cancel.is_cancelled() {
                step_end(session, observer.as_ref(), &mut events, turn, step)?;
                return self
                    .end_turn(
                        session,
                        observer.as_ref(),
                        &mut events,
                        turn,
                        TurnEndReason::Aborted {
                            reason: current_abort_reason(&abort_reason),
                        },
                    )
                    .await;
            }

            surface
                .sync(&events)
                .map_err(|error| AgentError::Derive(error.to_string()))?;
            let estimate = estimator.estimate(
                surface.rows(),
                last_usage,
                usage_anchor,
                system_prompt.as_deref(),
                &tool_specs,
            );
            if self.compaction_provider.is_blocking(
                &self.options.compaction(),
                estimate.tokens,
                context_window,
                u64::from(max_output_tokens),
            ) {
                step_end(session, observer.as_ref(), &mut events, turn, step)?;
                return self
                    .end_turn(
                        session,
                        observer.as_ref(),
                        &mut events,
                        turn,
                        TurnEndReason::Blocked {
                            reason: "prompt is too long; compact the session before continuing"
                                .to_string(),
                        },
                    )
                    .await;
            }

            let header = request_header(
                &active_route.provider_kind,
                &active_route.upstream_model,
                context_window,
                max_output_tokens,
                effort.as_deref(),
                system_prompt.as_deref(),
                cache_boundary,
                &tool_specs,
                Some(&active_route),
            );
            let reason = header_override.or_else(|| header_reason(last_header.as_ref(), &header));
            let pending_cache_break = match &mut cache_break_state {
                Some(tracker) => tracker.diff_before_request(
                    &header,
                    cache_boundary,
                    system_prompt.as_deref(),
                    header_override,
                ),
                None => None,
            };
            if let Some(reason) = reason {
                append_request_header(
                    session,
                    observer.as_ref(),
                    &mut events,
                    &mut tool_history,
                    turn,
                    step,
                    header.clone(),
                    reason,
                    Some(RequestContext {
                        provider: active_route.provider_kind.clone(),
                        model: active_route.upstream_model.clone(),
                        context_window: Some(context_window),
                        max_output_tokens: Some(u64::from(max_output_tokens)),
                    }),
                    system_prompt.as_deref(),
                )?;
            }
            if cache_break_state.is_none() {
                cache_break_state = Some(CacheBreakTracker::from_header(&header, cache_boundary));
            }
            last_header = Some(header);
            // Durable intent precedes the provider call: a crash must not
            // leave a dispatched request with no log record.
            session.flush()?;

            surface
                .sync(&events)
                .map_err(|error| AgentError::Derive(error.to_string()))?;
            assembler.sync(surface);
            let mut messages = assembler.messages();
            if attachments::needs_resolution(&messages) {
                let unique = std::sync::Arc::make_mut(&mut messages);
                attachments::resolve(
                    self.attachments.as_deref(),
                    unique.as_mut_slice(),
                    &active_route.provider_kind,
                );
            }
            if media_offloaded {
                let unique = std::sync::Arc::make_mut(&mut messages);
                strip_images(unique.as_mut_slice());
            }
            let request = ModelRequest {
                provider: active_route.provider_id.clone(),
                model: active_route.upstream_model.clone(),
                system: system_prompt.clone(),
                cache_boundary,
                messages,
                tools: tool_specs.clone(),
                max_output_tokens,
                reasoning_effort: effort.clone(),
            };
            if self.requests_logged() {
                append(
                    session,
                    observer.as_ref(),
                    &mut events,
                    vec![NewSessionEvent::new(SessionEventData::Custom {
                        type_name: "request_log".to_string(),
                        payload: request_envelope_payload(
                            &request,
                            Some(json!({"turn": turn.get(), "step": step.get()})),
                        ),
                    })
                    .ignorable()],
                )?;
                session.flush()?;
            }

            let scheduler = ToolScheduler::default();
            let tool_limit = scheduler.shared_limit();
            let collected = {
                let mut sink = EventSink {
                    session,
                    observer: observer.as_ref(),
                    events: &mut events,
                };
                self.collect_with_retry(
                    &request,
                    &active_route,
                    &cancel,
                    &mut sink,
                    turn,
                    step,
                    &cwd,
                    &scope,
                    tool_limit.clone(),
                    &mut tool_history,
                )
                .await
            };
            let (collected, model_used, provider_used, mut early_tools, timing) = match collected {
                Ok(tuple) => tuple,
                Err(error) => {
                    if cancel.is_cancelled() {
                        step_end(session, observer.as_ref(), &mut events, turn, step)?;
                        return self
                            .end_turn(
                                session,
                                observer.as_ref(),
                                &mut events,
                                turn,
                                TurnEndReason::Aborted {
                                    reason: current_abort_reason(&abort_reason),
                                },
                            )
                            .await;
                    }
                    let media = matches!(
                        &error,
                        AgentError::Llm(error) if error.code == ErrorCode::MediaTooLarge
                    );
                    if media && !media_offloaded {
                        media_offloaded = true;
                        record_recovery(
                            session,
                            observer.as_ref(),
                            &mut events,
                            "offload_images",
                            json!({"code": ErrorCode::MediaTooLarge.as_str()}),
                        )?;
                        step_end(session, observer.as_ref(), &mut events, turn, step)?;
                        step = step.next();
                        continue;
                    }
                    let overflow = matches!(
                        &error,
                        AgentError::Llm(error) if error.code == ErrorCode::ContextWindowExceeded
                    );
                    if overflow && !collapsed {
                        collapsed = true;
                        if self.collapse_context(
                            session,
                            observer.as_ref(),
                            &mut events,
                            surface,
                            turn,
                        )? {
                            record_recovery(
                                session,
                                observer.as_ref(),
                                &mut events,
                                "collapse",
                                json!({"code": ErrorCode::ContextWindowExceeded.as_str()}),
                            )?;
                            step_end(session, observer.as_ref(), &mut events, turn, step)?;
                            step = step.next();
                            continue;
                        }
                    }
                    if self
                        .compaction_provider
                        .is_enabled(&self.options.compaction())
                        && overflow
                        && !compaction_succeeded
                        && self.compaction_failures.load(Ordering::Relaxed)
                            < MAX_CONSECUTIVE_FAILURES
                    {
                        record_recovery(
                            session,
                            observer.as_ref(),
                            &mut events,
                            "compact",
                            json!({"code": ErrorCode::ContextWindowExceeded.as_str()}),
                        )?;
                        let base = ModelRequest {
                            provider: active_route.provider_id.clone(),
                            model: active_route.upstream_model.clone(),
                            system: system_prompt.clone(),
                            cache_boundary,
                            messages: Vec::new().into(),
                            tools: tool_specs.clone(),
                            max_output_tokens,
                            reasoning_effort: None,
                        };
                        match self
                            .compact_context(
                                session,
                                observer.as_ref(),
                                &mut events,
                                surface,
                                turn,
                                &base,
                                &cancel,
                                true,
                            )
                            .await
                        {
                            Ok(outcome) => {
                                if outcome.summarized {
                                    compaction_succeeded = true;
                                }
                                if outcome.changed() {
                                    last_usage = None;
                                    usage_anchor = None;
                                    next_header_reason = Some(RequestHeaderReason::Compaction);
                                    step_end(session, observer.as_ref(), &mut events, turn, step)?;
                                    step = step.next();
                                    output_escalated = false;
                                    output_resumes = 0;
                                    max_output_override = None;
                                    continue;
                                }
                                self.compaction_failures.fetch_add(1, Ordering::Relaxed);
                            }
                            Err(compact_err) => {
                                self.compaction_failures.fetch_add(1, Ordering::Relaxed);
                                let _ = record_recovery(
                                    session,
                                    observer.as_ref(),
                                    &mut events,
                                    "compact_failed",
                                    json!({
                                        "error": redact_secrets(&compact_err.detail_text()),
                                        "phase": "overflow",
                                    }),
                                );
                            }
                        }
                    }
                    if cancel.is_cancelled() {
                        step_end(session, observer.as_ref(), &mut events, turn, step)?;
                        return self
                            .end_turn(
                                session,
                                observer.as_ref(),
                                &mut events,
                                turn,
                                TurnEndReason::Aborted {
                                    reason: current_abort_reason(&abort_reason),
                                },
                            )
                            .await;
                    }
                    step_end(session, observer.as_ref(), &mut events, turn, step)?;
                    self.record_workspace_changes(session, observer.as_ref(), &mut events, turn)?;
                    let code = error.error_code().as_str().to_string();
                    let message = redact_secrets(&error.detail_text());
                    append(
                        session,
                        observer.as_ref(),
                        &mut events,
                        vec![NewSessionEvent::new(SessionEventData::TurnEnd {
                            turn,
                            reason: TurnEndReason::Error { code, message },
                        })],
                    )?;
                    session.flush()?;
                    return Err(error);
                }
            };

            active_route = self.route_for_used(&active_route, &provider_used, &model_used);
            append(
                session,
                observer.as_ref(),
                &mut events,
                vec![
                    NewSessionEvent::new(SessionEventData::AssistantAttempt {
                        turn,
                        step,
                        stream: stream_records(&collected.chunks),
                    }),
                    NewSessionEvent::new(SessionEventData::Custom {
                        type_name: "llm_timing".to_string(),
                        payload: json!({
                            "turn": turn.get(),
                            "step": step.get(),
                            "provider": provider_used,
                            "model": model_used,
                            "ttft_ms": timing.ttft_ms,
                            "decode_ms": timing.decode_ms,
                            "total_ms": timing.total_ms,
                        }),
                    })
                    .ignorable(),
                ],
            )?;

            let output = collected.output;
            if let Some(tracker) = &mut cache_break_state {
                if let Some(event_payload) =
                    tracker.observe_response(&output.usage, pending_cache_break)
                {
                    append(
                        session,
                        observer.as_ref(),
                        &mut events,
                        vec![NewSessionEvent::new(SessionEventData::Custom {
                            type_name: "cache_break".to_string(),
                            payload: event_payload,
                        })
                        .ignorable()],
                    )?;
                }
            }
            let interrupted = cancel.is_cancelled() || output.finish == FinishReason::Interrupted;
            let length_action = if output.finish == FinishReason::Length {
                self.length_recovery(output_escalated, output_resumes)
            } else {
                RecoveryAction::Surface
            };
            if let Some(message) =
                assistant_message(&provider_used, &output, &model_used, interrupted)
            {
                let appended = append(
                    session,
                    observer.as_ref(),
                    &mut events,
                    vec![NewSessionEvent::visible(
                        SessionEventData::AssistantMessage {
                            turn,
                            step,
                            message,
                            usage: Some(output.usage),
                            interrupted,
                        },
                    )],
                )?;
                if let Some(seq) = appended.last().map(|event| event.seq) {
                    last_usage = Some(output.usage);
                    usage_anchor = Some(seq);
                }
            }
            if let Some(state) = output.replay_state.clone() {
                append(
                    session,
                    observer.as_ref(),
                    &mut events,
                    vec![NewSessionEvent::new(
                        SessionEventData::AssistantReplayState { turn, step, state },
                    )],
                )?;
            }

            if interrupted {
                discard_early(
                    &mut early_tools,
                    session,
                    observer.as_ref(),
                    &mut events,
                    turn,
                    step,
                    DiscardReason::Interrupted,
                    false,
                )?;
                step_end(session, observer.as_ref(), &mut events, turn, step)?;
                return self
                    .end_turn(
                        session,
                        observer.as_ref(),
                        &mut events,
                        turn,
                        TurnEndReason::Aborted {
                            reason: current_abort_reason(&abort_reason),
                        },
                    )
                    .await;
            }
            if output.finish == FinishReason::Length {
                discard_early(
                    &mut early_tools,
                    session,
                    observer.as_ref(),
                    &mut events,
                    turn,
                    step,
                    DiscardReason::Truncated,
                    false,
                )?;
                let max_steps = self.options.max_steps();
                let at_limit = step_limit_reached(step.get(), max_steps);
                // A pending steer takes precedence over automatic resume so
                // user input is never delayed behind recovery attempts. The
                // inbox is checked after the assistant append because an
                // observer may queue a steer while the message is recorded.
                if self.has_pending_step_input() {
                    step_end(session, observer.as_ref(), &mut events, turn, step)?;
                    if at_limit {
                        self.drain_step_inputs(session, observer.as_ref(), &mut events)?;
                        return self
                            .end_turn(
                                session,
                                observer.as_ref(),
                                &mut events,
                                turn,
                                TurnEndReason::MaxSteps,
                            )
                            .await;
                    }
                    step = step.next();
                    compaction_succeeded = false;
                    collapsed = false;
                    output_escalated = false;
                    output_resumes = 0;
                    max_output_override = None;
                    continue;
                }
                match length_action {
                    RecoveryAction::EscalateOutput => {
                        step_end(session, observer.as_ref(), &mut events, turn, step)?;
                        if at_limit {
                            self.drain_step_inputs(session, observer.as_ref(), &mut events)?;
                            return self
                                .end_turn(
                                    session,
                                    observer.as_ref(),
                                    &mut events,
                                    turn,
                                    TurnEndReason::MaxSteps,
                                )
                                .await;
                        }
                        output_escalated = true;
                        let escalated = ESCALATED_MAX_OUTPUT_TOKENS.max(max_output_tokens);
                        max_output_override = Some(escalated);
                        record_recovery(
                            session,
                            observer.as_ref(),
                            &mut events,
                            "escalate_output",
                            json!({"max_output_tokens": escalated}),
                        )?;
                        step = step.next();
                        compaction_succeeded = false;
                        collapsed = false;
                        continue;
                    }
                    RecoveryAction::ResumeOutput { attempt } => {
                        step_end(session, observer.as_ref(), &mut events, turn, step)?;
                        if at_limit {
                            self.drain_step_inputs(session, observer.as_ref(), &mut events)?;
                            return self
                                .end_turn(
                                    session,
                                    observer.as_ref(),
                                    &mut events,
                                    turn,
                                    TurnEndReason::MaxSteps,
                                )
                                .await;
                        }
                        output_resumes = attempt;
                        let message = Message::new(
                            MessageRole::User,
                            MessageSource::Plugin {
                                name: "aox.context.recovery".to_string(),
                            },
                            vec![ContentBlock::text(concat!(
                                "Output token limit hit. Resume directly - no apology, ",
                                "no recap of what you were doing. Pick up mid-thought ",
                                "if that is where the cut happened. Break remaining ",
                                "work into smaller pieces."
                            ))],
                        );
                        append(
                            session,
                            observer.as_ref(),
                            &mut events,
                            vec![NewSessionEvent::visible(SessionEventData::UserMessage {
                                message,
                            })],
                        )?;
                        record_recovery(
                            session,
                            observer.as_ref(),
                            &mut events,
                            "resume_output",
                            json!({"attempt": attempt}),
                        )?;
                        step = step.next();
                        compaction_succeeded = false;
                        collapsed = false;
                        continue;
                    }
                    RecoveryAction::Compact
                    | RecoveryAction::TruncateRetry
                    | RecoveryAction::Surface => {
                        step_end(session, observer.as_ref(), &mut events, turn, step)?;
                        // A pending steer still deserves its step, matching the
                        // turn-end check on the no-tool-calls path.
                        if self.has_pending_step_input() {
                            if at_limit {
                                self.drain_step_inputs(session, observer.as_ref(), &mut events)?;
                                return self
                                    .end_turn(
                                        session,
                                        observer.as_ref(),
                                        &mut events,
                                        turn,
                                        TurnEndReason::MaxSteps,
                                    )
                                    .await;
                            }
                            step = step.next();
                            compaction_succeeded = false;
                            collapsed = false;
                            output_escalated = false;
                            output_resumes = 0;
                            max_output_override = None;
                            continue;
                        }
                        return self
                            .end_turn(
                                session,
                                observer.as_ref(),
                                &mut events,
                                turn,
                                TurnEndReason::MaxTokens,
                            )
                            .await;
                    }
                }
            }

            turn_tokens = turn_tokens.saturating_add(output.usage.output_tokens);
            let tool_calls = output.tool_calls();
            let tool_inputs = tool_calls
                .iter()
                .map(|call| serde_json::from_str::<Value>(&call.arguments).unwrap_or(Value::Null))
                .collect::<Vec<_>>();
            if tool_calls.is_empty() {
                discard_early(
                    &mut early_tools,
                    session,
                    observer.as_ref(),
                    &mut events,
                    turn,
                    step,
                    DiscardReason::Unused,
                    false,
                )?;
                step_end(session, observer.as_ref(), &mut events, turn, step)?;
                let max_steps = self.options.max_steps();
                let at_limit = step_limit_reached(step.get(), max_steps);
                if output.finish == FinishReason::PauseTurn {
                    if at_limit {
                        self.drain_step_inputs(session, observer.as_ref(), &mut events)?;
                        return self
                            .end_turn(
                                session,
                                observer.as_ref(),
                                &mut events,
                                turn,
                                TurnEndReason::MaxSteps,
                            )
                            .await;
                    }
                    step = step.next();
                    compaction_succeeded = false;
                    collapsed = false;
                    output_escalated = false;
                    output_resumes = 0;
                    max_output_override = None;
                    continue;
                }
                // A steer or inbox notice that arrived during the final model
                // response keeps the turn open for one more step (DSH turn-ends check).
                if self.has_pending_step_input() {
                    if at_limit {
                        self.drain_step_inputs(session, observer.as_ref(), &mut events)?;
                        return self
                            .end_turn(
                                session,
                                observer.as_ref(),
                                &mut events,
                                turn,
                                TurnEndReason::MaxSteps,
                            )
                            .await;
                    }
                    step = step.next();
                    compaction_succeeded = false;
                    collapsed = false;
                    output_escalated = false;
                    output_resumes = 0;
                    max_output_override = None;
                    continue;
                }
                let stop_event = if session.header().origin == SessionOrigin::Subagent
                    || session.header().delegation_depth > 0
                {
                    aox_hooks::HookEvent::SubagentStop
                } else {
                    aox_hooks::HookEvent::Stop
                };
                let stop = self
                    .run_hooks(
                        stop_event,
                        None,
                        json!({"turn": turn, "reason": "completed", "stop_hook_active": stop_blocks > 0}),
                    )
                    .await;
                self.record_hook_report(
                    session,
                    observer.as_ref(),
                    &mut events,
                    stop_event,
                    &stop,
                )?;
                if stop.prevent_continuation {
                    return self
                        .end_turn_after_stop(
                            session,
                            observer.as_ref(),
                            &mut events,
                            turn,
                            TurnEndReason::Completed,
                            Some(stop),
                        )
                        .await;
                }
                if stop.decision == Some(aox_hooks::HookDecisionKind::Deny) && stop_blocks < 4 {
                    if at_limit {
                        self.drain_step_inputs(session, observer.as_ref(), &mut events)?;
                        return self
                            .end_turn_after_stop(
                                session,
                                observer.as_ref(),
                                &mut events,
                                turn,
                                TurnEndReason::MaxSteps,
                                Some(stop),
                            )
                            .await;
                    }
                    stop_blocks = stop_blocks.saturating_add(1);
                    step = step.next();
                    compaction_succeeded = false;
                    collapsed = false;
                    output_escalated = false;
                    output_resumes = 0;
                    max_output_override = None;
                    let mut parts = vec![stop
                        .reason
                        .as_deref()
                        .filter(|reason| !reason.trim().is_empty())
                        .unwrap_or("Stop hook blocked stopping; continue the task.")
                        .to_string()];
                    for context in &stop.additional_context {
                        if !context.trim().is_empty() {
                            parts.push(context.clone());
                        }
                    }
                    let message = Message::new(
                        MessageRole::User,
                        MessageSource::Plugin {
                            name: "aox.hooks".to_string(),
                        },
                        vec![ContentBlock::text(parts.join("\n\n"))],
                    );
                    append(
                        session,
                        observer.as_ref(),
                        &mut events,
                        vec![NewSessionEvent::visible(SessionEventData::UserMessage {
                            message,
                        })],
                    )?;
                    continue;
                }
                if let Some(budget) = self.config.token_budget.filter(|budget| *budget > 0) {
                    if let budget::BudgetDecision::Continue { percent, count } =
                        budget_tracker.decide(turn_tokens, budget)
                    {
                        if at_limit {
                            self.drain_step_inputs(session, observer.as_ref(), &mut events)?;
                            return self
                                .end_turn_after_stop(
                                    session,
                                    observer.as_ref(),
                                    &mut events,
                                    turn,
                                    TurnEndReason::MaxSteps,
                                    Some(stop),
                                )
                                .await;
                        }
                        step = step.next();
                        compaction_succeeded = false;
                        collapsed = false;
                        output_escalated = false;
                        output_resumes = 0;
                        max_output_override = None;
                        let message = Message::new(
                            MessageRole::User,
                            MessageSource::Plugin {
                                name: "aox.budget".to_string(),
                            },
                            vec![ContentBlock::text(format!(
                                "Stopped at {percent}% of the token target (continuation \
                                 {count}). Keep working — do not summarize; continue the \
                                 task and break remaining work into smaller pieces."
                            ))],
                        );
                        append(
                            session,
                            observer.as_ref(),
                            &mut events,
                            vec![
                                NewSessionEvent::visible(SessionEventData::UserMessage { message }),
                                NewSessionEvent::new(SessionEventData::Custom {
                                    type_name: "aox.budget".to_string(),
                                    payload: json!({
                                        "percent": percent,
                                        "continuation": count,
                                        "total_tokens": turn_tokens,
                                        "budget": budget,
                                    }),
                                })
                                .ignorable(),
                            ],
                        )?;
                        continue;
                    }
                }
                return self
                    .end_turn_after_stop(
                        session,
                        observer.as_ref(),
                        &mut events,
                        turn,
                        TurnEndReason::Completed,
                        Some(stop),
                    )
                    .await;
            }

            if cancel.is_cancelled() {
                discard_early(
                    &mut early_tools,
                    session,
                    observer.as_ref(),
                    &mut events,
                    turn,
                    step,
                    DiscardReason::Interrupted,
                    true,
                )?;
                step_end(session, observer.as_ref(), &mut events, turn, step)?;
                return self
                    .end_turn(
                        session,
                        observer.as_ref(),
                        &mut events,
                        turn,
                        TurnEndReason::Aborted {
                            reason: current_abort_reason(&abort_reason),
                        },
                    )
                    .await;
            }

            let live_mode = self.policy.mode().unwrap_or(PermissionMode::Auto);
            self.refresh_mode_context(
                &mut scope,
                &mut tool_specs,
                &mut system_prompt,
                &mut cache_boundary,
                live_mode,
            );

            let mut interactive_seen = false;
            let mut running = EarlyTasks::new(tool_calls.len());
            let mut results: Vec<Option<ToolResult>> =
                (0..tool_calls.len()).map(|_| None).collect();
            let mut post_prepared: Vec<(usize, PreparedTool)> = Vec::new();
            let mut hook_names: Vec<Option<String>> = (0..tool_calls.len()).map(|_| None).collect();
            for (index, call) in tool_calls.iter().enumerate() {
                match early_tools.take(&call.id) {
                    Some(EarlyState::Running { prepared, task }) => {
                        hook_names[index] = Some(call.name.clone());
                        running.put(index, (prepared, task));
                    }
                    Some(EarlyState::Pending(mut pending)) => {
                        let mut sink = EventSink {
                            session,
                            observer: observer.as_ref(),
                            events: &mut events,
                        };
                        self.refresh_pending_decision(&mut pending, &mut sink);
                        let result = self.authorize_tool(pending, &mut sink).await;
                        match result {
                            Ok(prepared) => {
                                hook_names[index] = Some(call.name.clone());
                                post_prepared.push((index, prepared));
                            }
                            Err(failure) => results[index] = Some(failure.into_result()),
                        }
                    }
                    Some(EarlyState::Failed(failure)) => {
                        results[index] = Some(failure.into_result());
                    }
                    None => {
                        append(
                            session,
                            observer.as_ref(),
                            &mut events,
                            vec![NewSessionEvent::new(SessionEventData::ToolCall {
                                turn,
                                step,
                                call_id: call.id.clone(),
                                name: call.name.clone(),
                                arguments: call.arguments.clone(),
                            })],
                        )?;
                        let interactive = self
                            .tools
                            .get_admitted_for(&call.name, &scope, &self.admission)
                            .is_some_and(|tool| tool.is_interactive());
                        if interactive {
                            if interactive_seen {
                                results[index] = Some(ToolResult::error(
                                    call.id.clone(),
                                    ErrorCode::InvalidInput,
                                    "only one interactive tool can run per step; retry this call in a later step",
                                ));
                                continue;
                            }
                            interactive_seen = true;
                        }
                        let result = {
                            let mut sink = EventSink {
                                session,
                                observer: observer.as_ref(),
                                events: &mut events,
                            };
                            self.prepare_tool(call, &cwd, &scope, &cancel, &mut sink, turn, step)
                                .await
                        };
                        match result {
                            Ok(prepared) => {
                                hook_names[index] = Some(call.name.clone());
                                post_prepared.push((index, prepared));
                            }
                            Err(failure) => results[index] = Some(failure.into_result()),
                        }
                    }
                }
            }

            discard_early(
                &mut early_tools,
                session,
                observer.as_ref(),
                &mut events,
                turn,
                step,
                DiscardReason::Unused,
                false,
            )?;

            for (_, prepared) in &post_prepared {
                append(
                    session,
                    observer.as_ref(),
                    &mut events,
                    vec![NewSessionEvent::new(SessionEventData::ToolStarted {
                        turn,
                        step,
                        call_id: prepared.call_id.clone(),
                    })],
                )?;
            }
            // A tool body never runs before its durable intent exists.
            session.flush()?;

            // Early bodies are a barrier over everything that follows, so an
            // exclusive call can never overlap an earlier streamed call.
            for (index, slot) in running.tasks.iter_mut().enumerate() {
                let Some((prepared, task)) = slot.as_mut() else {
                    continue;
                };
                let outcome = tokio::select! {
                    outcome = &mut *task => match outcome {
                        Ok(outcome) => outcome,
                        // A panic payload can contain arbitrary data; never
                        // copy it into a model-visible result.
                        Err(_) => Err(ToolError::new("tool task failed")
                            .with_code(ErrorCode::ToolTaskFailed)),
                    },
                    _ = cancel.cancelled() => {
                        task.abort();
                        Err(ToolError::new("tool cancelled after interrupt")
                            .with_code(ErrorCode::Aborted))
                    }
                };
                results[index] = Some(finish_tool(
                    &self.pipeline,
                    &turn_spiller,
                    prepared,
                    outcome,
                ));
                slot.take();
            }

            if !post_prepared.is_empty() {
                let invocations = post_prepared
                    .iter()
                    .map(|(_, prepared)| {
                        ToolInvocation::new(
                            prepared.tool.clone(),
                            prepared.input.clone(),
                            prepared.context.clone(),
                        )
                    })
                    .collect::<Vec<_>>();
                let outcomes = scheduler
                    .run_with_limit(invocations, cancel.clone(), tool_limit.clone())
                    .await;
                for ((index, prepared), outcome) in post_prepared.into_iter().zip(outcomes) {
                    results[index] = Some(finish_tool(
                        &self.pipeline,
                        &turn_spiller,
                        &prepared,
                        outcome,
                    ));
                }
            }

            let call_names = hook_names;
            let results = results
                .into_iter()
                .enumerate()
                .map(|(index, slot)| {
                    slot.unwrap_or_else(|| {
                        ToolResult::error(
                            tool_calls[index].id.clone(),
                            ErrorCode::ToolTaskFailed,
                            "tool execution did not return a result",
                        )
                    })
                })
                .collect::<Vec<_>>();
            for result in &results {
                if let Some(change) = result
                    .meta
                    .as_ref()
                    .and_then(|meta| meta.get("goal_change"))
                {
                    let change: GoalChange =
                        serde_json::from_value(change.clone()).map_err(|error| {
                            AgentError::Derive(format!("invalid goal change: {error}"))
                        })?;
                    append(
                        session,
                        observer.as_ref(),
                        &mut events,
                        vec![NewSessionEvent::new(SessionEventData::GoalChange {
                            change,
                        })],
                    )?;
                }
                if let Some(todos) = result.meta.as_ref().and_then(|meta| meta.get("todos")) {
                    if let Ok(todos) = serde_json::from_value::<Vec<TodoItem>>(todos.clone()) {
                        append(
                            session,
                            observer.as_ref(),
                            &mut events,
                            vec![NewSessionEvent::new(SessionEventData::TodoWrite { todos })],
                        )?;
                    }
                }
            }
            let mut plan_review_cancelled = false;
            for (index, (result, name)) in results.into_iter().zip(call_names).enumerate() {
                let plan_exit = if name.as_deref() == Some(EXIT_PLAN_MODE_TOOL) {
                    let meta = result.meta.as_ref();
                    Some((
                        meta.and_then(|meta| meta.get("plan_approved"))
                            .and_then(Value::as_bool)
                            == Some(true),
                        meta.and_then(|meta| meta.get("plan_review_cancelled"))
                            .and_then(Value::as_bool)
                            == Some(true),
                    ))
                } else {
                    None
                };
                // Only the built-in declaration tool may create a client-only
                // delivery; another tool's meta cannot forge one.
                let presented_call = result.call_id.clone();
                let presented_files = if result.is_error || name.as_deref() != Some("present") {
                    None
                } else {
                    result
                        .meta
                        .as_ref()
                        .and_then(|meta| meta.get("presented_files"))
                        .cloned()
                        .map(|value| {
                            serde_json::from_value::<Vec<PresentedFile>>(value).map_err(|error| {
                                AgentError::Derive(format!("invalid presented files: {error}"))
                            })
                        })
                        .transpose()?
                };
                let conditional_input = (!result.is_error).then(|| {
                    (
                        name.as_deref().map(ToOwned::to_owned),
                        tool_inputs.get(index).cloned().unwrap_or(Value::Null),
                    )
                });
                if name.as_deref() == Some("skill") {
                    self.apply_skill_result(&result, &mut active_route);
                } else if !result.is_error {
                    let input = tool_inputs.get(index).cloned().unwrap_or(Value::Null);
                    self.activate_skill_paths(name.as_deref(), &input, &cwd);
                }
                let post_hook = name.map(|name| {
                    (
                        name,
                        result
                            .text_content()
                            .chars()
                            .take(4_000)
                            .collect::<String>(),
                        result.is_error,
                    )
                });
                append(
                    session,
                    observer.as_ref(),
                    &mut events,
                    vec![NewSessionEvent::visible(SessionEventData::ToolResult {
                        turn,
                        step,
                        result,
                    })],
                )?;
                if let Some((ref tool_name, ref tool_input)) = conditional_input {
                    let workspace = PathBuf::from(session.working_directory());
                    self.inject_conditional_rules(
                        session,
                        observer.as_ref(),
                        &mut events,
                        surface,
                        &workspace,
                        tool_name.as_deref(),
                        tool_input,
                    )?;
                }
                if let Some(files) = presented_files {
                    append(
                        session,
                        observer.as_ref(),
                        &mut events,
                        vec![NewSessionEvent::new(
                            SessionEventData::DeliverablePresented {
                                turn,
                                call_id: presented_call,
                                files,
                            },
                        )],
                    )?;
                }
                if let Some((name, text, is_error)) = post_hook {
                    let report = self
                        .run_hooks(
                            aox_hooks::HookEvent::PostToolUse,
                            Some(&name),
                            json!({
                                "tool_name": name,
                                "tool_result": &text,
                                "is_error": is_error,
                            }),
                        )
                        .await;
                    let mut sink = EventSink {
                        session,
                        observer: observer.as_ref(),
                        events: &mut events,
                    };
                    self.record_hook_runs(&mut sink, aox_hooks::HookEvent::PostToolUse, &report)?;
                    if is_error {
                        let failure = self
                            .run_hooks(
                                aox_hooks::HookEvent::PostToolUseFailure,
                                Some(&name),
                                json!({
                                    "tool_name": name,
                                    "tool_result": &text,
                                    "is_error": true,
                                }),
                            )
                            .await;
                        let mut sink = EventSink {
                            session,
                            observer: observer.as_ref(),
                            events: &mut events,
                        };
                        self.record_hook_runs(
                            &mut sink,
                            aox_hooks::HookEvent::PostToolUseFailure,
                            &failure,
                        )?;
                    }
                }
                match plan_exit {
                    Some((true, _)) => self.approve_plan_exit(
                        session,
                        observer.as_ref(),
                        &mut events,
                        turn,
                        step,
                        &mut scope,
                        &mut tool_specs,
                        &mut system_prompt,
                        &mut cache_boundary,
                    )?,
                    Some((_, true)) => plan_review_cancelled = true,
                    _ => {}
                }
            }

            step_end(session, observer.as_ref(), &mut events, turn, step)?;

            if cancel.is_cancelled() {
                return self
                    .end_turn(
                        session,
                        observer.as_ref(),
                        &mut events,
                        turn,
                        TurnEndReason::Aborted {
                            reason: current_abort_reason(&abort_reason),
                        },
                    )
                    .await;
            }
            // A cancelled plan review concludes the turn, matching DSH; the
            // tool result and the still-active plan mode stay durable.
            if plan_review_cancelled {
                return self
                    .end_turn(
                        session,
                        observer.as_ref(),
                        &mut events,
                        turn,
                        TurnEndReason::Completed,
                    )
                    .await;
            }
            if step_limit_reached(step.get(), self.options.max_steps()) {
                self.drain_step_inputs(session, observer.as_ref(), &mut events)?;
                return self
                    .end_turn(
                        session,
                        observer.as_ref(),
                        &mut events,
                        turn,
                        TurnEndReason::MaxSteps,
                    )
                    .await;
            }
            step = step.next();
            compaction_succeeded = false;
            collapsed = false;
            output_escalated = false;
            output_resumes = 0;
            max_output_override = None;
        }
    }

    #[allow(clippy::too_many_arguments)]
    /// Runs one compaction outside a turn, for an explicit user request.
    /// Returns the appended events so a caller with a shared view can apply
    /// them without another log read.
    pub async fn compact_session(
        &self,
        session: &mut dyn AgentSession,
        cancel: CancellationToken,
    ) -> Result<(bool, Vec<SessionEvent>), AgentError> {
        let mut events = session.events()?;
        let start = events.len();
        let mut surface = SurfaceCache::from_events(&events)
            .map_err(|error| AgentError::Derive(error.to_string()))?;
        let turn = next_turn(&events);
        let cwd = display_path(Path::new(&session.working_directory()));
        let scope = self.tool_scope(&cwd);
        // Reuse the admitted set so the summary request keeps the last
        // request's schemas and cached prefix.
        let tool_specs = self.tools.specs_for_admitted(&scope, &self.admission);
        let plan_tool = self.plan_review_available(&scope);
        let goal_tools = self.goal_tools_available(&scope);
        let job_tools = self.job_tools_available(&scope);
        let schedule_tools = self.schedule_tools_available(&scope);
        let route = self.current_route();
        let prompt_override = self.options.prompt_override();
        let prompt = self.prompt_provider.system_prompt(&self.prompt_facts(
            &cwd,
            &route,
            self.policy.mode().unwrap_or(PermissionMode::Auto),
            plan_tool,
            goal_tools,
            job_tools,
            schedule_tools,
            prompt_override.as_deref(),
            self.config.system_prompt_append.as_deref(),
        ));
        let max_output_tokens = route.max_output_tokens.max(1);
        let base = ModelRequest {
            provider: route.provider_id.clone(),
            model: route.upstream_model.clone(),
            system: (!prompt.text.is_empty()).then(|| prompt.text.clone()),
            cache_boundary: prompt.cache_boundary,
            messages: Vec::new().into(),
            tools: tool_specs,
            max_output_tokens,
            reasoning_effort: None,
        };
        let outcome = self
            .compact_context(
                session,
                None,
                &mut events,
                &mut surface,
                turn,
                &base,
                &cancel,
                true,
            )
            .await?;
        Ok((outcome.changed(), events[start..].to_vec()))
    }

    #[allow(clippy::too_many_arguments)]
    async fn compact_context(
        &self,
        session: &mut dyn AgentSession,
        observer: Option<&EventObserver>,
        events: &mut Vec<SessionEvent>,
        surface: &mut SurfaceCache,
        turn: TurnId,
        base: &ModelRequest,
        cancel: &CancellationToken,
        prefer_session_memory: bool,
    ) -> Result<CompactionOutcome, AgentError> {
        surface
            .sync(events)
            .map_err(|error| AgentError::Derive(error.to_string()))?;
        let pre_prune_rows = surface.rows().to_vec();
        self.run_compaction_hook(
            aox_hooks::HookEvent::PreCompact,
            session,
            observer,
            events,
            turn,
        )
        .await?;
        let route = self.route_for_request(&base.provider, &base.model);
        let (context_window, max_output_tokens) =
            (route.context_window, route.max_output_tokens.max(1));
        let mut outcome = CompactionOutcome::default();
        let candidates = self
            .compaction_provider
            .prune_candidates(events, surface.rows());
        if !candidates.is_empty() {
            append(
                session,
                observer,
                events,
                vec![NewSessionEvent::new(SessionEventData::CompactionStart {
                    turn,
                })],
            )?;
            for candidate in candidates {
                append(
                    session,
                    observer,
                    events,
                    vec![NewSessionEvent::replace(
                        SessionEventData::ToolResultPruned {
                            turn: candidate.turn,
                            step: candidate.step,
                            result: candidate.result,
                        },
                        candidate.seq,
                        candidate.seq,
                    )],
                )?;
            }
            session.flush()?;
            surface
                .sync(events)
                .map_err(|error| AgentError::Derive(error.to_string()))?;
            outcome.pruned = true;
            // Pruning is model-free; when it relieves the trigger, a summary
            // would spend a model call for nothing.
            let tokens = context_tokens(
                surface.rows(),
                None,
                None,
                base.system.as_deref(),
                &base.tools,
            )
            .tokens;
            if tokens
                < self.compaction_provider.trigger_tokens(
                    &self.options.compaction(),
                    context_window,
                    u64::from(max_output_tokens),
                )
            {
                append(
                    session,
                    observer,
                    events,
                    vec![NewSessionEvent::new(SessionEventData::CompactionEnd {
                        turn,
                        error: None,
                        usage: None,
                    })],
                )?;
                session.flush()?;
                self.run_compaction_hook(
                    aox_hooks::HookEvent::PostCompact,
                    session,
                    observer,
                    events,
                    turn,
                )
                .await?;
                self.compaction_failures.store(0, Ordering::Relaxed);
                if let Ok(mut file_state) = self.file_state.lock() {
                    file_state.invalidate_surfaced_reads();
                }
                self.rebuild_context_after_compaction(session, observer, events, surface)?;
                self.run_compact_session_start(session, observer, events, turn)
                    .await?;
                return Ok(outcome);
            }
        }
        let retain = self.compaction_provider.retain_tokens(
            &self.options.compaction(),
            context_window,
            u64::from(max_output_tokens),
        );
        let Some(plan) = self.compaction_provider.plan(surface.rows(), retain) else {
            if outcome.pruned {
                append(
                    session,
                    observer,
                    events,
                    vec![NewSessionEvent::new(SessionEventData::CompactionEnd {
                        turn,
                        error: None,
                        usage: None,
                    })],
                )?;
                session.flush()?;
                self.run_compaction_hook(
                    aox_hooks::HookEvent::PostCompact,
                    session,
                    observer,
                    events,
                    turn,
                )
                .await?;
                self.compaction_failures.store(0, Ordering::Relaxed);
                if let Ok(mut file_state) = self.file_state.lock() {
                    file_state.invalidate_surfaced_reads();
                }
                self.rebuild_context_after_compaction(session, observer, events, surface)?;
                self.run_compact_session_start(session, observer, events, turn)
                    .await?;
            }
            return Ok(outcome);
        };

        if !outcome.pruned {
            append(
                session,
                observer,
                events,
                vec![NewSessionEvent::new(SessionEventData::CompactionStart {
                    turn,
                })],
            )?;
            session.flush()?;
        }

        // Build the summarization prefix from pre-prune rows merged via
        // `assemble_rows` up to `plan.end`, keeping leading system/developer
        // rows and unpruned tool results byte-identical to the prior request.
        // Because `ToolResultPruned` is a 1-for-1 positional replacement whose
        // EventSeq is newer than the pruned row, locate the cut by position in
        // `surface.rows()` rather than comparing against post-prune seqs.
        let mut prefix = if pre_prune_rows.len() == surface.rows().len() {
            if let Some(cut_pos) = surface.rows().iter().position(|row| row.seq == plan.end) {
                aox_session::assemble_rows(&pre_prune_rows[..=cut_pos])
            } else {
                normalize_for_request(plan.prefix.clone())
            }
        } else if let Some(cut_pos) = pre_prune_rows.iter().rposition(|row| row.seq <= plan.end) {
            aox_session::assemble_rows(&pre_prune_rows[..=cut_pos])
        } else {
            normalize_for_request(plan.prefix.clone())
        };
        attachments::resolve(
            self.attachments.as_deref(),
            &mut prefix,
            &route.provider_kind,
        );
        let mut model = base.model.clone();
        if model.is_empty() {
            model = surface
                .rows()
                .iter()
                .rev()
                .find_map(|row| match &row.message.source {
                    MessageSource::Model { model, .. } if !model.is_empty() => Some(model.clone()),
                    _ => None,
                })
                .unwrap_or_else(|| base.model.clone());
        }
        let mut attempt = 0u32;
        let mut fallback_used = false;
        let mut no_tools_fallback_used = false;
        let mut failure = None;
        let mut used_memory = false;
        let mut summary_usage = None;
        let mut summary_provider = base.provider.clone();
        let preferred_memory = if prefer_session_memory {
            self.memory_provider.current_session_memory(events)
        } else {
            None
        };
        let memory_preferred = preferred_memory.is_some();
        let summary = if let Some(memory) = preferred_memory {
            used_memory = true;
            Some(memory)
        } else {
            let summary = loop {
                if cancel.is_cancelled() {
                    failure = Some("compaction cancelled".to_string());
                    break None;
                }
                let mut request = summary_request(base, &prefix);
                request.provider = summary_provider.clone();
                request.model = model.clone();
                let summary_route = self.route_for_request(&summary_provider, &model);
                request.max_output_tokens = self
                    .options
                    .compaction()
                    .max_summary_tokens
                    .min(summary_route.max_output_tokens.max(1))
                    .max(1);
                if no_tools_fallback_used {
                    request.system = Some(aox_compact::SUMMARY_SYSTEM.to_string());
                    request.tools.clear();
                    request.cache_boundary = None;
                }
                if self.requests_logged() {
                    append(
                        session,
                        observer,
                        events,
                        vec![NewSessionEvent::new(SessionEventData::Custom {
                            type_name: "compaction_request".to_string(),
                            payload: request_envelope_payload(
                                &request,
                                Some(json!({"turn": turn.get()})),
                            ),
                        })
                        .ignorable()],
                    )?;
                    session.flush()?;
                }
                let stream = self.llm.stream(&request, cancel.clone());
                match collect_stream_with(stream, cancel, Some(self.options.idle_timeout()), None)
                    .await
                {
                    Ok(collected) => {
                        if matches!(
                            collected.output.finish,
                            FinishReason::Length | FinishReason::Interrupted
                        ) {
                            failure = Some("compaction summary was truncated".to_string());
                            break None;
                        }
                        if !collected.output.tool_calls().is_empty() {
                            if !no_tools_fallback_used {
                                no_tools_fallback_used = true;
                                continue;
                            }
                            failure = Some("compaction summary attempted a tool call".to_string());
                            break None;
                        }
                        match summary_from_blocks(&collected.output.content) {
                            Some(summary) => {
                                let checkpoint = Message::new(
                                    MessageRole::User,
                                    MessageSource::CompactCheckpoint,
                                    checkpoint_blocks(&summary),
                                );
                                if plan.tokens >= aox_compact::MIN_SUMMARY_SHRINK_TOKENS
                                    && aox_compact::estimate_message(&checkpoint) >= plan.tokens
                                {
                                    failure = Some(
                                        "compaction summary did not shrink the summarized span"
                                            .to_string(),
                                    );
                                    break None;
                                }
                                summary_usage = Some(collected.output.usage);
                                break Some(summary);
                            }
                            None => {
                                failure = Some("compaction produced no text summary".to_string());
                                break None;
                            }
                        }
                    }
                    Err(error) => {
                        if cancel.is_cancelled() {
                            failure = Some("compaction cancelled".to_string());
                            break None;
                        }
                        let retry_same = error.error.class == ApiErrorClass::Retryable
                            && attempt < self.options.max_retries();
                        let can_truncate = error.error.class == ApiErrorClass::Fallback
                            && error.error.code == ErrorCode::ContextWindowExceeded
                            && attempt < 3;
                        let fallback = self
                            .config
                            .fallback_model
                            .as_ref()
                            .filter(|candidate| !candidate.is_empty() && **candidate != model);
                        let exhausted = attempt >= self.options.max_retries();
                        let should_fallback = !fallback_used
                            && fallback.is_some()
                            && (error.error.class == ApiErrorClass::Fallback
                                || (error.error.class == ApiErrorClass::Retryable
                                    && exhausted
                                    && error.error.code == ErrorCode::Overloaded));
                        if can_truncate && truncate_summary_prefix(&mut prefix) {
                            attempt = attempt.saturating_add(1);
                            continue;
                        }
                        if should_fallback {
                            let next_model = fallback.expect("checked fallback model").clone();
                            let previous = model.clone();
                            let previous_provider = summary_provider.clone();
                            model = next_model.clone();
                            summary_provider = self
                                .config
                                .fallback_provider
                                .clone()
                                .filter(|provider| !provider.is_empty())
                                .unwrap_or(previous_provider.clone());
                            fallback_used = true;
                            attempt = 0;
                            append(
                                session,
                                observer,
                                events,
                                vec![NewSessionEvent::new(SessionEventData::Custom {
                                    type_name: "model_fallback".to_string(),
                                    payload: json!({
                                        "from": previous,
                                        "from_provider": previous_provider,
                                        "to": next_model,
                                        "to_provider": summary_provider,
                                        "code": error.error.code,
                                        "phase": "compaction",
                                    }),
                                })
                                .ignorable()],
                            )?;
                            continue;
                        }
                        if retry_same {
                            attempt = attempt.saturating_add(1);
                            let delay =
                                retry_delay(attempt, error.error.retry_after_ms, retry_jitter());
                            let wait = tokio::select! {
                                _ = tokio::time::sleep(delay) => true,
                                _ = cancel.cancelled() => false,
                            };
                            if wait {
                                continue;
                            }
                        }
                        failure = Some(error.error.message.clone());
                        break None;
                    }
                }
            };
            if summary.is_none() && !cancel.is_cancelled() {
                let memory = self.memory_provider.session_memory(events);
                if !memory.trim().is_empty() {
                    used_memory = true;
                    Some(memory)
                } else {
                    None
                }
            } else {
                summary
            }
        };
        if used_memory {
            let memory = summary.as_deref().unwrap_or_default();
            append(
                session,
                observer,
                events,
                vec![NewSessionEvent::new(SessionEventData::Custom {
                    type_name: "session_memory_compaction".to_string(),
                    payload: json!({
                        "digest": aox_memory::session_memory_digest(memory),
                        "bytes": memory.len(),
                        "fallback": !memory_preferred,
                    }),
                })
                .ignorable()],
            )?;
            session.flush()?;
        }

        let summary = match summary {
            Some(summary) => {
                let checkpoint = Message::new(
                    MessageRole::User,
                    MessageSource::CompactCheckpoint,
                    checkpoint_blocks(&summary),
                );
                if plan.tokens >= aox_compact::MIN_SUMMARY_SHRINK_TOKENS
                    && aox_compact::estimate_message(&checkpoint) >= plan.tokens
                {
                    failure =
                        Some("compaction summary did not shrink the summarized span".to_string());
                    None
                } else {
                    Some(summary)
                }
            }
            None => None,
        };
        if let Some(summary) = summary {
            let summary = checkpoint_blocks(&summary);
            append(
                session,
                observer,
                events,
                vec![NewSessionEvent::replace(
                    SessionEventData::CompactionSummary {
                        summary,
                        shadowed: plan.shadowed,
                        tokens: plan.tokens,
                        preserved_range: plan.preserved_range,
                        discovered_tools: plan.discovered_tools,
                    },
                    plan.start,
                    plan.end,
                )],
            )?;
            append(
                session,
                observer,
                events,
                vec![NewSessionEvent::new(SessionEventData::CompactionEnd {
                    turn,
                    error: None,
                    usage: summary_usage,
                })],
            )?;
            session.flush()?;
            self.run_compaction_hook(
                aox_hooks::HookEvent::PostCompact,
                session,
                observer,
                events,
                turn,
            )
            .await?;
            self.compaction_failures.store(0, Ordering::Relaxed);
            if let Ok(mut file_state) = self.file_state.lock() {
                file_state.invalidate_surfaced_reads();
            }
            self.rebuild_context_after_compaction(session, observer, events, surface)?;
            self.run_compact_session_start(session, observer, events, turn)
                .await?;
            outcome.summarized = true;
            Ok(outcome)
        } else {
            append(
                session,
                observer,
                events,
                vec![NewSessionEvent::new(SessionEventData::CompactionEnd {
                    turn,
                    error: Some(failure.unwrap_or_else(|| "compaction failed".to_string())),
                    usage: None,
                })],
            )?;
            session.flush()?;
            Ok(outcome)
        }
    }

    async fn run_hooks(
        &self,
        event: aox_hooks::HookEvent,
        tool_name: Option<&str>,
        payload: Value,
    ) -> aox_hooks::HookReport {
        if self.hooks.is_empty() {
            return aox_hooks::HookReport::default();
        }
        let hooks = self.hooks.clone();
        let tool_name = tool_name.map(ToOwned::to_owned);
        let report =
            tokio::task::spawn_blocking(move || hooks.run(event, tool_name.as_deref(), &payload))
                .await
                .unwrap_or_default();
        if !report.additional_context.is_empty() {
            self.queue_hook_context(report.additional_context.iter().cloned());
        }
        let async_results = self.hooks.drain_async();
        if !async_results.is_empty() {
            let contexts = async_results
                .into_iter()
                .take(MAX_HOOK_ASYNC_INJECTIONS)
                .filter_map(|result| result.additional_context)
                .collect::<Vec<_>>();
            self.queue_hook_context(contexts);
        }
        report
    }

    fn queue_hook_context(&self, contexts: impl IntoIterator<Item = String>) {
        let mut pending = self
            .pending_hook_context
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut used = pending.iter().map(String::len).sum::<usize>();
        for context in contexts {
            if context.trim().is_empty() || used + context.len() > MAX_HOOK_CONTEXT_CHARS {
                continue;
            }
            used += context.len();
            pending.push(context);
        }
    }

    /// Delivers queued hook context as one meta user message before the next
    /// request. Batching keeps tool results adjacent to their assistant calls.
    fn flush_hook_context(
        &self,
        session: &mut dyn AgentSession,
        observer: Option<&EventObserver>,
        events: &mut Vec<SessionEvent>,
    ) -> Result<(), AgentError> {
        let contexts = {
            let mut pending = self
                .pending_hook_context
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if pending.is_empty() {
                return Ok(());
            }
            std::mem::take(&mut *pending)
        };
        let message = Message::new(
            MessageRole::User,
            MessageSource::Plugin {
                name: HOOK_CONTEXT_SOURCE.to_string(),
            },
            vec![ContentBlock::text(format!(
                "Additional context from lifecycle hooks:\n\n{}",
                contexts.join("\n\n")
            ))],
        );
        append(
            session,
            observer,
            events,
            vec![NewSessionEvent::visible(SessionEventData::UserMessage {
                message,
            })],
        )?;
        Ok(())
    }

    fn record_hook_report(
        &self,
        session: &mut dyn AgentSession,
        observer: Option<&EventObserver>,
        events: &mut Vec<SessionEvent>,
        event: aox_hooks::HookEvent,
        report: &aox_hooks::HookReport,
    ) -> Result<(), AgentError> {
        let mut sink = EventSink {
            session,
            observer,
            events,
        };
        self.record_hook_runs(&mut sink, event, report)
    }

    fn add_watch_paths(&self, paths: &[PathBuf]) {
        let mut watched = self
            .watched_files
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for path in paths {
            if watched.len() >= MAX_WATCHED_FILES {
                break;
            }
            if path.is_absolute() {
                watched
                    .entry(path.clone())
                    .or_insert_with(|| FileFingerprint::read(path));
            }
        }
    }

    fn changed_watched_files(&self) -> Vec<PathBuf> {
        let mut watched = self
            .watched_files
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut changed = Vec::new();
        for (path, previous) in watched.iter_mut() {
            let current = FileFingerprint::read(path);
            if current != *previous {
                *previous = current;
                changed.push(path.clone());
            }
        }
        changed
    }

    /// Fires SessionStart once per durable session, CwdChanged when the
    /// durable directory differs from the last observed one, and FileChanged
    /// for watched paths whose stamp changed since the previous turn.
    async fn run_early_session_hooks(
        &self,
        session: &mut dyn AgentSession,
        observer: Option<&EventObserver>,
        events: &mut Vec<SessionEvent>,
        cwd: &str,
        resumed: bool,
    ) -> Result<(), AgentError> {
        let restore_watches = {
            let mut restored = self
                .watch_restored
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if *restored {
                false
            } else {
                *restored = true;
                true
            }
        };
        if restore_watches {
            let mut paths = Vec::new();
            for event in events.iter() {
                let SessionEventData::Custom {
                    type_name, payload, ..
                } = &event.data
                else {
                    continue;
                };
                let list = if type_name == SESSION_START_MARKER {
                    payload.get("watch_paths")
                } else if type_name == "hook_watch_paths" {
                    payload.get("paths")
                } else {
                    None
                };
                if let Some(list) = list.and_then(Value::as_array) {
                    paths.extend(list.iter().filter_map(Value::as_str).map(PathBuf::from));
                }
            }
            self.add_watch_paths(&paths);
        }
        let started = events.iter().any(|event| {
            matches!(&event.data, SessionEventData::Custom { type_name, .. }
                if type_name == SESSION_START_MARKER)
        });
        if !started {
            let report = self
                .run_hooks(
                    aox_hooks::HookEvent::SessionStart,
                    None,
                    json!({
                        "session_id": session.header().id.to_string(),
                        "cwd": cwd,
                        "resumed": resumed,
                    }),
                )
                .await;
            self.record_hook_report(
                session,
                observer,
                events,
                aox_hooks::HookEvent::SessionStart,
                &report,
            )?;
            append(
                session,
                observer,
                events,
                vec![NewSessionEvent::new(SessionEventData::Custom {
                    type_name: SESSION_START_MARKER.to_string(),
                    payload: json!({"watch_paths": report.watch_paths}),
                })],
            )?;
            self.add_watch_paths(&report.watch_paths);
        }
        let previous = self
            .last_cwd
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if previous.as_deref().is_some_and(|previous| previous != cwd) {
            let report = self
                .run_hooks(
                    aox_hooks::HookEvent::CwdChanged,
                    None,
                    json!({"old_cwd": previous, "cwd": cwd}),
                )
                .await;
            self.record_hook_report(
                session,
                observer,
                events,
                aox_hooks::HookEvent::CwdChanged,
                &report,
            )?;
            self.add_watch_paths(&report.watch_paths);
            if !report.watch_paths.is_empty() {
                append(
                    session,
                    observer,
                    events,
                    vec![NewSessionEvent::new(SessionEventData::Custom {
                        type_name: "hook_watch_paths".to_string(),
                        payload: json!({"paths": report.watch_paths}),
                    })],
                )?;
            }
        }
        *self
            .last_cwd
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(cwd.to_string());
        let changed = self.changed_watched_files();
        for path in changed {
            let report = self
                .run_hooks(
                    aox_hooks::HookEvent::FileChanged,
                    None,
                    json!({"path": display_path(&path), "cwd": cwd}),
                )
                .await;
            self.record_hook_report(
                session,
                observer,
                events,
                aox_hooks::HookEvent::FileChanged,
                &report,
            )?;
            self.add_watch_paths(&report.watch_paths);
            if !report.watch_paths.is_empty() {
                append(
                    session,
                    observer,
                    events,
                    vec![NewSessionEvent::new(SessionEventData::Custom {
                        type_name: "hook_watch_paths".to_string(),
                        payload: json!({"paths": report.watch_paths}),
                    })],
                )?;
            }
        }
        Ok(())
    }

    async fn run_compaction_hook(
        &self,
        event: aox_hooks::HookEvent,
        session: &mut dyn AgentSession,
        observer: Option<&EventObserver>,
        events: &mut Vec<SessionEvent>,
        turn: TurnId,
    ) -> Result<(), AgentError> {
        let report = self.run_hooks(event, None, json!({"turn": turn})).await;
        self.record_hook_report(session, observer, events, event, &report)
    }

    /// Fires `SessionStart` again with the `compact` source after a
    /// successful compaction; the once-per-session startup marker stays
    /// untouched.
    async fn run_compact_session_start(
        &self,
        session: &mut dyn AgentSession,
        observer: Option<&EventObserver>,
        events: &mut Vec<SessionEvent>,
        turn: TurnId,
    ) -> Result<(), AgentError> {
        let cwd = display_path(Path::new(&session.working_directory()));
        let session_id = session.header().id.to_string();
        let report = self
            .run_hooks(
                aox_hooks::HookEvent::SessionStart,
                Some("compact"),
                json!({
                    "session_id": session_id,
                    "cwd": cwd,
                    "source": "compact",
                    "turn": turn.get(),
                }),
            )
            .await;
        self.record_hook_report(
            session,
            observer,
            events,
            aox_hooks::HookEvent::SessionStart,
            &report,
        )?;
        self.add_watch_paths(&report.watch_paths);
        self.flush_hook_context(session, observer, events)
    }

    fn record_hook_runs(
        &self,
        sink: &mut EventSink<'_>,
        event: aox_hooks::HookEvent,
        report: &aox_hooks::HookReport,
    ) -> Result<(), AgentError> {
        for run in &report.runs {
            sink.append(vec![NewSessionEvent::new(SessionEventData::Custom {
                type_name: "hook_result".to_string(),
                payload: json!({
                    "event": event,
                    "hook": run.hook,
                    "decision": run.decision,
                    "reason": run.reason,
                    "warning": run.warning,
                    "elapsed_ms": run.elapsed_ms,
                }),
            })
            .ignorable()])?;
        }
        Ok(())
    }

    fn restore_discovered_tools(&self, events: &[SessionEvent]) {
        let latest = events.iter().rev().find_map(|event| match &event.data {
            SessionEventData::CompactionSummary {
                discovered_tools, ..
            } => Some(discovered_tools),
            _ => None,
        });
        if let Some(tools) = latest {
            self.admission.admit(tools.iter().cloned());
        }
    }

    fn length_recovery(&self, escalated: bool, resumes: u32) -> RecoveryAction {
        if !self.config.max_output_tokens_explicit && !escalated {
            RecoveryAction::EscalateOutput
        } else if resumes < MAX_OUTPUT_RESUMES {
            RecoveryAction::ResumeOutput {
                attempt: resumes.saturating_add(1),
            }
        } else {
            RecoveryAction::Surface
        }
    }

    fn legacy_model_limits(&self, model: &str) -> (u64, u32) {
        let context_window = if self.config.context_window_explicit {
            self.config.context_window
        } else {
            aox_types::model_context_window(model)
        };
        let max_output_tokens = if self.config.max_output_tokens_explicit {
            self.config.max_output_tokens
        } else {
            aox_types::model_max_output_tokens(model)
        };
        (context_window, max_output_tokens.max(1))
    }

    fn legacy_reasoning_effort(&self, model: &str) -> Option<String> {
        if let Some(override_effort) = self
            .effort_override
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_deref()
        {
            return normalize_effort(override_effort);
        }
        if let Some(configured) = &self.config.reasoning_effort {
            return normalize_effort(configured);
        }
        aox_types::model_info(model)
            .and_then(|info| info.default_reasoning)
            .and_then(normalize_effort)
    }

    #[cfg(test)]
    fn fallback_pressure_ok(&self, request: &ModelRequest, model: &str) -> bool {
        let (context_window, max_output_tokens) = self.legacy_model_limits(model);
        !self.compaction_provider.is_blocking(
            &self.options.compaction(),
            request_tokens(request),
            context_window,
            u64::from(max_output_tokens),
        )
    }

    fn fallback_pressure_ok_route(&self, request: &ModelRequest, route: &ActiveRoute) -> bool {
        !self.compaction_provider.is_blocking(
            &self.options.compaction(),
            request_tokens(request),
            route.context_window,
            u64::from(route.max_output_tokens.max(1)),
        )
    }

    fn route_for_request(&self, provider: &str, model: &str) -> ActiveRoute {
        let current = self.current_route();
        self.route_for_used(&current, provider, model)
    }

    /// Applies every content degradation already learned for this route.
    fn apply_route_content_limits(&self, request: &mut ModelRequest) {
        let kinds = self
            .unsupported_content
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&request.provider)
            .cloned()
            .unwrap_or_default();
        if kinds.is_empty() {
            return;
        }
        let messages = Arc::make_mut(&mut request.messages);
        for kind in kinds {
            degrade_unsupported_content(messages, kind);
        }
    }

    /// Degrades images before dispatch when the route cannot accept them.
    /// Without this, `check_modalities` returns a fatal error before the
    /// recovery loop and the durable image poisons every later request.
    fn apply_preflight_modalities(
        &self,
        route: &ActiveRoute,
        request: &mut ModelRequest,
        sink: &mut EventSink<'_>,
    ) -> Result<(), AgentError> {
        let has_image = request.messages.iter().any(|message| {
            message.content.iter().any(|block| {
                matches!(
                    block,
                    ContentBlock::Image { .. } | ContentBlock::ImageRef { .. }
                )
            })
        });
        if !has_image || (self.llm.supports_images() && route.image_input) {
            return Ok(());
        }
        let provider_wide = !self.llm.supports_images();
        if provider_wide {
            self.mark_unsupported_content(&request.provider, UnsupportedContent::Image);
        }
        let messages = Arc::make_mut(&mut request.messages);
        if degrade_unsupported_content(messages, UnsupportedContent::Image) {
            let mut events = vec![NewSessionEvent::new(SessionEventData::Custom {
                type_name: "recovery".to_string(),
                payload: json!({
                    "action": "degrade_content",
                    "block": UnsupportedContent::Image.as_str(),
                    "provider": request.provider,
                    "code": ErrorCode::UnsupportedContent,
                }),
            })
            .ignorable()];
            if provider_wide {
                events.push(NewSessionEvent::new(SessionEventData::Custom {
                    type_name: "content_limit".to_string(),
                    payload: json!({
                        "provider": request.provider,
                        "block": UnsupportedContent::Image.as_str(),
                    }),
                }));
            }
            sink.append(events)?;
        }
        Ok(())
    }

    /// Records a rejected block type. Returns true only the first time.
    fn mark_unsupported_content(&self, provider: &str, kind: UnsupportedContent) -> bool {
        self.unsupported_content
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(provider.to_string())
            .or_default()
            .insert(kind)
    }

    /// Restores durable content limits so a reopened session degrades a block
    /// the provider already rejected instead of replaying a doomed request.
    pub fn restore_content_limits(&self, events: &[SessionEvent]) {
        for event in events {
            let SessionEventData::Custom { type_name, payload } = &event.data else {
                continue;
            };
            if type_name != "content_limit" {
                continue;
            }
            let provider = payload.get("provider").and_then(Value::as_str);
            let block = payload.get("block").and_then(Value::as_str);
            if let (Some(provider), Some(block)) = (provider, block) {
                if let Some(kind) = UnsupportedContent::from_name(block) {
                    self.mark_unsupported_content(provider, kind);
                }
            }
        }
    }

    fn check_modalities(
        &self,
        route: &ActiveRoute,
        messages: &[Message],
    ) -> Result<(), AgentError> {
        if self.llm.supports_images() && route.image_input {
            return Ok(());
        }
        let has_image = messages
            .iter()
            .any(|message| message.content.iter().any(ContentBlock::is_image));
        if has_image {
            return Err(AgentError::Llm(
                LlmError::new(
                    ApiErrorClass::Fatal,
                    "the model provider does not accept image content",
                )
                .with_code(ErrorCode::UnsupportedContent),
            ));
        }
        Ok(())
    }

    /// Collects one main-step attempt and admits completed concurrency-safe
    /// tool blocks as they arrive. The agent owns this loop, rather than
    /// `collect_stream_with`, because admission appends durable intent and may
    /// await hooks while the stream is still open.
    #[allow(clippy::too_many_arguments)]
    async fn collect_turn_stream(
        &self,
        request: &ModelRequest,
        cancel: &CancellationToken,
        sink: &mut EventSink<'_>,
        early: &mut StreamingTools,
        cwd: &str,
        scope: &ToolScopeContext,
        limit: Arc<tokio::sync::Semaphore>,
        turn: TurnId,
        step: StepId,
    ) -> Result<(aox_llm::Collected, StreamTiming), TurnStreamFailure> {
        let stream_start = std::time::Instant::now();
        let mut first_chunk_ms: Option<u64> = None;
        let stream = self.llm.stream(request, cancel.clone());
        pin_mut!(stream);
        let mut assembler = Assembler::new();
        let mut chunks = Vec::new();
        let mut saw_finish = false;
        loop {
            let idle = async {
                match self.options.idle_timeout() {
                    duration if !duration.is_zero() => tokio::time::sleep(duration).await,
                    _ => std::future::pending::<()>().await,
                }
            };
            pin_mut!(idle);
            tokio::select! {
                _ = cancel.cancelled() => {
                    let total_ms = u64::try_from(stream_start.elapsed().as_millis()).unwrap_or(u64::MAX);
                    let ttft_ms = first_chunk_ms.unwrap_or(total_ms);
                    return Ok((
                        aox_llm::Collected {
                            output: assembler.finish_interrupted(),
                            chunks,
                            saw_finish: false,
                        },
                        StreamTiming {
                            ttft_ms,
                            decode_ms: total_ms.saturating_sub(ttft_ms),
                            total_ms,
                        },
                    ));
                }
                _ = &mut idle => {
                    return Err(TurnStreamFailure::Collection(CollectionFailure {
                        error: LlmError::retryable("model stream was idle")
                            .with_code(ErrorCode::IdleTimeout),
                        collected: aox_llm::Collected {
                            output: assembler.finish(),
                            chunks,
                            saw_finish,
                        },
                    }));
                }
                item = stream.next() => {
                    match item {
                        Some(Ok(chunk)) => {
                            if !matches!(chunk, StreamChunk::Heartbeat) && first_chunk_ms.is_none() {
                                first_chunk_ms = Some(
                                    u64::try_from(stream_start.elapsed().as_millis()).unwrap_or(u64::MAX),
                                );
                            }
                            if let Some(observer) = &self.stream_observer {
                                observer(&chunk);
                            }
                            let started = match &chunk {
                                StreamChunk::BlockStart {
                                    index,
                                    block_type: aox_llm::BlockType::ToolCall,
                                } => Some(*index),
                                _ => None,
                            };
                            let completed = match &chunk {
                                StreamChunk::BlockEnd {
                                    index,
                                    block:
                                        ContentBlock::ToolCall {
                                            id,
                                            name,
                                            arguments,
                                        },
                                } => Some((
                                    *index,
                                    aox_llm::ToolCall {
                                        id: id.clone(),
                                        name: name.clone(),
                                        arguments: arguments.clone(),
                                    },
                                )),
                                _ => None,
                            };
                            let is_finish = matches!(chunk, StreamChunk::Finish { .. });
                            if let Err(error) = assembler.push(chunk.clone()) {
                                return Err(TurnStreamFailure::Collection(CollectionFailure {
                                    error,
                                    collected: aox_llm::Collected {
                                        output: assembler.finish(),
                                        chunks,
                                        saw_finish,
                                    },
                                }));
                            }
                            chunks.push(chunk);
                            if let Some(index) = started {
                                early.start_block(index);
                            }
                            if let Some((index, call)) = completed {
                                early
                                    .complete_block(
                                        index,
                                        call,
                                        self,
                                        cwd,
                                        scope,
                                        cancel,
                                        sink,
                                        turn,
                                        step,
                                        limit.clone(),
                                    )
                                    .await
                                    .map_err(TurnStreamFailure::Agent)?;
                            }
                            if is_finish {
                                saw_finish = true;
                                break;
                            }
                        }
                        Some(Err(error)) => {
                            return Err(TurnStreamFailure::Collection(CollectionFailure {
                                error,
                                collected: aox_llm::Collected {
                                    output: assembler.finish(),
                                    chunks,
                                    saw_finish,
                                },
                            }));
                        }
                        None => break,
                    }
                }
            }
        }
        let collected = finalize_collected(assembler, chunks, saw_finish)
            .map_err(TurnStreamFailure::Collection)?;
        let total_ms = u64::try_from(stream_start.elapsed().as_millis()).unwrap_or(u64::MAX);
        let ttft_ms = first_chunk_ms.unwrap_or(total_ms);
        Ok((
            collected,
            StreamTiming {
                ttft_ms,
                decode_ms: total_ms.saturating_sub(ttft_ms),
                total_ms,
            },
        ))
    }

    #[allow(clippy::too_many_arguments)]
    async fn collect_with_retry(
        &self,
        request: &ModelRequest,
        route: &ActiveRoute,
        cancel: &CancellationToken,
        sink: &mut EventSink<'_>,
        turn: TurnId,
        step: StepId,
        cwd: &str,
        scope: &ToolScopeContext,
        limit: Arc<tokio::sync::Semaphore>,
        tool_history: &mut ToolHistoryProjection,
    ) -> Result<
        (
            aox_llm::Collected,
            String,
            String,
            StreamingTools,
            StreamTiming,
        ),
        AgentError,
    > {
        let mut request = request.clone();
        self.apply_preflight_modalities(route, &mut request, sink)?;
        self.check_modalities(route, &request.messages)?;
        let mut attempt = 0u32;
        let mut fallback_used = false;
        loop {
            self.apply_route_content_limits(&mut request);
            let mut early = StreamingTools::new();
            match self
                .collect_turn_stream(
                    &request,
                    cancel,
                    sink,
                    &mut early,
                    cwd,
                    scope,
                    limit.clone(),
                    turn,
                    step,
                )
                .await
            {
                Ok((collected, timing)) => {
                    return Ok((
                        collected,
                        request.model.clone(),
                        request.provider.clone(),
                        early,
                        timing,
                    ))
                }
                Err(TurnStreamFailure::Agent(error)) => {
                    early.discard(sink, turn, step, DiscardReason::StreamFailed, false)?;
                    return Err(error);
                }
                Err(TurnStreamFailure::Collection(failure)) => {
                    early.discard(sink, turn, step, DiscardReason::StreamFailed, false)?;
                    self.record_failed_attempt(sink, turn, step, &failure)?;
                    if cancel.is_cancelled() {
                        return Err(AgentError::Llm(LlmError::abort("cancelled")));
                    }
                    // A gateway may accept the conversation but reject one
                    // block type (for example a Mistral route rejecting PDF
                    // documents). Degrade that type and retry once instead of
                    // failing the turn and poisoning every later replay.
                    if failure.error.code == ErrorCode::InvalidRequest {
                        if let Some(kind) = UnsupportedContent::from_error(&failure.error.message) {
                            if self.mark_unsupported_content(&request.provider, kind) {
                                let messages = Arc::make_mut(&mut request.messages);
                                if degrade_unsupported_content(messages, kind) {
                                    sink.append(vec![
                                        NewSessionEvent::new(SessionEventData::Custom {
                                            type_name: "recovery".to_string(),
                                            payload: json!({
                                                "action": "degrade_content",
                                                "block": kind.as_str(),
                                                "provider": request.provider,
                                                "code": failure.error.code,
                                            }),
                                        })
                                        .ignorable(),
                                        NewSessionEvent::new(SessionEventData::Custom {
                                            type_name: "content_limit".to_string(),
                                            payload: json!({
                                                "provider": request.provider,
                                                "block": kind.as_str(),
                                            }),
                                        }),
                                    ])?;
                                    continue;
                                }
                            }
                        }
                    }
                    let fallback = self
                        .config
                        .fallback_model
                        .as_ref()
                        .filter(|model| !model.is_empty() && **model != request.model);
                    let exhausted = attempt >= self.options.max_retries();
                    let should_fallback = !fallback_used
                        && fallback.is_some()
                        && (failure.error.class == ApiErrorClass::Fallback
                            || (failure.error.class == ApiErrorClass::Retryable
                                && exhausted
                                && failure.error.code == ErrorCode::Overloaded));
                    if should_fallback {
                        let fallback = fallback.expect("checked fallback model");
                        let previous_model = request.model.clone();
                        let previous_provider = request.provider.clone();
                        let fallback_provider = self
                            .config
                            .fallback_provider
                            .clone()
                            .filter(|provider| !provider.is_empty())
                            .unwrap_or_else(|| request.provider.clone());
                        request.provider = fallback_provider.clone();
                        request.model = fallback.clone();
                        let fallback_route =
                            self.route_for_used(route, &request.provider, &request.model);
                        request.max_output_tokens = fallback_route.max_output_tokens.max(1);
                        request.reasoning_effort = fallback_route.reasoning_effort.clone();
                        fallback_used = true;
                        attempt = 0;
                        if !self.fallback_pressure_ok_route(&request, &fallback_route) {
                            return Err(AgentError::Llm(
                                LlmError::new(
                                    ApiErrorClass::Fallback,
                                    "fallback model context is too small for this request",
                                )
                                .with_code(ErrorCode::ContextWindowExceeded),
                            ));
                        }
                        sink.append(vec![NewSessionEvent::new(SessionEventData::Custom {
                            type_name: "model_fallback".to_string(),
                            payload: json!({
                                "from": previous_model,
                                "from_provider": previous_provider,
                                "to": fallback,
                                "to_provider": fallback_provider,
                                "code": failure.error.code,
                            }),
                        })
                        .ignorable()])?;
                        sink.append_request_header(
                            tool_history,
                            turn,
                            step,
                            request_header(
                                &fallback_route.provider_kind,
                                &fallback_route.upstream_model,
                                fallback_route.context_window,
                                request.max_output_tokens,
                                request.reasoning_effort.as_deref(),
                                request.system.as_deref(),
                                request.cache_boundary,
                                &request.tools,
                                Some(&fallback_route),
                            ),
                            RequestHeaderReason::Retry,
                            None,
                            request.system.as_deref(),
                        )?;
                        continue;
                    }
                    if failure.error.class != ApiErrorClass::Retryable || exhausted {
                        return Err(AgentError::Llm(failure.error));
                    }
                    attempt = attempt.saturating_add(1);
                    sink.append(vec![NewSessionEvent::new(SessionEventData::Custom {
                        type_name: "recovery".to_string(),
                        payload: json!({
                            "action": "truncate_retry",
                            "attempt": attempt,
                            "code": failure.error.code,
                        }),
                    })
                    .ignorable()])?;
                    let delay = retry_delay(attempt, failure.error.retry_after_ms, retry_jitter());
                    sink.append(vec![NewSessionEvent::new(SessionEventData::Custom {
                        type_name: "llm_retry".to_string(),
                        payload: json!({
                            "attempt": attempt,
                            "code": failure.error.code,
                            "delay_ms": delay.as_millis(),
                            "retry_after_ms": failure.error.retry_after_ms,
                        }),
                    })
                    .ignorable()])?;
                    let wait = tokio::select! {
                        _ = tokio::time::sleep(delay) => true,
                        _ = cancel.cancelled() => false,
                    };
                    if !wait {
                        return Err(AgentError::Llm(LlmError::abort("cancelled")));
                    }
                }
            }
        }
    }

    fn record_failed_attempt(
        &self,
        sink: &mut EventSink<'_>,
        turn: TurnId,
        step: StepId,
        failure: &CollectionFailure,
    ) -> Result<(), AgentError> {
        let mut stream = stream_records(&failure.collected.chunks);
        stream.push(StreamRecord {
            kind: StreamRecordKind::Error,
            data: json!({
                "code": failure.error.code,
                "message": failure.error.message,
                "class": failure.error.class,
            }),
        });
        sink.append(vec![NewSessionEvent::new(
            SessionEventData::AssistantAttempt { turn, step, stream },
        )])?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn prepare_tool(
        &self,
        call: &aox_llm::ToolCall,
        cwd: &str,
        scope: &ToolScopeContext,
        cancel: &CancellationToken,
        sink: &mut EventSink<'_>,
        turn: TurnId,
        step: StepId,
    ) -> Result<PreparedTool, PrepareFailure> {
        let pending = self
            .prepare_tool_pending(call, cwd, scope, cancel, sink, turn, step)
            .await?;
        self.authorize_tool(pending, sink).await
    }

    /// Runs every check up to the policy decision and hook escalation, without
    /// prompting. Streaming admission uses this before the assistant message is
    /// durable; the post-stream path uses it unchanged.
    #[allow(clippy::too_many_arguments)]
    async fn prepare_tool_pending(
        &self,
        call: &aox_llm::ToolCall,
        cwd: &str,
        scope: &ToolScopeContext,
        cancel: &CancellationToken,
        sink: &mut EventSink<'_>,
        turn: TurnId,
        step: StepId,
    ) -> Result<PendingTool, PrepareFailure> {
        let call_id = call.id.clone();
        if cancel.is_cancelled() {
            return Err(PrepareFailure::new(
                &call_id,
                ErrorCode::AbortedBeforeDispatch,
                "Tool call was cancelled before dispatch",
            ));
        }
        let mut input: Value = match serde_json::from_str(&call.arguments) {
            Ok(input) => input,
            Err(error) => {
                return Err(PrepareFailure::new(
                    &call_id,
                    ErrorCode::InvalidArguments,
                    format!("invalid tool arguments: {error}"),
                ));
            }
        };
        let Some(tool) = self
            .tools
            .get_admitted_for(&call.name, scope, &self.admission)
        else {
            return Err(PrepareFailure::new(
                &call_id,
                ErrorCode::UnknownTool,
                format!("unknown or inactive tool: {}", call.name),
            ));
        };
        let spec = tool.spec();
        if let Err(error) = ToolPipeline::validate_input(&spec, &input) {
            return Err(PrepareFailure::new(&call_id, error.code, error.message));
        }
        let mut context = ToolContext::new(call_id.clone(), cwd)
            .with_tool_name(spec.schema.name.clone())
            .with_workspace(cwd)
            .with_additional_roots(self.policy.additional_directories())
            .with_sandbox_mode(self.options.sandbox_mode())
            .with_permission_mode(self.policy.mode().unwrap_or(scope.permission_mode))
            .with_session_id(sink.session.header().id)
            .with_turn(turn)
            .with_sandbox_read(self.config.sandbox_read)
            .with_sandbox_network(self.config.sandbox_network)
            .with_cancel(cancel.clone())
            .with_file_state(self.file_state.clone())
            .with_goal_authority(goal_authority(sink.events.as_slice()));
        if let Some(gate) = &self.question_gate {
            context = context.with_question_gate(gate.clone());
        }
        if let Some(control) = &self.goal_control {
            context = context.with_goal_control(control.clone());
        }
        if let Some(control) = &self.job_control {
            context = context.with_job_control(control.clone());
        }
        if let Some(control) = &self.schedule_control {
            context = context.with_schedule_control(control.clone());
        }
        if let Some(store) = &self.attachments {
            context = context.with_attachment_sink(store.clone());
        }
        if let Some(history) = &self.file_history {
            context = context.with_file_history(history.clone());
        }
        if let Some(observer) = &self.tool_progress {
            context = context.with_progress(observer.clone());
        }
        let mut view = ToolCallView::new(call.name.clone(), input.clone(), spec.capabilities);
        let mut pre = self.pipeline.pre_execute(&view);
        match &pre {
            PreToolDecision::Deny(reason) => {
                return Err(PrepareFailure::new(
                    &call_id,
                    ErrorCode::ToolDenied,
                    format!("denied: {reason}"),
                ));
            }
            PreToolDecision::Cancel(reason) => {
                return Err(PrepareFailure::new(
                    &call_id,
                    ErrorCode::AbortedBeforeDispatch,
                    format!("cancelled: {reason}"),
                ));
            }
            PreToolDecision::Allow | PreToolDecision::Ask(_) => {}
        }

        let hook_report = self
            .run_hooks(
                aox_hooks::HookEvent::PreToolUse,
                Some(&call.name),
                json!({"tool_name": &call.name, "tool_input": &input, "cwd": cwd}),
            )
            .await;
        self.record_hook_runs(sink, aox_hooks::HookEvent::PreToolUse, &hook_report)
            .map_err(|error| {
                PrepareFailure::new(&call_id, error.error_code(), error.detail_text())
            })?;
        if hook_report.is_deny() {
            return Err(PrepareFailure::new(
                &call_id,
                ErrorCode::PolicyDenied,
                format!(
                    "denied by hook: {}",
                    hook_report.reason.as_deref().unwrap_or("pre-tool hook")
                ),
            ));
        }
        if let Some(updated) = hook_report.updated_input.clone() {
            if let Err(error) = ToolPipeline::validate_input(&spec, &updated) {
                return Err(PrepareFailure::new(&call_id, error.code, error.message));
            }
            input = updated;
            view = ToolCallView::new(call.name.clone(), input.clone(), spec.capabilities);
            pre = self.pipeline.pre_execute(&view);
            match &pre {
                PreToolDecision::Deny(reason) => {
                    return Err(PrepareFailure::new(
                        &call_id,
                        ErrorCode::ToolDenied,
                        format!("denied: {reason}"),
                    ));
                }
                PreToolDecision::Cancel(reason) => {
                    return Err(PrepareFailure::new(
                        &call_id,
                        ErrorCode::AbortedBeforeDispatch,
                        format!("cancelled: {reason}"),
                    ));
                }
                PreToolDecision::Allow | PreToolDecision::Ask(_) => {}
            }
        }

        let self_check = merge_self_check(&pre, tool.check_permissions(&input, &context));
        let mut request =
            PolicyRequest::new(call.name.clone(), input.clone(), cwd).with_self_check(self_check);
        request = request.with_tool_capabilities(PolicyToolCapabilities {
            read_only: spec.capabilities.read_only,
            destructive: spec.capabilities.destructive,
            open_world: spec.capabilities.open_world,
        });
        if let Some(content) = policy_content(&call.name, &input) {
            request = request.with_content(content);
        }
        let (mut decision, audit) = self.policy.decision_with_audit(&request);
        let protected_ask = audit.as_ref().is_some_and(|audit| {
            audit
                .signals
                .iter()
                .any(|signal| signal == "safety.protected")
        });
        let policy_ask = audit
            .as_ref()
            .is_some_and(|audit| audit.source.as_deref() == Some("rule:policy"));
        if let Some(audit) = audit {
            let outcome = match audit.behavior {
                aox_types::PermissionBehavior::Allow => aox_session::PolicyOutcome::Allow,
                aox_types::PermissionBehavior::Ask => aox_session::PolicyOutcome::Ask,
                aox_types::PermissionBehavior::Deny => aox_session::PolicyOutcome::Deny,
            };
            sink.append(vec![NewSessionEvent::new(
                SessionEventData::PolicyDecided {
                    tool: call.name.clone(),
                    outcome,
                    mode: self
                        .permission_mode()
                        .unwrap_or(aox_types::PermissionMode::Auto),
                    rule: audit.rule,
                    signals: audit.signals,
                    call_id: Some(call_id.clone()),
                    turn: Some(turn),
                    step: Some(step),
                    source: audit.source,
                },
            )])
            .map_err(|error| {
                PrepareFailure::new(&call_id, error.error_code(), error.detail_text())
            })?;
        }
        let bypass = self.permission_mode() == Some(PermissionMode::BypassPermissions);
        let mut hook_ask_reason = None;
        if !bypass
            && matches!(
                decision,
                PermissionDecision::Allow { .. } | PermissionDecision::Passthrough
            )
            && hook_report.decision == Some(aox_hooks::HookDecisionKind::Ask)
        {
            let reason = format!(
                "hook: {}",
                hook_report.reason.as_deref().unwrap_or("approval required")
            );
            hook_ask_reason = Some(reason.clone());
            decision = PermissionDecision::Ask { reason };
        }
        Ok(PendingTool {
            call_id,
            turn,
            step,
            view,
            input,
            context,
            tool,
            decision,
            protected_ask,
            policy_ask,
            hook_ask_reason,
        })
    }

    fn refresh_pending_decision(&self, pending: &mut PendingTool, sink: &mut EventSink<'_>) {
        let spec = pending.tool.spec();
        let cwd = pending.context.cwd.to_string_lossy().to_string();
        let self_check = pending
            .tool
            .check_permissions(&pending.input, &pending.context);
        let mut request = PolicyRequest::new(pending.view.name.clone(), pending.input.clone(), cwd)
            .with_self_check(self_check)
            .with_tool_capabilities(PolicyToolCapabilities {
                read_only: spec.capabilities.read_only,
                destructive: spec.capabilities.destructive,
                open_world: spec.capabilities.open_world,
            });
        if let Some(content) = policy_content(&pending.view.name, &pending.input) {
            request = request.with_content(content);
        }
        let (mut decision, audit) = self.policy.decision_with_audit(&request);
        let bypass = self.permission_mode() == Some(PermissionMode::BypassPermissions);
        if !bypass
            && matches!(
                decision,
                PermissionDecision::Allow { .. } | PermissionDecision::Passthrough
            )
        {
            if let Some(reason) = &pending.hook_ask_reason {
                decision = PermissionDecision::Ask {
                    reason: reason.clone(),
                };
            }
        }
        if decision == pending.decision {
            return;
        }
        pending.protected_ask = audit.as_ref().is_some_and(|audit| {
            audit
                .signals
                .iter()
                .any(|signal| signal == "safety.protected")
        });
        pending.policy_ask = audit
            .as_ref()
            .is_some_and(|audit| audit.source.as_deref() == Some("rule:policy"));
        pending.decision = decision;
        if let Some(audit) = audit {
            let outcome = match audit.behavior {
                aox_types::PermissionBehavior::Allow => aox_session::PolicyOutcome::Allow,
                aox_types::PermissionBehavior::Ask => aox_session::PolicyOutcome::Ask,
                aox_types::PermissionBehavior::Deny => aox_session::PolicyOutcome::Deny,
            };
            let _ = sink.append(vec![NewSessionEvent::new(
                SessionEventData::PolicyDecided {
                    tool: pending.view.name.clone(),
                    outcome,
                    mode: self
                        .permission_mode()
                        .unwrap_or(aox_types::PermissionMode::Auto),
                    rule: audit.rule,
                    signals: audit.signals,
                    call_id: Some(pending.call_id.clone()),
                    turn: Some(pending.turn),
                    step: Some(pending.step),
                    source: audit.source,
                },
            )]);
        }
    }

    async fn authorize_tool(
        &self,
        pending: PendingTool,
        sink: &mut EventSink<'_>,
    ) -> Result<PreparedTool, PrepareFailure> {
        let PendingTool {
            call_id,
            turn,
            step,
            mut view,
            mut input,
            context,
            tool,
            decision,
            protected_ask,
            policy_ask,
            hook_ask_reason: _,
        } = pending;
        match decision {
            PermissionDecision::Allow { updated_input } => {
                if let Some(updated) = updated_input {
                    let spec = tool.spec();
                    if let Err(error) = ToolPipeline::validate_input(&spec, &updated) {
                        return Err(PrepareFailure::new(&call_id, error.code, error.message));
                    }
                    input = updated;
                    view = ToolCallView::new(view.name.clone(), input.clone(), spec.capabilities);
                }
            }
            PermissionDecision::Passthrough => {}
            PermissionDecision::Deny { reason } => {
                return Err(PrepareFailure::new(
                    &call_id,
                    ErrorCode::PolicyDenied,
                    format!("denied: {reason}"),
                ));
            }
            PermissionDecision::Ask { reason } => {
                let mut reason = reason;
                let hook_report = self
                    .run_hooks(
                        aox_hooks::HookEvent::PermissionRequest,
                        Some(&view.name),
                        json!({
                            "tool_name": view.name,
                            "tool_input": input,
                            "reason": reason,
                            "cwd": context.cwd.to_string_lossy(),
                        }),
                    )
                    .await;
                self.record_hook_runs(sink, aox_hooks::HookEvent::PermissionRequest, &hook_report)
                    .map_err(|error| {
                        PrepareFailure::new(&call_id, error.error_code(), error.detail_text())
                    })?;
                if hook_report.is_deny() {
                    return Err(PrepareFailure::new(
                        &call_id,
                        ErrorCode::PolicyDenied,
                        format!(
                            "denied by PermissionRequest hook: {}",
                            hook_report.reason.as_deref().unwrap_or("permission hook")
                        ),
                    ));
                }
                let mut hook_allow = hook_report.has_allow()
                    && hook_report.decision != Some(aox_hooks::HookDecisionKind::Ask)
                    && !protected_ask
                    && !policy_ask;
                if let Some(updated) = hook_report.updated_input.clone() {
                    let spec = tool.spec();
                    if let Err(error) = ToolPipeline::validate_input(&spec, &updated) {
                        return Err(PrepareFailure::new(&call_id, error.code, error.message));
                    }
                    input = updated;
                    view = ToolCallView::new(view.name.clone(), input.clone(), spec.capabilities);
                    let self_check = tool.check_permissions(&input, &context);
                    let mut request = PolicyRequest::new(
                        view.name.clone(),
                        input.clone(),
                        context.cwd.to_string_lossy().to_string(),
                    )
                    .with_self_check(self_check)
                    .with_tool_capabilities(PolicyToolCapabilities {
                        read_only: spec.capabilities.read_only,
                        destructive: spec.capabilities.destructive,
                        open_world: spec.capabilities.open_world,
                    });
                    if let Some(content) = policy_content(&view.name, &input) {
                        request = request.with_content(content);
                    }
                    let (updated_decision, audit) = self.policy.decision_with_audit(&request);
                    let updated_protected = audit.as_ref().is_some_and(|audit| {
                        audit
                            .signals
                            .iter()
                            .any(|signal| signal == "safety.protected")
                    });
                    let updated_policy = audit
                        .as_ref()
                        .is_some_and(|audit| audit.source.as_deref() == Some("rule:policy"));
                    if updated_protected || updated_policy {
                        hook_allow = false;
                    }
                    if let Some(audit) = audit {
                        let outcome = match audit.behavior {
                            aox_types::PermissionBehavior::Allow => {
                                aox_session::PolicyOutcome::Allow
                            }
                            aox_types::PermissionBehavior::Ask => aox_session::PolicyOutcome::Ask,
                            aox_types::PermissionBehavior::Deny => aox_session::PolicyOutcome::Deny,
                        };
                        sink.append(vec![NewSessionEvent::new(
                            SessionEventData::PolicyDecided {
                                tool: view.name.clone(),
                                outcome,
                                mode: self
                                    .permission_mode()
                                    .unwrap_or(aox_types::PermissionMode::Auto),
                                rule: audit.rule,
                                signals: audit.signals,
                                call_id: Some(call_id.clone()),
                                turn: Some(turn),
                                step: Some(step),
                                source: audit.source,
                            },
                        )])
                        .map_err(|error| {
                            PrepareFailure::new(&call_id, error.error_code(), error.detail_text())
                        })?;
                    }
                    match updated_decision {
                        PermissionDecision::Deny { reason: denied } => {
                            return Err(PrepareFailure::new(
                                &call_id,
                                ErrorCode::PolicyDenied,
                                format!("denied: {denied}"),
                            ));
                        }
                        PermissionDecision::Ask {
                            reason: updated_reason,
                        } => {
                            reason = updated_reason;
                            hook_allow = false;
                        }
                        PermissionDecision::Allow { .. } | PermissionDecision::Passthrough => {}
                    }
                }
                let approval_request =
                    ApprovalRequest::new(call_id.clone(), view.name.clone(), reason)
                        .with_preview(input.clone());
                let outcome = if hook_allow {
                    if sink
                        .append(vec![
                            NewSessionEvent::new(SessionEventData::ApprovalAsked {
                                request: approval_request.clone(),
                            }),
                            NewSessionEvent::new(SessionEventData::ApprovalDecided {
                                id: approval_request.id,
                                outcome: ApprovalOutcome::AllowedOnce,
                                rule: None,
                            }),
                        ])
                        .and_then(|()| sink.flush())
                        .is_err()
                    {
                        return Err(PrepareFailure::new(
                            &call_id,
                            ErrorCode::ApprovalAuditFailed,
                            "failed to record the hook approval",
                        ));
                    }
                    ApprovalOutcome::AllowedOnce
                } else {
                    if self.approval_gate.is_none() && self.approval.is_none() {
                        return Err(PrepareFailure::new(
                            &call_id,
                            ErrorCode::ApprovalUnavailable,
                            "approval unavailable",
                        ));
                    }
                    let notification = self
                        .run_hooks(
                            aox_hooks::HookEvent::Notification,
                            Some(&view.name),
                            json!({
                                "type": "permission_request",
                                "tool_name": view.name,
                                "reason": approval_request.reason,
                            }),
                        )
                        .await;
                    self.record_hook_runs(sink, aox_hooks::HookEvent::Notification, &notification)
                        .map_err(|error| {
                            PrepareFailure::new(&call_id, error.error_code(), error.detail_text())
                        })?;
                    let gate_future = self
                        .approval_gate
                        .as_ref()
                        .map(|gate| gate.request(&approval_request, &context.cancel));
                    if sink
                        .append(vec![NewSessionEvent::new(
                            SessionEventData::ApprovalAsked {
                                request: approval_request.clone(),
                            },
                        )])
                        .and_then(|()| sink.flush())
                        .is_err()
                    {
                        return Err(PrepareFailure::new(
                            &call_id,
                            ErrorCode::ApprovalAuditFailed,
                            "failed to record approval request",
                        ));
                    }
                    if let Some(future) = gate_future {
                        future.await
                    } else {
                        self.approval
                            .as_ref()
                            .map_or(ApprovalOutcome::Unavailable, |approval| {
                                approval.decide(&approval_request)
                            })
                    }
                };
                let mut rule = None;
                let mut parsed_rule = None;
                if outcome == ApprovalOutcome::AllowedAlways {
                    let rule_text = suggest_rule(&view.name, &input);
                    let Ok(parsed) = session_rule(&rule_text) else {
                        let _ = sink.append(vec![NewSessionEvent::new(
                            SessionEventData::ApprovalDecided {
                                id: approval_request.id,
                                outcome: ApprovalOutcome::Rejected,
                                rule: None,
                            },
                        )]);
                        return Err(PrepareFailure::new(
                            &call_id,
                            ErrorCode::ApprovalRuleFailed,
                            "failed to build an always-allow rule",
                        ));
                    };
                    parsed_rule = Some(parsed);
                    rule = Some(rule_text);
                }
                if sink
                    .append(vec![NewSessionEvent::new(
                        SessionEventData::ApprovalDecided {
                            id: approval_request.id,
                            outcome,
                            rule,
                        },
                    )])
                    .and_then(|()| sink.flush())
                    .is_err()
                {
                    return Err(PrepareFailure::new(
                        &call_id,
                        ErrorCode::ApprovalAuditFailed,
                        "failed to record approval decision",
                    ));
                }
                if let Some(parsed) = parsed_rule {
                    self.policy.add_rule(parsed);
                }
                match outcome {
                    ApprovalOutcome::AllowedOnce | ApprovalOutcome::AllowedAlways => {}
                    ApprovalOutcome::Unavailable => {
                        return Err(PrepareFailure::new(
                            &call_id,
                            ErrorCode::ApprovalUnavailable,
                            "approval unavailable",
                        ));
                    }
                    ApprovalOutcome::Cancelled => {
                        return Err(PrepareFailure::new(
                            &call_id,
                            ErrorCode::AbortedBeforeDispatch,
                            "approval cancelled",
                        ));
                    }
                    ApprovalOutcome::Rejected => {
                        return Err(PrepareFailure::new(
                            &call_id,
                            ErrorCode::ApprovalDenied,
                            "approval not granted: Rejected",
                        ));
                    }
                }
            }
        }

        if let Err(error) = self.pipeline.check_guards(&view) {
            return Err(PrepareFailure::new(&call_id, error.code, error.message));
        }

        if matches!(view.name.as_str(), "write_file" | "edit_file") {
            if let Some(path) = input.get("file_path").and_then(Value::as_str) {
                self.workspace.capture(&context.cwd, path);
            }
        }

        Ok(PreparedTool {
            call_id,
            view,
            input,
            context,
            tool,
        })
    }

    /// Leaves plan mode after an approved review. The durable event comes
    /// before the policy change, and the step's prompt/tool set are rebuilt so
    /// the next request no longer carries plan guidance.
    #[allow(clippy::too_many_arguments)]
    fn approve_plan_exit(
        &self,
        session: &mut dyn AgentSession,
        observer: Option<&EventObserver>,
        events: &mut Vec<SessionEvent>,
        turn: TurnId,
        step: StepId,
        scope: &mut ToolScopeContext,
        tool_specs: &mut Vec<ToolSchema>,
        system_prompt: &mut Option<String>,
        cache_boundary: &mut Option<usize>,
    ) -> Result<(), AgentError> {
        if self.policy.mode() != Some(PermissionMode::Plan) {
            // An explicit mode change while the review was open wins; do not
            // re-apply the stale pre-plan mode.
            return Ok(());
        }
        let target = self
            .plan_restore_mode()
            .filter(|mode| *mode != PermissionMode::Plan && self.mode_allowed(*mode))
            .unwrap_or(PermissionMode::Default);
        append(
            session,
            observer,
            events,
            vec![
                NewSessionEvent::new(SessionEventData::PermissionModeChanged {
                    mode: target,
                    previous: Some(PermissionMode::Plan),
                }),
                NewSessionEvent::visible(SessionEventData::DeveloperMessage {
                    turn,
                    step,
                    message: Message::developer(PLAN_APPROVED_MESSAGE),
                    header_seq: None,
                    tool_changes: None,
                }),
            ],
        )?;
        self.set_permission_mode(target);
        self.refresh_mode_context(scope, tool_specs, system_prompt, cache_boundary, target);
        Ok(())
    }

    async fn end_turn(
        &self,
        session: &mut dyn AgentSession,
        observer: Option<&EventObserver>,
        events: &mut Vec<SessionEvent>,
        turn: TurnId,
        reason: TurnEndReason,
    ) -> Result<TurnOutcome, AgentError> {
        self.end_turn_after_stop(session, observer, events, turn, reason, None)
            .await
    }

    /// Ends a turn whose Stop hooks already ran at this completion, so they do
    /// not run twice when the budget decided against continuing.
    async fn end_turn_after_stop(
        &self,
        session: &mut dyn AgentSession,
        observer: Option<&EventObserver>,
        events: &mut Vec<SessionEvent>,
        turn: TurnId,
        reason: TurnEndReason,
        stop: Option<aox_hooks::HookReport>,
    ) -> Result<TurnOutcome, AgentError> {
        let stop_event = if session.header().origin == SessionOrigin::Subagent
            || session.header().delegation_depth > 0
        {
            aox_hooks::HookEvent::SubagentStop
        } else {
            aox_hooks::HookEvent::Stop
        };
        let _stop = match stop {
            Some(stop) => Some(stop),
            None if matches!(reason, TurnEndReason::Completed) => {
                let stop = self
                    .run_hooks(stop_event, None, json!({"turn": turn, "reason": reason}))
                    .await;
                self.record_hook_report(session, observer, events, stop_event, &stop)?;
                Some(stop)
            }
            None => None,
        };
        if matches!(reason, TurnEndReason::Blocked { .. }) {
            let notification = self
                .run_hooks(
                    aox_hooks::HookEvent::Notification,
                    None,
                    json!({"type": "blocked", "reason": reason}),
                )
                .await;
            self.record_hook_report(
                session,
                observer,
                events,
                aox_hooks::HookEvent::Notification,
                &notification,
            )?;
        }
        self.record_workspace_changes(session, observer, events, turn)?;
        self.clear_skill_turn_rules();
        append(
            session,
            observer,
            events,
            vec![NewSessionEvent::new(SessionEventData::TurnEnd {
                turn,
                reason: reason.clone(),
            })],
        )?;
        session.flush()?;
        Ok(TurnOutcome { turn, reason })
    }

    /// Appends the turn's changed-file summary before the turn closes. The
    /// event is client-only and never enters the request surface.
    fn record_workspace_changes(
        &self,
        session: &mut dyn AgentSession,
        observer: Option<&EventObserver>,
        events: &mut Vec<SessionEvent>,
        turn: TurnId,
    ) -> Result<(), AgentError> {
        let Some(summary) = self.workspace.finish() else {
            return Ok(());
        };
        if summary.turn != turn {
            return Ok(());
        }
        append(
            session,
            observer,
            events,
            vec![NewSessionEvent::new(SessionEventData::WorkspaceChanges {
                summary,
            })],
        )?;
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn discard_early(
    early: &mut StreamingTools,
    session: &mut dyn AgentSession,
    observer: Option<&EventObserver>,
    events: &mut Vec<SessionEvent>,
    turn: TurnId,
    step: StepId,
    reason: DiscardReason,
    visible: bool,
) -> Result<(), AgentError> {
    let mut sink = EventSink {
        session,
        observer,
        events,
    };
    early.discard(&mut sink, turn, step, reason, visible)
}

fn finish_tool(
    pipeline: &ToolPipeline,
    spiller: &ToolResultSpiller,
    prepared: &PreparedTool,
    outcome: Result<ToolResult, ToolError>,
) -> ToolResult {
    let result = match outcome {
        Ok(result) => result,
        Err(error) => ToolResult::error(prepared.call_id.clone(), error.code, error.message),
    };
    let result = match pipeline.post_execute(&prepared.view, result) {
        Ok(result) => result,
        Err(error) => ToolResult::error(prepared.call_id.clone(), error.code, error.message),
    };
    let spec = prepared.tool.spec();
    let result = prepared.tool.finalize_content(result);
    let mut result = match ToolPipeline::finalize_output(&spec, result) {
        Ok(result) => result,
        Err(error) => ToolResult::error(prepared.call_id.clone(), error.code, error.message),
    };
    spiller.govern_limit(&mut result, spec.max_result_size);
    spiller.govern(&mut result);
    result
}

fn step_limit_reached(step: u32, max_steps: u32) -> bool {
    max_steps > 0 && step >= max_steps
}

fn step_end(
    session: &mut dyn AgentSession,
    observer: Option<&EventObserver>,
    events: &mut Vec<SessionEvent>,
    turn: TurnId,
    step: StepId,
) -> Result<(), AgentError> {
    let step_start = events
        .iter()
        .rposition(|event| {
            matches!(
                &event.data,
                SessionEventData::StepStart {
                    turn: event_turn,
                    step: event_step,
                } if *event_turn == turn && *event_step == step
            )
        })
        .map_or(0, |index| index.saturating_add(1));
    let current = &events[step_start..];
    let started = started_tool_calls(current, turn, step);
    for call_id in unresolved_tool_calls(current, turn, step) {
        let result = if started.contains(&call_id) {
            ToolResult::error(call_id, TOOL_OUTCOME_UNKNOWN, TOOL_OUTCOME_UNKNOWN_TEXT)
        } else {
            ToolResult::error(call_id, TOOL_NOT_STARTED, TOOL_NOT_STARTED_TEXT)
        };
        append(
            session,
            observer,
            events,
            vec![NewSessionEvent::visible(SessionEventData::ToolResult {
                turn,
                step,
                result,
            })],
        )?;
    }
    append(
        session,
        observer,
        events,
        vec![NewSessionEvent::new(SessionEventData::StepEnd {
            turn,
            step,
        })],
    )?;
    Ok(())
}

pub const TOOL_NOT_STARTED: ErrorCode = ErrorCode::ToolNotStarted;
pub const TOOL_OUTCOME_UNKNOWN: ErrorCode = ErrorCode::ToolOutcomeUnknown;
const TOOL_NOT_STARTED_TEXT: &str =
    "The tool call was interrupted before AOX recorded it as started. Retry it if it is still needed.";
const TOOL_OUTCOME_UNKNOWN_TEXT: &str =
    "The tool call was interrupted after it was recorded, but no result was durably recorded. Its outcome is unknown. Decide whether to retry from the tool semantics: retry only if the operation is read-only or idempotent; if it may have side effects, first verify external state or ask the user. Do not retry blindly.";

fn started_tool_calls(events: &[SessionEvent], turn: TurnId, step: StepId) -> Vec<ToolCallId> {
    events
        .iter()
        .filter_map(|event| match &event.data {
            SessionEventData::ToolStarted {
                turn: event_turn,
                step: event_step,
                call_id,
            } if *event_turn == turn && *event_step == step => Some(call_id.clone()),
            _ => None,
        })
        .collect()
}

fn unresolved_tool_calls(events: &[SessionEvent], turn: TurnId, step: StepId) -> Vec<ToolCallId> {
    let mut calls: Vec<ToolCallId> = Vec::new();
    let mut resolved: Vec<ToolCallId> = Vec::new();
    for event in events {
        match &event.data {
            SessionEventData::AssistantMessage {
                turn: event_turn,
                step: event_step,
                message,
                interrupted: false,
                ..
            } if *event_turn == turn && *event_step == step => {
                for block in &message.content {
                    if let ContentBlock::ToolCall { id, .. } = block {
                        if !calls.contains(id) {
                            calls.push(id.clone());
                        }
                    }
                }
            }
            SessionEventData::ToolResult {
                turn: event_turn,
                step: event_step,
                result,
            } if *event_turn == turn && *event_step == step && event.surface.is_some() => {
                resolved.push(result.call_id.clone());
            }
            _ => {}
        }
    }
    calls
        .into_iter()
        .filter(|call_id| !resolved.contains(call_id))
        .collect()
}

fn merge_self_check(pre: &PreToolDecision, tool_check: PermissionDecision) -> PermissionDecision {
    match tool_check {
        PermissionDecision::Deny { .. } | PermissionDecision::Ask { .. } => tool_check,
        PermissionDecision::Allow { .. } | PermissionDecision::Passthrough => match pre {
            PreToolDecision::Ask(reason) => PermissionDecision::ask(reason.clone()),
            PreToolDecision::Allow | PreToolDecision::Deny(_) | PreToolDecision::Cancel(_) => {
                tool_check
            }
        },
    }
}

fn policy_content(tool_name: &str, input: &Value) -> Option<String> {
    let fields: &[&str] = match tool_name {
        "shell" => &["command"],
        "read_file" | "write_file" | "edit_file" | "delete_file" | "read_pdf" | "read_notebook"
        | "edit_notebook" => &["file_path", "path"],
        "list_dir" | "grep" | "glob" | "lsp" => &["path", "file_path"],
        _ => return None,
    };
    fields
        .iter()
        .find_map(|field| input.get(*field).and_then(Value::as_str))
        .map(ToOwned::to_owned)
}

#[allow(clippy::too_many_arguments)]
fn request_header(
    provider: &str,
    model: &str,
    context_window: u64,
    max_output_tokens: u32,
    reasoning_effort: Option<&str>,
    system: Option<&str>,
    cache_boundary: Option<usize>,
    tools: &[ToolSchema],
    route: Option<&ActiveRoute>,
) -> RequestHeader {
    RequestHeader {
        provider: provider.to_string(),
        model: model.to_string(),
        route: route.map(ActiveRoute::header_route),
        tools: tools.iter().map(|tool| tool.name.clone()).collect(),
        params: json!({
            "max_output_tokens": max_output_tokens,
            "reasoning_effort": reasoning_effort,
        }),
        context_window: Some(context_window),
        // The digest covers only the cached prefix: a change confined to the
        // dynamic environment tail must not report a system cache break.
        system_digest: system.map(|text| {
            let stable = cache_boundary
                .filter(|boundary| *boundary > 0 && *boundary < text.len())
                .map_or(text, |boundary| &text[..boundary]);
            aox_session::system_digest(stable)
        }),
        tools_digest: aox_session::tools_digest(tools),
        tool_schemas: tools.to_vec(),
    }
}

fn header_reason(
    previous: Option<&RequestHeader>,
    current: &RequestHeader,
) -> Option<RequestHeaderReason> {
    match previous {
        None => Some(RequestHeaderReason::Initial),
        Some(previous) if previous.system_digest != current.system_digest => {
            Some(RequestHeaderReason::SystemChanged)
        }
        Some(previous)
            if previous.tools_digest != current.tools_digest || previous.tools != current.tools =>
        {
            Some(RequestHeaderReason::ToolsChanged)
        }
        Some(previous)
            if previous.params != current.params
                || previous.provider != current.provider
                || previous.model != current.model
                || previous.context_window != current.context_window =>
        {
            Some(RequestHeaderReason::ParamsChanged)
        }
        Some(_) => None,
    }
}

#[derive(Clone, Debug)]
struct CacheBreakAttribution {
    category: &'static str,
    reason: String,
    added_tools: Vec<String>,
    removed_tools: Vec<String>,
    changed_tool_schemas: Vec<String>,
    system_char_delta: i64,
    boundary_changed: bool,
    previous_model: Option<String>,
    new_model: Option<String>,
    previous_effort: Option<String>,
    new_effort: Option<String>,
}

#[derive(Clone, Debug)]
struct CacheBreakTracker {
    system_digest: Option<String>,
    system_chars: usize,
    cache_boundary: Option<usize>,
    tools_digest: String,
    tool_names: Vec<String>,
    per_tool_hashes: std::collections::BTreeMap<String, String>,
    model: String,
    provider: String,
    effort: Option<String>,
    max_output_tokens: Value,
    context_window: Option<u64>,
    prev_cache_read_tokens: Option<u64>,
}

impl CacheBreakTracker {
    fn from_header(header: &RequestHeader, cache_boundary: Option<usize>) -> Self {
        Self {
            system_digest: header.system_digest.clone(),
            system_chars: 0,
            cache_boundary,
            tools_digest: header.tools_digest.clone(),
            tool_names: header.tools.clone(),
            per_tool_hashes: per_tool_schema_hashes(&header.tool_schemas),
            model: header.model.clone(),
            provider: header.provider.clone(),
            effort: header
                .params
                .get("reasoning_effort")
                .and_then(Value::as_str)
                .map(str::to_string),
            max_output_tokens: header
                .params
                .get("max_output_tokens")
                .cloned()
                .unwrap_or(Value::Null),
            context_window: header.context_window,
            prev_cache_read_tokens: None,
        }
    }

    fn diff_before_request(
        &mut self,
        header: &RequestHeader,
        cache_boundary: Option<usize>,
        system_prompt: Option<&str>,
        header_override: Option<RequestHeaderReason>,
    ) -> Option<CacheBreakAttribution> {
        let next_system_chars = system_prompt.map_or(0, str::len);
        let next_effort = header
            .params
            .get("reasoning_effort")
            .and_then(Value::as_str)
            .map(str::to_string);
        let next_max_output = header
            .params
            .get("max_output_tokens")
            .cloned()
            .unwrap_or(Value::Null);
        let next_per_tool = per_tool_schema_hashes(&header.tool_schemas);

        let system_changed = self.system_digest != header.system_digest;
        let boundary_changed = self.cache_boundary != cache_boundary;
        let tools_changed =
            self.tools_digest != header.tools_digest || self.tool_names != header.tools;
        let model_changed = self.model != header.model;
        let provider_changed = self.provider != header.provider;
        let effort_changed = self.effort != next_effort;
        let params_changed = self.max_output_tokens != next_max_output
            || self.context_window != header.context_window;

        let prev_set = self
            .tool_names
            .iter()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>();
        let next_set = header
            .tools
            .iter()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>();
        let added_tools = next_set.difference(&prev_set).cloned().collect::<Vec<_>>();
        let removed_tools = prev_set.difference(&next_set).cloned().collect::<Vec<_>>();
        let mut changed_tool_schemas = Vec::new();
        if tools_changed {
            for name in &header.tools {
                if !prev_set.contains(name) {
                    continue;
                }
                if next_per_tool.get(name) != self.per_tool_hashes.get(name) {
                    changed_tool_schemas.push(name.clone());
                }
            }
        }

        let attribution = if header_override == Some(RequestHeaderReason::Compaction) {
            Some(CacheBreakAttribution {
                category: "compaction",
                reason: "compaction".to_string(),
                added_tools,
                removed_tools,
                changed_tool_schemas,
                system_char_delta: next_system_chars as i64 - self.system_chars as i64,
                boundary_changed,
                previous_model: None,
                new_model: None,
                previous_effort: None,
                new_effort: None,
            })
        } else if system_changed
            || boundary_changed
            || tools_changed
            || model_changed
            || provider_changed
            || effort_changed
            || params_changed
        {
            let category = if system_changed {
                "system_prompt"
            } else if boundary_changed {
                "cache_boundary"
            } else if !added_tools.is_empty() || !removed_tools.is_empty() {
                "tools_added_or_removed"
            } else if !changed_tool_schemas.is_empty() {
                "tool_schema_changed"
            } else if model_changed {
                "model_changed"
            } else if provider_changed {
                "provider_changed"
            } else if effort_changed {
                "effort_changed"
            } else {
                "params_changed"
            };
            Some(CacheBreakAttribution {
                category,
                reason: category.to_string(),
                added_tools,
                removed_tools,
                changed_tool_schemas,
                system_char_delta: next_system_chars as i64 - self.system_chars as i64,
                boundary_changed,
                previous_model: model_changed.then(|| self.model.clone()),
                new_model: model_changed.then(|| header.model.clone()),
                previous_effort: effort_changed.then(|| self.effort.clone()).flatten(),
                new_effort: effort_changed.then(|| next_effort.clone()).flatten(),
            })
        } else {
            None
        };

        self.system_digest = header.system_digest.clone();
        self.system_chars = next_system_chars;
        self.cache_boundary = cache_boundary;
        self.tools_digest = header.tools_digest.clone();
        self.tool_names = header.tools.clone();
        self.per_tool_hashes = next_per_tool;
        self.model = header.model.clone();
        self.provider = header.provider.clone();
        self.effort = next_effort;
        self.max_output_tokens = next_max_output;
        self.context_window = header.context_window;
        attribution
    }

    fn observe_response(
        &mut self,
        usage: &aox_types::TokenUsage,
        pending: Option<CacheBreakAttribution>,
    ) -> Option<Value> {
        let prev = self.prev_cache_read_tokens;
        let curr = usage.cache_read_input_tokens;
        self.prev_cache_read_tokens = Some(curr);
        let dropped = prev.is_some_and(|prior| prior > 0 && curr < prior);
        if let Some(attr) = pending {
            return Some(json!({
                "category": attr.category,
                "reason": attr.reason,
                "added_tools": attr.added_tools,
                "removed_tools": attr.removed_tools,
                "changed_tool_schemas": attr.changed_tool_schemas,
                "system_char_delta": attr.system_char_delta,
                "boundary_changed": attr.boundary_changed,
                "previous_model": attr.previous_model,
                "new_model": attr.new_model,
                "previous_effort": attr.previous_effort,
                "new_effort": attr.new_effort,
                "prev_cache_read_tokens": prev,
                "curr_cache_read_tokens": curr,
            }));
        }
        if dropped {
            return Some(json!({
                "category": "ttl_or_prefix_eviction",
                "reason": "ttl_or_prefix_eviction",
                "added_tools": [],
                "removed_tools": [],
                "changed_tool_schemas": [],
                "system_char_delta": 0,
                "boundary_changed": false,
                "prev_cache_read_tokens": prev,
                "curr_cache_read_tokens": curr,
            }));
        }
        None
    }
}

fn per_tool_schema_hashes(schemas: &[ToolSchema]) -> std::collections::BTreeMap<String, String> {
    schemas
        .iter()
        .map(|tool| {
            let encoded = serde_json::to_vec(tool).unwrap_or_default();
            (tool.name.clone(), aox_tools::digest_bytes(&encoded))
        })
        .collect()
}

fn assistant_message(
    provider: &str,
    output: &aox_llm::AssistantOutput,
    model: &str,
    interrupted: bool,
) -> Option<Message> {
    let mut content = output.content.clone();
    if interrupted {
        content.retain(|block| match block {
            ContentBlock::Text { text } | ContentBlock::Reasoning { text, .. } => {
                !text.trim().is_empty()
            }
            _ => false,
        });
    }
    if content.is_empty() {
        return None;
    }
    Some(Message::new(
        MessageRole::Assistant,
        MessageSource::Model {
            provider: provider.to_string(),
            model: model.to_string(),
        },
        content,
    ))
}

fn record_recovery(
    session: &mut dyn AgentSession,
    observer: Option<&EventObserver>,
    events: &mut Vec<SessionEvent>,
    action: &str,
    payload: Value,
) -> Result<(), AgentError> {
    let mut payload = payload;
    payload["action"] = Value::from(action);
    append(
        session,
        observer,
        events,
        vec![NewSessionEvent::new(SessionEventData::Custom {
            type_name: "recovery".to_string(),
            payload,
        })
        .ignorable()],
    )?;
    Ok(())
}

fn request_envelope_payload(request: &ModelRequest, extra: Option<Value>) -> Value {
    let system_digest = request
        .system
        .as_deref()
        .map(|text| aox_tools::digest_bytes(text.as_bytes()));
    let mut payload = json!({
        "provider": request.provider,
        "model": request.model,
        "system_digest": system_digest,
        "cache_boundary": request.cache_boundary,
        "tools": request.tools,
        "messages": request.messages,
        "max_output_tokens": request.max_output_tokens,
        "reasoning_effort": request.reasoning_effort,
    });
    if let (Some(target), Some(extra)) = (
        payload.as_object_mut(),
        extra.as_ref().and_then(Value::as_object),
    ) {
        for (key, value) in extra {
            target.insert(key.clone(), value.clone());
        }
    }
    payload
}

fn stream_records(chunks: &[StreamChunk]) -> Vec<StreamRecord> {
    chunks
        .iter()
        .filter_map(|chunk| match chunk {
            StreamChunk::Heartbeat => None,
            StreamChunk::BlockStart { index, block_type } => Some(StreamRecord {
                kind: StreamRecordKind::Text,
                data: json!({"block_start": index, "block_type": format!("{block_type:?}")}),
            }),
            StreamChunk::TextDelta { index, text } => Some(StreamRecord {
                kind: StreamRecordKind::Text,
                data: json!({"index": index, "delta": text}),
            }),
            StreamChunk::ReasoningDelta { index, text } => Some(StreamRecord {
                kind: StreamRecordKind::Reasoning,
                data: json!({"index": index, "delta": text}),
            }),
            StreamChunk::ReasoningSignatureDelta { index, signature } => Some(StreamRecord {
                kind: StreamRecordKind::Reasoning,
                data: json!({"index": index, "signature": signature}),
            }),
            StreamChunk::ToolCallDelta {
                index,
                id,
                name,
                arguments_delta,
            } => Some(StreamRecord {
                kind: StreamRecordKind::ToolCall,
                data: json!({
                    "index": index,
                    "id": id,
                    "name": name,
                    "arguments_delta": arguments_delta,
                }),
            }),
            StreamChunk::BlockEnd { index, block } => Some(StreamRecord {
                kind: StreamRecordKind::Text,
                data: json!({"block_end": index, "block": block}),
            }),
            StreamChunk::Usage(usage) => Some(StreamRecord {
                kind: StreamRecordKind::Usage,
                data: json!(usage),
            }),
            StreamChunk::Finish { reason, .. } => Some(StreamRecord {
                kind: StreamRecordKind::Finish,
                data: json!({"reason": reason.to_string()}),
            }),
        })
        .collect()
}

fn append(
    session: &mut dyn AgentSession,
    observer: Option<&EventObserver>,
    events: &mut Vec<SessionEvent>,
    new_events: Vec<NewSessionEvent>,
) -> Result<Vec<SessionEvent>, AgentError> {
    let appended = session.append(&new_events)?;
    events.extend(appended.iter().cloned());
    if let Some(observer) = observer {
        for event in &appended {
            observer(event);
        }
    }
    Ok(appended)
}

fn goal_authority(events: &[SessionEvent]) -> GoalAuthority {
    let start = events
        .iter()
        .rposition(|event| matches!(event.data, SessionEventData::TurnStart { .. }))
        .map_or(0, |index| index.saturating_add(1));
    let mut round = None;
    for event in &events[start..] {
        if let SessionEventData::UserMessage { message } = &event.data {
            match &message.source {
                MessageSource::User => return GoalAuthority::DirectHuman,
                MessageSource::Goal {
                    goal_id,
                    revision,
                    round: number,
                } => round = Some((*goal_id, *revision, *number)),
                _ => {}
            }
        }
    }
    round.map_or(GoalAuthority::None, |(goal_id, revision, round)| {
        GoalAuthority::GoalRound {
            goal_id,
            revision,
            round,
        }
    })
}

/// Appends one request header, keeps the in-memory tool history in step with
/// the log, and records a tool-set change citing that header when the route's
/// name set differs. The fallback retry header uses the same path.
#[allow(clippy::too_many_arguments)]
fn append_request_header(
    session: &mut dyn AgentSession,
    observer: Option<&EventObserver>,
    events: &mut Vec<SessionEvent>,
    tool_history: &mut ToolHistoryProjection,
    turn: TurnId,
    step: StepId,
    header: RequestHeader,
    reason: RequestHeaderReason,
    context: Option<RequestContext>,
    system: Option<&str>,
) -> Result<(), AgentError> {
    let change = tool_history
        .active_schemas(&header.provider, &header.model)
        .and_then(|previous| ToolSetChange::between(previous, &header.tool_schemas));
    let mut batch = vec![NewSessionEvent::new(SessionEventData::RequestHeader {
        header: header.clone(),
        reason,
    })];
    if let Some(context) = context {
        batch.push(NewSessionEvent::new(SessionEventData::RequestContext {
            context,
        }));
    }
    if let Some(system) = system {
        let digest = aox_tools::digest_bytes(system.as_bytes());
        let recorded = events.iter().any(|event| {
            matches!(
                &event.data,
                SessionEventData::Custom { type_name, payload }
                    if type_name == "request_system"
                        && payload.get("digest").and_then(Value::as_str) == Some(digest.as_str())
            )
        });
        if !recorded {
            batch.push(
                NewSessionEvent::new(SessionEventData::Custom {
                    type_name: "request_system".to_string(),
                    payload: json!({"digest": digest, "text": system}),
                })
                .ignorable(),
            );
        }
    }
    let appended = append(session, observer, events, batch)?;
    let header_seq = appended.first().map(|event| event.seq);
    for event in &appended {
        tool_history.apply(event);
    }
    if let (Some(change), Some(header_seq)) = (change, header_seq) {
        let message = tool_set_change_message(&change, header_seq);
        let appended = append(
            session,
            observer,
            events,
            vec![NewSessionEvent::visible(
                SessionEventData::DeveloperMessage {
                    turn,
                    step,
                    message,
                    header_seq: Some(header_seq),
                    tool_changes: Some(change),
                },
            )],
        )?;
        for event in &appended {
            tool_history.apply(event);
        }
    }
    Ok(())
}

fn normalize_effort(value: &str) -> Option<String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "low" => Some("low".to_string()),
        "medium" => Some("medium".to_string()),
        "high" => Some("high".to_string()),
        "max" => Some("max".to_string()),
        "off" | "none" => None,
        _ => None,
    }
}

/// The latest context snapshot still on the surface, if any. Its records are
/// the ledger for the next delta; a checkpoint that shadowed it means a full
/// snapshot is required.
fn retained_context_items(
    events: &[SessionEvent],
    surface: &SurfaceCache,
) -> Option<Vec<ContextItemRecord>> {
    let row = surface.rows().iter().rev().find(|row| {
        matches!(
            &row.message.source,
            MessageSource::Plugin { name } if name == CONTEXT_SNAPSHOT_SOURCE
        )
    })?;
    let index = events
        .binary_search_by(|event| event.seq.cmp(&row.seq))
        .ok()?;
    match &events[index].data {
        SessionEventData::ContextSnapshot { items, .. } => Some(items.clone()),
        _ => None,
    }
}

fn context_cwd_digest(items: &[ContextItem]) -> Option<String> {
    items
        .iter()
        .find(|item| item.name == "cwd")
        .map(|item| text_digest(&item.text))
}

fn surface_contains(surface: &SurfaceCache, message: &Message) -> bool {
    let source = &message.source;
    let text = message.text();
    surface
        .rows()
        .iter()
        .any(|row| &row.message.source == source && row.message.text() == text)
}

fn strip_images(messages: &mut [Message]) {
    for message in messages {
        if !message
            .content
            .iter()
            .any(|block| block.is_image() || block.is_document())
        {
            continue;
        }
        message
            .content
            .retain(|block| !block.is_image() && !block.is_document());
        if message.content.is_empty() {
            message.content.push(ContentBlock::text(
                "[media omitted after a provider media error]",
            ));
        }
    }
}

fn plan_context_item(events: &[SessionEvent]) -> Option<ContextItem> {
    let (call_id, arguments) = events.iter().rev().find_map(|event| match &event.data {
        SessionEventData::ToolCall {
            call_id,
            name,
            arguments,
            ..
        } if name == EXIT_PLAN_MODE_TOOL => Some((call_id.clone(), arguments.clone())),
        _ => None,
    })?;
    let value = serde_json::from_str(&arguments).ok()?;
    let plan = aox_types::parse_plan_argument(&value).ok()?;
    let result = events.iter().find_map(|event| match &event.data {
        SessionEventData::ToolResult { result, .. } if result.call_id == call_id => Some(result),
        _ => None,
    });
    let status = result.map_or("pending", |result| {
        if result.is_error {
            "rejected"
        } else {
            "submitted"
        }
    });
    let plan = if plan.chars().count() > 16_000 {
        format!(
            "{}\n[plan truncated]",
            plan.chars().take(16_000).collect::<String>()
        )
    } else {
        plan
    };
    Some(ContextItem {
        name: "plan".to_string(),
        order: 5,
        kind: ContextItemKind::Fact,
        text: format!("Latest plan ({status}):\n{plan}"),
    })
}

fn projection_todos(events: &[SessionEvent]) -> String {
    use aox_session::{Projection, TodoProjection};
    let mut projection = TodoProjection::default();
    for event in events {
        projection.apply(event);
    }
    projection
        .todos()
        .iter()
        .map(|todo| {
            let status = match todo.status {
                aox_types::TodoStatus::Pending => "pending",
                aox_types::TodoStatus::InProgress => "in progress",
                aox_types::TodoStatus::Completed => "completed",
            };
            format!("{status}: {}", todo.content)
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn next_turn(events: &[SessionEvent]) -> TurnId {
    let max = events
        .iter()
        .filter_map(|event| match event.data {
            SessionEventData::TurnStart { turn } => Some(turn.get()),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    TurnId::new(max.saturating_add(1))
}

fn current_abort_reason(handle: &AbortReasonHandle) -> AbortReason {
    *handle
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn request_tokens(request: &ModelRequest) -> u64 {
    static_tokens(request.system.as_deref(), &request.tools).saturating_add(
        request
            .messages
            .iter()
            .map(estimate_message)
            .fold(0u64, u64::saturating_add),
    )
}

const RETRY_BASE_MS: u64 = 500;
const RETRY_MAX_MS: u64 = 30_000;
const RETRY_AFTER_MAX_MS: u64 = 300_000;

/// Provider `retry-after` wins; otherwise equal-jitter exponential backoff
/// with a 30 s cap. `jitter` is injected so tests stay deterministic.
fn retry_delay(attempt: u32, retry_after_ms: Option<u64>, jitter: u64) -> Duration {
    if let Some(delay) = retry_after_ms {
        return Duration::from_millis(delay.min(RETRY_AFTER_MAX_MS));
    }
    let base = RETRY_BASE_MS
        .saturating_mul(1u64 << attempt.min(6))
        .min(RETRY_MAX_MS);
    let half = base / 2;
    let millis = half.saturating_add(jitter % half.max(1)).min(RETRY_MAX_MS);
    Duration::from_millis(millis)
}

fn retry_jitter() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| u64::from(duration.subsec_nanos()))
        ^ u64::from(std::process::id())
}

fn truncate_summary_prefix(prefix: &mut Vec<Message>) -> bool {
    if prefix.len() <= 1 {
        return false;
    }
    let drop = (prefix.len() / 4).max(1);
    prefix.drain(..drop);
    while prefix.first().is_some_and(|message| {
        matches!(
            message.role,
            MessageRole::System | MessageRole::Developer | MessageRole::Tool
        )
    }) {
        prefix.remove(0);
    }
    if prefix
        .first()
        .is_some_and(|message| message.role == MessageRole::Assistant)
    {
        prefix.insert(
            0,
            Message::user("[earlier conversation truncated for compaction retry]"),
        );
    }
    !prefix.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn store_failures_keep_their_condition_code() {
        let error = AgentError::Store(StoreError::Broken("disk".to_string()));
        assert_eq!(error.error_code(), ErrorCode::SessionBroken);
        assert!(error.detail_text().contains("disk"));
    }

    #[test]
    fn retry_delays_honor_provider_priority_jitter_and_caps() {
        assert_eq!(
            retry_delay(0, Some(1_234), 999),
            Duration::from_millis(1_234)
        );
        assert_eq!(
            retry_delay(0, Some(999_999), 0),
            Duration::from_millis(300_000)
        );
        for jitter in [0, 1, 249, 1_000_000] {
            let delay = retry_delay(0, None, jitter);
            assert!(delay >= Duration::from_millis(250), "{delay:?}");
            assert!(delay <= Duration::from_millis(500), "{delay:?}");
        }
        assert_eq!(retry_delay(8, None, 0), Duration::from_millis(15_000));
        assert!(retry_delay(20, None, 0) <= Duration::from_millis(30_000));
    }

    #[test]
    fn fallback_pressure_rechecks_the_destination_context() {
        let agent = Agent::new(
            Arc::new(aox_llm::MockAdapter::echo()),
            aox_tools::ToolRegistry::new(),
            Arc::new(aox_policy::AllowAllPolicy),
            AgentConfig {
                max_output_tokens_explicit: false,
                context_window_explicit: false,
                ..AgentConfig::default()
            },
        );
        let request = ModelRequest {
            provider: "openai".to_string(),
            model: "deepseek-flash".to_string(),
            system: None,
            cache_boundary: None,
            messages: vec![Message::user("x".repeat(900_000))].into(),
            tools: Vec::new(),
            max_output_tokens: 8_192,
            reasoning_effort: None,
        };
        assert!(agent.fallback_pressure_ok(&request, "deepseek-flash"));
        assert!(!agent.fallback_pressure_ok(&request, "claude-haiku-5-5"));
    }

    #[test]
    fn header_digests_track_system_tools_and_params() {
        let config = AgentConfig::default();
        let tool = ToolSchema::new("echo", "echo", json!({"type": "object"}));
        let tools = vec![tool.clone()];
        let first = request_header(
            &config.provider,
            "mock-1",
            200_000,
            8_192,
            None,
            Some("system"),
            None,
            &tools,
            None,
        );
        assert!(first.system_digest.is_some());
        assert!(!first.tools_digest.is_empty());
        assert_eq!(first.tool_schemas, vec![tool.clone()]);
        assert_eq!(
            header_reason(None, &first),
            Some(RequestHeaderReason::Initial)
        );
        assert_eq!(header_reason(Some(&first), &first), None);

        let changed_system = request_header(
            &config.provider,
            "mock-1",
            200_000,
            8_192,
            None,
            Some("other"),
            None,
            &tools,
            None,
        );
        assert_eq!(
            header_reason(Some(&first), &changed_system),
            Some(RequestHeaderReason::SystemChanged)
        );

        let mut changed_tool = tool.clone();
        changed_tool.description = "changed".to_string();
        let changed_tools = request_header(
            &config.provider,
            "mock-1",
            200_000,
            8_192,
            None,
            Some("system"),
            None,
            &[changed_tool],
            None,
        );
        assert_eq!(
            header_reason(Some(&first), &changed_tools),
            Some(RequestHeaderReason::ToolsChanged)
        );

        let changed_model = request_header(
            &config.provider,
            "other",
            200_000,
            8_192,
            None,
            Some("system"),
            None,
            &tools,
            None,
        );
        assert_eq!(
            header_reason(Some(&first), &changed_model),
            Some(RequestHeaderReason::ParamsChanged)
        );

        let stable = request_header(
            &config.provider,
            "mock-1",
            200_000,
            8_192,
            None,
            Some(
                "stable

dynamic one",
            ),
            Some("stable".len()),
            &tools,
            None,
        );
        let moved = request_header(
            &config.provider,
            "mock-1",
            200_000,
            8_192,
            None,
            Some(
                "stable

dynamic two",
            ),
            Some("stable".len()),
            &tools,
            None,
        );
        assert_eq!(stable.system_digest, moved.system_digest);
        assert_eq!(header_reason(Some(&stable), &moved), None);
    }

    #[test]
    fn truncation_keeps_the_summary_prefix_user_first() {
        let mut prefix = vec![
            Message::user("u1"),
            Message::assistant("a1", "mock", "mock-1"),
            Message::user("u2"),
            Message::assistant("a2", "mock", "mock-1"),
        ];
        assert!(truncate_summary_prefix(&mut prefix));
        assert_eq!(prefix.first().unwrap().role, MessageRole::User);
        assert!(prefix.first().unwrap().text().contains("truncated"));
    }

    #[test]
    fn truncation_drops_leading_tool_rows_before_the_user_marker() {
        let mut prefix = vec![
            Message::user("u1"),
            Message::tool_result(ToolResult::error(
                ToolCallId::new("call-1").unwrap(),
                ErrorCode::ToolError,
                "failed",
            )),
            Message::assistant("a1", "mock", "mock-1"),
            Message::user("u2"),
        ];
        assert!(truncate_summary_prefix(&mut prefix));
        assert_eq!(prefix.first().unwrap().role, MessageRole::User);
        assert!(prefix.first().unwrap().text().contains("truncated"));
        assert!(!prefix
            .iter()
            .any(|message| message.role == MessageRole::Tool));
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::*;
    use aox_llm::{BlockType, FinishReason, MockAdapter, MockResponse, StreamChunk};
    use aox_types::TokenUsage;

    fn length_response(text: &str) -> MockResponse {
        MockResponse::from_chunks(vec![
            StreamChunk::BlockStart {
                index: 0,
                block_type: BlockType::Text,
            },
            StreamChunk::TextDelta {
                index: 0,
                text: text.to_string(),
            },
            StreamChunk::Usage(TokenUsage::default()),
            StreamChunk::Finish {
                reason: FinishReason::Length,
                replay_state: None,
            },
        ])
    }

    fn agent(adapter: Arc<MockAdapter>, explicit_output: bool) -> Agent {
        Agent::new(
            adapter,
            aox_tools::ToolRegistry::new(),
            Arc::new(aox_policy::AllowAllPolicy),
            AgentConfig {
                max_output_tokens_explicit: explicit_output,
                max_output_tokens: 8_192,
                ..AgentConfig::default()
            },
        )
    }

    struct FlushSpy {
        inner: MemorySession,
        flushes: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl AgentSession for FlushSpy {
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
            self.flushes
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.inner.flush()
        }
    }

    struct FlushProbeAdapter {
        inner: MockAdapter,
        flushes: Arc<std::sync::atomic::AtomicUsize>,
        seen: std::sync::Mutex<Vec<usize>>,
    }

    impl LlmAdapter for FlushProbeAdapter {
        fn name(&self) -> &str {
            "flush-probe"
        }

        fn stream<'a>(
            &'a self,
            request: &'a ModelRequest,
            cancel: CancellationToken,
        ) -> futures_core::stream::BoxStream<'a, Result<StreamChunk, LlmError>> {
            self.seen
                .lock()
                .unwrap()
                .push(self.flushes.load(std::sync::atomic::Ordering::SeqCst));
            self.inner.stream(request, cancel)
        }
    }

    struct FlushProbeTool {
        flushes: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl aox_tools::Tool for FlushProbeTool {
        fn spec(&self) -> aox_tools::ToolSpec {
            aox_tools::ToolSpec::new(
                aox_types::ToolSchema::new("flush_probe", "probe", json!({"type": "object"})),
                false,
            )
        }

        fn execute<'a>(
            &'a self,
            _input: Value,
            context: aox_tools::ToolContext,
        ) -> futures_util::future::BoxFuture<'a, Result<ToolResult, aox_tools::ToolError>> {
            Box::pin(async move {
                let seen = self.flushes.load(std::sync::atomic::Ordering::SeqCst);
                Ok(ToolResult::text(
                    context.call_id,
                    format!("flushes={seen}"),
                    false,
                ))
            })
        }
    }

    #[tokio::test]
    async fn durable_intent_is_flushed_before_dispatch_and_tool_bodies() {
        let flushes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let adapter = Arc::new(FlushProbeAdapter {
            inner: MockAdapter::new(vec![
                MockResponse::tool_call(
                    aox_types::ToolCallId::new("call-1").unwrap(),
                    "flush_probe",
                    "{}",
                ),
                MockResponse::text("done"),
            ]),
            flushes: flushes.clone(),
            seen: std::sync::Mutex::new(Vec::new()),
        });
        let mut tools = ToolRegistry::new();
        tools.register(Arc::new(FlushProbeTool {
            flushes: flushes.clone(),
        }));
        let agent = Agent::new(
            adapter.clone(),
            tools,
            Arc::new(aox_policy::AllowAllPolicy),
            AgentConfig::default(),
        );
        let mut session = FlushSpy {
            inner: MemorySession::new("."),
            flushes,
        };
        agent
            .run_turn(
                &mut session,
                Message::user("go"),
                CancellationToken::new(),
                None,
            )
            .await
            .unwrap();
        let seen = adapter.seen.lock().unwrap().clone();
        assert!(seen[0] >= 1, "request dispatch preceded the header flush");
        let events = session.events().unwrap();
        let results = events
            .iter()
            .filter_map(|event| match &event.data {
                SessionEventData::ToolResult { result, .. } => Some(result.text_content()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(
            results[0].contains("flushes=2"),
            "tool body ran before the ToolStarted flush: {}",
            results[0]
        );
    }

    struct HugeTool {
        label: &'static str,
    }

    impl aox_tools::Tool for HugeTool {
        fn spec(&self) -> aox_tools::ToolSpec {
            aox_tools::ToolSpec::new(
                aox_types::ToolSchema::new(
                    self.label,
                    "returns a large result",
                    json!({"type": "object"}),
                ),
                false,
            )
        }

        fn execute<'a>(
            &'a self,
            _input: Value,
            context: aox_tools::ToolContext,
        ) -> futures_util::future::BoxFuture<'a, Result<ToolResult, aox_tools::ToolError>> {
            Box::pin(async move { Ok(ToolResult::text(context.call_id, "x".repeat(400), false)) })
        }
    }

    #[tokio::test]
    async fn the_aggregate_budget_records_a_durable_replacement() {
        let call_a = aox_types::ToolCallId::new("call-a").unwrap();
        let call_b = aox_types::ToolCallId::new("call-b").unwrap();
        let response = MockResponse::from_chunks(vec![
            StreamChunk::BlockStart {
                index: 0,
                block_type: BlockType::ToolCall,
            },
            StreamChunk::ToolCallDelta {
                index: 0,
                id: Some(call_a),
                name: Some("huge_a".to_string()),
                arguments_delta: "{}".to_string(),
            },
            StreamChunk::BlockStart {
                index: 1,
                block_type: BlockType::ToolCall,
            },
            StreamChunk::ToolCallDelta {
                index: 1,
                id: Some(call_b),
                name: Some("huge_b".to_string()),
                arguments_delta: "{}".to_string(),
            },
            StreamChunk::Usage(TokenUsage::default()),
            StreamChunk::Finish {
                reason: FinishReason::ToolCalls,
                replay_state: None,
            },
        ]);
        let mut tools = ToolRegistry::new();
        tools.register(Arc::new(HugeTool { label: "huge_a" }));
        tools.register(Arc::new(HugeTool { label: "huge_b" }));
        let spill_dir = tempfile::tempdir().unwrap();
        let adapter = Arc::new(MockAdapter::new(vec![response, MockResponse::text("done")]));
        let agent = Agent::new(
            adapter.clone(),
            tools,
            Arc::new(aox_policy::AllowAllPolicy),
            AgentConfig::default(),
        )
        .with_spiller(Arc::new(ToolResultSpiller::new(
            spill_dir.path(),
            aox_tools::SpillPolicy {
                threshold_chars: 1_000,
                preview_bytes: 10,
                tail_bytes: 5,
                aggregate_chars: 300,
            },
        )));
        let mut session = MemorySession::new(".");
        agent
            .run_turn(
                &mut session,
                Message::user("go"),
                CancellationToken::new(),
                None,
            )
            .await
            .unwrap();
        let events = session.events_snapshot();
        assert!(events
            .iter()
            .any(|event| matches!(&event.data, SessionEventData::ToolResultReplaced { .. })));
        let messages = aox_session::derive_messages(events);
        let tool_text = messages
            .iter()
            .filter(|message| message.role == MessageRole::Tool)
            .map(Message::text)
            .collect::<Vec<_>>()
            .join(
                "
",
            );
        assert!(tool_text.contains("bytes) omitted"), "{tool_text}");
        assert!(tool_text.contains("[full result:"), "{tool_text}");

        let requests = adapter.requests();
        let second = requests.get(1).expect("second provider request");
        let request_text = second
            .messages
            .iter()
            .map(Message::text)
            .collect::<Vec<_>>()
            .join(
                "
",
            );
        assert!(request_text.contains("bytes) omitted"), "{request_text}");
        assert!(
            !request_text.contains(&"x".repeat(400)),
            "the second request still carries the ungoverned result"
        );
    }

    #[tokio::test]
    async fn an_unsupported_document_is_degraded_and_the_turn_recovers() {
        let mut user = Message::user("read this");
        user.content.push(ContentBlock::Document {
            data: "JVBERi0=".to_string(),
            media_type: "application/pdf".to_string(),
            name: Some("probe.pdf".to_string()),
        });
        let event = aox_session::SessionEvent::materialize(
            NewSessionEvent::visible(SessionEventData::UserMessage { message: user }),
            aox_types::EventSeq::new(1),
        );
        let mut session = MemorySession::from_events(SessionHeader::new("."), vec![event]);
        let rejected = LlmError::new(
            ApiErrorClass::Fatal,
            "mistral: unsupported content block \"document\" (HTTP 400, invalid_request_error)",
        )
        .with_code(ErrorCode::InvalidRequest);
        let adapter = Arc::new(MockAdapter::new(vec![
            MockResponse::failure(rejected),
            MockResponse::text("recovered"),
        ]));
        let agent = agent(adapter.clone(), true);
        let outcome = agent
            .run_turn(
                &mut session,
                Message::user("continue"),
                CancellationToken::new(),
                None,
            )
            .await
            .unwrap();
        assert_eq!(outcome.reason, TurnEndReason::Completed);
        let requests = adapter.requests();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].messages.iter().any(|message| {
            message
                .content
                .iter()
                .any(|block| matches!(block, ContentBlock::Document { .. }))
        }));
        assert!(!requests[1].messages.iter().any(|message| {
            message
                .content
                .iter()
                .any(|block| matches!(block, ContentBlock::Document { .. }))
        }));
        assert!(requests[1]
            .messages
            .iter()
            .any(|message| message.content.iter().any(|block| block
                .as_text()
                .is_some_and(|text| text.contains("document") && text.contains("omitted")))));
    }

    #[test]
    fn stale_thinking_signatures_are_recoverable() {
        assert_eq!(
            UnsupportedContent::from_error(
                "messages.1.content.0: Invalid signature in thinking block"
            ),
            Some(UnsupportedContent::Thinking)
        );
        assert_eq!(
            UnsupportedContent::from_error("mistral: unsupported content block \"document\""),
            Some(UnsupportedContent::Document)
        );
    }

    #[test]
    fn durable_content_limits_are_restored_on_reopen() {
        let agent = agent(Arc::new(MockAdapter::new(Vec::new())), true);
        let event = aox_session::SessionEvent::materialize(
            NewSessionEvent::new(SessionEventData::Custom {
                type_name: "content_limit".to_string(),
                payload: json!({"provider": "legacy-anthropic", "block": "document"}),
            }),
            aox_types::EventSeq::new(1),
        );
        agent.restore_content_limits(&[event]);
        let limits = agent
            .unsupported_content
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert!(limits
            .get("legacy-anthropic")
            .is_some_and(|kinds| kinds.contains(&UnsupportedContent::Document)));
    }

    #[tokio::test]
    async fn a_resumed_surface_is_regoverned_before_the_request() {
        let call_id = aox_types::ToolCallId::new("call-old").unwrap();
        let mut assistant = Message::assistant("", "mock", "mock-1");
        assistant.content.push(ContentBlock::ToolCall {
            id: call_id.clone(),
            name: "old_tool".to_string(),
            arguments: "{}".to_string(),
        });
        let call = aox_session::SessionEvent::materialize_at(
            NewSessionEvent::visible(SessionEventData::AssistantMessage {
                turn: aox_types::TurnId::new(1),
                step: aox_types::StepId::new(1),
                message: assistant,
                usage: None,
                interrupted: false,
            }),
            aox_types::EventSeq::new(0),
            1,
        );
        let old = aox_session::SessionEvent::materialize_at(
            NewSessionEvent::visible(SessionEventData::ToolResult {
                turn: aox_types::TurnId::new(1),
                step: aox_types::StepId::new(1),
                result: ToolResult::text(call_id, "y".repeat(400), false),
            }),
            aox_types::EventSeq::new(1),
            1,
        );
        let adapter = Arc::new(MockAdapter::new(vec![MockResponse::text("done")]));
        let spill_dir = tempfile::tempdir().unwrap();
        let agent = Agent::new(
            adapter.clone(),
            ToolRegistry::new(),
            Arc::new(aox_policy::AllowAllPolicy),
            AgentConfig::default(),
        )
        .with_spiller(Arc::new(ToolResultSpiller::new(
            spill_dir.path(),
            aox_tools::SpillPolicy {
                threshold_chars: 1_000,
                preview_bytes: 10,
                tail_bytes: 5,
                aggregate_chars: 100,
            },
        )));
        let mut session =
            MemorySession::from_events(aox_session::SessionHeader::new("."), vec![call, old]);
        agent
            .run_turn(
                &mut session,
                Message::user("continue"),
                CancellationToken::new(),
                None,
            )
            .await
            .unwrap();
        assert!(session
            .events_snapshot()
            .iter()
            .any(|event| matches!(&event.data, SessionEventData::ToolResultReplaced { .. })));
        let request = &adapter.requests()[0];
        let text = request
            .messages
            .iter()
            .map(Message::text)
            .collect::<Vec<_>>()
            .join(
                "
",
            );
        assert!(text.contains("bytes) omitted"), "{text}");
        assert!(!text.contains(&"y".repeat(400)), "{text}");
    }

    #[tokio::test]
    async fn a_checkpoint_restores_discovered_deferred_tools() {
        let summary = aox_session::SessionEvent::materialize_at(
            NewSessionEvent::new(SessionEventData::CompactionSummary {
                summary: vec![ContentBlock::text("summary")],
                shadowed: Vec::new(),
                tokens: 1,
                preserved_range: Vec::new(),
                discovered_tools: vec!["hidden".to_string()],
            }),
            aox_types::EventSeq::new(0),
            1,
        );
        let adapter = Arc::new(MockAdapter::new(vec![MockResponse::text("done")]));
        let mut tools = ToolRegistry::new();
        tools.register_deferred(Arc::new(HugeTool { label: "hidden" }));
        let agent = Agent::new(
            adapter.clone(),
            tools,
            Arc::new(aox_policy::AllowAllPolicy),
            AgentConfig::default(),
        );
        let mut session =
            MemorySession::from_events(aox_session::SessionHeader::new("."), vec![summary]);
        agent
            .run_turn(
                &mut session,
                Message::user("continue"),
                CancellationToken::new(),
                None,
            )
            .await
            .unwrap();
        let names = adapter.requests()[0]
            .tools
            .iter()
            .map(|tool| tool.name.clone())
            .collect::<Vec<_>>();
        assert!(names.contains(&"hidden".to_string()), "{names:?}");
    }

    fn compaction_agent(responses: Vec<MockResponse>) -> Agent {
        Agent::new(
            Arc::new(MockAdapter::new(responses)),
            ToolRegistry::new(),
            Arc::new(aox_policy::AllowAllPolicy),
            AgentConfig {
                context_window: 100_000,
                max_output_tokens: 1_024,
                max_output_tokens_explicit: true,
                compaction: aox_compact::CompactionPolicy {
                    retain_percent: 0,
                    ..aox_compact::CompactionPolicy::default()
                },
                ..AgentConfig::default()
            },
        )
    }

    async fn run_compaction(agent: &Agent, session: &mut MemorySession) -> bool {
        let mut events = session.events().unwrap();
        let mut surface = aox_session::SurfaceCache::from_events(&events).unwrap();
        let base = ModelRequest {
            provider: "mock".to_string(),
            model: "mock-1".to_string(),
            system: None,
            cache_boundary: None,
            messages: Vec::new().into(),
            tools: Vec::new(),
            max_output_tokens: 1_024,
            reasoning_effort: None,
        };
        let turn = next_turn(&events);
        agent
            .compact_context(
                session,
                None,
                &mut events,
                &mut surface,
                turn,
                &base,
                &CancellationToken::new(),
                false,
            )
            .await
            .unwrap()
            .changed()
    }

    fn compaction_session() -> MemorySession {
        let mut events = Vec::new();
        for (seq, text) in [&"a".repeat(400), &"b".repeat(400)].iter().enumerate() {
            let data = if seq % 2 == 0 {
                SessionEventData::UserMessage {
                    message: Message::user(*text),
                }
            } else {
                SessionEventData::AssistantMessage {
                    turn: aox_types::TurnId::new(1),
                    step: aox_types::StepId::new(1),
                    message: Message::assistant(*text, "mock", "mock-1"),
                    usage: None,
                    interrupted: false,
                }
            };
            events.push(aox_session::SessionEvent::materialize_at(
                NewSessionEvent::visible(data),
                aox_types::EventSeq::new(seq as u64),
                1,
            ));
        }
        MemorySession::from_events(aox_session::SessionHeader::new("."), events)
    }

    #[tokio::test]
    async fn a_non_shrinking_summary_is_rejected() {
        let agent = compaction_agent(vec![MockResponse::text("x".repeat(20_000))]);
        let mut session = compaction_session();
        let _ = run_compaction(&agent, &mut session).await;
        let events = session.events_snapshot();
        // The summary path never executes a tool call, even when the model
        // emits one; the memory fallback may still produce a checkpoint.
        assert!(!events.iter().any(|event| matches!(
            &event.data,
            SessionEventData::ToolCall { .. } | SessionEventData::ToolStarted { .. }
        )));
        assert!(events
            .iter()
            .any(|event| matches!(&event.data, SessionEventData::CompactionEnd { .. })));
    }

    #[tokio::test]
    async fn a_summary_that_calls_a_tool_is_rejected() {
        let agent = compaction_agent(vec![MockResponse::tool_call(
            aox_types::ToolCallId::new("call-1").unwrap(),
            "echo",
            "{}",
        )]);
        let mut session = compaction_session();
        let _ = run_compaction(&agent, &mut session).await;
        let events = session.events_snapshot();
        assert!(!events.iter().any(|event| matches!(
            &event.data,
            SessionEventData::CompactionSummary { summary, .. }
                if summary
                    .iter()
                    .filter_map(aox_types::ContentBlock::as_text)
                    .any(|text| text.contains("xxxxxxxxxx"))
        )));
        // The huge model summary was rejected; the memory fallback is allowed
        // to commit a smaller checkpoint.
        assert!(events
            .iter()
            .any(|event| matches!(&event.data, SessionEventData::CompactionEnd { .. })));
    }

    #[test]
    fn repair_fills_missing_results_and_drops_orphans() {
        let kept = ToolCallId::new("kept").unwrap();
        let orphan = ToolCallId::new("orphan").unwrap();
        let mut assistant = Message::assistant("", "mock", "mock-1");
        assistant.content.push(ContentBlock::ToolCall {
            id: kept.clone(),
            name: "echo".to_string(),
            arguments: "{}".to_string(),
        });
        let orphan_result = Message::new(
            MessageRole::Tool,
            MessageSource::Tool { call_id: orphan },
            vec![ContentBlock::text("orphan result")],
        );
        let repaired = normalize_for_request(vec![assistant, orphan_result]);
        assert_eq!(repaired.len(), 2);
        assert!(matches!(
            &repaired[1].source,
            MessageSource::Tool { call_id } if *call_id == kept
        ));
        assert!(repaired[1].text().contains("outcome is unknown"));
        assert!(repaired[1].is_error);
        assert!(!repaired
            .iter()
            .any(|message| message.text().contains("orphan result")));
    }

    #[test]
    fn repair_drops_whitespace_only_user_messages() {
        let blank = Message::user(
            "   
  ",
        );
        let kept = Message::user("hello");
        let repaired = normalize_for_request(vec![blank, kept]);
        assert_eq!(repaired.len(), 1);
        assert_eq!(repaired[0].text(), "hello");
    }

    #[tokio::test]
    async fn a_default_output_cap_escalates_before_resuming() {
        let adapter = Arc::new(MockAdapter::new(vec![
            length_response("partial"),
            MockResponse::text("done"),
        ]));
        let agent = agent(adapter.clone(), false);
        let mut session = MemorySession::new(".");
        let outcome = agent
            .run_turn(
                &mut session,
                Message::user("go"),
                CancellationToken::new(),
                None,
            )
            .await
            .unwrap();
        assert_eq!(outcome.reason, TurnEndReason::Completed);
        let requests = adapter.requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].max_output_tokens, 8_192);
        assert_eq!(requests[1].max_output_tokens, ESCALATED_MAX_OUTPUT_TOKENS);
        let events = session.events_snapshot();
        let messages = events
            .iter()
            .filter(|event| matches!(&event.data, SessionEventData::AssistantMessage { .. }))
            .count();
        assert_eq!(messages, 2, "both attempts stay model-visible");
        assert!(events.iter().any(|event| matches!(
            &event.data,
            SessionEventData::Custom { type_name, payload }
                if type_name == "recovery" && payload["action"] == "escalate_output"
        )));
    }

    #[tokio::test]
    async fn output_resumes_are_bounded_then_surface_max_tokens() {
        let adapter = Arc::new(MockAdapter::new(vec![
            length_response("one"),
            length_response("two"),
            length_response("three"),
            length_response("four"),
        ]));
        let agent = agent(adapter.clone(), true);
        let mut session = MemorySession::new(".");
        let outcome = agent
            .run_turn(
                &mut session,
                Message::user("go"),
                CancellationToken::new(),
                None,
            )
            .await
            .unwrap();
        assert_eq!(outcome.reason, TurnEndReason::MaxTokens);
        assert_eq!(adapter.requests().len(), 4);
        let events = session.events_snapshot();
        let resumes = events
            .iter()
            .filter(|event| {
                matches!(
                    &event.data,
                    SessionEventData::Custom { type_name, payload }
                        if type_name == "recovery" && payload["action"] == "resume_output"
                )
            })
            .count();
        assert_eq!(resumes, MAX_OUTPUT_RESUMES as usize);
        let recoveries = events
            .iter()
            .filter(|event| {
                matches!(
                    &event.data,
                    SessionEventData::UserMessage { message }
                        if matches!(
                            &message.source,
                            MessageSource::Plugin { name } if name == "aox.context.recovery"
                        )
                )
            })
            .count();
        assert_eq!(recoveries, MAX_OUTPUT_RESUMES as usize);
    }

    #[test]
    fn a_replayed_assembler_reconstructs_the_same_provider_request() {
        use aox_types::EventSeq;

        let events = vec![
            SessionEvent::materialize(
                NewSessionEvent::visible(SessionEventData::UserMessage {
                    message: Message::user("one"),
                }),
                EventSeq::new(1),
            ),
            SessionEvent::materialize(
                NewSessionEvent::visible(SessionEventData::AssistantMessage {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    message: Message::assistant("reply", "mock", "mock-1"),
                    usage: None,
                    interrupted: false,
                }),
                EventSeq::new(2),
            ),
            SessionEvent::materialize(
                NewSessionEvent::visible(SessionEventData::UserMessage {
                    message: Message::user("two"),
                }),
                EventSeq::new(3),
            ),
        ];
        let surface = SurfaceCache::from_events(&events).unwrap();
        let mut assembler = RequestAssembler::new();
        assembler.sync(&surface);
        let request = |messages| ModelRequest {
            provider: "mock".to_string(),
            model: "mock-1".to_string(),
            system: Some("system".to_string()),
            cache_boundary: None,
            messages,
            tools: Vec::new(),
            max_output_tokens: 128,
            reasoning_effort: None,
        };
        let incremental = request(assembler.messages());
        let replayed = request(std::sync::Arc::new(normalize_for_request(
            surface.messages(),
        )));
        assert_eq!(incremental, replayed);
        assert_eq!(incremental.messages.len(), 3);
    }

    #[tokio::test]
    async fn b2_per_message_budget_isolates_earlier_message_groups_and_skips_read_file() {
        let mut tools = ToolRegistry::new();
        tools.register(Arc::new(HugeTool { label: "huge_a" }));
        let spill_dir = tempfile::tempdir().unwrap();
        let adapter = Arc::new(MockAdapter::new(vec![
            MockResponse::from_chunks(vec![
                StreamChunk::BlockStart {
                    index: 0,
                    block_type: BlockType::ToolCall,
                },
                StreamChunk::ToolCallDelta {
                    index: 0,
                    id: Some(aox_types::ToolCallId::new("call-1").unwrap()),
                    name: Some("huge_a".to_string()),
                    arguments_delta: "{}".to_string(),
                },
                StreamChunk::Usage(TokenUsage::default()),
                StreamChunk::Finish {
                    reason: FinishReason::ToolCalls,
                    replay_state: None,
                },
            ]),
            MockResponse::text("turn1-done"),
            MockResponse::from_chunks(vec![
                StreamChunk::BlockStart {
                    index: 0,
                    block_type: BlockType::ToolCall,
                },
                StreamChunk::ToolCallDelta {
                    index: 0,
                    id: Some(aox_types::ToolCallId::new("call-2").unwrap()),
                    name: Some("huge_a".to_string()),
                    arguments_delta: "{}".to_string(),
                },
                StreamChunk::Usage(TokenUsage::default()),
                StreamChunk::Finish {
                    reason: FinishReason::ToolCalls,
                    replay_state: None,
                },
            ]),
            MockResponse::text("turn2-done"),
        ]));
        let agent = Agent::new(
            adapter.clone(),
            tools,
            Arc::new(aox_policy::AllowAllPolicy),
            AgentConfig::default(),
        )
        .with_spiller(Arc::new(ToolResultSpiller::new(
            spill_dir.path(),
            aox_tools::SpillPolicy {
                threshold_chars: 1_000,
                preview_bytes: 10,
                tail_bytes: 5,
                aggregate_chars: 500,
            },
        )));
        let mut session = MemorySession::new(".");
        agent
            .run_turn(
                &mut session,
                Message::user("first"),
                CancellationToken::new(),
                None,
            )
            .await
            .unwrap();
        agent
            .run_turn(
                &mut session,
                Message::user("second"),
                CancellationToken::new(),
                None,
            )
            .await
            .unwrap();
        // Each step emitted 400 chars (< 500 per-message limit), so even though total
        // across turns is 800 > 500, neither group should be replaced.
        assert!(!session
            .events_snapshot()
            .iter()
            .any(|event| matches!(&event.data, SessionEventData::ToolResultReplaced { .. })));
    }

    #[test]
    fn b4_cache_break_tracker_attributes_tool_schema_model_effort_and_ttl_drops() {
        let tool_v1 = ToolSchema::new("alpha", "v1 desc", json!({"type": "object"}));
        let tool_v2 = ToolSchema::new("alpha", "v2 desc", json!({"type": "object"}));
        let base_header = request_header(
            "anthropic",
            "claude-sonnet-4-5",
            200_000,
            4096,
            Some("low"),
            Some("system prefix\ntail"),
            Some(13),
            std::slice::from_ref(&tool_v1),
            None,
        );
        let mut tracker = CacheBreakTracker::from_header(&base_header, Some(13));
        assert!(tracker
            .observe_response(
                &aox_types::TokenUsage {
                    cache_read_input_tokens: 1_000,
                    ..aox_types::TokenUsage::default()
                },
                None,
            )
            .is_none());

        // Changing a single retained tool's description without changing the tool set.
        let edited_tool_header = request_header(
            "anthropic",
            "claude-sonnet-4-5",
            200_000,
            4096,
            Some("low"),
            Some("system prefix\ntail"),
            Some(13),
            std::slice::from_ref(&tool_v2),
            None,
        );
        let pending = tracker
            .diff_before_request(
                &edited_tool_header,
                Some(13),
                Some("system prefix\ntail"),
                None,
            )
            .expect("tool schema change detected");
        let event = tracker
            .observe_response(
                &aox_types::TokenUsage {
                    cache_read_input_tokens: 0,
                    ..aox_types::TokenUsage::default()
                },
                Some(pending),
            )
            .expect("cache_break payload");
        assert_eq!(event["category"], "tool_schema_changed");
        assert_eq!(event["changed_tool_schemas"], json!(["alpha"]));

        // Changing effort on the next step.
        let effort_header = request_header(
            "anthropic",
            "claude-sonnet-4-5",
            200_000,
            4096,
            Some("high"),
            Some("system prefix\ntail"),
            Some(13),
            std::slice::from_ref(&tool_v2),
            None,
        );
        let pending = tracker
            .diff_before_request(&effort_header, Some(13), Some("system prefix\ntail"), None)
            .expect("effort change detected");
        let event = tracker
            .observe_response(
                &aox_types::TokenUsage {
                    cache_read_input_tokens: 500,
                    ..aox_types::TokenUsage::default()
                },
                Some(pending),
            )
            .expect("effort payload");
        assert_eq!(event["category"], "effort_changed");
        assert_eq!(event["previous_effort"], "low");
        assert_eq!(event["new_effort"], "high");

        // No config change, but cache_read_input_tokens unexpectedly drops (TTL eviction).
        let pending = tracker.diff_before_request(
            &effort_header,
            Some(13),
            Some("system prefix\ntail"),
            None,
        );
        assert!(pending.is_none());
        let event = tracker
            .observe_response(
                &aox_types::TokenUsage {
                    cache_read_input_tokens: 100,
                    ..aox_types::TokenUsage::default()
                },
                None,
            )
            .expect("ttl drop attributed");
        assert_eq!(event["category"], "ttl_or_prefix_eviction");
    }
}
