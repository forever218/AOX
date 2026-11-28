# 04 · 对照分析与 AOX 架构建议

> 本章在 02、03 两章机制级拆解的基础上做两件事：第一，把 Claude Code（CC）与 DeepSeek Harness（dsh）放在同一组架构维度上对照；第二，把“两家之长”提炼为 AOX 的架构决策建议。
> 本章的“建议”是设计方向，不是实施计划；具体 crate 划分与里程碑可在下一步细化。

---

## 0. 一句话对照

- **Claude Code 是“把一台 agent 运行时打磨到极致的产品”**：单一内核、多形态外壳，工程深度集中在安全、上下文压缩、终端渲染与多代理；代价是单体收敛、上帝模块与缓存优化渗透业务逻辑。
- **DeepSeek Harness 是“把 agent 运行时拆成可组合平台的框架”**：没有特权内核，一切皆插件，事件日志是唯一真相，能力接缝使 provider 可整体替换；代价是组合复杂度、Cordis 学习曲线与 424 个包的工程负担。

AOX 的机会不是“再写一个 agent”，而是：**用 Rust 的强类型与性能，把 CC 的产品深度与 dsh 的组合清晰度合并到一个可维护的核心里**，并让 TUI 与 GUI 真正共享同一套事件模型。

## 1. 两家共同收敛的“行业标准架构”

```mermaid
flowchart LR
  subgraph CC["Claude Code：单一内核 + 多入口分支"]
    direction TB
    ccEntry["七种入口<br/>REPL / print / SDK / MCP / Bridge / CCR"] --> ccQuery["query() 状态机"]
    ccQuery --> ccTools["Tool 契约与执行管线"]
    ccQuery --> ccSvc["服务层 / 压缩 / 权限"]
    ccTools --> ccState["AppState / JSONL / Ink 渲染"]
  end
  subgraph DSH["DeepSeek Harness：插件组合 + 多 profile"]
    direction TB
    dshProfile["profile / bundle / patch"] --> dshCtx["Cordis Context"]
    dshCtx --> dshLoop["agent-loop（turn/step）"]
    dshLoop --> dshSession["SessionEvent 日志 + surface"]
    dshLoop --> dshTools["tools 管线（pre/guard/approval/post）"]
    dshSession --> dshClient["Web / Desktop / SDK 客户端"]
  end
```

把两套系统拆到机制层，会发现它们在九个关键决策上高度一致——这大概率就是 agent harness 的“收敛形态”：

| 收敛点 | CC | dsh |
|---|---|---|
| **单一 agent 循环** | `query()` async generator 状态机 | `agent-loop` 的 turn/step driver |
| **会话即日志** | 每会话只追加 JSONL + `parentUuid` DAG | 只追加 `SessionEvent` 日志 + `deriveMessages()` |
| **工具是对象/定义** | `Tool` 契约 + `buildTool()` | `ToolDefinition` + `defineTool` |
| **工具执行是管线** | 校验→hooks→权限→执行→结果→PostToolUse | pre-execute→guards→approval→execute→post-execute→finalize |
| **权限分层 + deny-first** | 规则→自检→模式→分类器→人工/hook 竞速 | pre-execute/guard/approval 接缝 + fail-closed 沙箱 |
| **上下文需要压缩** | 多层压缩防线 + 阈值 + fork 摘要 | compaction seam + surface replace + tool-result pruning |
| **子代理/多代理** | AgentTool 五路径 + teammate + task board | subagent seam + agent-team + goal/Ralph/workflow |
| **MCP 是外部能力标准** | 8 传输、7 scope、OAuth | mcp-client/mcp-manager + scoped tools/resources |
| **多形态复用同一内核** | REPL/print/SDK/mcp serve/Bridge/CCR | web/headless/sdk/sdk-minimal/acp/desktop |

**对 AOX 的含义**：这些收敛点不需要重新发明，应作为核心的“第一等公民”；差异化应放在 Rust 实现质量、TUI/GUI 共享、组合模型与安全边界上。

## 2. 多维度对照（16 维主表 + 7 个补充维度）

### 2.0 规模与形态

| 维度 | Claude Code | DeepSeek Harness |
|---|---|---|
| 源码规模 | `src/` 2,040 文件 / 554,160 行 | 7,327 个非测试 `.ts/.tsx` / 约 159 万行 |
| 一级结构 | 38 个一级目录 | 55 个包组 + 6 个 apps |
| 文档/决策记录 | 24 篇中文分析（23,983 行） | 430 英文 + 425 中文；70 篇子系统页；1,406 篇英文 ADR |
| 许可与形态 | 闭源产品（source map 恢复树） | MIT 开源，developer preview |
| 语言/运行时 | TypeScript + 少量 N-API 原生模块 | TypeScript（Node）+ Linux Landlock/flock 小型 addon |
| 发布形态 | CLI 多入口（REPL/print/SDK/MCP/Bridge/CCR） | npm/单 exe/Python wheel/Electron/Web/ACP |

### 2.1 对照总表

| # | 维度 | Claude Code | DeepSeek Harness | 对 AOX 的建议 |
|---|---|---|---|---|
| 1 | 总体架构范式 | 单体收敛：一棵 `src/` 树、单一内核、多入口分支 | 插件组合：Cordis 插件树、profile/bundle/patch、无特权内核 | 取“单一内核”的稳定性 + “组合层”的可裁剪；核心编译期骨架，能力 provider 可替换 |
| 2 | 启动与进程模型 | 四层入口收敛，参数/环境分流七种形态；单进程 + 子进程 spawn（Bridge） | launcher 解析 profile/patch 构建插件树；Host 进程 + 浏览器/桌面客户端；插件 HMR | TUI 与 GUI 共用 `aox-api`；各自在进程内持有核心；远程 Host 留到 post-v1 |
| 3 | 插件/扩展机制 | 编译期 feature flag + 运行时 gate；Hooks/命令/技能/插件/MCP 多套扩展面 | 一切皆 Cordis 插件；服务/事件/effect；声明合并扩展类型；动态安装 | v1 只做编译期能力集；动态插件 post-v1 再在 WASM 与 out-of-process JSON-RPC 之间二选一 |
| 4 | Agent 主循环 | `query()` 状态机：7 continue 站点 + 10 终态；错误即消息；扣留-恢复 | agent-loop：turn/step 事件 + pre-step/request-error/turn-stopping waterfall | 采用 turn/step 词汇；用 Rust enum 状态机 + `Step` 纯函数；保留扣留-恢复语义 |
| 5 | 会话与持久化 | JSONL + parentUuid DAG；100ms 写队列；叶子回溯；无版本号靠宽容解析 | SessionEvent 日志 + surface op；JSONL(zstd)/SQLite；handle 单写者；显式代际与迁移链 | 事件日志 + surface + derive_messages；首日就带格式版本与迁移链；单写者句柄 + flush 屏障 |
| 6 | 工具协议与管线 | Tool 大契约（含 React 渲染）；固定管线；结果落盘；并发 10 | ToolDefinition + 类型化 schema DSL + 输出契约；pre/guard/approval/execute/post/finalize；native/PTC | Tool trait + 模型可见 schema 与执行回调分离；管线用 middleware + 单调 guard；结果溢出到 spill 存储 |
| 7 | 权限与安全 | 8 规则来源、7 模式、deny>ask>allow、auto 分类器、Bash AST、路径全链、企业策略 | 审批/权限预设/沙箱接缝；ask 只有 allowed-once；guard 只能拒绝；fail-closed | 纯函数权限引擎 + 显式决策枚举；deny-first/fail-closed；工具自检 + 全局规则 + 用户审批三层 |
| 8 | 沙箱与执行环境 | `sandbox-runtime` 适配；网络/文件白名单；策略锁定；裸仓库防护 | `ctx.sandbox` 接缝 + `ConfinedArgv`（只治理文件效应）；fs/subprocess 共享执行世界；远程沙箱整体迁移 | 沙箱作为 provider seam；本地（Linux Landlock/macOS seatbelt/Windows AppContainer）与远程 provider 同接口；network 与 file-effect 两个独立维度 |
| 9 | 上下文工程 | 系统提示词分段缓存、附件化、压缩六道防线、session memory、memdir | section 注册 + system updates、compaction seam + pruning/offload、skills 前缀目录 | 提示词 section 注册 + 缓存边界；压缩用 surface replace；记忆分“会话内/跨会话/项目文件”三层 |
| 10 | 多代理协作 | 7 类任务、AgentTool 五路径、fork 缓存、teammate 三后端、邮箱/任务板、coordinator | subagent seam、agent-team 任务 DAG、goal/Ralph/workflow、jobs/schedule | 先做 in-process 子代理 + 任务板；fork 缓存复用作为优化；teammate/远程留接口 |
| 11 | 前端/客户端架构 | 自研 Ink（reconciler+Yoga+Screen diff）；AppState + selector；输入体系 | Host→Remote→Client model→UI adapter→Conversation→Slots；浏览器 Cordis 应用；桌面 Electron | 核心只发事件；TUI 用 ratatui，GUI 用 egui，均进程内消费 `aox-api`；两端共享事件投影，不共享渲染代码 |
| 12 | 远程与接入方式 | Bridge 双平面（Environments + Ingress/CCR v2）；teleport；IDE 即 MCP server | WebSocket/HTTP Host；SDK/ACP；桌面载体；LiveShare；webhook | 远程作为 `aox-api` 的传输层；v1 进程内，post-v1 再加本地 IPC/远程 relay；IDE 走 MCP |
| 13 | 配置体系 | 5 源设置合并 + 企业策略（remote/MDM/file/HKCU）+ 迁移版本 | 设置命名空间 + 分层解析（defaults→composition base→user）+ 热提交；profile/patch | 单一配置模型：启动参数 &gt; 环境变量 &gt; 项目 &gt; 用户 &gt; 默认值；策略源只读且最高优先级 |
| 14 | 可观测性 | Datadog + 1P OTel + GrowthBook + Perfetto + 启动检查点 | Session telemetry + OTel + product analytics + 生成式事件矩阵 | tracing/metrics 从第一天内建；会话事件本身可作为审计日志；OTel 导出可选 |
| 15 | 工程质量体系 | feature flag 纪律、缓存破坏归因、doctor、类型恢复分析 | 文档分层、生成式 catalog、type-equiv、ADR、postmortem、持久化变更、双语 | 建立“类型契约测试 + 生成式清单 + ADR + 迁移记录 + 预算门禁”的最小体系 |
| 16 | 主要风险 | 单体复杂度、flag 组合爆炸、缓存优化渗透、恢复树不完整 | 组合复杂度、Cordis 学习曲线、包爆炸、preview 破坏性变更 | 用 Rust 模块边界 + 粗粒度 crate + 明确核心/扩展分层控制复杂度 |

### 2.2 逐维解析（只讲差异与取舍）

**① 总体架构范式**。CC 是“收敛式单体”：所有能力最终长在一个 `src/` 树里，靠接口与约定维持秩序；优势是调用链短、调试直接、行为一致；劣势是边界容易被侵蚀（工具直接 import analytics，UI 直接读全局状态）。dsh 是“组合式平台”：每个能力是可替换插件；优势是替换与裁剪彻底；劣势是理解与调试成本高。AOX 应走中间路线：**核心（session/agent/tools/llm/policy）是编译期稳定的 Rust crate；能力 provider、工具、模型适配器、UI 扩展点通过 trait/注册表组合**；动态插件只用于“非核心、可隔离”的扩展，且 post-v1 再在 WASM 与 out-of-process JSON-RPC 之间二选一。

**② 启动与进程模型**。CC 的七种形态靠参数分支，启动路径短；dsh 的五种 profile 靠配置组合，启动路径可解释（`--dump-config`）但更长。AOX 应把“启动”建模为：解析配置 → 组装能力集 → 启动核心 → 挂载 TUI 或 GUI。TUI 与 GUI 的差异只在“前端如何消费 `aox-api`”，不应在核心内部分叉。

**③ 插件/扩展机制**。CC 有五套并行的扩展面（Hooks、命令、技能、插件、MCP），各自有独立加载与权限语义；dsh 统一为 Cordis 插件 + 服务/事件。统一扩展面降低心智负担，但会把所有扩展都变成“代码插件”。AOX 建议：**统一为两类扩展**——(a) 声明式扩展（命令、技能、hooks、prompt section、工具 schema），由配置/文件驱动；(b) 代码插件（provider、工具实现、UI 扩展），v1 用编译期 feature；post-v1 再选 WASM 或 out-of-process JSON-RPC 单一机制。不要把“声明式”和“代码级”混成一个模型。

**④ Agent 主循环**。CC 的 `query()` 用可变快照 + continue 站点，工程上很实用，但类型缺失（Terminal/Continue 丢失）说明其状态机没有被类型系统完整表达。dsh 的 turn/step 事件模型更清晰，但事件化程度高、实现复杂。AOX 应取 dsh 的词汇与 CC 的实用主义：**`AgentState` + `step(state, event) -> (State, Vec<Event>)` 的纯函数 reducer**；每次模型请求、工具批次、turn-stopping 都是显式步骤；终态与继续原因用 `#[non_exhaustive] enum` 表达。

**⑤ 会话与持久化**。CC 的 JSONL 简单、可人工阅读，但没有格式版本，靠宽容解析与可选字段演进；dsh 有显式代际与迁移链，工程上更稳，但复杂度高。AOX 应取 dsh 的版本化思路 + CC 的可读性：**JSONL 作为默认格式（每条带 schema 版本），启动时按版本选择迁移器；大结果用 spill 文件；压缩用 surface replace 事件，不物理删除**。

**⑥ 工具协议与管线**。CC 的 Tool 契约把“执行 + 权限 + 渲染”收进一个对象，简单直接；dsh 把“模型可见 schema / 执行定义 / 输出契约 / 展示意图”拆开，类型更干净。AOX 应取 dsh 的拆分：`ToolSchema`（模型可见）、`Tool`（执行 + 权限自检 + 输出渲染）、`ToolPresentation`（UI 卡片意图）三者分离；管线用 `PreToolUse`（ask 时经一次性 Approval）→ Guard → Execute → PostToolUse → Finalize → Result 的显式阶段，guard 只能拒绝。

**⑦ 权限与安全**。CC 的权限系统是同类最强：8 来源、7 模式、Bash AST、路径全链、auto 分类器、企业策略。dsh 的接缝化更干净，但缺少 CC 那种“命令级语义分析”的深度。AOX 应把 CC 的“deny-first + 工具自检 + 全局规则 + 用户审批”作为默认管线（自动分类器留到 P8），用 dsh 的 seam 把“策略来源/审批渠道/沙箱后端”做成可替换 provider。

**⑧ 沙箱与执行环境**。CC 的沙箱同时覆盖 network 与 filesystem（域名白名单、读写白名单、代理端口、策略锁定）；dsh 把沙箱作为 provider seam，并让 fs/subprocess 共享执行世界，但 `SandboxMode` **只治理文件效应**（network 与 process visibility 不在其词汇内）。AOX 应取 dsh 的 seam 设计：本地 provider（Landlock/seatbelt/AppContainer）、远程 provider（SSH/容器）、企业 provider（策略强制）；`ConfinedArgv` 作为统一 spawn 契约。同时应把 **network 与 file-effect 作为两个独立策略维度**，都进 provider 契约，避免像 dsh 那样把网络隔离留给别的机制。

**⑨ 上下文工程**。CC 的缓存纪律与压缩体系最成熟；dsh 的 section 注册与 surface replace 更类型化。AOX 应合并：**提示词 section 注册 + 缓存边界 + 附件增量**；压缩用“surface replace + 摘要事件 + 保留尾部 + 重建附件”的固定顺序；记忆分三层（会话记忆、跨会话记忆、项目文件），并把“什么不该记”写成规则。

**⑩ 多代理协作**。CC 的五条派生路径 + teammate + 任务板非常完整，但绑定在单进程/终端 UI 上；dsh 的 subagent seam + team task DAG 更通用。AOX 应先做“in-process 子代理 + 任务板 + 邮箱（进程内队列）”，把跨进程/远程 teammate 留作 provider seam；fork 缓存复用作为性能优化，不作为第一版依赖。

**⑪ 前端/客户端架构**。CC 的自研 Ink 是巨大工程投入，换来了终端渲染的上限；dsh 的 Host/Remote/Client/Slots 分层更适合多前端。AOX 的 GUI 不应复制 CC 的 Ink 路线：**TUI 用 ratatui（成熟生态）+ 事件投影；GUI 用 egui 原生实现，消费同一 `aox-api`**。核心只负责产生结构化事件，不负责渲染。

**⑫ 远程与接入**。CC 的 Bridge 双平面与 teleport 是产品级远程方案；dsh 的 Web Host + SDK/ACP 更平台化。AOX 第一版只需：进程内 `aox-api` + 本地会话；第二版再加远程 relay 与 ACP/MCP server；IDE 集成走 MCP，不另造协议。

**⑬ 配置体系**。CC 的五源合并 + 企业策略优先级值得照搬；dsh 的“设置命名空间 + 分层解析 + 热提交”更适合插件化。AOX 应采用“启动参数 → 环境变量 → 项目 → 用户 → 默认值”的单向优先级，策略源只读且最高；配置 schema 由 Rust 类型生成，GUI/TUI 共用。

**⑭ 可观测性**。CC 的启动检查点、缓存破坏归因、OTel span 与 dsh 的 session telemetry/事件矩阵都值得借鉴。AOX 应把“会话事件”本身作为审计与调试的第一手材料，再加 tracing/metrics 导出；不要一开始就建两套遥测后端。

**⑮ 工程质量体系**。dsh 的文档/生成物/类型等价/ADR/迁移记录是最值得学的“软实力”；CC 的缓存归因与 doctor 是运维层面的补充。AOX 应建立最小但严格的体系：生成式 tool/config catalog、ADR、持久化迁移记录、类型契约测试、文档预算门禁。

**⑯ 主要风险**。CC 的教训是“单体复杂度会侵蚀边界”；dsh 的教训是“组合复杂度会侵蚀可理解性”。AOX 的风险控制应围绕两点：**粗粒度 crate + 明确依赖方向**，以及**配置/插件数量上限**（例如核心能力不超过 N 个 seam，动态插件默认关闭）。

### 2.3 补充维度（批评者复核后新增）

原 16 维偏重“机制层”，以下 7 个维度是批评者指出、且直接影响 AOX 决策的补充：

| # | 维度 | Claude Code | DeepSeek Harness | 对 AOX 的建议 |
|---|---|---|---|---|
| 17 | 测试与质量门禁 | 恢复树中 `package.json` 只有 dev/format 等少量脚本，无测试/CI 证据；已发现巨型单文件与 29 个占位 Markdown/18 个 stub，不能据此断言真实仓库的测试体系 | 体系化最强：`docs/testing.md` 规定 unit/coverage（packages 每文件 100% 行覆盖）/real-API e2e/expected/snapshot/web snapshot/benchmark 七层；`scripts/run-gates.ts` 聚合 ci-primary/coverage/bench/snapshot/windows；`scripts/verify-*.ts` 覆盖 type-equiv、翻译配对、文档预算、md 链接、catalog 新鲜度 | 先做关键 6 类 gate：日志/请求重建 golden test、resume/fork/crash fixture、调度不变量（乱序完成/取消/背压）、配置/启动快照、每 crate doc test、schema 版本迁移测试；不要一开始复制全套门禁 |
| 18 | 性能工程与基准 | 只有终端渲染性能清单（单元 diff/blit、虚拟列表）与 prompt cache 破坏归因，无基准脚本证据 | 有带明确预算的 benchmark suite（session-open 63/120ms、agent-continuation 297ms 等）与内存压力测试；`scripts/run-bench-suite.ts`、`run-memory-pressure-bench.ts` | 从第一天建立 benchmark：会话打开、一次 turn 延迟、真实流重连、长会话内存、工具调度吞吐；把“性能学 Rust”变成可验收指标而非口号 |
| 19 | 版本兼容与迁移 | 会话 JSONL 无版本号，靠读侧宽容解析、可选字段与 `src/migrations/*`（配置/模型迁移）演进；长期兼容负担在读侧 | 会话格式显式版本（最新 finalized/released v4），19 个版本的 upgrade-guide、historical-formats schema、相邻迁移包、`verify-upgrade-guides`；未知事件默认拒绝（需 `ignorable`） | 事件日志从首日带 schema 版本与相邻迁移器；迁移只做 `vN -> vN+1`，已提交代际永不改写；旧日志读取失败要 fail-closed 并给出路径 |
| 20 | 进程与并发模型 | 单进程 REPL + 进程内子代理/teammate；Bridge 以子进程承载会话；daemon/bg/bridge/tmux 等 fast-path 入口十余种，恢复树中 daemon 目录缺失 | 单 launcher + profile 组合；Host 多会话 + jobs/schedule/SSH/Desktop Host 子进程；每个 scope 一个 ToolExecutor；并发安全工具并行、其余 exclusive 屏障 | TUI 与 GUI 各自为独立二进制，启动时显式初始化；前端与核心同进程，跨进程只用于隔离/远程；并发模型统一用 JoinSet+Semaphore+有序提交 |
| 21 | 错误处理与取消语义 | 错误即消息、扣留-恢复、`AbortController.reason`（interrupt 只取消 cancel 工具、sibling_error 仅 Bash 级联）、`FallbackTriggeredError` 作控制信号、流空闲 90s watchdog | 失败归一为 terminal `finish{error\|aborted}`；唯一重试缝在 `agent/request-error`；取消区分 `ABORTED_BEFORE_DISPATCH`/`ABORTED`；有可见前缀的取消写 `assistant/message + interrupted`，否则 `assistant/attempt`；`TurnEndReason` 显式 | 定义 `enum ApiErrorClass { Retryable, Fallback, Fatal, Abort }` 与纯函数重试状态机；`CancellationToken` 树 + `AbortReason` cause；工具取消区分 before/after body；可恢复错误对前端不可见直到穷尽；所有失败落日志事件 |
| 22 | 网络出口、代理与凭据 | `upstreamproxy`（token 读取、防 ptrace、MITM CA、CONNECT-over-WS relay、HTTPS_PROXY 注入）、HTTP hooks SSRF guard、WebFetch domain 策略 | 沙箱明确**只治理文件效应**；v0.2.1-rc.2 移除了 `web_fetch` 私网阻断，改由代理/策略/组合负责；有独立的 network-proxy 文档与 credentials/account seam | 把文件沙箱、网络 egress、凭据管理、插件权限拆成四个独立策略维度；任何“SandboxMode 一个枚举兜底”的设计都不可接受；网络出口默认 deny-by-default，企业可配 |
| 23 | 国际化与本地化 | 基本无 i18n（仅零星“便于本地化替换”注释），可判定为非目标 | 把双语当工程契约：en/zh/i18n.yaml 三件套、`verify-translation-pairing` 按 section hash 校验、UI i18n gate、shipped locales、translator 服务与 CoT 翻译前端 | 若 AOX 要做双语文档/UI，应把 i18n 作为工程契约（文案资源化、配对校验、术语表），而不是事后翻译；核心协议文案先英文、再本地化 |

> 批评者的提醒：这些多数是“底稿未纳入”而非“仓库缺失”；CC 的 `docs/03/04/12/15/17/20/22` 与 dsh 的 `docs/subsystems/*`、`docs/testing.md`、`scripts/verify-*`、`benchmarks` 都有第一手材料。本报告已把能补的补入正文，未展开的列入 `05` 附录 D。表中 dsh 的测试/基准/遥测/i18n 数字属“文档记载”（未逐项运行验证）；CC 的“无测试/CI 证据”是恢复树缺失，不代表真实仓库无测试。

## 3. 两家之长的提炼

### 3.1 从 Claude Code 取什么

1. **产品级安全工程**：deny-first、fail-closed、Bash AST、路径 symlink 全链、危险文件/目录、企业策略、沙箱策略锁定。
2. **上下文缓存纪律**：系统提示词分段、工具池排序、动态内容附件化、决策冻结、beta latch、缓存破坏归因。
3. **压缩与记忆闭环**：多层压缩防线、阈值公式、fork 摘要复用缓存、session memory、memdir、extractMemories、autoDream。
4. **Turn 级错误处理**：错误即消息、扣留-恢复、模型降级、tombstone、中断 reason 语义。
5. **多代理产品化**：任务框架、五条派生路径、fork 缓存、teammate 邮箱/任务板/coordinator、cron。
6. **终端 UI 的极致**：单元级 diff、blit、alt-screen、硬件滚动、虚拟列表（但 AOX 不必自研渲染器）。
7. **可运行的“多形态”**：REPL/print/SDK/mcp serve/Bridge/CCR 共享内核的工程证明。

### 3.2 从 DeepSeek Harness 取什么

1. **事件日志为唯一真相**：SessionEvent + surface op + deriveMessages；fork/resume/compaction/transcript/遥测同源。
2. **turn/step 词汇与生命周期**：turn/start/pre-step/step/request-error/turn-stopping/turn/end 的清晰状态机。
3. **seam 三元组**：Definition/Provider/Consumer；抽象类而非 interface；per-session scope；provider 替换整体迁移。
4. **工具管线**：pre-execute / 单调 guard / 一次性 approval / execute around / post-execute / finalize / result；guard 只能拒绝。
5. **类型纪律**：merge-extensible map + derived union、branded IDs、Decision 类型、模型可见 schema 与执行定义分离。
6. **多前端分层**：Host/Remote/Client model/UI adapter/Conversation/Slots；presentation 不接触核心对象。
7. **组合与裁剪**：profile/bundle/patch；`--dump-config`；HMR 边界。
8. **文档与质量门禁**：架构/子系统/ADR/postmortem/持久化变更/生成式 catalog/类型等价校验/双语对照。
9. **扩展点地图**：把“新行为挂哪里”写成表，减少架构漂移。
10. **分发形态**：npm/单 exe/Python wheel/Electron/Web/ACP 复用同一核心。

### 3.3 十个跨系统主题

1. **事实源之争**：CC 以内存 `State` 为循环事实、JSONL 为持久化副本；dsh 以 append-only `SessionEvent` 为唯一事实源，request 是日志的纯函数。AOX 应选日志为事实源，但用内存投影与 checkpoint 保证性能，禁止两份业务真相。
2. **缓存稳定 vs 请求可重建**：CC 把 prompt cache 字节稳定做到工具池排序、schema 会话缓存、1h TTL/beta latch 与内容替换冻结；dsh 优先可重建，provider 层只有 cache_control/long retention 能力位。AOX 应稳定前缀（系统段/工具 schema），把运行时变化放到可重建的尾部与附件。
3. **fail-closed 的两种写法**：CC 用规则顺序与 1a–1g/safetyCheck 保证 deny 优先、hook allow 不越权；dsh 用闭集审批、`SANDBOX_UNAVAILABLE`、未知事件拒绝与单调 guard。AOX 应把 `Unknown -> Deny` 写进类型与默认值，并让策略组件异常也落入 deny。
4. **取消与失败是一等语义**：CC 用 `AbortController.reason`（interrupt/sibling_error/user-cancel）区分只取消可取消工具与取消全部；dsh 用 turn AbortController + before/after body 的 `ABORTED_BEFORE_DISPATCH`/`ABORTED` + `assistant/attempt`。AOX 需要统一 `AbortReason` 枚举、副作用边界与“失败 attempt 保留流”的日志语义。
5. **扩展的代价**：CC 把扩展面收敛为 Tool/Command，但 UI 语义渗入核心；dsh 插件彻底，但带来 Cordis 学习曲线、动态 `!!js`、数百个细粒度包与 declaration merging。AOX 应走 trait 化能力接缝 + 编译期组合 + 后置动态插件（P8 ADR 在 WASM 与 out-of-process JSON-RPC 之间二选一），扩展面数量设上限。
6. **双前端一致性**：CC 用单一 query 内核 + 多 IO 适配器，dsh 用 Host 权威 + 客户端 projection。AOX 应定义 `CoreHandle`/事件流 + `as_of_seq` 快照与 checkpoint cache，TUI/GUI 只消费同一契约，禁止前端持有或重算业务状态。
7. **质量门禁是 dsh 的隐形强项、CC 的证据短板**：dsh 有七层测试、100% 行覆盖、benchmark 预算、verify-* 与双语/文档门禁；CC 恢复树无测试/CI 证据，却有巨型单文件与桩。AOX 应移植“关键 gate 的最小集”，并把证据分级写进报告。
8. **可观测性与隐私姿态是架构选择**：CC 是分析型遥测（Datadog/1P/GrowthBook），dsh 是合规/审计型（otel 通道隔离、session ledger redaction、feedback-only 共享、Desktop-only product analytics）。AOX 应明确“本地事件日志 = 审计第一手材料；导出遥测 = 可选项”，两者同源但不同策略。
9. **安全边界不止沙箱**：dsh 沙箱只治理文件效应且 `web_fetch` 明确可达私网（由代理/策略/组合负责），CC 有 upstream proxy、SSRF guard 与 domain 策略。AOX 要把文件沙箱、网络 egress、凭据管理、插件权限拆成独立策略维度，不能用 `SandboxMode` 一个枚举兜底。
10. **文档漂移与证据分级**：CC 恢复树含桩、行号漂移与类型丢失，dsh 也有 `core.md`“13 个事件”vs 源码 14 个、Typert optional 参数等偏差。报告必须保留“源码确认/文档记载/推断/不可验证”四级标注，并优先引用文件+符号名而非行号。

## 4. AOX 的目标架构

### 4.1 分层

```mermaid
flowchart TB
  subgraph Frontends["前端"]
    TUI["aox-tui<br/>ratatui TUI"]
    GUI["aox-gui<br/>egui 原生 GUI"]
  end
  subgraph API["API 层"]
    AP["aox-api<br/>CoreHandle + 事件流 + 视图模型"]
  end
  subgraph Core["核心（编译期骨架）"]
    S["aox-session<br/>事件日志 / surface / derive_messages"]
    A["aox-agent<br/>turn/step 状态机 / inbox"]
    T["aox-tools<br/>定义 / 注册表 / 管线"]
    L["aox-llm<br/>StreamChunk / adapter trait"]
    P["aox-prompt<br/>section / 装配 / 压缩"]
    POL["aox-policy<br/>权限 / 审批 / 沙箱契约"]
    MEM["aox-memory<br/>会话 / 跨会话 / 项目文件"]
  end
  subgraph Providers["能力 provider（可替换）"]
    LLMP["LLM adapters"]
    FSP["fs providers"]
    SHP["shell/subprocess providers"]
    SBX["sandbox providers"]
    SUB["subagent providers"]
    CMP["compaction providers"]
    WEBP["web providers"]
  end
  TUI --> AP
  GUI --> AP
  AP --> A
  A --> S
  A --> T
  A --> L
  A --> P
  T --> POL
  P --> MEM
  Core --> Providers
```

### 4.2 核心对象与契约（Rust 草案）

```rust
// 事件日志
pub struct SessionEvent {
    pub seq: SessionSeq,
    pub time: Timestamp,
    pub data: SessionEventData,   // #[non_exhaustive] enum
    pub surface: Option<SurfaceOp>,
    pub ignorable: bool,
}

pub enum SurfaceOp {
    Append {},                    // empty struct variant: internally tagged JSON stays {"op":"append"}
    Replace { start: SessionSeq, end: SessionSeq },
}

pub fn derive_messages(log: &[SessionEvent]) -> Vec<Message>; // 纯函数

// Agent 循环
pub struct AgentState {
    pub session_id: SessionId,
    pub turn: u32,
    pub step: u32,
    pub status: AgentStatus,       // Idle | Running
    pub inbox: Inbox,              // next_turn / next_step
    // ...
}

pub async fn step(state: AgentState, input: StepInput) -> (AgentState, Vec<SessionEvent>);

// 工具
pub trait Tool: Send + Sync {
    fn schema(&self) -> ToolSchema;                       // 模型可见
    fn execute(&self, args: JsonValue, ctx: &ToolContext) -> BoxFuture<'_, ToolResult>;
    fn project_content(&self, ...) -> Option<Vec<ContentBlock>> { None }
    fn finalize_content(&self, ...) -> Option<Vec<ContentBlock>> { None }
    fn is_concurrency_safe(&self, args: &JsonValue) -> bool { false } // fail-closed
    fn check_permissions(&self, args: &JsonValue, ctx: &ToolContext) -> PermissionResult { PermissionResult::Passthrough }
    fn present_call(&self, args: &JsonValue) -> Option<ToolCallView> { None }
    fn present_result(&self, result: &ToolResult) -> Option<ToolResultView> { None }
}

// 管线
pub enum PreToolDecision { Allow, Deny { reason: String }, Cancel, Ask { reason: String } }
pub enum PostToolDecision { Accept { content: Option<Vec<ContentBlock>> }, Block { feedback: Vec<ContentBlock> } }
pub trait ToolGuard { fn check(&self, exec: &ToolExecution) -> Option<ToolGuardDenial>; } // 只能拒绝

// 权限
pub fn check_permission(tool: &dyn Tool, input: &JsonValue, ctx: &PermissionContext) -> PermissionDecision;

// 主循环输出：继续原因 / 终态原因都显式
pub enum StepOutcome {
    Continue(ContinueReason),   // next_turn / compact_retry / token_budget ...
    Terminal(TerminalReason),   // completed / max_turns / aborted_* ...
}

// 前端与核心的唯一契约
pub struct CoreHandle { /* submit / subscribe / respond_permission / cancel */ }

// 错误与取消的全局分类
pub enum ApiErrorClass { Retryable, Fallback, Fatal, Abort }
pub enum AbortReason { UserCancel, Interrupt, SiblingError, StreamingFallback, Disposed }
```

### 4.3 事件模型与前端

- **durable 事件**：turn/step/tool/user/assistant/system/request/compaction/session 边界；写入日志、可重放、可迁移。
- **瞬态流**：assistant token 流、工具进度、状态变化；通过 `aox-api` 的 event stream 推给前端，不落盘（或按采样落盘）。
- **前端投影**：TUI 与 GUI 消费 `aox-api` 提供的 `ConversationView` / `ToolCardView` 视图模型（由核心投影生成）；共享的是事件 schema 与投影规则，不是渲染代码。前端不折叠原始日志。
- **会话恢复**：核心从日志重建 surface 与 messages，并通过 `aox-api` 视图模型提供给前端；前端不直接读日志。

### 4.4 扩展策略

| 扩展类型 | 机制 | 安全边界 |
|---|---|---|
| 声明式（命令/技能/hooks/prompt section/工具 schema） | 文件 + 配置 + 注册表 | 工作区信任 + 审批 |
| 代码 provider（LLM/fs/shell/sandbox/subagent/compaction/web） | Rust trait + 注册表；编译期 feature 或静态链接 | 进程内、受策略约束 |
| 动态插件（第三方工具/UI） | post-v1 ADR 在 WASM 与 out-of-process JSON-RPC 之间二选一 | 能力白名单 + 审批 + 资源限额 |
| UI 扩展 | `aox-api` 事件 + 前端视图模型；代码级 UI 扩展 post-v1 | 前端权限模型 |

### 4.5 组合与前端选择

- 主产品二进制是 `aox`，启动 ratatui TUI；P6 增加独立的 `aox-gui`（eframe/egui）。两者都只接受启动参数，不提供子命令；能力集由**编译期 feature + 运行时配置**决定，不引入 YAML 层叠（除非确有必要）；不设 profile。
- 每个前端的能力集在启动时写入日志，便于审计。
- 第三方 provider 通过 Cargo feature 或 post-v1 的动态机制加载；核心不依赖具体 provider。

## 5. 分阶段建议

| 阶段 | 目标 | 关键交付 |
|---|---|---|
| P0 骨架 | 事件日志 + 消息投影 + 配置 + 错误模型 | `aox-session`、`aox-types`、JSONL 持久化、`derive_messages` golden test、`aox-tui` 骨架 smoke test、benchmark 骨架（会话打开/一次 turn） |
| P1 内核（mock LLM） | turn/step 循环 + LLM 协议 + prompt 装配 + CoreHandle | `aox-agent`、`aox-llm`（mock）、`aox-prompt`、`aox-api`、`aox-tui` shell |
| P2 工具与安全 | 工具契约/管线/调度 + 权限引擎 + 审批 + 沙箱 + 路径/Shell 安全 | `aox-tools`、`aox-tools-builtin`、`aox-policy`、`aox-sandbox`、deny-first 测试集 |
| P3 真实 LLM 与上下文 | OpenAI-compatible/Anthropic adapter + 重试 + 压缩 + TUI 转录/流式 | 真实 provider 冒烟、compaction golden、token 计量 |
| P4 TUI 产品 | TUI 完整交互 + 审批对话框 + 恢复/分叉 + 诊断面板 | `aox-tui`（ratatui）、会话恢复、崩溃恢复演示 |
| P5 记忆与子代理 | 项目/会话记忆 + 进程内子代理 + 任务通知 | `aox-memory`、`aox-subagent`、`task` 工具 |
| P6 原生 GUI | egui/eframe 客户端 + 用户模板适配 + Conversation | `aox-gui`、`aox-api` 视图模型 |
| P7 收尾发布 | 基准/模糊测试/跨平台/文档/安全评审 | 满足 Section 3 指标、打包产物、v1 DoD |
| P8（post-v1）生态 | MCP、动态插件、ACP/SDK、远程 relay | `aox-mcp`、WASM/JSON-RPC 二选一 ADR、远程传输 |

## 6. 风险清单

1. **过度设计风险**：事件溯源 + seam + 插件化同时上，容易在第一版就陷入抽象泥潭。缓解：核心只做“会话/循环/工具/权限”四个 seam，其余延后。
2. **Rust 动态插件风险**：ABI 不稳定、跨平台加载复杂、安全边界难保证。缓解：第一版只做编译期 provider；post-v1 在 WASM 与 out-of-process JSON-RPC 之间二选一，默认关闭。
3. **性能风险**：事件日志 + 投影 + 大工具结果会放大内存与 IO。缓解：spill 文件、增量投影、压缩流与 durable 事件分离。
4. **安全风险**：Rust 不等于安全；权限/沙箱/路径校验必须按 CC 的深度实现，并用表驱动测试覆盖 deny/ask/bypass/symlink/UNC 等边界。
5. **多前端一致性风险**：TUI 与 GUI 各自投影可能漂移。缓解：共享 schema + 投影规则测试；GUI 不直接读核心内部状态。
6. **文档/体系负担**：照搬 dsh 的 1,406 篇 ADR 会拖慢进度。缓解：只保留“架构决策 + 持久化变更 + 生成式 catalog + 类型契约测试”四件套。

## 7. 结论

1. **架构上，AOX 应“内核学 CC、组合学 dsh”**：核心循环、权限、压缩、工具管线取 CC 的产品深度；事件模型、seam、类型纪律、多前端分层取 dsh 的清晰度。
2. **实现上，AOX 应“类型学 dsh、性能学 Rust”**：用显式 enum/trait/newtype 把 dsh 的 TypeScript 类型纪律翻译到 Rust；用 Rust 的零成本抽象与并发模型替换 Node 的运行期开销。
3. **产品上，AOX 应“先 TUI 后 GUI、先本地后远程”**：TUI 是最快验证核心的形态；GUI 用 egui 复用同一 `aox-api`；远程/插件生态在核心稳定后再展开。
4. **工程上，AOX 应“少而硬”**：少量粗粒度 crate、明确依赖方向、严格的权限/沙箱测试、生成式清单与 ADR；不追求包数量与抽象层数。
