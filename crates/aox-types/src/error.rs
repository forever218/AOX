use std::fmt;
use std::sync::Arc;

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::redact::redact_secrets;

/// One table drives the closed code set, its wire spelling, the Fluent key,
/// and the untranslated English text, so the four views cannot drift apart.
/// Every condition a consumer acts on gets a code; unknown internal failures
/// fall back to the domain's generic code with a redacted detail.
macro_rules! error_taxonomy {
    ($(
        $variant:ident => $wire:literal : $key:ident => $key_id:literal, $english:literal;
    )+) => {
        /// Stable machine-readable failure code. Route on this, never on
        /// message text or on a code's substring.
        #[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
        pub enum ErrorCode {
            $( $variant, )+
        }

        impl ErrorCode {
            pub const ALL: &'static [Self] = &[ $( Self::$variant, )+ ];

            #[must_use]
            pub fn as_str(self) -> &'static str {
                match self {
                    $( Self::$variant => $wire, )+
                }
            }

            #[must_use]
            pub fn parse(value: &str) -> Option<Self> {
                Self::ALL
                    .iter()
                    .copied()
                    .find(|code| code.as_str() == value)
            }

            #[must_use]
            pub fn message_key(self) -> MessageKey {
                match self {
                    $( Self::$variant => MessageKey::$key, )+
                }
            }
        }

        /// Stable Fluent message key. `english` is the untranslated text used
        /// by SDK/ACP diagnostics; the TUI resolves `as_str` through the
        /// locale bundle and falls back to `english` when a key is missing.
        #[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
        pub enum MessageKey {
            $( $key, )+
        }

        impl MessageKey {
            pub const ALL: &'static [Self] = &[ $( Self::$key, )+ ];

            #[must_use]
            pub fn as_str(self) -> &'static str {
                match self {
                    $( Self::$key => $key_id, )+
                }
            }

            #[must_use]
            pub fn english(self) -> &'static str {
                match self {
                    $( Self::$key => $english, )+
                }
            }
        }
    };
}

error_taxonomy! {
    ConfigError => "CONFIG_ERROR" : ErrorConfig => "error-config", "The configuration could not be loaded.";
    SessionError => "SESSION_ERROR" : ErrorSession => "error-session", "The session operation failed.";
    StoreError => "STORE_ERROR" : ErrorStore => "error-store", "The session store failed.";
    LlmError => "LLM_ERROR" : ErrorLlm => "error-llm", "The model request failed.";
    AgentError => "AGENT_ERROR" : ErrorAgent => "error-agent", "The agent turn failed.";
    ToolError => "TOOL_ERROR" : ErrorTool => "error-tool", "The tool call failed.";
    PolicyError => "POLICY_ERROR" : ErrorPolicy => "error-policy", "The permission check failed.";
    SandboxUnavailable => "SANDBOX_UNAVAILABLE" : ErrorSandbox => "error-sandbox", "The sandbox is unavailable.";
    SandboxDenied => "SANDBOX_DENIED" : ErrorSandboxDenied => "error-sandbox-denied", "The sandbox denied the operation.";
    SandboxRunnerFailure => "SANDBOX_RUNNER_FAILURE" : ErrorSandboxRunnerFailure => "error-sandbox-runner-failure", "The sandbox runner failed to establish confinement.";
    InvalidInput => "INVALID_INPUT" : ErrorInvalidInput => "error-invalid-input", "The input is invalid.";
    CoreRuntime => "CORE_RUNTIME" : ErrorCoreRuntime => "error-core-runtime", "The core runtime could not be started.";
    CorePanic => "CORE_PANIC" : ErrorCorePanic => "error-core-panic", "The core panicked.";
    CoreInbox => "CORE_INBOX" : ErrorCoreInbox => "error-core-inbox", "The input queue failed.";
    CoreClosed => "CORE_CLOSED" : ErrorCoreClosed => "error-core-closed", "The core is closed.";
    CoreSpawn => "CORE_SPAWN" : ErrorCoreSpawn => "error-core-spawn", "The core thread could not be started.";
    CoreConfig => "CORE_CONFIG" : ErrorCoreConfig => "error-core-config", "The core configuration is invalid.";
    CoreUnavailable => "CORE_UNAVAILABLE" : ErrorCoreUnavailable => "error-core-unavailable", "The core is not attached.";
    CoreSubmit => "CORE_SUBMIT" : ErrorCoreSubmit => "error-core-submit", "The message could not be sent.";
    CoreInternal => "CORE_INTERNAL" : ErrorCoreInternal => "error-core-internal", "An internal error occurred.";
    SessionRead => "SESSION_READ" : ErrorSessionRead => "error-session-read", "The session log could not be read.";
    SessionWrite => "SESSION_WRITE" : ErrorSessionWrite => "error-session-write", "The session log could not be written.";
    SessionDerive => "SESSION_DERIVE" : ErrorSessionDerive => "error-session-derive", "The session history could not be derived.";
    SessionMemory => "SESSION_MEMORY" : ErrorSessionMemory => "error-session-memory", "The session memory could not be updated.";
    SessionOpen => "SESSION_OPEN" : ErrorSessionOpen => "error-session-open", "The session could not be opened.";
    SessionPrune => "SESSION_PRUNE" : ErrorSessionPrune => "error-session-prune", "The sessions could not be pruned.";
    SessionClosed => "SESSION_CLOSED" : ErrorSessionClosed => "error-session-closed", "The session is closed.";
    SessionRoot => "SESSION_ROOT" : ErrorSessionRoot => "error-session-root", "The session store is not configured.";
    SessionList => "SESSION_LIST" : ErrorSessionList => "error-session-list", "The sessions could not be listed.";
    SessionFork => "SESSION_FORK" : ErrorSessionFork => "error-session-fork", "The session could not be forked.";
    Locale => "LOCALE" : ErrorLocale => "error-locale", "The locale could not be changed.";
    ApprovalResponse => "APPROVAL_RESPONSE" : ErrorApprovalResponse => "error-approval-response", "The approval response could not be sent.";
    SessionNotFound => "SESSION_NOT_FOUND" : ErrorSessionNotFound => "error-session-not-found", "The session was not found.";
    TurnLimit => "TURN_LIMIT" : ErrorTurnLimit => "error-turn-limit", "The turn limit was reached; queued input is retained.";
    ApprovalMissing => "APPROVAL_MISSING" : ErrorApprovalMissing => "error-approval-missing", "No approval request is pending.";
    QueueNotPending => "QUEUE_NOT_PENDING" : ErrorQueueNotPending => "error-queue-not-pending", "The message is no longer queued.";
    ApprovalUnavailable => "APPROVAL_UNAVAILABLE" : ErrorApprovalUnavailable => "error-approval-unavailable", "The approval response was unavailable.";
    QuestionUnavailable => "QUESTION_UNAVAILABLE" : ErrorQuestionUnavailable => "error-question-unavailable", "No answerer is available for the user question.";
    GoalNotFound => "GOAL_NOT_FOUND" : ErrorGoalNotFound => "error-goal-not-found", "No goal is currently set.";
    GoalAlreadyExists => "GOAL_ALREADY_EXISTS" : ErrorGoalAlreadyExists => "error-goal-already-exists", "A goal is already current.";
    GoalStaleRevision => "GOAL_STALE_REVISION" : ErrorGoalStaleRevision => "error-goal-stale-revision", "The goal changed since it was read.";
    GoalInvalid => "GOAL_INVALID" : ErrorGoalInvalid => "error-goal-invalid", "The goal request is invalid.";
    GoalStateCorrupt => "GOAL_STATE_CORRUPT" : ErrorGoalStateCorrupt => "error-goal-state-corrupt", "The durable goal state is invalid.";
    GoalBusy => "GOAL_BUSY" : ErrorGoalBusy => "error-goal-busy", "The goal cannot change during a turn.";
    GoalUnavailable => "GOAL_UNAVAILABLE" : ErrorGoalUnavailable => "error-goal-unavailable", "No goal service is attached.";
    JobNotFound => "JOB_NOT_FOUND" : ErrorJobNotFound => "error-job-not-found", "No such background job exists.";
    JobLimitReached => "JOB_LIMIT_REACHED" : ErrorJobLimitReached => "error-job-limit-reached", "The background job limit was reached.";
    JobUnavailable => "JOB_UNAVAILABLE" : ErrorJobUnavailable => "error-job-unavailable", "No background job service is attached.";
    JobSpawnFailed => "JOB_SPAWN_FAILED" : ErrorJobSpawnFailed => "error-job-spawn-failed", "The background command could not be started.";
    JobInvalid => "JOB_INVALID" : ErrorJobInvalid => "error-job-invalid", "The background job request is invalid.";
    ScheduleNotFound => "SCHEDULE_NOT_FOUND" : ErrorScheduleNotFound => "error-schedule-not-found", "No such scheduled task exists.";
    ScheduleInvalid => "SCHEDULE_INVALID" : ErrorScheduleInvalid => "error-schedule-invalid", "The scheduled task request is invalid.";
    ScheduleConflict => "SCHEDULE_CONFLICT" : ErrorScheduleConflict => "error-schedule-conflict", "The scheduled task changed since it was read.";
    ScheduleStore => "SCHEDULE_STORE" : ErrorScheduleStore => "error-schedule-store", "The schedule store could not be read or written.";
    ScheduleTargetUnavailable => "SCHEDULE_TARGET_UNAVAILABLE" : ErrorScheduleTargetUnavailable => "error-schedule-target-unavailable", "The scheduled task target is not available.";
    ScheduleTooFrequent => "SCHEDULE_TOO_FREQUENT" : ErrorScheduleTooFrequent => "error-schedule-too-frequent", "The schedule runs more often than the minimum interval.";
    ScheduleUnavailable => "SCHEDULE_UNAVAILABLE" : ErrorScheduleUnavailable => "error-schedule-unavailable", "No schedule service is attached.";
    EventLag => "EVENT_LAG" : ErrorEventLag => "error-event-lag", "Some core events were dropped.";
    AcpPrompt => "ACP_PROMPT" : ErrorAcpPrompt => "error-acp-prompt", "The prompt ended before it was admitted.";
    Timeout => "TIMEOUT" : ErrorTimeout => "error-timeout", "The operation timed out.";
    TerminalUnavailable => "TERMINAL_UNAVAILABLE" : ErrorTerminal => "error-terminal", "AOX requires an interactive terminal.";
    TerminalIo => "TERMINAL_IO" : ErrorTerminalIo => "error-terminal-io", "The terminal failed.";
    SessionFormatUnsupported => "SESSION_FORMAT_UNSUPPORTED" : ErrorSessionFormatUnsupported => "error-session-format-unsupported", "This session format is not supported by this version.";
    SessionCorrupt => "SESSION_CORRUPT" : ErrorSessionCorrupt => "error-session-corrupt", "The session log is corrupt.";
    SessionMigrationRequired => "SESSION_MIGRATION_REQUIRED" : ErrorSessionMigrationRequired => "error-session-migration-required", "This session must be migrated before it can be used.";
    SessionMigrationFailed => "SESSION_MIGRATION_FAILED" : ErrorSessionMigrationFailed => "error-session-migration-failed", "The session migration failed.";
    SessionLocked => "SESSION_LOCKED" : ErrorSessionLocked => "error-session-locked", "The session is in use by another process.";
    SessionReadOnly => "SESSION_READ_ONLY" : ErrorSessionReadOnly => "error-session-read-only", "The session is read-only.";
    SessionAlreadyExists => "SESSION_ALREADY_EXISTS" : ErrorSessionAlreadyExists => "error-session-already-exists", "The session already exists.";
    WorkingDirectoryNotFound => "WORKING_DIRECTORY_NOT_FOUND" : ErrorWorkingDirectoryNotFound => "error-working-directory-not-found", "The working directory does not exist.";
    WorkingDirectoryNotDirectory => "WORKING_DIRECTORY_NOT_DIRECTORY" : ErrorWorkingDirectoryNotDirectory => "error-working-directory-not-directory", "The working directory is not a directory.";
    WorkingDirectoryUntrusted => "WORKING_DIRECTORY_UNTRUSTED" : ErrorWorkingDirectoryUntrusted => "error-working-directory-untrusted", "The working directory is outside the project and is not trusted.";
    WorkingDirectoryBusy => "WORKING_DIRECTORY_BUSY" : ErrorWorkingDirectoryBusy => "error-working-directory-busy", "The working directory cannot change during a turn.";
    SessionBroken => "SESSION_BROKEN" : ErrorSessionBroken => "error-session-broken", "The session store is in a failed state.";
    Aborted => "ABORTED" : ErrorAborted => "error-aborted", "The turn was aborted.";
    AbortedBeforeDispatch => "ABORTED_BEFORE_DISPATCH" : ErrorAbortedBeforeDispatch => "error-aborted-before-dispatch", "The tool call was aborted before it started.";
    InvalidArguments => "INVALID_ARGUMENTS" : ErrorInvalidArguments => "error-invalid-arguments", "The tool arguments are invalid.";
    UnknownTool => "UNKNOWN_TOOL" : ErrorUnknownTool => "error-unknown-tool", "The tool is not available.";
    ToolDenied => "TOOL_DENIED" : ErrorToolDenied => "error-tool-denied", "The tool call was denied.";
    PolicyDenied => "POLICY_DENIED" : ErrorPolicyDenied => "error-policy-denied", "The permission policy denied the tool call.";
    ApprovalDenied => "APPROVAL_DENIED" : ErrorApprovalDenied => "error-approval-denied", "The user denied the tool call.";
    ApprovalAuditFailed => "APPROVAL_AUDIT_FAILED" : ErrorApprovalAuditFailed => "error-approval-audit-failed", "The approval decision could not be recorded.";
    ApprovalRuleFailed => "APPROVAL_RULE_FAILED" : ErrorApprovalRuleFailed => "error-approval-rule-failed", "The approval rule could not be saved.";
    ToolTaskFailed => "TOOL_TASK_FAILED" : ErrorToolTaskFailed => "error-tool-task-failed", "The tool task failed.";
    ToolNotStarted => "TOOL_NOT_STARTED" : ErrorToolNotStarted => "error-tool-not-started", "The tool call did not start.";
    ToolOutcomeUnknown => "TOOL_OUTCOME_UNKNOWN" : ErrorToolOutcomeUnknown => "error-tool-outcome-unknown", "The tool outcome is unknown.";
    ToolGuardDenied => "TOOL_GUARD_DENIED" : ErrorToolGuardDenied => "error-tool-guard-denied", "A tool guard denied the call.";
    ToolResultBlocked => "TOOL_RESULT_BLOCKED" : ErrorToolResultBlocked => "error-tool-result-blocked", "The tool result was blocked.";
    FileSymlinkLoop => "FILE_SYMLINK_LOOP" : ErrorFileSymlinkLoop => "error-file-symlink-loop", "The file path contains a symlink loop.";
    FileNotUtf8 => "FILE_NOT_UTF8" : ErrorFileNotUtf8 => "error-file-not-utf8", "The file is not valid UTF-8.";
    FileTooLarge => "FILE_TOO_LARGE" : ErrorFileTooLarge => "error-file-too-large", "The file is too large.";
    FileWriteFailed => "FILE_WRITE_FAILED" : ErrorFileWriteFailed => "error-file-write-failed", "The file could not be written.";
    FileStatePoisoned => "FILE_STATE_POISONED" : ErrorFileStatePoisoned => "error-file-state-poisoned", "The file state is unavailable after an earlier failure.";
    FileNotRead => "FILE_NOT_READ" : ErrorFileNotRead => "error-file-not-read", "The file must be read before it is edited.";
    FileStale => "FILE_STALE" : ErrorFileStale => "error-file-stale", "The file changed after it was read.";
    InvalidEdit => "INVALID_EDIT" : ErrorInvalidEdit => "error-invalid-edit", "The edit is invalid.";
    StringNotFound => "STRING_NOT_FOUND" : ErrorStringNotFound => "error-string-not-found", "The text to replace was not found.";
    AmbiguousEdit => "AMBIGUOUS_EDIT" : ErrorAmbiguousEdit => "error-ambiguous-edit", "The text to replace is not unique.";
    Auth => "AUTH" : ErrorAuth => "error-auth", "The model provider rejected the credentials.";
    Conflict => "CONFLICT" : ErrorConflict => "error-conflict", "The model request conflicts with the provider state.";
    ContentFilter => "CONTENT_FILTER" : ErrorContentFilter => "error-content-filter", "The model provider filtered the content.";
    ContentRefused => "CONTENT_REFUSED" : ErrorContentRefused => "error-content-refused", "The model refused the request.";
    ContextWindowExceeded => "CONTEXT_WINDOW_EXCEEDED" : ErrorContextWindowExceeded => "error-context-window-exceeded", "The request exceeds the model context window.";
    MediaTooLarge => "MEDIA_TOO_LARGE" : ErrorMediaTooLarge => "error-media-too-large", "The request media is too large for the provider.";
    EmptyResponse => "EMPTY_RESPONSE" : ErrorEmptyResponse => "error-empty-response", "The model returned an empty response.";
    HttpClient => "HTTP_CLIENT" : ErrorHttpClient => "error-http-client", "The model provider client could not be created.";
    HttpError => "HTTP_ERROR" : ErrorHttpError => "error-http-error", "The model provider returned an HTTP error.";
    IdleTimeout => "IDLE_TIMEOUT" : ErrorIdleTimeout => "error-idle-timeout", "The model stream went idle.";
    InvalidBaseUrl => "INVALID_BASE_URL" : ErrorInvalidBaseUrl => "error-invalid-base-url", "The model provider base URL is invalid.";
    InvalidRequest => "INVALID_REQUEST" : ErrorInvalidRequest => "error-invalid-request", "The model provider rejected the request.";
    MalformedResponse => "MALFORMED_RESPONSE" : ErrorMalformedResponse => "error-malformed-response", "The model provider returned a malformed response.";
    ModelNotFound => "MODEL_NOT_FOUND" : ErrorModelNotFound => "error-model-not-found", "The model was not found.";
    Overloaded => "OVERLOADED" : ErrorOverloaded => "error-overloaded", "The model provider is overloaded.";
    QuotaExhausted => "QUOTA_EXHAUSTED" : ErrorQuotaExhausted => "error-quota-exhausted", "The model provider quota is exhausted.";
    RateLimit => "RATE_LIMIT" : ErrorRateLimit => "error-rate-limit", "The model provider rate limit was reached.";
    Server => "SERVER" : ErrorServer => "error-server", "The model provider reported a server error.";
    SseError => "SSE_ERROR" : ErrorSseError => "error-sse-error", "The model provider stream could not be decoded.";
    StreamClosed => "STREAM_CLOSED" : ErrorStreamClosed => "error-stream-closed", "The model provider stream closed unexpectedly.";
    Transport => "TRANSPORT" : ErrorTransport => "error-transport", "The model provider connection failed.";
    UnsupportedContent => "UNSUPPORTED_CONTENT" : ErrorUnsupportedContent => "error-unsupported-content", "The model provider does not support this content.";
    AttachmentInvalid => "ATTACHMENT_INVALID" : ErrorAttachmentInvalid => "error-attachment-invalid", "The attachment is invalid.";
    AttachmentTooLarge => "ATTACHMENT_TOO_LARGE" : ErrorAttachmentTooLarge => "error-attachment-too-large", "The attachment exceeds its size limit.";
    AttachmentCorrupt => "ATTACHMENT_CORRUPT" : ErrorAttachmentCorrupt => "error-attachment-corrupt", "The stored attachment failed verification.";
    AttachmentUnavailable => "ATTACHMENT_UNAVAILABLE" : ErrorAttachmentUnavailable => "error-attachment-unavailable", "The attachment store is unavailable.";
    AttachmentUnsupported => "ATTACHMENT_UNSUPPORTED" : ErrorAttachmentUnsupported => "error-attachment-unsupported", "The attachment type is not supported.";
    UnterminatedStream => "UNTERMINATED_STREAM" : ErrorUnterminatedStream => "error-unterminated-stream", "The model stream ended without a completion.";
    McpRpcError => "MCP_RPC_ERROR" : ErrorMcpRpcError => "error-mcp-rpc-error", "The MCP server returned an error.";
    McpTimeout => "MCP_TIMEOUT" : ErrorMcpTimeout => "error-mcp-timeout", "The MCP request timed out.";
    McpClosed => "MCP_CLOSED" : ErrorMcpClosed => "error-mcp-closed", "The MCP server is disconnected.";
    McpProtocol => "MCP_PROTOCOL" : ErrorMcpProtocol => "error-mcp-protocol", "The MCP server sent an invalid message.";
    McpStartup => "MCP_STARTUP" : ErrorMcpStartup => "error-mcp-startup", "The MCP server could not be started.";
    McpAuth => "MCP_AUTH" : ErrorMcpAuth => "error-mcp-auth", "The MCP server rejected authentication.";
    McpToolError => "MCP_TOOL_ERROR" : ErrorMcpToolError => "error-mcp-tool-error", "The MCP tool call failed.";
    McpSandboxUnavailable => "MCP_SANDBOX_UNAVAILABLE" : ErrorMcpSandboxUnavailable => "error-mcp-sandbox-unavailable", "The MCP server sandbox is unavailable.";
    McpSandboxFailure => "MCP_SANDBOX_FAILURE" : ErrorMcpSandboxFailure => "error-mcp-sandbox-failure", "The MCP server sandbox failed.";
    SubagentDepthExceeded => "SUBAGENT_DEPTH_EXCEEDED" : ErrorSubagentDepthExceeded => "error-subagent-depth-exceeded", "The subagent depth limit was reached.";
    SubagentCapacity => "SUBAGENT_CAPACITY" : ErrorSubagentCapacity => "error-subagent-capacity", "The subagent capacity limit was reached.";
    SubagentInvalid => "SUBAGENT_INVALID" : ErrorSubagentInvalid => "error-subagent-invalid", "The subagent request is invalid.";
    SubagentSession => "SUBAGENT_SESSION" : ErrorSubagentSession => "error-subagent-session", "The subagent session failed.";
    SubagentFailed => "SUBAGENT_FAILED" : ErrorSubagentFailed => "error-subagent-failed", "The subagent failed.";
    SubagentBlocked => "SUBAGENT_BLOCKED" : ErrorSubagentBlocked => "error-subagent-blocked", "The subagent was blocked.";
    SubagentLimit => "SUBAGENT_LIMIT" : ErrorSubagentLimit => "error-subagent-limit", "The subagent limit was reached.";
}

impl Serialize for ErrorCode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ErrorCode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Self::parse(&value).ok_or_else(|| D::Error::custom(format!("unknown error code '{value}'")))
    }
}

impl Serialize for MessageKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for MessageKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Self::ALL
            .iter()
            .copied()
            .find(|key| key.as_str() == value)
            .ok_or_else(|| D::Error::custom(format!("unknown message key '{value}'")))
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl fmt::Display for MessageKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// User-visible failure: stable code, locale key, redacted detail, and an
/// optional internal source that is never serialized. Construction and
/// deserialization both redact `detail`, so a displayed value cannot leak a
/// secret that bypassed the constructors.
#[derive(Clone, Serialize)]
pub struct AoxError {
    code: ErrorCode,
    message_key: MessageKey,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
    #[serde(skip)]
    source: Option<Arc<dyn std::error::Error + Send + Sync>>,
}

#[derive(Deserialize)]
struct AoxErrorData {
    code: ErrorCode,
    message_key: MessageKey,
    #[serde(default)]
    detail: Option<String>,
}

impl<'de> Deserialize<'de> for AoxError {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let data = AoxErrorData::deserialize(deserializer)?;
        let expected = data.code.message_key();
        if data.message_key != expected {
            return Err(D::Error::custom(format!(
                "message key '{}' does not belong to code '{}'",
                data.message_key, data.code
            )));
        }
        Ok(Self {
            code: data.code,
            message_key: expected,
            detail: data.detail.map(|detail| redact_secrets(&detail)),
            source: None,
        })
    }
}

impl AoxError {
    #[must_use]
    pub fn new(code: ErrorCode, detail: impl Into<String>) -> Self {
        let detail = detail.into();
        Self {
            code,
            message_key: code.message_key(),
            detail: (!detail.is_empty()).then(|| redact_secrets(&detail)),
            source: None,
        }
    }

    #[must_use]
    pub fn plain(code: ErrorCode) -> Self {
        Self {
            code,
            message_key: code.message_key(),
            detail: None,
            source: None,
        }
    }

    #[must_use]
    pub fn with_source(mut self, source: impl std::error::Error + Send + Sync + 'static) -> Self {
        self.source = Some(Arc::new(source));
        self
    }

    #[must_use]
    pub fn code(&self) -> ErrorCode {
        self.code
    }

    #[must_use]
    pub fn message_key(&self) -> MessageKey {
        self.message_key
    }

    #[must_use]
    pub fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }

    /// Untranslated message text without the machine code.
    #[must_use]
    pub fn message_text(&self) -> String {
        let mut text = self.message_key.english().to_string();
        if let Some(detail) = &self.detail {
            text.push_str(" (");
            text.push_str(detail);
            text.push(')');
        }
        text
    }

    /// Untranslated text for logs and SDK/ACP diagnostics.
    #[must_use]
    pub fn text(&self) -> String {
        format!("{}: {}", self.code, self.message_text())
    }
}

impl fmt::Debug for AoxError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AoxError")
            .field("code", &self.code)
            .field("message_key", &self.message_key)
            .field("detail", &self.detail)
            .field("source", &self.source.as_ref().map(|_| "<source>"))
            .finish()
    }
}

impl PartialEq for AoxError {
    fn eq(&self, other: &Self) -> bool {
        self.code == other.code
            && self.message_key == other.message_key
            && self.detail == other.detail
    }
}

impl Eq for AoxError {}

impl fmt::Display for AoxError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.text())
    }
}

impl std::error::Error for AoxError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source
            .as_ref()
            .map(|source| source.as_ref() as &(dyn std::error::Error + 'static))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn codes_serialize_to_their_stable_strings() {
        for code in ErrorCode::ALL {
            let json = serde_json::to_string(code).unwrap();
            assert_eq!(json, format!("\"{}\"", code.as_str()));
            assert_eq!(ErrorCode::parse(code.as_str()), Some(*code));
        }
        assert_eq!(ErrorCode::CorePanic.as_str(), "CORE_PANIC");
        assert_eq!(ErrorCode::TurnLimit.as_str(), "TURN_LIMIT");
        assert_eq!(ErrorCode::FileNotUtf8.as_str(), "FILE_NOT_UTF8");
    }

    #[test]
    fn message_keys_are_unique_and_have_english_text() {
        let mut ids = HashSet::new();
        for key in MessageKey::ALL {
            assert!(ids.insert(key.as_str()), "duplicate key {}", key.as_str());
            assert!(!key.english().is_empty());
            assert!(!key.as_str().contains('.'), "{}", key.as_str());
            assert_eq!(
                serde_json::to_string(key).unwrap(),
                format!("\"{}\"", key.as_str())
            );
        }
    }

    #[test]
    fn message_keys_are_one_to_one_with_codes() {
        assert_eq!(ErrorCode::ALL.len(), MessageKey::ALL.len());
        let mut keys = HashSet::new();
        for code in ErrorCode::ALL {
            assert!(keys.insert(code.message_key()), "{}", code.as_str());
        }
    }

    #[test]
    fn error_code_strings_are_stable() {
        let expected = [
            "CONFIG_ERROR",
            "SESSION_ERROR",
            "STORE_ERROR",
            "LLM_ERROR",
            "AGENT_ERROR",
            "TOOL_ERROR",
            "POLICY_ERROR",
            "SANDBOX_UNAVAILABLE",
            "SANDBOX_DENIED",
            "SANDBOX_RUNNER_FAILURE",
            "INVALID_INPUT",
            "CORE_RUNTIME",
            "CORE_PANIC",
            "CORE_INBOX",
            "CORE_CLOSED",
            "CORE_SPAWN",
            "CORE_CONFIG",
            "CORE_UNAVAILABLE",
            "CORE_SUBMIT",
            "CORE_INTERNAL",
            "SESSION_READ",
            "SESSION_WRITE",
            "SESSION_DERIVE",
            "SESSION_MEMORY",
            "SESSION_OPEN",
            "SESSION_PRUNE",
            "SESSION_CLOSED",
            "SESSION_ROOT",
            "SESSION_LIST",
            "SESSION_FORK",
            "LOCALE",
            "APPROVAL_RESPONSE",
            "SESSION_NOT_FOUND",
            "TURN_LIMIT",
            "APPROVAL_MISSING",
            "QUEUE_NOT_PENDING",
            "APPROVAL_UNAVAILABLE",
            "QUESTION_UNAVAILABLE",
            "GOAL_NOT_FOUND",
            "GOAL_ALREADY_EXISTS",
            "GOAL_STALE_REVISION",
            "GOAL_INVALID",
            "GOAL_STATE_CORRUPT",
            "GOAL_BUSY",
            "GOAL_UNAVAILABLE",
            "JOB_NOT_FOUND",
            "JOB_LIMIT_REACHED",
            "JOB_UNAVAILABLE",
            "JOB_SPAWN_FAILED",
            "JOB_INVALID",
            "SCHEDULE_NOT_FOUND",
            "SCHEDULE_INVALID",
            "SCHEDULE_CONFLICT",
            "SCHEDULE_STORE",
            "SCHEDULE_TARGET_UNAVAILABLE",
            "SCHEDULE_TOO_FREQUENT",
            "SCHEDULE_UNAVAILABLE",
            "EVENT_LAG",
            "ACP_PROMPT",
            "TIMEOUT",
            "TERMINAL_UNAVAILABLE",
            "TERMINAL_IO",
            "SESSION_FORMAT_UNSUPPORTED",
            "SESSION_CORRUPT",
            "SESSION_MIGRATION_REQUIRED",
            "SESSION_MIGRATION_FAILED",
            "SESSION_LOCKED",
            "SESSION_READ_ONLY",
            "SESSION_ALREADY_EXISTS",
            "WORKING_DIRECTORY_NOT_FOUND",
            "WORKING_DIRECTORY_NOT_DIRECTORY",
            "WORKING_DIRECTORY_UNTRUSTED",
            "WORKING_DIRECTORY_BUSY",
            "SESSION_BROKEN",
            "ABORTED",
            "ABORTED_BEFORE_DISPATCH",
            "INVALID_ARGUMENTS",
            "UNKNOWN_TOOL",
            "TOOL_DENIED",
            "POLICY_DENIED",
            "APPROVAL_DENIED",
            "APPROVAL_AUDIT_FAILED",
            "APPROVAL_RULE_FAILED",
            "TOOL_TASK_FAILED",
            "TOOL_NOT_STARTED",
            "TOOL_OUTCOME_UNKNOWN",
            "TOOL_GUARD_DENIED",
            "TOOL_RESULT_BLOCKED",
            "FILE_SYMLINK_LOOP",
            "FILE_NOT_UTF8",
            "FILE_TOO_LARGE",
            "FILE_WRITE_FAILED",
            "FILE_STATE_POISONED",
            "FILE_NOT_READ",
            "FILE_STALE",
            "INVALID_EDIT",
            "STRING_NOT_FOUND",
            "AMBIGUOUS_EDIT",
            "AUTH",
            "CONFLICT",
            "CONTENT_FILTER",
            "CONTENT_REFUSED",
            "CONTEXT_WINDOW_EXCEEDED",
            "MEDIA_TOO_LARGE",
            "EMPTY_RESPONSE",
            "HTTP_CLIENT",
            "HTTP_ERROR",
            "IDLE_TIMEOUT",
            "INVALID_BASE_URL",
            "INVALID_REQUEST",
            "MALFORMED_RESPONSE",
            "MODEL_NOT_FOUND",
            "OVERLOADED",
            "QUOTA_EXHAUSTED",
            "RATE_LIMIT",
            "SERVER",
            "SSE_ERROR",
            "STREAM_CLOSED",
            "TRANSPORT",
            "UNSUPPORTED_CONTENT",
            "ATTACHMENT_INVALID",
            "ATTACHMENT_TOO_LARGE",
            "ATTACHMENT_CORRUPT",
            "ATTACHMENT_UNAVAILABLE",
            "ATTACHMENT_UNSUPPORTED",
            "UNTERMINATED_STREAM",
            "MCP_RPC_ERROR",
            "MCP_TIMEOUT",
            "MCP_CLOSED",
            "MCP_PROTOCOL",
            "MCP_STARTUP",
            "MCP_AUTH",
            "MCP_TOOL_ERROR",
            "MCP_SANDBOX_UNAVAILABLE",
            "MCP_SANDBOX_FAILURE",
            "SUBAGENT_DEPTH_EXCEEDED",
            "SUBAGENT_CAPACITY",
            "SUBAGENT_INVALID",
            "SUBAGENT_SESSION",
            "SUBAGENT_FAILED",
            "SUBAGENT_BLOCKED",
            "SUBAGENT_LIMIT",
        ];
        let actual = ErrorCode::ALL
            .iter()
            .map(|code| code.as_str())
            .collect::<Vec<_>>();
        assert_eq!(actual, expected);
    }

    #[test]
    fn message_key_strings_are_stable() {
        let expected = [
            "error-config",
            "error-session",
            "error-store",
            "error-llm",
            "error-agent",
            "error-tool",
            "error-policy",
            "error-sandbox",
            "error-sandbox-denied",
            "error-sandbox-runner-failure",
            "error-invalid-input",
            "error-core-runtime",
            "error-core-panic",
            "error-core-inbox",
            "error-core-closed",
            "error-core-spawn",
            "error-core-config",
            "error-core-unavailable",
            "error-core-submit",
            "error-core-internal",
            "error-session-read",
            "error-session-write",
            "error-session-derive",
            "error-session-memory",
            "error-session-open",
            "error-session-prune",
            "error-session-closed",
            "error-session-root",
            "error-session-list",
            "error-session-fork",
            "error-locale",
            "error-approval-response",
            "error-session-not-found",
            "error-turn-limit",
            "error-approval-missing",
            "error-queue-not-pending",
            "error-approval-unavailable",
            "error-question-unavailable",
            "error-goal-not-found",
            "error-goal-already-exists",
            "error-goal-stale-revision",
            "error-goal-invalid",
            "error-goal-state-corrupt",
            "error-goal-busy",
            "error-goal-unavailable",
            "error-job-not-found",
            "error-job-limit-reached",
            "error-job-unavailable",
            "error-job-spawn-failed",
            "error-job-invalid",
            "error-schedule-not-found",
            "error-schedule-invalid",
            "error-schedule-conflict",
            "error-schedule-store",
            "error-schedule-target-unavailable",
            "error-schedule-too-frequent",
            "error-schedule-unavailable",
            "error-event-lag",
            "error-acp-prompt",
            "error-timeout",
            "error-terminal",
            "error-terminal-io",
            "error-session-format-unsupported",
            "error-session-corrupt",
            "error-session-migration-required",
            "error-session-migration-failed",
            "error-session-locked",
            "error-session-read-only",
            "error-session-already-exists",
            "error-working-directory-not-found",
            "error-working-directory-not-directory",
            "error-working-directory-untrusted",
            "error-working-directory-busy",
            "error-session-broken",
            "error-aborted",
            "error-aborted-before-dispatch",
            "error-invalid-arguments",
            "error-unknown-tool",
            "error-tool-denied",
            "error-policy-denied",
            "error-approval-denied",
            "error-approval-audit-failed",
            "error-approval-rule-failed",
            "error-tool-task-failed",
            "error-tool-not-started",
            "error-tool-outcome-unknown",
            "error-tool-guard-denied",
            "error-tool-result-blocked",
            "error-file-symlink-loop",
            "error-file-not-utf8",
            "error-file-too-large",
            "error-file-write-failed",
            "error-file-state-poisoned",
            "error-file-not-read",
            "error-file-stale",
            "error-invalid-edit",
            "error-string-not-found",
            "error-ambiguous-edit",
            "error-auth",
            "error-conflict",
            "error-content-filter",
            "error-content-refused",
            "error-context-window-exceeded",
            "error-media-too-large",
            "error-empty-response",
            "error-http-client",
            "error-http-error",
            "error-idle-timeout",
            "error-invalid-base-url",
            "error-invalid-request",
            "error-malformed-response",
            "error-model-not-found",
            "error-overloaded",
            "error-quota-exhausted",
            "error-rate-limit",
            "error-server",
            "error-sse-error",
            "error-stream-closed",
            "error-transport",
            "error-unsupported-content",
            "error-attachment-invalid",
            "error-attachment-too-large",
            "error-attachment-corrupt",
            "error-attachment-unavailable",
            "error-attachment-unsupported",
            "error-unterminated-stream",
            "error-mcp-rpc-error",
            "error-mcp-timeout",
            "error-mcp-closed",
            "error-mcp-protocol",
            "error-mcp-startup",
            "error-mcp-auth",
            "error-mcp-tool-error",
            "error-mcp-sandbox-unavailable",
            "error-mcp-sandbox-failure",
            "error-subagent-depth-exceeded",
            "error-subagent-capacity",
            "error-subagent-invalid",
            "error-subagent-session",
            "error-subagent-failed",
            "error-subagent-blocked",
            "error-subagent-limit",
        ];
        let actual = MessageKey::ALL
            .iter()
            .map(|key| key.as_str())
            .collect::<Vec<_>>();
        assert_eq!(actual, expected);
    }

    #[test]
    fn notices_redact_details() {
        let error = AoxError::new(
            ErrorCode::LlmError,
            "request failed with api_key=hunter2 and Authorization: Bearer abcdef123456",
        );
        let text = error.text();
        assert!(!text.contains("hunter2"));
        assert!(!text.contains("abcdef123456"));
        assert!(text.contains("[REDACTED]"));
        assert_eq!(error.message_key(), MessageKey::ErrorLlm);
    }

    #[test]
    fn deserialized_notices_are_redacted() {
        let token = ["hun", "ter", "2"].concat();
        let detail = format!("GET https://user:{token}@example.com/session");
        let json = serde_json::json!({
            "code": "SESSION_OPEN",
            "message_key": "error-session-open",
            "detail": detail,
        });
        let error: AoxError = serde_json::from_value(json).unwrap();
        let detail = error.detail().unwrap();
        assert!(!detail.contains(&token));
        assert!(detail.contains("***@example.com"));
    }

    #[test]
    fn unknown_codes_and_keys_are_rejected() {
        assert!(serde_json::from_str::<ErrorCode>("\"NOT_A_CODE\"").is_err());
        assert!(serde_json::from_str::<MessageKey>("\"not-a-key\"").is_err());
        let mismatched = serde_json::json!({
            "code": "SESSION_OPEN",
            "message_key": "error-llm",
        });
        assert!(serde_json::from_value::<AoxError>(mismatched).is_err());
    }

    #[test]
    fn debug_output_omits_the_source_payload() {
        struct Leaky;
        impl fmt::Debug for Leaky {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("token=hunter2")
            }
        }
        impl fmt::Display for Leaky {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("token=hunter2")
            }
        }
        impl std::error::Error for Leaky {}
        let error = AoxError::plain(ErrorCode::LlmError).with_source(Leaky);
        let debug = format!("{error:?}");
        assert!(!debug.contains("hunter2"));
        assert!(debug.contains("<source>"));
    }

    #[test]
    fn notice_text_includes_code_key_and_detail() {
        let error = AoxError::new(ErrorCode::SessionRead, "io error");
        assert_eq!(
            error.text(),
            "SESSION_READ: The session log could not be read. (io error)"
        );
        assert_eq!(
            AoxError::plain(ErrorCode::CoreClosed).text(),
            "CORE_CLOSED: The core is closed."
        );
    }
}
