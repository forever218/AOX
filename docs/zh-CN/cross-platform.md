# 跨平台设计契约

日期：2026-11-28。范围：未来 Unix 后端必须保持中立的接缝。V1 只发布 Windows。

## 当前平台边界

| 关注点 | 接缝 | Windows v1 |
|---|---|---|
| Shell | `ShellTool` + `SandboxProvider` | PowerShell 经 `aox-sandbox-win`；helper 缺失时 fail closed |
| 沙箱 | `SandboxProvider` | restricted token + Job Object；只约束写入 |
| 进程树 | helper / MCP `taskkill /T /F` | 整树终止 |
| 路径 | `PolicyEngine`/`PathPolicy`、memory/plugin 辅助 | 盘符、`\?\` 规范化、大小写不敏感、拒绝 ADS/设备名 |
| 终端 | ratatui/crossterm、通知转义 | BEL/OSC/title；不依赖 ConPTY |
| 换行 | 会话 JSONL/工具文本 | 读入兼容 CRLF，写出使用 `\n` |
| 打包 | helper 与 `aox.exe` 同目录 | 插件入口必须是原生 `.exe` |

其余 crate 保持平台中立：策略、工具 schema、会话事件、压缩、子代理、团队板、
LSP/MCP 分帧、适配器和 ACP/SDK 传输都不含 Windows API。

## 新增 Unix 后端

1. 实现 `SandboxProvider`（seatbelt/bubblewrap），并如实报告强制级别；不可用时继续
   fail closed。
2. 为 `ShellTool` 增加 POSIX `sh` 方言，复用同一套 `ShellPolicy` 和审批规则。
3. 替换 `taskkill` 的进程树终止；MCP 已把该逻辑隔离在 transport 内。
4. Unix 路径比较保持大小写敏感；不改变 `PolicyEngine` 调用方或规则语法。
5. 打包从可执行文件目录解析 helper，并保持 fail-closed 行为。

## 约束

- `aox-types`、`aox-tools`、`aox-session`、`aox-agent`、`aox-policy`、`aox-api`
  以及 ACP/SDK wire 格式不得出现平台相关类型。
- Unix 后端只能改变进程与沙箱机制，不能改变策略语义、工具 schema、会话事件或
  审批顺序。
- 产品面仍是 TUI；新后端不意味着 CLI/无头模式。

F6-09 只是设计契约。Unix 沙箱、shell 与打包实现仍未开始。
