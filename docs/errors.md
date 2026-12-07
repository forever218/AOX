# Error codes

Every user-visible failure carries a stable `ErrorCode` and a Fluent
message key. Route on the code; never parse a message or a code substring.
The source of truth is the taxonomy table in
`crates/aox-types/src/error.rs`; this page mirrors it for operators and
integrators.

Codes are append-only: a released wire string must never be renamed or
reused. The session, agent, and tool logs persist these strings, so a
rename is a breaking data change.

| Code | Message key | English |
|---|---|---|
| `CONFIG_ERROR` | `error-config` | The configuration could not be loaded. |
| `SESSION_ERROR` | `error-session` | The session operation failed. |
| `STORE_ERROR` | `error-store` | The session store failed. |
| `LLM_ERROR` | `error-llm` | The model request failed. |
| `AGENT_ERROR` | `error-agent` | The agent turn failed. |
| `TOOL_ERROR` | `error-tool` | The tool call failed. |
| `POLICY_ERROR` | `error-policy` | The permission check failed. |
| `SANDBOX_UNAVAILABLE` | `error-sandbox` | The sandbox is unavailable. |
| `SANDBOX_DENIED` | `error-sandbox-denied` | The sandbox denied the operation. |
| `SANDBOX_RUNNER_FAILURE` | `error-sandbox-runner-failure` | The sandbox runner failed to establish confinement. |
| `INVALID_INPUT` | `error-invalid-input` | The input is invalid. |
| `CORE_RUNTIME` | `error-core-runtime` | The core runtime could not be started. |
| `CORE_PANIC` | `error-core-panic` | The core panicked. |
| `CORE_INBOX` | `error-core-inbox` | The input queue failed. |
| `CORE_CLOSED` | `error-core-closed` | The core is closed. |
| `CORE_SPAWN` | `error-core-spawn` | The core thread could not be started. |
| `CORE_CONFIG` | `error-core-config` | The core configuration is invalid. |
| `CORE_UNAVAILABLE` | `error-core-unavailable` | The core is not attached. |
| `CORE_SUBMIT` | `error-core-submit` | The message could not be sent. |
| `CORE_INTERNAL` | `error-core-internal` | An internal error occurred. |
| `SESSION_READ` | `error-session-read` | The session log could not be read. |
| `SESSION_WRITE` | `error-session-write` | The session log could not be written. |
| `SESSION_DERIVE` | `error-session-derive` | The session history could not be derived. |
| `SESSION_MEMORY` | `error-session-memory` | The session memory could not be updated. |
| `SESSION_OPEN` | `error-session-open` | The session could not be opened. |
| `SESSION_PRUNE` | `error-session-prune` | The sessions could not be pruned. |
| `SESSION_CLOSED` | `error-session-closed` | The session is closed. |
| `SESSION_ROOT` | `error-session-root` | The session store is not configured. |
| `SESSION_LIST` | `error-session-list` | The sessions could not be listed. |
| `SESSION_FORK` | `error-session-fork` | The session could not be forked. |
| `LOCALE` | `error-locale` | The locale could not be changed. |
| `APPROVAL_RESPONSE` | `error-approval-response` | The approval response could not be sent. |
| `SESSION_NOT_FOUND` | `error-session-not-found` | The session was not found. |
| `TURN_LIMIT` | `error-turn-limit` | The turn limit was reached; queued input is retained. |
| `APPROVAL_MISSING` | `error-approval-missing` | No approval request is pending. |
| `QUEUE_NOT_PENDING` | `error-queue-not-pending` | The message is no longer queued. |
| `APPROVAL_UNAVAILABLE` | `error-approval-unavailable` | The approval response was unavailable. |
| `QUESTION_UNAVAILABLE` | `error-question-unavailable` | No answerer is available for the user question. |
| `GOAL_NOT_FOUND` | `error-goal-not-found` | No goal is currently set. |
| `GOAL_ALREADY_EXISTS` | `error-goal-already-exists` | A goal is already current. |
| `GOAL_STALE_REVISION` | `error-goal-stale-revision` | The goal changed since it was read. |
| `GOAL_INVALID` | `error-goal-invalid` | The goal request is invalid. |
| `GOAL_STATE_CORRUPT` | `error-goal-state-corrupt` | The durable goal state is invalid. |
| `GOAL_BUSY` | `error-goal-busy` | The goal cannot change during a turn. |
| `GOAL_UNAVAILABLE` | `error-goal-unavailable` | No goal service is attached. |
| `JOB_NOT_FOUND` | `error-job-not-found` | No such background job exists. |
| `JOB_LIMIT_REACHED` | `error-job-limit-reached` | The background job limit was reached. |
| `JOB_UNAVAILABLE` | `error-job-unavailable` | No background job service is attached. |
| `JOB_SPAWN_FAILED` | `error-job-spawn-failed` | The background command could not be started. |
| `JOB_INVALID` | `error-job-invalid` | The background job request is invalid. |
| `SCHEDULE_NOT_FOUND` | `error-schedule-not-found` | No such scheduled task exists. |
| `SCHEDULE_INVALID` | `error-schedule-invalid` | The scheduled task request is invalid. |
| `SCHEDULE_CONFLICT` | `error-schedule-conflict` | The scheduled task changed since it was read. |
| `SCHEDULE_STORE` | `error-schedule-store` | The schedule store could not be read or written. |
| `SCHEDULE_TARGET_UNAVAILABLE` | `error-schedule-target-unavailable` | The scheduled task target is not available. |
| `SCHEDULE_TOO_FREQUENT` | `error-schedule-too-frequent` | The schedule runs more often than the minimum interval. |
| `SCHEDULE_UNAVAILABLE` | `error-schedule-unavailable` | No schedule service is attached. |
| `ATTACHMENT_INVALID` | `error-attachment-invalid` | The attachment is invalid. |
| `ATTACHMENT_TOO_LARGE` | `error-attachment-too-large` | The attachment exceeds its size limit. |
| `ATTACHMENT_CORRUPT` | `error-attachment-corrupt` | The stored attachment failed verification. |
| `ATTACHMENT_UNAVAILABLE` | `error-attachment-unavailable` | The attachment store is unavailable. |
| `ATTACHMENT_UNSUPPORTED` | `error-attachment-unsupported` | The attachment type is not supported. |
| `EVENT_LAG` | `error-event-lag` | Some core events were dropped. |
| `ACP_PROMPT` | `error-acp-prompt` | The prompt ended before it was admitted. |
| `TIMEOUT` | `error-timeout` | The operation timed out. |
| `TERMINAL_UNAVAILABLE` | `error-terminal` | AOX requires an interactive terminal. |
| `TERMINAL_IO` | `error-terminal-io` | The terminal failed. |
| `SESSION_FORMAT_UNSUPPORTED` | `error-session-format-unsupported` | This session format is not supported by this version. |
| `SESSION_CORRUPT` | `error-session-corrupt` | The session log is corrupt. |
| `SESSION_MIGRATION_REQUIRED` | `error-session-migration-required` | This session must be migrated before it can be used. |
| `SESSION_MIGRATION_FAILED` | `error-session-migration-failed` | The session migration failed. |
| `SESSION_LOCKED` | `error-session-locked` | The session is in use by another process. |
| `SESSION_READ_ONLY` | `error-session-read-only` | The session is read-only. |
| `SESSION_ALREADY_EXISTS` | `error-session-already-exists` | The session already exists. |
| `SESSION_BROKEN` | `error-session-broken` | The session store is in a failed state. |
| `WORKING_DIRECTORY_NOT_FOUND` | `error-working-directory-not-found` | The working directory does not exist. |
| `WORKING_DIRECTORY_NOT_DIRECTORY` | `error-working-directory-not-directory` | The working directory is not a directory. |
| `WORKING_DIRECTORY_UNTRUSTED` | `error-working-directory-untrusted` | The working directory is outside the project and is not trusted. |
| `WORKING_DIRECTORY_BUSY` | `error-working-directory-busy` | The working directory cannot change during a turn. |

The `WORKING_DIRECTORY_*` codes also cover additional directories: the same
codes report a missing, non-directory, untrusted, or busy root.
| `ABORTED` | `error-aborted` | The turn was aborted. |
| `ABORTED_BEFORE_DISPATCH` | `error-aborted-before-dispatch` | The tool call was aborted before it started. |
| `INVALID_ARGUMENTS` | `error-invalid-arguments` | The tool arguments are invalid. |
| `UNKNOWN_TOOL` | `error-unknown-tool` | The tool is not available. |
| `TOOL_DENIED` | `error-tool-denied` | The tool call was denied. |
| `POLICY_DENIED` | `error-policy-denied` | The permission policy denied the tool call. |
| `APPROVAL_DENIED` | `error-approval-denied` | The user denied the tool call. |
| `APPROVAL_AUDIT_FAILED` | `error-approval-audit-failed` | The approval decision could not be recorded. |
| `APPROVAL_RULE_FAILED` | `error-approval-rule-failed` | The approval rule could not be saved. |
| `TOOL_TASK_FAILED` | `error-tool-task-failed` | The tool task failed. |
| `TOOL_NOT_STARTED` | `error-tool-not-started` | The tool call did not start. |
| `TOOL_OUTCOME_UNKNOWN` | `error-tool-outcome-unknown` | The tool outcome is unknown. |
| `TOOL_GUARD_DENIED` | `error-tool-guard-denied` | A tool guard denied the call. |
| `TOOL_RESULT_BLOCKED` | `error-tool-result-blocked` | The tool result was blocked. |
| `FILE_SYMLINK_LOOP` | `error-file-symlink-loop` | The file path contains a symlink loop. |
| `FILE_NOT_UTF8` | `error-file-not-utf8` | The file is not valid UTF-8. |
| `FILE_TOO_LARGE` | `error-file-too-large` | The file is too large. |
| `FILE_WRITE_FAILED` | `error-file-write-failed` | The file could not be written. |
| `FILE_STATE_POISONED` | `error-file-state-poisoned` | The file state is unavailable after an earlier failure. |
| `FILE_NOT_READ` | `error-file-not-read` | The file must be read before it is edited. |
| `FILE_STALE` | `error-file-stale` | The file changed after it was read. |
| `INVALID_EDIT` | `error-invalid-edit` | The edit is invalid. |
| `STRING_NOT_FOUND` | `error-string-not-found` | The text to replace was not found. |
| `AMBIGUOUS_EDIT` | `error-ambiguous-edit` | The text to replace is not unique. |
| `AUTH` | `error-auth` | The model provider rejected the credentials. |
| `CONFLICT` | `error-conflict` | The model request conflicts with the provider state. |
| `CONTENT_FILTER` | `error-content-filter` | The model provider filtered the content. |
| `CONTENT_REFUSED` | `error-content-refused` | The model refused the request. |
| `CONTEXT_WINDOW_EXCEEDED` | `error-context-window-exceeded` | The request exceeds the model context window. |
| `EMPTY_RESPONSE` | `error-empty-response` | The model returned an empty response. |
| `HTTP_CLIENT` | `error-http-client` | The model provider client could not be created. |
| `HTTP_ERROR` | `error-http-error` | The model provider returned an HTTP error. |
| `IDLE_TIMEOUT` | `error-idle-timeout` | The model stream went idle. |
| `INVALID_BASE_URL` | `error-invalid-base-url` | The model provider base URL is invalid. |
| `INVALID_REQUEST` | `error-invalid-request` | The model provider rejected the request. |
| `MALFORMED_RESPONSE` | `error-malformed-response` | The model provider returned a malformed response. |
| `MEDIA_TOO_LARGE` | `error-media-too-large` | The request media is too large for the provider. |
| `MODEL_NOT_FOUND` | `error-model-not-found` | The model was not found. |
| `OVERLOADED` | `error-overloaded` | The model provider is overloaded. |
| `QUOTA_EXHAUSTED` | `error-quota-exhausted` | The model provider quota is exhausted. |
| `RATE_LIMIT` | `error-rate-limit` | The model provider rate limit was reached. |
| `SERVER` | `error-server` | The model provider reported a server error. |
| `SSE_ERROR` | `error-sse-error` | The model provider stream could not be decoded. |
| `STREAM_CLOSED` | `error-stream-closed` | The model provider stream closed unexpectedly. |
| `TRANSPORT` | `error-transport` | The model provider connection failed. |
| `UNSUPPORTED_CONTENT` | `error-unsupported-content` | The model provider does not support this content. |
| `UNTERMINATED_STREAM` | `error-unterminated-stream` | The model stream ended without a completion. |
| `MCP_RPC_ERROR` | `error-mcp-rpc-error` | The MCP server returned an error. |
| `MCP_TIMEOUT` | `error-mcp-timeout` | The MCP request timed out. |
| `MCP_CLOSED` | `error-mcp-closed` | The MCP server is disconnected. |
| `MCP_PROTOCOL` | `error-mcp-protocol` | The MCP server sent an invalid message. |
| `MCP_STARTUP` | `error-mcp-startup` | The MCP server could not be started. |
| `MCP_AUTH` | `error-mcp-auth` | The MCP server rejected authentication. |
| `MCP_TOOL_ERROR` | `error-mcp-tool-error` | The MCP tool call failed. |
| `MCP_SANDBOX_UNAVAILABLE` | `error-mcp-sandbox-unavailable` | The MCP server sandbox is unavailable. |
| `MCP_SANDBOX_FAILURE` | `error-mcp-sandbox-failure` | The MCP server sandbox failed. |
| `SUBAGENT_DEPTH_EXCEEDED` | `error-subagent-depth-exceeded` | The subagent depth limit was reached. |
| `SUBAGENT_CAPACITY` | `error-subagent-capacity` | The subagent capacity limit was reached. |
| `SUBAGENT_INVALID` | `error-subagent-invalid` | The subagent request is invalid. |
| `SUBAGENT_SESSION` | `error-subagent-session` | The subagent session failed. |
| `SUBAGENT_FAILED` | `error-subagent-failed` | The subagent failed. |
| `SUBAGENT_BLOCKED` | `error-subagent-blocked` | The subagent was blocked. |
| `SUBAGENT_LIMIT` | `error-subagent-limit` | The subagent limit was reached. |

Protocol-level JSON-RPC numeric codes, HTTP status classes, retry classes
(`ApiErrorClass`), provider/vendor error identifiers, and internal
classifier signal codes are not application codes; they stay in the
transport or in a redacted detail.

The TUI displays the localized key plus the code. F6 opens an error-details
overlay with the code, the localized message, and the redacted detail.
