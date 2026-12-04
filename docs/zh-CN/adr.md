# AOX 架构决策记录（中文摘要）

本文件是英文 ADR-001..ADR-011 的中文摘要。英文原文在
[`docs/adr`](../adr/README.md)，检查点见
[`docs/aox-implementation/00-implementation-checklist.md`](../aox-implementation/00-implementation-checklist.md)。
有意的行为差异见
[`02-reference-divergences.md`](../aox-implementation/02-reference-divergences.md)。

## ADR-001：会话日志是唯一事实来源

**决策**：只追加的 `SessionEvent` 日志；模型历史由
`derive_messages()` 派生。

**理由**：恢复、审计、fork、resume 和压缩都成为日志操作，不需要同步
两份可变消息状态。

**后果**：禁止以 `Vec<Message>` 作为主状态或双写；快照、视图和记忆都是
投影。

## ADR-002：Turn/Step 状态机

**决策**：一个 turn 包含零个或多个 step；每个 step 是一次模型请求加
一批工具调用。

**理由**：显式 `StepOutcome`、`TurnEndReason` 和取消边界比重试语义隐含在
扁平循环里更容易验证。

**后果**：重试只发生在 step 内的请求错误边界；模型 fallback 是控制信号。

## ADR-003：拆分工具契约

**决策**：`ToolSpec`（模型可见）、`ToolRuntime`（执行）、
`ToolPolicy`（权限自检）和 `ToolPresenter`（UI 中立卡片）分离。

**理由**：模型 schema 不泄漏执行细节，UI 不导入工具内部。

**后果**：每个工具都要有 spec、runtime、policy、presenter 和测试夹具；
没有“一个巨大的 Tool 对象”。

## ADR-004：Deny-first 与封闭审批

**决策**：规则优先级为 deny > ask > allow；审批结果封闭为
`AllowedOnce | Rejected | Cancelled | Unavailable`。

**理由**：未知结果和组件失败必须拒绝；bypass 不能跳过安全检查。

**后果**：所有审批写审计事件；未知或失败的审批一律拒绝。

## ADR-005：通过 trait 提供能力接缝

**决策**：LLM、文件系统、shell、沙箱、审批、压缩、子代理、记忆和
presenter 都由 service-definition trait 加 provider 组成。

**理由**：保持核心可组合、可替换，同时避免 v1 的动态插件复杂度。

**后果**：v1 使用编译期 provider；动态插件在 P8 用单一机制（WASM 或
out-of-process JSON-RPC）另行决策。

## ADR-006：一个核心，TUI 优先

**决策**：主产品二进制是打开 ratatui TUI 的 `aox`；P6 原本计划增加
独立的 eframe/egui `aox-gui`，现按用户决定跳过。

**理由**：同一套事件和视图模型服务两个原生前端；不需要 Web 运行时、
TypeScript 桥或 WebSocket 服务。

**后果**：TUI 先实现功能；`aox-api` 视图模型稳定后 GUI 才能开始。
自动化测试直接驱动 `CoreHandle`，不增加 CLI 产品模式。

## ADR-007：英文源码，本地化界面

**决策**：源码、注释、日志和错误消息为英文；用户可见字符串通过
`aox-i18n`；中文只存在于 `locales/zh-CN`、`docs/zh-CN` 和只读的
参考研究归档。

**理由**：保持代码和英文文档的一致性与可审查性，同时提供完整中文
界面。

**后果**：CI 检查语言包键对齐；英文文档中的中文只允许出现在只读的
参考研究归档。

## ADR-008：精简注释

**决策**：注释只解释非显然的约束、不变量和原因；公共项有一条简短
文档注释。

**理由**：减少与代码漂移的叙述，让审查关注行为。

**后果**：禁止章节横幅、注释掉的代码和变更日志式注释。

## ADR-009：配置不执行代码

**决策**：配置是类型化数据，只支持 `${ENV}` 插值。

**理由**：配置不能成为绕过策略或执行任意代码的入口。

**后果**：不支持 JS 表达式、脚本或内嵌插件代码；插件清单也是数据。

## ADR-010：处处 fail-closed

**决策**：工具默认非并发、非只读、需要审批；沙箱不可用则拒绝受限执行；
未知事件拒绝日志；provider 错误必须分类而不是猜测。

**理由**：任何宽松行为都必须显式开启。

**后果**：安全夹具 `SEC-01..SEC-12` 覆盖 deny 优先、绕过免疫、路径逃逸、
沙箱不可用、审批不可用和密钥脱敏。

## ADR-011：动态插件使用 out-of-process JSON-RPC

**决策**：P8 的动态插件是独立进程，通过 stdin/stdout 的行分隔 JSON-RPC
通信；清单是数据，插件进程是代码。首个实现是 `crates/aox-mcp` 的 MCP
stdio 客户端，后续通用插件清单复用同一传输和监督层。不采用 WASM。

**理由**：CC 没有 WASM 插件路径，其插件 JS 不在进程内导入或求值；DSH 的
Cordis 插件是受信任的进程内代码，且 `node:vm` 不是隔离边界。JSON-RPC
进程隔离能复用 MCP/ACP/SDK 的协议族和 Windows 进程树管理，避免新增 WASM
运行时、宿主 ABI 和体积预算。

**后果**：插件有 IPC 延迟和显式生命周期管理；启动后的插件进程是受信任
代码，必须由受信任配置显式启用；仓库配置仍需工作区信任；第一阶段只暴露
工具和资源，不包含 UI 面板、命令或 hooks。

## 有意的参考差异

- **D-15 交互式工作区信任**：AOX 在 TUI 启动时询问信任并持久化到
  `~/.config/aox/trust.json`；项目配置不能自行授权。参考实现没有完全
  相同的交互路径。
- **D-18 子代理范围**：v1 只提供进程内、只读、一次性的子代理和任务
  注册表；可继续/分叉子代理、跨进程 teammate、邮箱和远程 provider
  延后。
- **D-20 Windows 部分沙箱**：AOX 使用 restricted token + Job Object，
  读和网络不隔离，未设置 Low 完整性标签，工作区 ACL 是常驻修改；
  这些差异在 `SECURITY.md` 和差异记录中明确说明。

## 已跳过或延后的决策

- **P6 GUI**：2026-11-26 用户决定跳过；`aox-gui` 只保留骨架。
- **P8 生态**：MCP、ACP、SDK、P8-05 插件安全模型（项目配置能力收窄、
  MCP 协议硬化、可选 restricted-token stdio 子进程与离线语料）已实现；
  通用插件宿主、远程会话（P8-04 跳过）和自动权限分类器仍延后。
- **跨平台沙箱**：当前 P7 只做 Windows；Linux/macOS 后端保持
  fail-closed。

## ADR-013：TUI 产品非目标

**决策**：输出样式、语音输入、原生 IDE 扩展、tmux/iTerm2 Teams 后端、远程
会话中继/托管控制面、进程内插件运行时以及本仓库内的 Web 前端均为显式非
目标；重新开启任何一项都需要新 ADR、所有者、安全模型和验收测试。

**理由**：AOX 的产品面是本地 ratatui TUI；这些表面会分叉 prompt 契约、引入
托管依赖、扩大远程攻击面，或违反 ADR-011 的进程外插件边界。自动化由
SDK/ACP 提供，扩展由 MCP 与进程外插件提供。

**后果**：当前路线图不产出上述表面的代码；单 TUI 后端限制记录在
`docs/cross-platform.md`；未来的需求从 ADR 和安全评审开始。
