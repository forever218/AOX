# 可观测性

日期：2026-11-28。状态：Windows v1 TUI 已实现。

AOX 记录运行诊断，但不改变会话日志，也不暴露 prompt、工具内容和凭据。会话
JSONL 仍是唯一事实来源；指标和 trace 只是辅助视图。

## JSONL trace

设置 `AOX_DIAGNOSTICS_FILE` 启用追踪。相对路径解析到会话目录，绝对路径按原样
使用。文件无法打开时追踪自动禁用，会话继续运行。

每行一个 JSON 对象：

```json
{"ts":1795858000000,"level":"info","event":"tool.finished","fields":{"ok":true,"code":"","duration_ms":12}}
```

记录事件：

| 事件 | 字段 | 内容边界 |
|---|---|---|
| `core.start` / `core.loop` | `session`、`duration_ms` | 不含路径或 prompt |
| `turn` / `turn.ended` | `ok`、`duration_ms`、原因、错误码 | 不含消息正文 |
| `tool.started` / `tool.finished` | 工具名、ok、错误码 | 不含参数或输出 |
| `approval.asked` / `approval.decided` | allowed 布尔值 | 不含规则正文 |
| `turn.failed` | 错误码 | 不含 provider 原文 |

所有字段经过 `aox_types::redact_value`：凭据形态的键、Bearer 和私钥内容都会
变成 `[REDACTED]`。span 是显式的开始/结束守卫，覆盖 core loop 和每个 turn，
自动附加 `duration_ms`。

## 运行指标

core 维护进程内计数器：turn 开始/完成、step、工具调用/失败、审批、token
总量、压缩、错误、最后错误码和观测到的 provider 健康。provider 健康来自真实
响应（assistant 消息表示可达，`LLM_ERROR` 表示失败），没有后台网络探测。

## 诊断与导出

TUI 诊断面板（F3）显示：

- 版本、会话、工作区、权限模式、沙箱模式及可用性；
- provider/model 和观测到的健康状态；
- 凭据是否存在，以及配置的环境变量**名称**（绝不显示值）；
- 运行计数、磁盘可用空间、locale、队列、信任、恢复；
- 托管策略来源/规则、MCP/插件错误、trace 路径、上一回合/错误。

按 `x` 将脱敏 JSON 导出到 `<session-dir>/diagnostics-export.json`。导出包含
诊断视图、指标、trace 路径、版本、OS、架构和构建类型。凭据形态值和 URL
userinfo 会被脱敏，但本地路径和会话 ID 会保留以便诊断。分享前仍应检查。

## 限制

- 没有 OpenTelemetry/远程收集器、日志轮转或保留策略；启用期间 trace 会增长。
- 指标从进程打开会话时开始，不从历史重建。
- provider 可达性是观测结果，不是主动探测。
- trace 只记录事件元数据；复现模型/工具失败仍可能需要会话日志和 provider
  请求 ID。
