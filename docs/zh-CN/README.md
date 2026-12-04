# AOX 中文快速开始

AOX 是一个原生 Rust 本地编码代理，核心是一个 JSONL 会话日志驱动的 agent
runtime，产品界面是 ratatui TUI。当前只发布 Windows 版本；P6 GUI 和
Linux/macOS 沙箱暂不实现。

## 构建与运行

```powershell
cargo build --workspace --release
target\release\aox.exe
```

`aox` 和 `aox-sandbox-win.exe` 必须放在同一目录；`aox-acp.exe` 与
`aox-sdk.exe` 是独立的自动化适配器。Windows shell 通过
sandbox helper 运行；如果 helper 不在旁边，shell 会 fail-closed。

也可以生成发布包：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/package.ps1
```

输出在 `dist/aox-<version>-<host>.zip`，并带有 SHA-256 文件。

## 配置

默认 provider 是 `mock`，不会调用真实模型。复制
[`examples/config.toml`](../../examples/config.toml) 到
`~/.config/aox/config.toml`，或通过 `--config <path>` 传入，填入真实
provider、模型和 API key 环境变量。

首次进入工作区时，TUI 会询问是否信任该目录。`--trust-project` 可以非交互
地授权。只有受信任的工作区才会加载 `AGENTS.md`、`.aox/rules` 和
`.aox/memory`。

## 常用操作

- `F1`：帮助
- `F2`：会话列表；支持恢复、fork、按保留期清理
- `F3`：诊断
- `F4`：设置
- `F5`：子代理任务面板；上下选择，`s` 停止运行中的任务
- `Ctrl+K`：命令面板
- `Ctrl+C`：取消当前 turn
- `Ctrl+Q`：退出

## 当前边界

- 项目 `.aox/config.toml` 只在工作区受信任后生效；它只能增加拒绝规则和
  调整非能力设置，不能授予 allow 规则、切换 bypass/accept-edits、定义或
  启用 MCP 服务器，也不能定义 hooks、LSP 服务器、ACP 子代理命令或插件
  市场。hook 改写的工具输入会重新经过策略评估。git 命令需要审批，不再
  自动按只读放行。
- P8 的 MCP 客户端目前只支持本地 stdio 服务器；MCP 工具按
  `mcp__<server>__<tool>` 命名，默认需要审批，annotations 不参与授权。
  服务器是受信任的可执行文件，项目配置不能定义；默认使用 `read-only`
  restricted-token 模式，`workspace-write` 会额外授予工作区、预先创建
  `.aox` 并保护 `.aox`/`.git`，`off` 必须显式选择；缺失 helper 时不会
  回退为未沙箱进程。
- `aox-acp` 是独立的 ACP v1 stdio 自动化服务器，不是 `aox` 的子命令；
  它面向本地受信任控制器，不做网络认证，`--trust-project` 只信任进程目录。
- `aox-sdk` 是独立的 SDK JSON-RPC stdio 自动化服务器，支持持久 prompt
  回执、事件/状态流、等待、恢复和反向审批请求；同样只面向本地受信任
  控制器，`session/query` 已实现，工作目录修改未实现。
- Windows shell 沙箱是 **Partial**：工作区写入和删除受限，进程树由 Job
  Object 管理；读文件、网络和部分 ambient 删除路径不受隔离。shell 子
  进程只继承允许列表中的环境变量。
- 工作区 ACL 的写入授权是常驻修改；沙箱临时目录会随退出删除。
- P8-05b 的通用插件宿主已提供数据型 manifest、安装登记、能力授予和
  digest 校验；安装仍是 Rust API，没有 TUI 安装页、市场、签名或更新。
- P8-06 的权限分类器是离线评估基线，尚未接入策略管道或自动模式。
- Linux/macOS 沙箱、P6 GUI、插件安装 UI/市场和远程会话仍在后续阶段
  （P8-04 跳过）。
- 当前发布包只针对 Windows x86_64；跨平台打包尚未完成。

## 文档

- [架构说明](architecture.md)：分层、会话日志、agent 循环、工具与沙箱、
  TUI 和性能门禁。
- [错误码](errors.md)：封闭的 `ErrorCode`、Fluent 消息键与错误详情浮层。
- [架构决策记录](adr.md)：ADR-001..ADR-011 与有意的参考差异。
- P8-05 插件安全模型与测试语料见
  [`p8-plugin-security.md`](../p8-plugin-security.md)；P8-05b 插件宿主见
  [`p8-plugin-host.md`](../p8-plugin-host.md)，P8-06 分类器评估见
  [`p8-classifier.md`](../p8-classifier.md)。这些设计文档为英文。
- 英文设计、实施清单和差异记录在
  [`docs/aox-implementation`](../aox-implementation/README.md)。
- 安全边界与报告方式见 [`SECURITY.md`](../../SECURITY.md)，内部安全审查
  记录见
  [`security-review-2026-11-26.md`](../security-review-2026-11-26.md)。
