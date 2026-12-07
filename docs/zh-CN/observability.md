# 可观测性

日期：2026-12-04。状态：已完成（D1–D8）。

AOX 记录运行诊断，但不改变会话日志，也不暴露 prompt、工具内容和凭据。会话
JSONL 仍是唯一事实来源；指标和 trace 只是辅助视图。

## JSONL trace

设置 `AOX_DIAGNOSTICS_FILE` 启用追踪。相对路径解析到会话目录，绝对路径按原样
使用。文件无法打开时追踪自动禁用，会话继续运行。`AOX_DIAGNOSTICS_LEVEL` 设置
最低级别（`error`、`warn`、`info`、`debug`、`trace`；默认 `info`），单文件达到
8 MiB 时轮转到 `<name>.1`。

每行一个 JSON 对象：

```json
{"ts":1795858000000,"level":"info","event":"tool.finished","fields":{"ok":true,"code":"","duration_ms":12}}
```

记录事件：

| 事件 | 字段 | 内容边界 |
|---|---|---|
| `core.start` / `core.loop` | `session`、`duration_ms` | 不含路径或 prompt |
| `turn` / `turn.ended` | `ok`、`duration_ms`、原因、错误码 | 不含消息正文（`TurnEndReason::MaxSteps`、`Error`、`Blocked` 会以 `"warn"` 与 `"ok": false` 结束 `turn` span） |
| `llm.step` | `turn`、`step`、`ttft_ms`、`decode_ms`、`duration_ms` | 不含 prompt 或回复正文 |
| `llm.http_response` / `llm.stream_recovery` / `llm.oauth_refresh` | provider、model、status、request_id、retry_after_ms、elapsed_ms、code | 通过 `LlmTelemetryObserver` 采集的适配器 HTTP/流恢复/OAuth 遥测（已脱敏，不含凭据或正文） |
| `telemetry.otlp_error` / `telemetry.otlp_truncated` / `telemetry.otlp_dropped` | 脱敏端点、status、error、字节数 | OTLP 传输失败与 4 MB 批大小上限触发的截断/丢弃（`"warn"`） |
| `tool.started` / `tool.finished` | 工具名、ok、错误码 | 不含参数或输出 |
| `tool.call` | `turn`、`step`、`call_id`、`name`、`ok`、`code`、`duration_ms` | 不含参数、路径或输出 |
| `approval.asked` / `approval.decided` | allowed 布尔值 | 不含规则正文 |
| `turn.failed` | 错误码 | 不含 provider 原文 |
| `compaction` / `compaction.started` / `compaction.finished` | `turn`、`ok`、`tokens`、`duration_ms` | 不含摘要正文 |

所有字段经过 `aox_types::redact_value`：凭据形态的键、Bearer 和私钥内容都会
变成 `[REDACTED]`。span 是显式的开始/结束守卫或基于事件的耗时追踪，自动附加
`duration_ms`。

## 运行指标、审计与检索

core 在打开会话时从 JSONL 日志重建指标：`turns_started`/`turns_completed`/
`turns_failed`（包含 `TurnEndReason::Error`、`Blocked` 与 `MaxSteps`）/
`turns_aborted`、step、工具调用/失败与分工具 `tool_metrics` 计数/耗时、审批、
token 与缓存读写、`ttft_ms`/`decode_ms`（来自 `llm_timing`）、上下文占用百分比，
以及基于 `CacheBreakTracker` 的缓存断裂原因统计（工具 schema、系统前缀、
模型/effort/参数变更、TTL 淘汰等）。`CoreLlmTelemetryObserver` 实现
`aox_llm::LlmTelemetryObserver`，将 OpenAI/Anthropic 适配器的
`HttpResponse`、`StreamRecovery` 与 `OAuthRefresh` 事件转发至 `Metrics`、
`TraceSink` 和已注册的 `TelemetrySink`。

`PolicyDecided` 记录 `call_id`、`turn`、`step` 与 `source`（规则来源、plan、
自检、安全检查、Auto 分类器或模式），`PolicyAuditProjection` 维护有界 128 条
决策账本与来源分布。`request_log` 与 `compaction_request` 完整请求信封默认关闭，
仅在 `AOX_LOG_REQUESTS` 或 `AgentConfig.log_requests` 开启时写入（`request_system`
按摘要去重）。`SessionQuery` 与 SDK `sessions/query` 支持按文本、工作区、
模型、provider、标题、工具名、时间窗（`since_ms`/`until_ms`）、来源及错误筛选。

## 诊断与导出

TUI 诊断面板（F3）显示：

- 版本、会话、工作区、权限模式、沙箱模式及可用性；
- provider/model 和观测到的健康状态；
- 凭据是否存在，以及配置的环境变量**名称**（绝不显示值）；
- 运行计数、延迟（LLM/TTFT/decode/tool）、缓存断裂原因、占用率、磁盘可用空间、
  locale、队列、信任、恢复；
- 托管策略来源/规则、MCP/插件错误、trace 路径、上一回合/错误。

按 `x` 将脱敏 JSON 导出到 `<session-dir>/diagnostics-export.json`。导出包含
诊断视图、指标、trace 路径、版本、OS、架构和构建类型。凭据形态值和 URL
userinfo 会被脱敏，但本地路径和会话 ID 会保留以便诊断。分享前仍应检查。

## 遥测接缝（TelemetrySink / OTLP）

`TelemetryProvider` / `DefaultTelemetryProvider`（挂载在
`RuntimeProviders::telemetry`）提供可选只读遥测消费者；`OtlpTelemetry` 支持
`OtlpConfig` 批量发送、重试、4 MB（`MAX_OTLP_BATCH_BYTES = 4_000_000`）单批载荷上限
拆分与超大记录截断/丢弃告警、HTTP/传输错误向 `last_error()` / `failed_batches()`
与 `telemetry.otlp_error` trace 暴露，以及在 `shutdown()`（含 `CoreHandle::shutdown()`）
时同步刷新并 join 后台 `aox-otlp` 工作线程（在主线程无 Tokio 运行时如 TUI 中自动
创建该线程）；队列入队前统一脱敏，队满丢弃而不阻塞主会话。

## 限制

- 追踪仅保留单份 8 MiB 轮转备份；OTLP 没有持久化发件箱或端到端投递保证。
- 费用基于静态参考价格表；未知模型不计费。
- trace 只记录元数据；复现模型/工具内容仍需开启请求日志或检查受保护的会话日志。
