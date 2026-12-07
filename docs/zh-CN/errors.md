# 错误码

每个用户可见的失败都带有稳定的 `ErrorCode` 和 Fluent 消息键。路由时只使用
代码，绝不解析消息文本或代码子串。事实来源是
`crates/aox-types/src/error.rs` 中的分类表；本页为运维和集成方镜像该表。

代码只追加：已发布的 wire 字符串不得重命名或复用。网关、Agent 和工具日志会
持久化这些字符串，因此重命名是破坏性数据变更。

| 代码 | 消息键 | 中文 |
|---|---|---|
| `CONFIG_ERROR` | `error-config` | 无法加载配置。 |
| `SESSION_ERROR` | `error-session` | 会话操作失败。 |
| `STORE_ERROR` | `error-store` | 会话存储失败。 |
| `LLM_ERROR` | `error-llm` | 模型请求失败。 |
| `AGENT_ERROR` | `error-agent` | Agent 回合失败。 |
| `TOOL_ERROR` | `error-tool` | 工具调用失败。 |
| `POLICY_ERROR` | `error-policy` | 权限检查失败。 |
| `SANDBOX_UNAVAILABLE` | `error-sandbox` | 沙箱不可用。 |
| `SANDBOX_DENIED` | `error-sandbox-denied` | 沙箱拒绝了该操作。 |
| `SANDBOX_RUNNER_FAILURE` | `error-sandbox-runner-failure` | 沙箱运行器未能建立隔离环境。 |
| `INVALID_INPUT` | `error-invalid-input` | 输入无效。 |
| `CORE_RUNTIME` | `error-core-runtime` | 无法启动 core 运行时。 |
| `CORE_PANIC` | `error-core-panic` | core 发生 panic。 |
| `CORE_INBOX` | `error-core-inbox` | 输入队列失败。 |
| `CORE_CLOSED` | `error-core-closed` | core 已关闭。 |
| `CORE_SPAWN` | `error-core-spawn` | 无法启动 core 线程。 |
| `CORE_CONFIG` | `error-core-config` | core 配置无效。 |
| `CORE_UNAVAILABLE` | `error-core-unavailable` | 未连接 core。 |
| `CORE_SUBMIT` | `error-core-submit` | 消息发送失败。 |
| `CORE_INTERNAL` | `error-core-internal` | 发生内部错误。 |
| `SESSION_READ` | `error-session-read` | 无法读取会话日志。 |
| `SESSION_WRITE` | `error-session-write` | 无法写入会话日志。 |
| `SESSION_DERIVE` | `error-session-derive` | 无法派生会话历史。 |
| `SESSION_MEMORY` | `error-session-memory` | 无法更新会话记忆。 |
| `SESSION_OPEN` | `error-session-open` | 无法打开会话。 |
| `SESSION_PRUNE` | `error-session-prune` | 无法清理会话。 |
| `SESSION_CLOSED` | `error-session-closed` | 会话已关闭。 |
| `SESSION_ROOT` | `error-session-root` | 未配置会话存储。 |
| `SESSION_LIST` | `error-session-list` | 无法列出会话。 |
| `SESSION_FORK` | `error-session-fork` | 无法分叉会话。 |
| `LOCALE` | `error-locale` | 无法切换语言。 |
| `APPROVAL_RESPONSE` | `error-approval-response` | 无法发送审批响应。 |
| `SESSION_NOT_FOUND` | `error-session-not-found` | 未找到会话。 |
| `TURN_LIMIT` | `error-turn-limit` | 已达到回合上限；排队输入已保留。 |
| `APPROVAL_MISSING` | `error-approval-missing` | 没有待处理的审批请求。 |
| `QUEUE_NOT_PENDING` | `error-queue-not-pending` | 消息已不在队列中。 |
| `APPROVAL_UNAVAILABLE` | `error-approval-unavailable` | 审批响应不可用。 |
| `QUESTION_UNAVAILABLE` | `error-question-unavailable` | 没有可用的用户提问应答方。 |
| `GOAL_NOT_FOUND` | `error-goal-not-found` | 当前没有目标。 |
| `GOAL_ALREADY_EXISTS` | `error-goal-already-exists` | 已存在当前目标。 |
| `GOAL_STALE_REVISION` | `error-goal-stale-revision` | 目标在读取后已发生变化。 |
| `GOAL_INVALID` | `error-goal-invalid` | 目标请求无效。 |
| `GOAL_STATE_CORRUPT` | `error-goal-state-corrupt` | 持久目标状态无效。 |
| `GOAL_BUSY` | `error-goal-busy` | 回合进行中无法更改目标。 |
| `GOAL_UNAVAILABLE` | `error-goal-unavailable` | 未连接目标服务。 |
| `JOB_NOT_FOUND` | `error-job-not-found` | 不存在该后台作业。 |
| `JOB_LIMIT_REACHED` | `error-job-limit-reached` | 已达到后台作业上限。 |
| `JOB_UNAVAILABLE` | `error-job-unavailable` | 未连接后台作业服务。 |
| `JOB_SPAWN_FAILED` | `error-job-spawn-failed` | 后台命令无法启动。 |
| `JOB_INVALID` | `error-job-invalid` | 后台作业请求无效。 |
| `SCHEDULE_NOT_FOUND` | `error-schedule-not-found` | 不存在该计划任务。 |
| `SCHEDULE_INVALID` | `error-schedule-invalid` | 计划任务请求无效。 |
| `SCHEDULE_CONFLICT` | `error-schedule-conflict` | 计划任务在读取后已发生变化。 |
| `SCHEDULE_STORE` | `error-schedule-store` | 计划任务存储无法读取或写入。 |
| `SCHEDULE_TARGET_UNAVAILABLE` | `error-schedule-target-unavailable` | 计划任务目标不可用。 |
| `SCHEDULE_TOO_FREQUENT` | `error-schedule-too-frequent` | 计划运行频率高于最小间隔。 |
| `SCHEDULE_UNAVAILABLE` | `error-schedule-unavailable` | 未连接计划任务服务。 |
| `ATTACHMENT_INVALID` | `error-attachment-invalid` | 附件无效。 |
| `ATTACHMENT_TOO_LARGE` | `error-attachment-too-large` | 附件超过大小限制。 |
| `ATTACHMENT_CORRUPT` | `error-attachment-corrupt` | 存储的附件校验失败。 |
| `ATTACHMENT_UNAVAILABLE` | `error-attachment-unavailable` | 附件存储不可用。 |
| `ATTACHMENT_UNSUPPORTED` | `error-attachment-unsupported` | 不支持该附件类型。 |
| `EVENT_LAG` | `error-event-lag` | 部分 core 事件被丢弃。 |
| `ACP_PROMPT` | `error-acp-prompt` | 提示词在进入回合前已结束。 |
| `TIMEOUT` | `error-timeout` | 操作超时。 |
| `TERMINAL_UNAVAILABLE` | `error-terminal` | AOX 需要交互式终端。 |
| `TERMINAL_IO` | `error-terminal-io` | 终端操作失败。 |
| `SESSION_FORMAT_UNSUPPORTED` | `error-session-format-unsupported` | 当前版本不支持此会话格式。 |
| `SESSION_CORRUPT` | `error-session-corrupt` | 会话日志已损坏。 |
| `SESSION_MIGRATION_REQUIRED` | `error-session-migration-required` | 该会话必须先迁移才能使用。 |
| `SESSION_MIGRATION_FAILED` | `error-session-migration-failed` | 会话迁移失败。 |
| `SESSION_LOCKED` | `error-session-locked` | 该会话正被另一个进程使用。 |
| `SESSION_READ_ONLY` | `error-session-read-only` | 该会话为只读。 |
| `SESSION_ALREADY_EXISTS` | `error-session-already-exists` | 该会话已存在。 |
| `SESSION_BROKEN` | `error-session-broken` | 会话存储已处于故障状态。 |
| `WORKING_DIRECTORY_NOT_FOUND` | `error-working-directory-not-found` | 工作目录不存在。 |
| `WORKING_DIRECTORY_NOT_DIRECTORY` | `error-working-directory-not-directory` | 工作目录不是目录。 |
| `WORKING_DIRECTORY_UNTRUSTED` | `error-working-directory-untrusted` | 工作目录位于项目之外，且未受信任。 |
| `WORKING_DIRECTORY_BUSY` | `error-working-directory-busy` | 回合进行中无法更改工作目录。 |

`WORKING_DIRECTORY_*` 也用于附加目录：同一组错误码表示根目录缺失、不是目录、
未受信任或回合进行中。
| `ABORTED` | `error-aborted` | 回合已中止。 |
| `ABORTED_BEFORE_DISPATCH` | `error-aborted-before-dispatch` | 工具调用在启动前已中止。 |
| `INVALID_ARGUMENTS` | `error-invalid-arguments` | 工具参数无效。 |
| `UNKNOWN_TOOL` | `error-unknown-tool` | 工具不可用。 |
| `TOOL_DENIED` | `error-tool-denied` | 工具调用被拒绝。 |
| `POLICY_DENIED` | `error-policy-denied` | 权限策略拒绝了工具调用。 |
| `APPROVAL_DENIED` | `error-approval-denied` | 用户拒绝了工具调用。 |
| `APPROVAL_AUDIT_FAILED` | `error-approval-audit-failed` | 无法记录审批结果。 |
| `APPROVAL_RULE_FAILED` | `error-approval-rule-failed` | 无法保存审批规则。 |
| `TOOL_TASK_FAILED` | `error-tool-task-failed` | 工具任务失败。 |
| `TOOL_NOT_STARTED` | `error-tool-not-started` | 工具调用未启动。 |
| `TOOL_OUTCOME_UNKNOWN` | `error-tool-outcome-unknown` | 工具执行结果未知。 |
| `TOOL_GUARD_DENIED` | `error-tool-guard-denied` | 工具守卫拒绝了该调用。 |
| `TOOL_RESULT_BLOCKED` | `error-tool-result-blocked` | 工具结果被拦截。 |
| `FILE_SYMLINK_LOOP` | `error-file-symlink-loop` | 文件路径包含符号链接循环。 |
| `FILE_NOT_UTF8` | `error-file-not-utf8` | 文件不是有效的 UTF-8。 |
| `FILE_TOO_LARGE` | `error-file-too-large` | 文件过大。 |
| `FILE_WRITE_FAILED` | `error-file-write-failed` | 无法写入文件。 |
| `FILE_STATE_POISONED` | `error-file-state-poisoned` | 此前的失败导致文件状态不可用。 |
| `FILE_NOT_READ` | `error-file-not-read` | 编辑前必须先读取文件。 |
| `FILE_STALE` | `error-file-stale` | 文件在读取后已发生变化。 |
| `INVALID_EDIT` | `error-invalid-edit` | 编辑无效。 |
| `STRING_NOT_FOUND` | `error-string-not-found` | 未找到要替换的文本。 |
| `AMBIGUOUS_EDIT` | `error-ambiguous-edit` | 要替换的文本不唯一。 |
| `AUTH` | `error-auth` | 模型提供方拒绝了凭据。 |
| `CONFLICT` | `error-conflict` | 模型请求与提供方状态冲突。 |
| `CONTENT_FILTER` | `error-content-filter` | 模型提供方过滤了内容。 |
| `CONTENT_REFUSED` | `error-content-refused` | 模型拒绝了该请求。 |
| `CONTEXT_WINDOW_EXCEEDED` | `error-context-window-exceeded` | 请求超出模型上下文窗口。 |
| `EMPTY_RESPONSE` | `error-empty-response` | 模型返回了空响应。 |
| `HTTP_CLIENT` | `error-http-client` | 无法创建模型提供方客户端。 |
| `HTTP_ERROR` | `error-http-error` | 模型提供方返回了 HTTP 错误。 |
| `IDLE_TIMEOUT` | `error-idle-timeout` | 模型流已空闲超时。 |
| `INVALID_BASE_URL` | `error-invalid-base-url` | 模型提供方 Base URL 无效。 |
| `INVALID_REQUEST` | `error-invalid-request` | 模型提供方拒绝了该请求。 |
| `MALFORMED_RESPONSE` | `error-malformed-response` | 模型提供方返回了格式错误的响应。 |
| `MEDIA_TOO_LARGE` | `error-media-too-large` | 请求中的媒体超过服务商限制。 |
| `MODEL_NOT_FOUND` | `error-model-not-found` | 未找到模型。 |
| `OVERLOADED` | `error-overloaded` | 模型提供方过载。 |
| `QUOTA_EXHAUSTED` | `error-quota-exhausted` | 模型提供方配额已用尽。 |
| `RATE_LIMIT` | `error-rate-limit` | 已达到模型提供方速率限制。 |
| `SERVER` | `error-server` | 模型提供方报告了服务器错误。 |
| `SSE_ERROR` | `error-sse-error` | 无法解码模型提供方流。 |
| `STREAM_CLOSED` | `error-stream-closed` | 模型提供方流意外关闭。 |
| `TRANSPORT` | `error-transport` | 模型提供方连接失败。 |
| `UNSUPPORTED_CONTENT` | `error-unsupported-content` | 模型提供方不支持此类内容。 |
| `UNTERMINATED_STREAM` | `error-unterminated-stream` | 模型流在完成前结束。 |
| `MCP_RPC_ERROR` | `error-mcp-rpc-error` | MCP 服务器返回错误。 |
| `MCP_TIMEOUT` | `error-mcp-timeout` | MCP 请求超时。 |
| `MCP_CLOSED` | `error-mcp-closed` | MCP 服务器连接已断开。 |
| `MCP_PROTOCOL` | `error-mcp-protocol` | MCP 服务器发送了无效消息。 |
| `MCP_STARTUP` | `error-mcp-startup` | 无法启动 MCP 服务器。 |
| `MCP_AUTH` | `error-mcp-auth` | MCP 服务器拒绝了身份验证。 |
| `MCP_TOOL_ERROR` | `error-mcp-tool-error` | MCP 工具调用失败。 |
| `MCP_SANDBOX_UNAVAILABLE` | `error-mcp-sandbox-unavailable` | MCP 服务器沙箱不可用。 |
| `MCP_SANDBOX_FAILURE` | `error-mcp-sandbox-failure` | MCP 服务器沙箱失败。 |
| `SUBAGENT_DEPTH_EXCEEDED` | `error-subagent-depth-exceeded` | 已达到子代理深度上限。 |
| `SUBAGENT_CAPACITY` | `error-subagent-capacity` | 已达到子代理容量上限。 |
| `SUBAGENT_INVALID` | `error-subagent-invalid` | 子代理请求无效。 |
| `SUBAGENT_SESSION` | `error-subagent-session` | 子代理会话失败。 |
| `SUBAGENT_FAILED` | `error-subagent-failed` | 子代理失败。 |
| `SUBAGENT_BLOCKED` | `error-subagent-blocked` | 子代理被阻塞。 |
| `SUBAGENT_LIMIT` | `error-subagent-limit` | 已达到子代理上限。 |

协议层 JSON-RPC 数字码、HTTP 状态类别、重试类别（`ApiErrorClass`）、
提供方/厂商错误标识和内部分类信号码不属于应用代码；它们保留在传输层或
脱敏后的 detail 中。

TUI 显示本地化消息键和代码。按 F6 打开错误详情浮层，其中包含代码、本地化
消息和脱敏后的 detail。
