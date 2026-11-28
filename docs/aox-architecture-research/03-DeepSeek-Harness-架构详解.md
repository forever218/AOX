# 03 · DeepSeek Harness 架构详解

> 分析对象：DeepSeek Harness（`dsh`）v0.2.3-alpha.2，提交 `4b399c3`（2026-11-22），TypeScript monorepo（pnpm workspace），MIT 许可，官方明示处于 developer preview。
> 仓库位于 `E:/AOX/deepseek-harness`。本章引用 dsh 仓库相对路径；`docs/` 为官方文档（430 篇英文 + 425 篇中文对照），`.agents/notes/` 为 1,406 篇英文架构决策记录（ADR）。
> dsh 迭代极快，本章锚定上述版本；凡官方文档与源码可能漂移处，以源码为准并标注。

---

## 0. 摘要

DeepSeek Harness 是 DeepSeek AI 开源的 agent harness，口号是 **“一切皆插件”（Everything is a Plugin）**。它的架构可以用十句话概括：

1. **没有特权内核**：模型适配器、工具注册表、会话日志、system prompt、甚至 agent 循环本身都是插件；扩展方式是“在旁边挂一个插件”，注册是随插件卸载自动回收的 effect。
2. **Cordis 框架是地基**：插件向共享 Context 贡献服务、类型化事件与可逆 effect；服务注册/注入、事件派发（emit/serial/parallel/waterfall/bail）、Fiber 生命周期与 HMR 构成全部组合语义。
3. **profile + bundle + patch 三层组合**：一次运行 = 有序 bundle 列表 + `cordis.patch.yml` + home patch + `--patch` 覆盖；任何一行配置都可被上层 patch 替换；`dsh --profile web --dump-config` 可打印本机启动的完整插件树。
4. **事件日志是唯一真相**：`Session` 是只追加的 `SessionEvent` 日志；模型历史由 `deriveMessages()` 从日志投影，不单独存储；fork、resume、compaction、transcript、遥测全部从同一份 durable settlement 派生。
5. **turn / step 状态机**：一次 turn = 零或多个 step；step = 一次模型请求 + 它触发的工具执行；turn 的开启、pre-step 拦截、请求提交、流式、工具批次、turn-stopping、关闭都有类型化事件与 waterfall。
6. **工具管线是“瀑布 + 单调守卫”**：`tools/pre-execute`（allow/deny/cancel/ask；ask 走一次性审批，只有 `allowed-once` 才继续）→ 单调 guard（只能拒绝）→ `tools/execute` 环绕 → 工具体 → `tools/post-execute`（accept/block/replace）→ `finalizeContent` → `tools/result`；任何环节都不能把拒绝翻回允许。
7. **能力接缝（seam）三元组**：Service Definition（抽象类）+ Service Provider + Consumer；换一个 provider 可以整体改变产品——例如把文件系统与子进程指向远程沙箱，Bash、PTY、LSP 会一起迁移。
8. **强类型纪律**：merge-extensible map → derived union（`SessionEventMap`、`ContentBlockMap`、`TurnEndReasonMap` 等）、branded IDs（`SessionId`、`ToolCallId`、`JobId`）、并列的 Decision 类型，使“插件扩展”与“编译期穷举”同时成立。
9. **一个核心、多前端**：Host 拥有权威状态；浏览器端是独立加载的 Cordis 应用（WebBootGraph + Client modules + Slots + Conversation）；桌面端是 Electron 承载同一套 Web 应用；TS/Python SDK 与 ACP 都复用同一 profile/CLI，而不是另一套内核。
10. **文档与质量门禁是一等公民**：architecture/subsystems/cookbook/guidelines/defensive-patterns/ADR/postmortem/persistence-changes 分层，生成式目录（tool/config/module/persistence catalog）由源码生成并做新鲜度门禁；`verify-type-equiv`、`verify-md-links`、`verify-doc-budgets` 等脚本把文档纳入 CI。

---

## 1. 产品定位与运行形态

**定位。** dsh 不是一个“终端工具”，而是一个**可组合的 agent runtime / harness**：它提供 agent 循环、会话、工具、模型适配、沙箱、审批、技能、子代理、Web 客户端等完整积木，用户通过 profile/bundle/patch 组合出自己的产品形态。

**运行形态**（官方 shipped profiles）：

| Profile | 形态 | 说明 |
|---|---|---|
| `web` | 浏览器应用 | `npx @deepseek-ai/dsh web` 默认在 `http://127.0.0.1:3080` 启动 Web UI；本机启动会用默认浏览器打开，SSH 启动只打印 URL |
| `headless` | 一次性 runner | 无服务器，适合脚本/CI |
| `sdk` | SDK JSON-RPC 服务器 | TypeScript SDK 解析同版本 `dsh` 依赖并选择该 profile |
| `sdk-minimal` | 独立最小 SDK 树 | 单个 bundle 拥有完整显式 SDK 树，不应用 `dsh-base` |
| `acp` | 自动化专用 ACP server | Agent Client Protocol |
| `desktop` | Electron 桌面 | 保留 `$DSH_HOME/profiles/desktop`；Electron 启动 Desktop Host，承载完整 Web 应用 |
| Python SDK | 客户端库 + 运行时 wheel | runtime wheel 打包正常 `dsh` CLI，默认启动 `dsh --profile sdk` |

**进程模型。** `dsh <profile>` 由 launcher 解析 profile、应用 patch 层、构建 Cordis 插件树；Web profile 在 Host 进程内启动 HTTP/WebSocket 服务器，并向浏览器下发 `WebBootGraph`；桌面端则由 Electron 主进程启动 Desktop Host，窗口加载打包的 Web 资产，Node IPC 承载 boot injections、就绪、致命错误与关闭。

**一个关键区别**：CC 的“多形态”是同一个可执行文件的参数分支；dsh 的“多形态”是**同一套插件在组合层被裁剪成不同 profile**。前者靠代码分支，后者靠配置组合。这两种路线各有利弊，后文对比。

## 2. 规模与仓库布局

### 2.1 规模

| 指标 | 数值 |
|---|---:|
| 非测试 `.ts`/`.tsx` 文件 | 7,327 个 |
| 非测试 TS/TSX 行数 | 约 1,589,663 行（实测 `cat` 汇总，含生成代码与类型声明） |
| `packages/` 一级包组 | 55 个 |
| workspace `package.json`（packages + apps） | 424 个 |
| `apps/` | 6 个：`cli`、`desktop`、`desktop-host`、`desktop-publisher`、`plugin-market-generator`、`web` |
| `docs/` | 430 篇英文 + 425 篇中文对照；其中 70 篇子系统参考页 |
| `.agents/notes/` | 1,406 篇英文 ADR（含中文共 2,808 篇） |
| 原生辅助 | `native/system`：Linux Landlock launcher 与 POSIX flock 的预编译 N-API addon（Linux/macOS/Windows 支持矩阵） |
| 分发 | npm 包、单 exe（`python/sdk-runtime` 为单 exe 构建的依赖清单根）、Python wheel、Electron 桌面 |

### 2.2 包组（55 个一级目录，节选）

| 包组 | 代表包 | 职责 |
|---|---|---|
| `core` | agent、agent-loop、session、tools、system-prompt、scope、tool-executor-native、tool-executor-ptc | agent 循环与会话内核 |
| `llm` | llm、llm-deepseek、llm-pi-ai、llm-retry、token-meter | 模型词汇、适配器、重试、计量 |
| `bundle` | base、web-app、headless、sdk-app、acp-app、sdk-minimal | 产品组合层 |
| `boot` | app-boot、cmdline、config-editor、hmr、plugin-manager、plugin-market | 启动、配置、HMR、插件管理 |
| `client` | connection、ui-*、store、shortcuts | 浏览器端框架与 UI |
| `api` | gateway、session-controller、workspace-controller、remote-access | Host/Client API 面 |
| `session` | session-persistence(-jsonl/-sqlite)、session-projection、session-query、session-title、session-telemetry | 会话持久化与投影 |
| `compaction` | compaction、compaction-basic、command-compact、tool-result-pruner、image-offload | 压缩接缝与实现 |
| `subagent` / `team` | subagent、tool-subagent、agent-team | 子代理与代理团队 |
| `fs` / `shell` / `subprocess` / `ssh` / `terminal` / `guard` | tool-fs、bash-local、bash-sandbox、terminal-bash、sandbox | 执行世界与安全 |
| `mcp` / `skill` / `lsp` / `web` | mcp-client、mcp-manager、skill、lsp-stdio、web | 外部能力接缝 |
| `interaction` | user-approval、user-questions、permission-presets、commands、plan-mode、action-cards | 人机交互与审批 |
| `experimental` | cua、cua-macos、forge、timeline、worktree、deepseek-chat-import 等 | 实验能力（大量） |
| `document` / `deliverables` | office-kit、tool-office、tool-present、workspace-changes | 办公文档与交付物 |
| `storage` / `workspace` / `settings` / `credentials` / `account` | storage-domain、workspace、settings、credentials、deepseek-account | 存储/工作区/设置/凭据/账号 |
| `jobs` / `schedule` / `workflow` / `goal` | jobs、schedule、workflow、goal | 后台任务、定时、工作流、目标 |
| `telemetry` / `feedback` / `identity` | session-telemetry-otel、product-analytics、message-feedback、identity | 遥测与身份 |
| `util` / `typert` / `preset` / `plugin` | brand、cosmokit、schemastery、typert、agent-preset-registry | 基础设施与远程类型 |

**观察**：dsh 的复杂度不在单文件，而在**组合关系**。424 个 workspace 包意味着依赖图、版本、激活顺序、配置层叠都是核心问题；因此官方把 `module-graph.md`、`capability-seams.md`、`event-producer-consumer.md` 都做成了生成式文档。

## 3. Cordis 框架：为什么“没有特权内核”能成立

### 3.1 核心抽象

Cordis 是一个面向“时空可组合性”的插件框架（dsh vendored 上游 `cordis 4.0.0-rc.12`）。四个核心概念：

| 概念 | 语义 |
|---|---|
| **Context（`ctx`）** | 共享的服务容器与作用域；插件通过 `ctx.<service>` 注入服务，通过 `ctx.on(...)` 监听事件 |
| **Service** | 在 Context 上注册的能力对象；`ctx.plugin(...)` 挂载插件，服务注册是 effect |
| **Fiber** | 插件的生命周期实例；每个插件在独立 fiber 中运行，卸载时按顺序回收其 effect |
| **Effect（可逆注册）** | 一切注册（服务、事件监听、工具、prompt section、路由）都返回 disposer；插件卸载时自动 unwind |

**事件派发模式**（dsh 的 `event-producer-consumer.md` 生成表里每个事件都标注模式）：

| 模式 | 语义 |
|---|---|
| `emit` | 同步广播，忽略监听器返回值 |
| `serial` | 顺序 await；监听器返回非 null/false/undefined 即 bail 停止，返回该值 |
| `parallel` | 并发 await 所有监听器，无返回值 |
| `waterfall` | 监听器包裹 `next()`：调用 `next()` 委托后续，不调用即短路；返回值沿链传播（中间件链） |
| `bail` | 同步顺序调用监听器，首个 bail 值胜出 |

**为什么“没有特权内核”在工程上成立**：

1. **服务即接口**：每个能力都是 `ctx.<key>` 上的抽象类（Service Definition），消费方只依赖 `ctx`，不依赖具体实现包。
2. **注册即 effect**：插件卸载会自动撤销其注册，所以“替换一个 provider”不需要重启或清理全局状态。
3. **作用域（scope）**：`agent.ctx` 上的注册只对该 agent 可见、随 agent 销毁回收；这使“每个会话不同能力集”成为可能，而不需要分叉进程。
4. **配置层叠**：profile/bundle/patch 把“装什么插件”变成数据，而不是代码分支。
5. **类型合并**：`declare module` 声明合并让插件扩展事件/内容块/结束原因等联合类型，同时保持编译期穷举。

**代价**：Cordis 的学习曲线陡峭；调试需要理解 fiber/effect 的生命周期；“一切皆插件”意味着最小可用系统也有几十个包，启动与依赖解析成本高。

**服务可用性谓词**：`Service` 构造函数把 `this[symbols.check]` 传给 `ctx.reflect.provide`；`ReflectService.provide(name,value,check)` 把 check 存进 Impl；`Fiber._checkImpl` 对每个 inject 服务执行 `impl.check`，返回 false 或抛错时从该 fiber 的 `_store` 删除该服务，使依赖它的 fiber 进入 PENDING。也就是说 provider 可以已注册但按运行时条件不可用，服务注入会重新进入等待。

### 3.2 组合与启动

**profile**：Harness home 中的命名组合，列出 bundle 栈、out-of-tree 插件与用户 `cordis.patch.yml`。模板：`web`、`headless`、`sdk`、`sdk-minimal`、`acp`。

**bundle**：Cordis config rows 及其挂载代码的分发格式，确保它插入的内容仍可被上层 patch。每个 bundle 在 `package.json` 的 `dsh` 字段声明：`dsh.profile` 列出 profile 的 bundle，`dsh.bundle` 指向 bundle 的 patch 文件。

**组合层叠**（从低到高）：

```text
空 entry 列表
→ profile 的有序 bundles（bundle 内 patch 文件顺序）
→ profile 自身的 cordis.patch.yml
→ $DSH_HOME/cordis.patch.yml（home patch）
→ --patch 覆盖（argv 顺序）
→ telemetry disable patch（最后）
```

patch 按行 id 定位：替换整行 config，或插入新行。`preset` patch 在某个声明的 `config.plugins` 内应用同样优先级。

**dsh-base** 是 `web`/`headless`/`sdk`/`acp` 的共享第一层：模型适配器、工具、持久化、沙箱与审批策略、设置、凭据、遥测。`dsh-web-app` 增加浏览器应用；`dsh-headless` 增加一次性 runner；`dsh-sdk-app` 增加 SDK JSON-RPC server；`dsh-acp-app` 增加 ACP server；`dsh-sdk-minimal` 是刻意的例外：一个 bundle 拥有完整显式 SDK 树，不应用 `dsh-base`。

**HMR**：YAML 控制 HMR——base 启用仅配置的 `dsh-hmr`；headless/SDK/ACP 禁用；sdk-minimal 不包含。profile patch 可覆盖默认值。

**启动器**：`dsh <profile>` 解析 profile、应用 patch、构建插件树、启动 Host；`dsh --profile web --dump-config` 打印实际启动的完整配置，任何行都可被用户 patch。

**插件管理**：base 包含 Plugin Manager（Web 与 agents 使用）；扩展安装走 `dsh plugin`；版本与兼容策略由 loaders/engines 校验。

**进程模型细节**：桌面端由 Electron 主进程启动 Desktop Host（Electron Node mode），Host 调用共享 CLI profile runner 与完整 Web 应用；窗口立即加载打包的 Web 资产，等待 boot injections 后在同一 document 激活客户端插件；Web 拥有 RPC 与流，桌面载体把本地页面接到已认证 Host；Node IPC 承载 boot injections、就绪、致命错误与关闭；桌面默认监听 OS 分配端口，profile 配置可覆盖。

## 4. 内核：agent-loop 的 turn / step 状态机

### 4.1 六个核心包

| 包 | 拥有 | `ctx` key |
|---|---|---|
| `core/session` | 只追加 `SessionEvent` 日志与内存 store | `ctx.sessions` |
| `core/system-prompt` | prompt section 与 tool schema 装配 | `ctx.systemPrompt` |
| `core/tools` | 作用域工具注册表与受守卫的执行管线 | `ctx.tools` |
| `core/agent` | `Agent` 接口、live registry、initiator scope、`agent/*` 事件 | `ctx.agents` |
| `core/agent-loop` | 实现 `Agent` 契约的默认 driver | `ctx.agentLoop` |
| `core/scope` | 按 agent 作用域注册的 primitive | 无（纯库） |

`scope/` 是唯一的非 service 包：无依赖的 `createScope/scopeOf/scopeTarget`，位于 `session/` 与 `system-prompt/` 之下以避免循环依赖。`agent-loop` 是 `Agent` 契约的唯一具体实现，放在 core 是因为它是默认产品循环；扩展插件依赖 `agent` 而不是 `agent-loop`，所以循环保持可替换。

### 4.2 Agent 与 AgentHandle

`Agent` 是 UI/hooks/orchestrator 面向的公共句柄（`packages/core/agent/src/types.ts`）：

```ts
interface Agent {
  readonly id: SessionId
  readonly options: AgentOptions
  readonly session: Session
  readonly model: Model
  readonly inbox: Inbox
  readonly status: 'idle' | 'running'
  readonly ctx: Context

  cancel(cause: AgentCancelCause, options?: CancelOptions): void
  whenIdle(): Promise<void>
  runMaintenance<T>(task: (signal: AbortSignal) => Promise<T>): Promise<T>
  send(message: UserMessage, target: InboxTarget, wakeup: boolean): void
  followup(message: UserMessage): void
  steer(message: UserMessage): void
  inject(message: UserMessage): void
}
```

- `followup`：排一个普通后续 turn，并唤醒 driver；该消息成为自己 turn 的唯一普通消息。
- `steer`：提交给最近的 step 边界；空闲 driver 会开启 turn，运行中的 driver 在下一个 step 边界消费。
- `inject`：把模型可见上下文排到下一个 pre-step，但不唤醒 driver；空闲时保持 pending。
- `cancel(cause)`：清空排队/steering（除非 `keepInbox`）并 abort 当前 turn 或 between-turn task；第一个 cause 胜出；无活动时是 no-op。
- `whenIdle()`：等待整个 agent 活动达到静止（不识别某条消息的结算）。
- `runMaintenance()`：在真正空闲阶段跑一次非 turn 维护任务。

`Inbox` 是两条有序 pending 消息列表：`nextTurn` 与 `nextStep`；操作 `clear/append/prepend/replace/remove/splice`，每次变更都记录 durable `agent/inbox/spliced` 事件；`agent/inbox/inserted|claimed|discarded` 是 live 通知。`MessageId` 是唯一身份；重复 id 被拒绝。

`AgentCancelCause`：`user`、`parent`、`hook{reason}`、`disposed`。durable `turn/end` 记录为 `{ kind:'aborted', reason: TurnEndCancelCause }`。

具体实现是 `dsh-agent-loop` 的 `ReactLoopAgent`：它把 turn/step 实现为 **idle / maintenance / running 三态状态机**。turn/start 后领取 inbox 批次、捕获 `ModelSelection`、`tools.resolve` 做步级准入、`systemPrompt.assemble` 组装前缀，经 `agent/pre-step` 瀑布裁决 `reject/enter`；随后 `step/start`、`agent/request` 调整控制、`llm.prepareCall` 绑定 adapter，提交 `systemUpdates` 与用户消息，由 `deriveMessages()` 冻结请求并流式产出 `assistant/message` 或 `assistant/attempt`；再经 tools 三级瀑布执行工具批次，`step/end` 与 `turn/end` 收束。所有模型可见事实必须先入日志（Model-visible means logged），fork/resume/compaction 全部从同一日志派生，重试只发生在 `agent/request-error` 这一 durable 边界。

### 4.3 turn 流程

一个 **step** = 一次模型请求 + 它调用的工具；一个 **turn** = 零或多个 step，在第一条输入被 claim 前开启，在没有任何欠账时关闭。

```text
turn/start
  claim next-step input plus one queued message
  snapshot Session model selection; assemble prompt sections + step-admitted tool schemas
  -> agent/pre-step; project runtime context at fallback
                                     reject | enter(messages, startsRequestSeries?)
     reject, or a first enter rewritten empty -> close the turn with no step
     step/start
     agent/request -> prepareCall (cancellation commits neither system nor users)
     commit system/message updates; rebuild the system head after compaction
     append entered messages as user/message; reconcile retained runtime context
     log request/header and request/context as needed
     derive and freeze model history from the log
     stream the bound prepared call -> llm/stream -> agent/assistant-stream start
       agent/assistant-stream chunk*
       assistant/message | assistant/attempt -> agent/assistant-stream end
     tool/call* -> tools/pre-execute -> tools/execute -> tools/post-execute -> tool/result*
     step/end
     tools owe another request, or next-step input arrived -> claim -> next step
  -> agent/turn-stopping
turn/end
```

要点：

- `turn/*`、`step/*`、`system/message`、`user/message`、`assistant/message`、`assistant/attempt`、`tool/*` 是 durable session events；其余是 live 扩展点。
- `agent/assistant-stream` 发布进程内 start/chunk/end 帧；chunk 是瞬态的，durable settlement 走 `assistant/message` 或 `assistant/attempt`。
- `agent/pre-step`、`agent/request`、`llm/stream`、`tools/*` 是 waterfall（监听器必须调用 `next()` 委托）；`agent/turn-stopping` 是 serial 且没有 `next()`。
- `agent/pre-step` 的返回决定权威：`reject` 不开启 step；`enter` 提供完整消息批次；`startsRequestSeries` 声明新的 model-message series。
- `agent/request-error` 在失败 step 关闭后、turn 关闭前运行；监听器返回 `{ kind:'retry' }` 表示自己接管恢复，返回 `undefined` 保持失败终态。
- `agent/turn-stopping` 在“模型不再欠响应”时运行；监听器若反对，调用 `agent.steer(...)`，机器重读 inbox：有 fresh steering 就再跑一个 step，没有就关闭 turn。**数据决定结果**，监听器顺序不能改变结论。
- 失败的 step 会在日志中补记缺失的 `tool/result`。

### 4.4 生命周期与所有权

- 消费方通过 `ctx.agents.create()`（新建 session+agent）或 `resume()`（加载持久化会话）创建 agent；`AgentHandle` 的 `dispose()` 是能力：只有持有者能拆掉这个 agent。
- `CreateAgentOptions.setup` 在 scope 与 agent 对象存在后、发布前运行；此时可以注册 scoped 工具/提示词/变量；setup 注册，不驱动 agent。setup 失败/commit 抛错/owner dispose 会回滚事务、移除 session、保留已存储事件。
- `AgentFactory` 由循环注册到 registry；消费方只用 `ctx.agents`，不依赖具体循环包。
- `agent/created` 是 serial：所有监听器完成后 creation 才 resolve；抛错会失败 creation 并跳过后续监听器；AgentLoop 在监听器完成前持有排队输入。
- 关闭顺序：`AgentLoop` 先取消并等待活动工作，再释放资源；`agent/disposed` 在 driver 静止与 scoped 注册 unwind 之后、session detach 之前发出。

## 5. 会话模型：事件日志即真相

### 5.1 `SessionEventMap`

`Session` 是只追加的 `SessionEvent` 日志，是 agent 整个交互历史的唯一真相；LLM 消息历史由 `deriveMessages()` 从日志投影，绝不单独存储。

核心事件变体（按源码共 14 个，含 `developer/message`；`packages/core/session/src/types.ts`）：

| 事件 | 含义 |
|---|---|
| `turn/start` `{ turn }` | 在 loop claim 排队输入或运行 pre-step 前开启 turn |
| `turn/end` `{ turn, reason }` | 用 `TurnEndReason` 关闭 turn；无 step 的 turn 没有 `step/start/end` |
| `step/start` `{ turn, step }` | 开启一个 step（一次模型调用 + 工具执行） |
| `step/end` | 关闭 step |
| `user/message` | 模型可见 surface 上的 user 角色消息：人类 prompt、`agent.inject()` 上下文、goal continuation；`source` 区分 |
| `developer/message` | 增量 session 变更（如 tool addition），带 `headerSeq` |
| `system/message` | 系统指令/通知；第一个 assembly 保留 node 0；后续 admission 独立追加；`source.reset` 替换已提交状态 |
| `assistant/message` | 一个 step 的完整 assistant 消息；内嵌精确 compact timed stream；带 usage；中断时 `interrupted: true` |
| `assistant/attempt` | 未提交 surface message 的一次模型尝试（失败/重试/取消/流错误）；内嵌 stream |
| `tool/call` | 模型请求一次工具调用：原始 `arguments` JSON 字符串、`callId` |
| `tool/result` | 工具完成结果：模型可见 message、可选 `error{name,code,reason}`、可选 `meta` |
| `request/header` | 下一次请求的完整 header（log-only）；`reason: initial/resume/change/series` |
| `request/context` | 路由元数据（provider/model/contextWindow/systemPromptUpdate），仅在变化时记录 |
| `session/end-seed` | fork 继承前缀与后续 live 工作的边界标记 |

`request/header` 让**每个请求都是日志的纯函数**：header 记录 call config（provider/model/effort/sampling）、adapter 默认值标记、assembled tool schemas；system prompt 不是 header 的一部分，而是 derived history（node 0 的 `system/message` 与后续系统节点）。这使“模型看到什么”可以完全从日志重建。

### 5.2 事件信封与 surface

```ts
type SessionEvent<T> = {
  type: K; seq: SessionSeq; time: number; data: SessionEventMap[K]
  ignorable?: true
} & (K extends SurfaceEventType
  ? { surfaceOp: SurfaceOp; sourceEventSeqs?: SessionSeq[] }
  : { surfaceOp?: never; sourceEventSeqs?: never })
```

- **`ignorable` 默认缺失即 required**：读者遇到不认识的、没有 `ignorable: true` 的事件，必须拒绝重建整个会话，而不是静默丢弃——因为未知必需事件可能改变后续解释。具体实现：`KNOWN_SESSION_EVENT_TYPES` 由脚本从本仓库全部 `SessionEventMap` 声明生成；persistence 的 `validateStoredEvents` 遇到不在集合中且未标 `ignorable` 的类型会拒绝解释整条日志（`SessionFormatUnsupportedError`，提示 likely written by a newer harness）；未知但 `ignorable` 的记录才作为不透明数据保留。surface 同样只对未知 `ignorable` 事件放行。
- **SurfaceEventType**：`system/message`、`developer/message`、`user/message`、`assistant/message`、`tool/result`。只有这些事件产生模型消息。
- **SurfaceOp**：`'append'` 或 `{ op:'replace', startSeq, endSeq }`。`replace` 遮蔽闭区间内的当前 surface 节点并插入新节点；所有被引用事件必须早于新事件；位置按 surface 顺序，不按 seq 数值。
- `assistant/message` 内嵌 provider stream，不能携带 `sourceEventSeqs`；其他 surface 事件可引用完整、非空、唯一的早期事件集合。

### 5.3 `deriveMessages()`

投影规则：

- `user/message` → 携带精确 `content` 的 user 消息；envelope 只是日志展示元数据。
- `assistant/message` → 带 provider/model 与可选 adapter replay state 的 assistant 消息；内嵌 stream 是 replay/usage/UI 证据，不是第二条消息；**空内容 assistant 会被跳过**（max-tokens 截断仍记录事件以保存 stream/usage，但不进入 provider transcript）。
- `tool/result` → 一等 tool-role 消息，携带结果内容与 tool-call identity。
- `user/message`（注入上下文，source 非 user）→ 按时间位置携带内容的 user 角色消息；typed source 命名生产者。
- 其他（`turn/*`、`step/*`、`assistant/attempt`、`llm/retry`）是结构性事件，不投影为消息。

`deriveMessages()` 是缓存的：纯尾部增长是 O(新节点)；replacement 或 message projection 会重建。返回的数组是每次新的快照，但 `Message` 对象共享且 deep-frozen——消费者无法通过投影修改日志。

**投影接缝（session projection）**：`ctx.sessionProjections` 订阅一次 `session/event`，把每个 committed event 折进每个注册的纯单元（框架驱动、领域计算；domain 不持有订阅，client 从不折叠事件）。单元是 `ProjectionDefinition{key, stateSchema, init, apply, wire?, stateVersion}`：`apply` 必须同步、state 必须是 plain JSON；不带事件兴趣的单元必须返回同一 state 引用（`Object.is` 零下游工作）。`snapshot(session)` 返回一致性切面 `{asOfSeq, values}`，`asOfSeq` 是最后一个所有值都反映的事件 seq；变更 feed 仅在 view 结果按 `Object.is` 变化时通知。投影缓存按 `stateVersion` 失效，并在 session 创建、`turn/end`、disposal 等强制点 checkpoint。

**插件拥有的消息投影**：内容修改插件用 `@messageProjection` 标记事件，并通过 `ctx.sessions.registerMessageProjection()` 注册纯定义；Session 在 commit 前验证完整 decision，应用不可变消息更新并推进 `contentGeneration`；卸载已使用的定义会阻止缓存读取。

### 5.4 TurnEndReason 与 fork

`TurnEndReasonMap`：`completed`、`aborted{reason}`、`blocked`、`error{failure}`、`max-tokens`、`interrupted`、`forked`。

- `max-tokens` 表示至少一个 step 达到输出上限，即使插件继续了 turn；截断事实优先于后续 continuation。
- `interrupted` 只由 crash recovery 合成（stored log 最后一个 turn 没有 `turn/end`）；loop 从不 live 发出。
- `forked` 只由 fork seed 构造合成（fork 边界处仍有 open turn）。
- Fork：`ctx.sessions.fork(source, boundary?, childSessionId?)` 接受 live Session 或 id，按 inclusive `SessionSeq` 选择源事件（默认当前最后事件），关闭 open tail 的 synthetic closers，创建独立 live session，deep-clone seed、`isSeeded: true`、精确 `inheritedEventCount`、继承 `cwd`，不设 `parentSession`。显式 boundary 可以是任何稳定 between-turn 位置；拒绝停在 open turn 内部的 prefix。

## 6. 持久化：句柄、代际与崩溃恢复

### 6.1 `SessionPersistence` 接缝

`ctx.sessionPersistence` 抽象服务：`create` / `open` / `stat` / `list`；`create` 与 `open` 返回每会话的 `SessionHandle`（`read` / `append` / `flush` / `close`），所有日志访问与单写者所有权都走句柄。

```ts
interface SessionHandle extends AsyncDisposable {
  readonly id: SessionId
  readonly header: SessionHeader
  readonly inheritedEventCount: SessionLogOffset
  readonly access: SessionAccess
  read(offset?, length?, options?): Promise<SessionHandleReadResult>
  append(events, options?): Promise<void>
  flush(options?): Promise<void>
  close(): Promise<void>
}
```

- **单写者**：同一 session 的 `open(id,'write')` 在已有 owner 时抛 `SessionAlreadyOwnedError`；read handle 可在他人持有写权时工作。
- **append 是 best-effort**：resolve 表示批次被接受、排序、对同后端实例的读取可见；只有 `flush` 承诺崩溃后仍存在。
- **freshness**：一旦 append/flush resolve，之后在同一后端实例上开始的任何读取都至少看到该前缀。
- **header 独立于日志**：`SessionHeader` 携带 format version、id、createdAt、cwd、parentSession、isSeeded、origin、delegationDepth、agentPreset；不进入 `SessionEventMap`，也不进入 `deriveMessages()`。

### 6.2 后端

- **JSONL**：每 session 一个只追加逻辑日志，默认以带校验和的 Zstandard 帧拼接存储，或按配置存原始行；crash-safe 原子 materialization、每批 fsync append、首次新 append 前截断 torn tail；`stat/list` 提供 `sizeBytes` 与 fs.stat 派生的 revision。
- **SQLite**：逻辑 JSON 事件存储，带索引 metadata 与 predecessor-linked Segments；每次写为一帧 JSON lines，默认 Zstd 压缩；可选导入现有 JSONL；单写者协调并发读者；`stat/list` 不导入历史。

### 6.3 崩溃恢复

- 日志 crashed mid-turn 时以 open `turn/start` + 无 `turn/end` 结束。Persistence **不**截断或修复——一个 turn 可能很大（多 step、大工具输出），这些事件在崩溃前已 durable append。它返回物理有效的连续日志；只有 torn physical tail 的未完成片段被丢弃（JSONL 后端会部分解码 torn Zstd 帧，并把恢复出的完整记录重写）。
- 修复是读者责任：resume（agent-loop）通过 write handle 读取 stored log，计算 `interruptedTurnClosers`——缺失工具错误、任何 open `step/end`、合成 `turn/end{kind:'interrupted'}`——作为普通批次 append，然后发布 Session。
- 修复只在写所有权下进行；只读观察（session-query）在内存中平衡同一 cold log，不写回。

### 6.4 格式代际与迁移

- JSONL v0 使用 `session.jsonl[.zstd]`；v1 及以后使用小写 `session.vN.jsonl[.zstd]`；已提交的 generation 路径永不重命名、替换或删除。
- `stat`/`list` 只读 header，选择数值最高的 canonical generation，翻译支持的历史 header，不加载事件、不发布 successor。
- stored-session `open` 选择同一 generation；拒绝未来版本；或一次性解码并组合静态相邻迁移链，返回验证后的当前逻辑事件。
- 读 open 使用内存结果，不发布 successor；写 open 先编码、验证、独占发布最终版本命名的 successor，再返回可写句柄。
- 每个相邻迁移包只负责一个 `vN -> vN+1` step；`dsh-session-persistence-jsonl` 拥有物理 framing、压缩、generation 选择与独占发布。

## 7. 工具系统：从定义到受守卫执行

### 7.1 `ToolDefinition`

```ts
interface ToolDefinition extends ToolSchema {
  readonly output: ToolOutputDefinition
  execute(args: unknown, exec: ToolRunContext): Promise<unknown>
  projectContent?(exec, result): ContentBlock[] | undefined
  finalizeContent?(exec, result): ContentBlock[] | undefined
  timeoutMs?: number
  isConcurrencySafe?(args: unknown): boolean
  presentCall?(args: unknown): ToolCallView | undefined
  presentResult?(args, result): ToolResultView | undefined
}
```

- `output: { schema, render(args, value), presentationMeta?(args, value) }` 是强制的 canonical 输出契约；`render` 是纯投影，把经过验证的 canonical value 转为 Native/model 内容。
- `execute` 只返回 canonical lossless-JSON value；参数是不可变快照；异步工作必须观察或转发 `exec.signal`，并在自己拥有的工作静止后才 settle。
- `projectContent` 在 post-execute 策略前安装执行准备内容；策略替换仍然权威。
- `finalizeContent` 是同步 last-mile 内容变换：每个 normalized outcome（包括绕过 post-execute 的管线失败）恰好调用一次；必须 total 且不抛错。
- `timeoutMs` 是协作式预算，由 `tool-call-timeout-policy`（`tools/execute` wrapper）执行；声明它等于断言该工具会把 `exec.signal` 转发给可静止的实现。
- `isConcurrencySafe` 只有返回**严格的 `true`** 才加入并行组；省略、异常、非 true 都是独占。
- `presentCall` / `presentResult` 返回 provider 中立的 `card` 渲染意图：`generic`、`terminal`、`diff`、`search`、`read`、`web`；UI 桥接层把它们投影为自己的视图。

`defineTool` 是作者面向的 DSL：`parameters` 与 `output` 用统一 JSON-value schema DSL（`ValueSchemaSpec`），推断 `InferArgs` 与 `InferValue`（精确到 16 层容器，之后退化为 `JsonValue`）；运行时验证完整 schema；参数不匹配抛 `ToolArgsError(INVALID_ARGS)`，输出不匹配抛 `ToolOutputError(INVALID_TOOL_OUTPUT)`。

### 7.2 作用域与条件激活

- **注册**：`ctx.tools.register(definition, options)` 注册到全局或调用 agent 的 scope；scoped 工具遮蔽同名全局；同一层重复与保留名 `run_code` 失败。
- **限制**：`ctx.tools.restrict({allow?, deny?})` 过滤继承来的全局工具；多个限制取交集；scope 自己的注册不受影响（被委派的子代理保留自己应答的工具）。
- **条件激活**：registration 可带 `when(context)`；AgentLoop 每个 proposed step 调一次 `ctx.tools.resolve(context)`，返回集决定该 step 的工具声明、执行器分区与批次内每个调用（包括 PTC 子调用）。同名替换或新限制会阻止未开始的调用使用已激活的注册；step 批次结算后 `dispose()`。
- **模型可见 schema**：`schemas()` 用显式 allowlist 构造 `ToolSchema[]`，`output/execute/projectContent/finalizeContent/timeoutMs/isConcurrencySafe/presentCall/presentResult` 永不泄漏到模型请求。

### 7.3 执行器与批次

`ctx.tools.execute()` 把完整原始模型调用批次交给最近的 scoped executor：

```ts
interface ToolExecutor {
  readonly sections?: readonly ToolPromptSection[]
  describe(tools): ToolModelInput
  execute(input: ToolBatchInput): Promise<ToolBatchResult>
}
```

- `ToolBatchInput`：`calls`、`signal`、可选 `maxParallelToolCalls`、可选 `agent`、可选 `toolSet`、可选 `log{turn,step}`。
- `ToolBatchResult`：`results`（按输入顺序，含 abort 时的 skipped）、`additionalContexts`（下一 step 的 user 消息）、`concluded`。
- 内置执行器拥有 raw batch parsing、调度、取消、Session call/result 日志；自定义执行器只需实现 describe/execute。
- **两种执行器**：`tool-executor-native`（模型直接调用工具）与 `tool-executor-ptc`（programmatic tool calling：模型写代码，代码里调用工具）。PTC 的 `run_code` 是保留传输名；子调用带 parent token，记录 `tool/ptc-dispatch`，拒绝以 binding rejection 返回，且不带 `additionalContexts` 以保持 call/result 邻接。
- **作用域选择**：`ctx.tools.setExecutor()` 每个 scope 只允许一个 executor（root 或 scope 链上最近的一层）；`selectExecutor` 从 `scopeChainOf(scope)` 由近到远取第一个 record，root 是部署默认；卸载后 `record.executor` 置 `undefined` 而不是删除 record，使该 scope 保持不可用、不会静默落到别的 executor；已接受批次在 dispatch 时选定的 executor 上结算，即使它随后卸载。

### 7.4 受守卫执行管线

```mermaid
flowchart TD
  model["assistant 消息含 tool-call 块"] --> toolCall["Session event: tool/call（执行前记录）"]
  toolCall --> presentCall["UI pending card presentCall(args)"]
  toolCall --> pre["tools/pre-execute waterfall<br/>hooks / permission / sandbox"]
  pre -->|allow| guards["注册的单调 guard：deny 或 abstain"]
  guards -->|allow| around["tools/execute waterfall<br/>timeout / retry / metrics"]
  guards -->|deny| denied["denied / approval refused：跳过工具体"]
  pre -->|deny| denied
  pre -->|ask| approval["ctx.approval 一次性审批<br/>缺失或无法回答 → deny"]
  approval -->|allowed-once| guards
  around --> toolBody["工具 execute() 体"]
  toolBody --> fsGate["fs/write-intent 或 fs/edit-intent<br/>仅 tool-fs 变更"]
  toolBody --> project["projectContent 执行准备内容"]
  project --> post["tools/post-execute<br/>accept / block / replace / add context"]
  post --> finalize["finalizeContent 最后内容不变量"]
  finalize --> final["tools/result 同步通知<br/>冻结的权威结果"]
  final --> toolResult["Session event: tool/result"]
```

- **`PreToolDecision`**：`allow` / `deny{reason,info?}` / `cancel` / `ask{reason?,displayReason?}`。只有 approval 返回 `allowed-once` 才继续；缺失审批通道或服务、agent-less 请求都变成 deny。
- **单调 `ToolGuard`**：返回 reason 或 `ToolGuardDenial` 表示拒绝，返回 `undefined` 表示保持现状；**没有 allow 返回值**，所以监听器顺序不能把拒绝翻回允许。
- **`PostToolDecision`**：`accept{content?|value?, additionalContexts?}` 或 `block{feedback,info?,additionalContexts?}`。content replacement 保留 canonical value 与 metadata；value replacement 重新验证并重算 content/metadata；block 把 value 移除，变成带纠正反馈的 `isError`。content replacement 是展示策略，不是保密策略——要隐藏程序值必须 block 或替换 value。
- **错误身份**：`ToolErrorInfo{name, code, reason?}`；`ToolNotFoundError → UNKNOWN_TOOL`；`ToolContextUnavailableError → TOOL_CONTEXT_UNAVAILABLE`；审批拒绝 `ApprovalError` + `APPROVAL_REJECTED|APPROVAL_CANCELLED|APPROVAL_UNAVAILABLE`；取消 `AbortError` + `ABORTED|ABORTED_BEFORE_DISPATCH`；超时 `TOOL_TIMEOUT`。
- **`tools/result`** 接收冻结的 lossless-JSON 结果；监听器不能变换，失败被包含。

## 8. LLM 层：一套词汇表驱动所有适配器

### 8.1 内容块与消息

`ContentBlockMap`（merge-extensible）：`text`、`reasoning`、`image`、`file`、`tool-call`、`tool-addition`、`tool-removal`。工具结果是一等 `ToolResultMessage`（带 `toolCallId`、`content`、可选 `isError`），不是内容块。

`Message` 按 `role` 判别；assistant 消息携带 `AssistantProviderMetadata{provider, model, replayState?}`。`MessageSourceMap`：`user`、`model`、`tool`、`system-prompt`；`MessageSource.kind` 回答“谁产生”，可选 `form` 回答“是什么类型的信息”——`instructions`、`catalog`、`snapshot`、`notice`、`relay`、`recall`。这个“生产者 × 形式”两轴设计让 UI 可以只根据语义决定展示，而不绑定具体生产者。

### 8.2 `StreamChunk` 协议

```ts
type StreamChunk =
  | { type:'block-start'; index; blockType }
  | { type:'text-delta'; index; text }
  | { type:'reasoning-delta'; index; text }
  | { type:'tool-call-delta'; index; id; name?; argumentsDelta }
  | { type:'block-end'; index; block: ContentBlock }
  | { type:'usage'; usage: TokenUsage }
  | { type:'finish'; reason: FinishReason; replayState?: ReplayEnvelope }
```

**封闭联合**：`switch` 以 `assertNever` 结束，新增变体会让所有消费者编译失败。

**适配器契约**（必须遵守）：

1. `usage` 在 `finish` 之前，`finish` 之后无任何 chunk。
2. 工具参数端到端保持原始 JSON 字符串；provider 返回对象时在 `block-end` 重新 stringify。
3. 两条合法错误路径：throw（传输/协议错误）或 `finish{kind:'error'|'aborted', failure}`（provider in-band 错误）；统一 `LlmFailure`。
4. 一次适配器调用 = 一次 provider attempt；适配器禁用库级重试，恢复在 agent 层开新 turn。
5. provider stall 在传输层有界：两个远程适配器的 `streamIdleTimeoutMs` 默认 5 分钟；watchdog 只在 iterator `next()` 未决时武装。
6. 上下文溢出有唯一 canonical code：`CONTEXT_WINDOW_EXCEEDED`；消费者按 code 路由，不解析 provider 文本。
7. 空完成是可重试错误：终端 `stop` 没有任何内容块 → `finish{kind:'error', code:'EMPTY_RESPONSE'}`，默认重试。
8. 每个 provider HTTP 请求带 app attribution header；`APP_IDENTITY` 只含公开产品事实，不含 secrets/paths/session id。
9. replay state 为适配器私有、其**切分**是共享词汇：response 级 metadata + 可选 per-block entries；assembly 丢块时同步丢 entry，保证 stored metadata 始终描述 stored content。

### 8.3 `BlockAssembler` 与 compact stream

`BlockAssembler` 是唯一共享实现：把 `StreamChunk` 流折回 `ContentBlock[]`、usage、finish reason 与 replay state。一个 keep/drop 决策同时覆盖内容与 metadata：`max-tokens` finish 会丢弃所有工具调用（截断调用不安全），并在相同位置裁剪 replay envelope 的 per-block entry。

`AssistantStreamAccumulator` 把每个 chunk 与原始时间戳配对，生成 `AssistantStreamRecord[]`：同块连续 text/reasoning/tool-arg delta 合成一条记录（保留 time0、精确时间间隙、每个原始 delta 的数组项）；其他 chunk 保持带时间戳的 raw record。`assistant/message` 与 `assistant/attempt` 内嵌这个 compact stream；`expandAssistantStream()` 严格校验后还原精确时序。

### 8.4 请求与适配器

`GenerateOptions` 是完全装配的请求：provider、model、reasoningEffort、messages、可选 system（仅 one-shot）、tools、toolHistory、temperature、maxTokens、stop、signal、sessionId、purpose。

- 循环构建的请求把 derived history 放在 `messages`，system 字段不设；system prompt 是 `system/message` 节点。
- `EpochHeader` 记录 call config、adapter 默认值标记、assembled tool schemas；`request/header` + derived history 使请求可从日志重建。**每个 attempt 还会重投影运行时上下文**：agent-loop 调 `systemPrompt.refreshContext(assembly, ...)`，再用 `RuntimeContextProjection.project(sections)` 生成候选 user 消息；`project` 只在 sections 与已保留快照 `deepEqualJson` 不同时返回消息，首次无快照且无内容时不发；后续快照声明替换早前版本（包括 compaction summary 中的版本）。这使重试、压缩后的下一次 attempt 都能看到最新运行时上下文。
- `systemPromptUpdate: 'in-history'` 声明适配器原生支持会话中途的系统更新；否则适配器用自己的 prompt/reminder 形式表示。
- `ToolUpdate` 可为 `in-history` 或 `addition-only`；`GenerateOptions.toolHistory` 携带初始 tools 与有序 updates，每个 update 把 developer `messageId` 绑定到历史上解析的 additions。
- 适配器注册返回 `AdapterRegistrationHandle`：disposer + 原子 `replace(providers)`；空数组合法（设置清空但保持注册），空初始注册非法。
- `resolveCallConfig()` 在最终适配器边界materialize 默认 maxTokens、验证并 materialize reasoning；direct 调用不能绕过。
- `PreparedLlmCall` 把 config、retryPolicy、context、inputModalities、systemPromptUpdate、toolUpdate、adapterDefaults 绑定在一起，使 loop 在模型解析、durable header 记录与 dispatch 之间保持同一注册。
- `ResolvedRetryPolicy`：normal（有限 maxRetries/retryableCodes/initialDelay/maxDelay/jitterRatio）或 always（无有限上限）；省略默认 normal 5 次。
- **provider 缓存能力位**：适配器可声明 `supportsLongCacheRetention`、`supportsCacheControlOnTools` 等 cache_control 能力（`docs/config-catalog.md`）。dsh 的缓存策略主要落在 provider 层；CC 则把缓存稳定做到工具池排序、系统提示词分段与 beta latch 层——这是两家缓存哲学的差异。
- `TokenUsage` 计数**不相交**：inputTokens 是未缓存输入；cacheRead/cacheWrite 分开；billed input = 三者之和；适配器把 provider 的合并 prompt total 减回去。

### 8.5 DeepSeek 官方扩展

`ctx.deepseekLlmApiExtensions` 是 provider-specific 的 additive 顶层字段注册表：contributor 用 `register(field, provider)` 认领字段；adapter 在序列化 base body 后调用 `prepare(request)` 合并，2xx 后运行 `accept()` 事务。已发布的字段包括 `dsh_session_log`（无损增量 canonical log 后缀）与 `dsh_plugin_packages`（完整活跃 Loader-backed 包集合）。这些字段不进入模型消息，也不出现在 pi-ai 适配器路径。

## 9. 系统提示词：协作式装配

`ctx.systemPrompt` 是 prompt 输入的注册表：

- **`PromptSection`**：`name`、`order`（升序拼接；相同 order 按 code-unit 名称序）、`text`（静态或按 assembly 求值的函数）、`interpolate`（默认 true）、`complete`（该贡献是完整系统提示词；still 跑协作 waterfall，然后恢复该 section 为唯一 section；多于一个 effective complete section 使 assembly 失败）、`replacement`（变更前通知）、`retirement`（无可见注册残留时发给曾接纳该 name 的 Session 的退役通知）。
- **作用域**：最近 scope 赢得 name；同 scope 内最新 live 注册胜出；Cordis disposal 移除注册；retirement 仅在 committed name 无剩余可见注册时被接纳。
- **`PromptContext`**：动态模型上下文，作为 durable user-role 快照；assembly 解析并排序，agent-loop 在 retained model history 之后记录完整当前快照（仅在变化或 compaction 移除时）。
- **工具提供者**：`ctx.systemPrompt.tools(provider)` 每次 assembly 求值，返回该 assembly 可见的 `ToolSchema[]` 与 pre-restriction `knownNames`。
- **变量**：`ctx.systemPrompt.variable(name, provider)`；scoped 值遮蔽 global；`[a-z][a-z0-9_]*` 名称。
- **assembly**：聚合 global+scoped providers、detach tool parameters、规范排序，然后跑 `system-prompt/assemble` waterfall；返回 `PromptPresentation` 与 `systemUpdates()`。
- **system updates**：普通 delta 追加；rebuild 清空后续 system 节点，然后用完整 prompt 替换头部。比较使用捕获的 source state 与该 Session 在调用时已提交的文本。compaction 之后的下一次模型尝试提交一次完整 reset 作为后续比较的基线。
- **`complete` section 的语义**：assembly 仍跑协作 waterfall（工具/上下文/变量可解析），然后把该 section 恢复为唯一 prompt section；这允许“部署完全接管系统提示词”而不破坏工具装配。

## 10. 能力接缝与策略层

### 10.1 seam 三元组

一个 **seam** 是可替换能力，含三个角色：

- **Service Definition**：拥有 `ctx.<key>` 与词汇类型的 Cordis `Service`——抽象类（如 `ShellExecutor`）或具体注册表（如 `WebRuntime`），**绝不是 TypeScript `interface`**。
- **Service Provider**：实现该服务的一个或多个包。
- **Consumer**：注入该服务的消费者，通常是面向模型的工具。

canonical 例子：`packages/shell` 的 `dsh-shell`（Definition）、`dsh-bash-local` / `dsh-bash-sandbox`（Providers）、`dsh-tool-bash`（Consumer）。角色通常分属不同包（独立演进），但一个包也可拥有多个角色（如 `dsh-user-approval` 同时拥有审批 seam 的 Definition 与具体实现）。

**seam 的威力**：文件系统与子进程 provider 共享同一个执行世界——把二者指向远程沙箱，Bash、PTY、LSP 会一起迁移，无需 provider 分叉。子代理 provider 同样可以从“新子 agent”到“另一个产品中的委派 turn”任意变化。

### 10.2 沙箱与审批

- **沙箱**（`ctx.sandbox`）：沙箱**只治理文件效应**，模式为 `read-only` / `workspace-write` / `danger-full-access`（只有前两个能发给 provider；`danger-full-access` 直接 spawn 原 argv，不调用 `ctx.sandbox`）。`ctx.sandboxPolicy` 按“approved explicit mode > session 的 `sandbox/mode` 事件 > 部署默认”解析 mode 与 workspace root；provider 的 `confine(argv, policy)` 返回 `ConfinedArgv{argv, enforcement, denialSignatures, runnerFailureRules}`。`enforcement` 是报告事实（`full` / `partial`，如旧 Landlock ABI 或 Windows ACL 的已知缺口）；`denialSignatures` 是该后端自己的拒绝方言（bwrap 的 EROFS、Landlock 的 EACCES、Seatbelt 的 EPERM），`runnerFailureRules` 用来区分“沙箱 runner 在命令执行前失败”与“沙箱正常工作但拒绝了文件操作”。**静默地无沙箱 passthrough 永远不合法**；无可用后端时以 `SANDBOX_UNAVAILABLE` fail-closed。
- **审批**（`ctx.approval`）：一次性用户审批 seam；`ApprovalOutcome` 是封闭枚举 `allowed-once / rejected / cancelled / unavailable`，**只有 `allowed-once` 是授权**；缺失、非 owner、抛错或不合规的 answerer 一律归为 `unavailable`（fail-closed）。per-session 策略为 `ask | never`：`never` 在派发 answerer 之前就确定返回 `rejected`。每次 `request` 要求 session 处于 open turn，并 append `approval/asked` + `approval/decided` 的 log-only 审计对。工具管线中的 `ask` 只有 `allowed-once` 才继续。
- **permission-presets**：把两个独立执行旋钮——sandbox mode（`sandbox/mode`）与 approval policy（`approval/policy`）——打包成命名 preset；默认表含 `workspace-write`（workspace-write + ask）与 `danger-full-access`（danger-full-access + never）；`custom` 与 `auto` 是保留名，`custom` 只派生、不可选。切换先 append `permission/preset`（log-only），再通过各自的 setter 写两个旋钮；重复选择当前 preset 不产生事件。
- **plan mode**：log-only `plan/mode` 状态、pending-selection flush、`PlanModeConfig`、`exit_plan_mode` 审查弧。

### 10.3 执行世界

| Seam | Definition | 说明 |
|---|---|---|
| filesystem | `ctx.fs` | `FsTarget`、read/write/edit 结果、observed-file state、`FsErrorCode`；`fs/write-intent`、`fs/edit-intent`、`fs/observed` 事件 |
| shell | `ctx.shell` | `ShellExecRequest/Spec`、`ShellRunResult`、后台 `ShellProcess` 句柄；本地 provider 通过 `ctx.subprocess` spawn |
| subprocess | `ctx.subprocess` | 完全显式 `SubprocessSpawnSpec`、offset-based output readers、未分类 `SubprocessOutcome`、`DSH_*` 环境词汇 |
| ssh | `ctx.ssh` | POSIX SSH 连接与远程 filesystem/subprocess/sandbox provider |
| terminal | `ctx.terminals` | 持久终端 id、backend/session 契约、send readiness、bounded reads、owner-visible snapshots |
| lsp | `ctx.lsp` | `LspQueryRequest/Result`、`LspProvider`/`Service`、四操作、`LspError` |
| web | `ctx.web` | `WebSearchRequest/Result`、`WebFetchRequest/Result`、`WebFetchBody`、provider availability、`WebError`。注：v0.2.1-rc.2 移除了 `web_fetch` 的私网阻断，改由代理/策略/组合负责（`docs/upgrade-guide/v0.2.1-rc.2/web-fetch-private-destinations/guide.md`）；AOX 应把网络 egress 作为独立策略维度 |
| spill | `ctx.spill` | 大文本溢出存储：`SaveTextSpill`、`SpillOwner`/`SpillSource`、`SpillRef`、branded `SpillLocator` |

### 10.4 技能、压缩、子代理、团队

- **skills**（`ctx.skill`）：发现优先级、`SkillSummary`/`SkillDefinition`、会话前缀目录（session-prefix catalog）、模型面向的 `skill` 加载。这是“按会话前缀逐步揭示技能”的机制，避免一次性把全部技能塞进上下文。
- **compaction**（`ctx.compaction`）：`compaction/*` 三个 log-only 事件（start/summary/end）构成锁；`CompactionResult` 携带 summary、shadowedRange、shadowedSeqs、token 数；`compactIfNeeded(agent, trigger, signal)`、`compactNow`、`compactRegion`；`compaction-basic` 是默认 provider；可选 `toolResultPruner` 先做确定性 head/middle/tail 裁剪；`compaction-image-offload` 用 `image/offload` 事件卸载旧图片。
- **subagent**（`ctx.subagents`）：named provider 注册表；`SubagentStartRequest/Result/Run`；启动时 vs 运行时能力切分；`dsh-subagent-in-process`、fork、another-product 等 provider。
- **agent-team**：为根 Session 启用时增加 task policy 与共享 task board；任务 DAG、所有权、团队模式。
- **goal**：持久完成目标（active/paused/blocked/complete），goal round 通过 `agent/*` 继续；Ralph loop 是 fresh-agent workflow，不是 goal。
- **jobs**：品牌化 `JobId`、producer 契约、consumer view、`ctx.jobs` 服务；`job_*` 工具读取/停止后台任务。
- **schedule**：Host-owned reminder 记录、durable transitions、active/ended views、普通会话投递。
- **workflow**：`WorkflowStartRequest`、`WorkflowMeta`、`WorkflowRun/Result`、`workflow/*` 事件；Ralph loop 由 workflow + subagent primitives 组合。
- **ptc-runtime**：`PtcRunRequest/Result`、binding namespaces、captured logs、`PtcRunFailure` 分类。
- **user-questions / approval / deliverables / attachment / session-title / feedback**：分别是 UI 提问 seam、一次性审批、`PresentedFile` / `WorkspaceChangesSummary`、图片身份与 `AttachmentStore`、durable title 快照、per-message feedback。
- **session-reference**：跨会话引用与快照准备（`SessionReferenceInput`/`Candidate`、prepared message context、稳定错误分类），用于把另一个会话的内容以受控形式引入当前上下文。
- **settings / storage**：`ctx.settings` 按 profile entry 投影配置表单；`config-editor` 经 Cordis patch 持久化（revision、secret 脱敏）；`ctx.storage` / `storage-domain` 提供非会话存储域（JSON/SQLite backend、`domain/changed` 事件）。

### 10.5 扩展点地图（官方）

`architecture.md` 给出“新行为挂哪里”的表，几乎覆盖所有维度：

| 目标 | 机制 |
|---|---|
| 加模型 provider | 在 `ctx.llm` 注册 adapter |
| 加模型可见能力 | 在 `ctx.tools` 注册；schema 自动进入 prompt assembly |
| 给单个 session 不同能力集 | 组 agent preset；service row 需要 `isolate` realm |
| 加 shell 执行 | 注册 `ctx.shell` backend；本地走 `ctx.subprocess` |
| 加持久终端 | 注册 `ctx.terminals` backend + `dsh-tool-terminal` |
| 加人类命令 | 在 `ctx.commands` 注册；不经过模型 turn |
| 管理后台任务 | 注册 `ctx.jobs`；`job_*` 工具读取/停止 |
| 外部 webhook 启 Session | 注册可信规则到 `ctx.webhookRuntime` 并挂 provider adapter |
| 加文件系统访问/策略 | 注册 `ctx.fs` provider 或监听 `fs/*` |
| 限制 spawn 进程 | 用 `ctx.sandbox` backend；消费者包装 argv |
| 拦截请求/工具/turn | 用 `agent/*` 或 `tools/*` 事件；`agent/turn-stopping` 停止 turn |
| 加模型面向上下文 | 调 `agent.inject()`，在下一个 admitted request 落地 |
| 加 UI/编辑器集成 | 驱动 `ctx.agents` 并从 `session/event` 渲染 |
| 加 Web Chat 节点 | 注册 `ConversationNodeDefinition` + keyed renderer |
| 加 durable session state | 扩展 `SessionEventMap`；从日志重放 |
| 生成 session 标题 | 注册唯一的 `ctx.sessionTitle` provider |
| 同会话目标管理 | 用 `ctx.goals`，通过 `agent/*` 继续 |
| 在 turn 边界 fork | `ctx.agents.create({sessionId, source, inheritedEventCount, meta:{isSeeded:true}})` |
| 换 session 存储后端 | 实现 `SessionPersistence`（create/open/stat/list/export） |
| 把注册限制到单 agent | 用该 agent 的 `agent.ctx` |

## 11. 多代理与团队

### 11.1 统一的子代理激活 API

`ctx.subagents`（SubagentRuntime）管理本地会话与外部执行：

- **激活请求**：`SubagentActivationSpec` 携带 `provider`、`label`、可选 `name`（1–32 小写字母/数字/连字符，以字母开头，不能叫 `lead`）、可选 `childId`、取消 `signal`、`delivery: parent | caller`。`parent` 投递会通知模型并把子代理放入父目录；`caller` 只返回结果。
- **能力旗标**：`SubagentCapabilities{agentOptions, agentPreset, outputSchema, depthLimit}`；manager 在准备本地子代理或启动外部执行前逐项校验。
- **两类 provider**：
  - **本地 continuable**（`prepareContinuable`）：provider 只贡献“是否用父历史 seed”的 detached creation input；manager 拥有身份预留、组合、Agent 创建、prompt 投递、cold resume、所有权与销毁。`subagent-spawn-in-process` 与 `subagent-fork-in-process` 属于这类。
  - **外部执行**（`start`）：provider 返回一个 `SubagentRun{id, result, dispose}`，执行一次后结束，不接受后续消息。`subagent-codex`、`subagent-claude-code`、`subagent-acp`、`subagent-dsh-sdk` 属于这类。
- **生命周期**：`SubagentActivation` 的 `dispose()` 只作用于本次激活，不作用于后续 resume；结果在资源释放与完成通知后结算；清理失败单独报告，不替换已捕获结果。
- **命名**：Session id 仍是路由/授权/持久化/任务所有权的唯一执行身份；名字只是模型面向引用。根叫 `lead`，后代的名字是斜杠分隔路径；`resolveName()` 只解析身份，不授予权限。
- **消息**：`sendMessage` 要求精确的 live sender 与同一根树内的目标 Session id；运行中目标收到 Steer；只有目标缺席时才 cold resume；外部执行拒绝后续消息。跨代理消息的 source 是 `agent-message`（form `relay`），而运行时对子代理结算的说明是 `subagent-settled`（form `notice`）——两者刻意分开，避免把“子代理没说过的话”记到它头上。
- **中断**：`SubagentInterruptAuthority` 是 `user`（受信 Host 操作）或 `ancestor`（携带目标创建祖先中的精确 live Agent）。
- **结果**：`SubagentResult{output, structured?, diagnostic?, stopReason}`；`stopReason` 是 merge-extensible 的 `completed/aborted/error/max-tokens/refusal`，与 turn 结束词汇对齐，便于工具层把非 completed 映射为 `isError`。

### 11.2 Agent Teams

- `TeamId` 品牌化根 `SessionId`；`TeamTaskId` 使用 `task-<n>`。
- **共享任务 DAG**：每个任务事件存完整快照；`revision` 是 CAS 值，每次 mutation +1；`blockedBy` 必须指向非删除任务且保持无环；`writeScopes` 是规范化后的**建议性**路径前缀，不是锁。
- 状态：`pending`（未开始/已释放）、`in_progress`（有 owner）、`completed`（满足 blockers）、`deleted`（保留 tombstone）。
- 只有根 Session 能 `setEnabled`；后代共享该模式。模式写入在等待持久化前生效；任务 mutation 在排队操作开始时检查当前模式。
- Web 通过 `SessionProjectionMap.agentTeam` 发布非删除任务视图；`failure` 报告第一个被拒绝的持久化 Team 记录。历史 roster 与 mailbox 记录不投影。

### 11.3 goal、Ralph 与 workflow

- **goal** 是同会话的持久目标（active/paused/blocked/complete），goal round 通过 `agent/*` 继续；它是状态，不是调度器或独立会话。
- **Ralph loop** 是“一次前台 fresh-agent workflow run toward an immutable objective”：每轮是新的 child session，不继承父对话，只靠共享工作区与 bounded handoff 传递状态；它是 workflow + subagent primitives 的组合策略，不是 agent-loop 模式。
- **workflow seam** 提供 workflow 事件与 run/result；`workflow-ptc` 把 PTC 与 workflow 组合。
- **LiveShare**：可选共享会话，嵌套 share 模式、fork 的 ceiling 与 durability、enforcement 安装；外部驱动的 turn 有专门约束。

## 12. 客户端与服务：一个核心、多前端

### 12.1 分层

```text
Host 业务服务（权威状态、持久化、变更顺序、访问策略、流生产）
→ Remote 传输（Connection / API Gateway / Typert 生成代码）
→ Client 模型（React-free 镜像、流/单次响应竞态、对象身份、订阅）
→ UI 适配器（observable → Slot source、视图级导航与状态策略）
→ Conversation（标准事件 → target-owned snapshots）
→ Slots / React 渲染
```

依赖方向严格：Host state → Remote transport → Client model → UI adapter → Conversation/presentation → Slots → React。用户动作沿回调反向走。**presentation 组件永远拿不到 Cordis `ctx`、transport 对象或其他 feature 插件的实现**。

### 12.2 浏览器启动

- Host 把组合好的 `WebBootGraph` 写入 `window.__DSH_BOOT__`，并在解析器预加载脚本执行前安装浏览器模块加载器 facade。
- **`dsh.client` 声明与 bundle 组合**：`package.json` 的 `dsh.client` 选择 `platform:'web'`、`inject`/`external`/`immediately`，Host 扫描后合成 `WebBootGraph`；bundle 通过 `GET /plugins/??<pkg-a>/client.js,<pkg-b>/client.js&rev=<rev>` 拼接下发，每个 phase 用 revision 映射；脚本首次 GET 时拼接，且不追加 sourceMappingURL。
- 模块系统是惰性 CommonJS 表：加载 bundle 注册 factory；materialize entry 时用同步 `require` 解析平台模块与声明的动态依赖。
- Web boot kernel 创建模块系统、预取 `immediately` entries、挂载 vendored Cordis Loader、创建每个 graph entry。
- **Index injection 与 boot-readiness gate**：ClientModules 用结构化 `IndexInjection` 注册 `window.__ModuleLoader__` 等 boot 数据；application combo 走 preload，bootstrap combo 走 parser-blocking script，启动审计通过前保持 gate。
- **HMR**：Host 每 500ms stat-poll 每个 bundle，元数据变化时 `clientModules.rebuilt(id)` 推进 rev 并 recompose graph；pluginEvents/follow 的每个 Remote stream 每代重新 baseline，客户端用新基线原子替换旧图。
- Cordis 服务注入决定激活；模块图顺序只决定同步导入能否 materialize。
- 完整 roster 达到 settled 且 boot audit 接受后，`ui-renderer` hydrate 无框架 boot DOM，并调用唯一的 context 级 `renderSlot('root')`。

### 12.3 Remote 通信（Typert API Gateway）

**编程模型**：

- 业务服务用 `@Remote` / `@RemoteScope` 标注暴露给 Client 的方法；未标注的方法不进入生成的 Client 类型与运行时贡献，不能通过 `ctx.remote` 调用。
- `@Remote` 表示调用根 Host Context 上的 Cordis 服务；复杂 Host 对象不能直接过线，业务包必须用 `TypertLookupMap` 声明它与 wire identity 的关联，并在运行时用 `ctx.typert.lookups` 注册默认解析 provider。例如 Host 签名里的 `agent: Agent` 参数在 wire 上变成 `agentId`，Gateway 调用前把 id 解析回 Host 对象。
- `@RemoteScope(key)` 先通过 `ctx.typert.contexts` 把身份解析为 scoped Context，再从该 Context 取服务并调用；适用于方法本身依赖 scoped 组合、不需要显式接收 `Agent` 的场景。
- 方法可同步返回或返回 Promise；协作取消要求 Host 签名最后一个参数是全局 `AbortSignal`，它记录在 descriptor 中而不进入 `args`，生成的 Client 方法接受可选末尾 `AbortSignal`。
- `@Remote({mode:'stream'})` 标记返回 `Iterable`/`AsyncIterable`/`RemoteStream<Out,In>` 的方法：Gateway 逐项投递，Client 得到 `RemoteStreamHandle<Out,In>`，可迭代并 `send/end/dispose`；Client→Host 的上行项由生成的 `In` codec 校验后通过 `ctx.invocation.uplink<In>()` 读取。
- Client 侧是普通对象上的具体函数，不是 JS Proxy；直接调用在 `ctx.remote.<namespace>`，scoped 调用在 `agentCtx.remote.<namespace>`；每个 namespace 是 traced Cordis 子服务，最后一项撤回后卸载。

**生成流水线**（严格分析）：

1. 根构建先跑 source-only Host 分析（`scripts/generate-typert.ts`），再编译打包 Host/Client face 与 Web。
2. 生成器以 Host aggregate 为唯一 `ts.Program` seed，从 Remote 签名、类型图、lookups、Contexts、源码位置生成 Host 与 Host-for-Client 工件，写入各业务包自己的 `lib/`：`typert.host.js`（Host Loader 反射/descriptor/schema）、`typert.host.d.ts`、`typert.remote-client.js`（可挂载的 `TypertRemoteContribution`）、`typert.remote-client.d.ts`（声明合并 + Client-safe 类型）、`.d.ts.map`（编辑器从 Client 调用跳回 Host 源方法）。
3. Remote 必须是 public、非 static、有具体实现的实例方法；不能泛型；参数必须是命名简单标识符，不能解构/默认值/rest；**普通 JSON 参数可以是 optional**（生成可选 wire 字段并让 codec 接受 `undefined`），只有 `TypertLookupMap` 的 lookup 参数禁止 optional。普通 JSON 类型生成严格 schema；复杂对象必须有 `TypertLookupMap` 声明与运行时 provider，缺任一侧构建失败或首次调用失败。
4. `api/remotes`、`api/gateway`、`api/session-controller`、`api/workspace-controller`（以及 `client/connection`）拆 Host/Client TypeScript face，两个构建永不进入同一个 `ts.Program`。

**运行时调用**：

- Remote 调用走 Connection 的 `/api` 路由：Client 调 `connection.rpc.call('/api','<namespace>/<method>',{args},signal)`；HTTP carrier 映射为 `POST /api/<namespace>/<method>`，payload 只有命名 `args` 对象。
- Connection 在 HTTP bridge 前做统一 trust 检查，然后在共享 FetchHandler 内分发；Typert Gateway 只认领“有两段且存在严格 descriptor 或活跃 SRC marker”的端点；它把二进制 Remote 字段投影为 JSON 兼容 metadata + result-relative byte attachments，由 Connection 组成 multipart 响应。
- 每次调用从当前 registry 解析 descriptor 与 live 服务，不缓存业务对象；调用必须说明它为哪个 Peer 说话，disposed Peer 被拒绝（`gateway/peer-disposed`）。非 owner Peer 的调用先解析它触碰的资源并询问 `ctx.remoteAccess.decide()`，被拒绝的调用不会解析 lookup、也不会激活 Agent。
- lookup provider 的 `register()` 提供稳定声明与默认 resolver；`configure()` 提供 Host 组合拥有、可异步、受 effect 生命周期约束的 resolver。Session Controller 拥有 `agent`/`session` 的标准 resolver 语义：复用 live Agent、自动 resume 普通 cold session、去重并发 resume、拒绝子代理路由拥有的身份。
- SRC 开发回退：`node --import tsx/esm` 启动 Host 时不执行 Typert 编译器插件，装饰器初始化器仍在 Service prototype 上记录方法名与调用模式；Gateway 构造较弱临时 descriptor，只做简单参数名解析与 JSON-safe 检查。Client 不发现运行中 Host 的装饰器，也拒绝挂载缺严格 codec 的 SRC descriptor。

**边界**：Remote 只处理一元调用与 Host→Client 流；Session 事件流、分页、增量 reduce、投影、实体子流仍需独立数据协议与注册模型，即使复用同一 Connection，也不能伪装成 Remote 方法。API 层组织为 `remotes → gateway → connection → webserver`。

### 12.4 客户端模型

- `ClientSessions → SessionManager → Session`：`ClientSessions` 提供 `ctx.sessions`，拥有引用、source counts、Session scopes 与稳定 `SessionBinding`；`SessionManager` 拥有列表基线、live 更新、惰性 Session 实例、projection stores、subagent catalogs、拉取与更新冲突排序；每个 `Session` 拥有一个连续逻辑事件窗口、分页、follow、prompt/control state 与 observable snapshot。
- `ClientWorkspaceModel` 拥有浏览器 rows、Workspace 顺序、archived/pinned Session id 数组、command echoes、流/单次响应竞态解析；每次 stream generation 以完整基线开始，重连用新基线替换。
- **Client model 不是第二真相源**：Host controller 决定 durable state 与 mutation outcome；Client 只维护最新可用本地投影与合并语义。

### 12.5 Conversation 与 Slots

**Conversation 装配层**（`ui-conversation`）：

- 输入是 Session Controller 维护的连续逻辑事件窗口；每个 `SessionEventLikeEntry` 要么是一条 durable `SessionEvent`，要么是一条 Client-only `assistant/live-chunk` 瞬态事件。
- **Event Definition**：业务包一次匹配一条事件，按稳定 `(kind, id)` 关联，折叠确定性 State，并可物化一个 target node；`(kind,id)` 最多一个 start 事件，后续事件是 update；只含 update 的尾段保持 pending，直到旧分页补上 start。
- **Context / Location / View / Group**：Context 是引擎拥有的匹配序列与当前 State；Location 是从 durable 边界事件派生的 Session/Turn/Step 坐标；View Definition 是 target 包（Chat/Trajectory）拥有的增量 builder 与最终 snapshot；Group Definition 从物化 Node 派生 target 的根引用与分组快照。
- **重放路径**：replace（打开/resync/gap repair）重建窗口、每个 Definition 匹配一次、按 seq 重放；prepend（旧分页）只匹配新输入、合并 Context、重放受影响 Context 与依赖；append（live）只调一次 match、按 key 更新该 Context。增量 flush 失败会重建整个已加载窗口，并抛 `ConversationUpdateError{rebuilt:true}`。
- **目标激活**：创建/读取 target source 不激活；shell 显式选择 View，或另一个消费者通过首次订阅激活；首次激活 `replace()` 一次，之后 flush 对所有 active target `apply()`。
- **独占匹配**：Definition 可返回 `exclusive:true` 认领某事件；assembler 先评估该事件的全部 match 再接受任何结果，因此结果与注册顺序无关。
- **publication 节奏**：`immediate`（结构/终态）、`animation-frame`（高频可见 delta）、`none`（只喂后续发布）；引擎按日志顺序应用 scalar update，把一个 packed run 作为一次 batch update。
- Chat Assistant、Trajectory Assistant、Turn Tail 同时解释 live chunks 与 durable settlement 内嵌的 compact streams，因此 reconnect 与分页历史能复现同一 Assistant 状态。

**Slots 类型化组合**（`ui-slots` / `ui-renderer`）：

- `SlotMap` 是编译期注册表：包通过声明合并提供 key、cardinality、scope、owner props、keyed props 与可选 slot-level inject face；运行时声明是 owner 组件上的 `children` 条目。
- **基数**：`single`（一个 cell，优先级胜者渲染）、`list`（按 `id` 寻址、`order` 排序）、`keyed`（owner 传 `entryKey`，匹配 cell 渲染）、`chain`（每项提供 `select(owner)`，首个非 null 结果渲染）、`hoc`（层层包裹 owner 的 `children`，最低者最外层）。
- **作用域**：`root`（一个根作用域组件与 store 实例）、`session-maybe`（继承周围 Provider 绑定但可无绑定渲染）、`session`（要求已解析的 Provider 绑定）。
- **生命周期**：注册与声明遵循 Cordis effect 生命周期；dispose 一个 entry 会移除其贡献并递归折叠它声明的子 slot；跨包贡献必须用 `ctx.slots.inject(key, callback)` 等待 owner 声明。
- **组件输入**：owner values + 标准 scope values（`PropsRuntime`）、授权子渲染器（`PropsRenderSlots`）、共享视图 store（`PropsStore`）、注册级 inject（`InjectFace`）、本地化 `t`、chain value、hoc children；组件**永远不接收 `ctx`**。
- **hooks**：`ui-renderer` 是唯一用 `useSyncExternalStore` 绑定裸 observable、拥有 React context 并渲染根树的包；其他包通过 `inject` 返回 `hooks:{status}`，由 renderer 转成 `useStatus(selector)` 并缓存绑定。
- **扩展规则**：跨 feature 只 `import type`；新子 slot 只在拥有并渲染该位置的组件中声明；业务/传输状态留在 Cordis 服务或 Client model，Slot store 只放共享视图与交互状态；observable 源与 snapshot 身份必须稳定。
- **Slots** 的类型化组合（声明所有权、基数、作用域）使“同一核心、不同前端”成立：Web 与 Desktop 共享 Conversation/Slots，只是宿主不同。

### 12.6 桌面、SDK 与 ACP

- **桌面**：Electron 在签名资源中携带精确的 dsh 生产运行时；Desktop Host 在 Electron Node 模式启动共享 CLI profile runner 与完整 Web 应用；窗口加载打包 Web 资产；Node IPC 承载 boot injections/readiness/fatal/shutdown；默认 OS 分配端口。
- **TS SDK**：解析同版本 `dsh` 依赖并选择 `sdk` profile；自定义组合仍是 profile + 有序 patch 文件，不是另一个可执行文件或内联应用树。
- **Python SDK**：runtime wheel 打包正常 `dsh` CLI 为 `deepseek-harness-sdk-runtime-<platform>-<arch>`，客户端默认以显式 Harness home 启动 `dsh --profile sdk`；最小示例选择 `sdk-minimal`。
- **ACP**：自动化专用 profile；同样是插件组合，不是另一套内核。

## 13. 工程体系：文档、生成物与质量门禁

dsh 最值得学习的不是某个子系统，而是**把工程纪律产品化**：

1. **文档分层与“一个事实只有一个家”**：`docs/AGENTS.md` 定义根 AGENTS.md、architecture、subsystems、Agent Notes、defensive-patterns、core-guidelines、postmortem、persistence-changes、cookbook、user docs、包 README、生成式参考各自的职责；发现重复就删一处、留链接。
2. **生成式目录 + 新鲜度门禁**：`tool-catalog.md`、`config-catalog.md`、`module-graph.md`、`cli-help.md`、`persistence-catalog.md` 由源码生成；`verify-cordis-catalog`、`verify-type-equiv`、`verify-md-links`、`verify-doc-budgets`、`verify-md-wrap` 在 CI 中强制新鲜度与预算。
3. **类型等价校验**：subsystems 页面里的 `ts type-equiv` 块与源码声明一致，`verify-type-equiv` 防止文档漂移；这是“文档即测试”的极致。
4. **ADR（Agent Notes）**：1,406 篇英文决策记录，分 `implemented/` 与 `archived/`；`implemented/` 用现在时描述已发布现实，`archived/` 是冻结历史。决策的“为什么、放弃了什么、如何验证”有唯一归属。
5. **事故复盘（postmortem）**：4 篇真实事故记录，作为失败模式的一手教材。
6. **持久化变更记录**：每个会话语义变更都有 `persistence-changes/` 记录与相邻迁移包；格式版本、迁移链、拒绝策略都写死。
7. **防御性模式与核心准则**：`defensive-patterns/` 按 artifact 分类评审规则；`core-guidelines/` 是写代码的设计规则（general/frontend/backend/data-exchange）。
8. **双语对照与 i18n 契约**：430 篇英文 + 425 篇中文对照，翻译按术语表与配对工作流更新，避免“中文文档自成一套事实”。
9. **测试矩阵**：vitest 多配置（unit/e2e/snapshot/web-stress/web-perf），`llm-replay` 等 test-support 包支持确定性回放。

### 13.1 测试、基准、可观测性与 i18n（批评者补充）

- **测试七层**：`docs/testing.md` 规定 unit / coverage（packages 每文件 100% 行覆盖）/ real-API e2e / expected / snapshot / web snapshot / benchmark；`scripts/run-gates.ts` 聚合 ci-primary、coverage、bench、snapshot、windows 等门禁；`scripts/verify-*.ts` 覆盖 type-equiv、翻译配对、文档预算、md 链接、Cordis catalog 新鲜度。
- **基准预算**：`benchmarks/*` 覆盖 session-open（63/120ms）、agent-continuation（297ms）、long-session-browser、conversation-fold、active-stream-reconnect、terminal-io 等；`run-bench-suite.ts` 与 `run-memory-pressure-bench.ts` 把性能变成可验收指标。
- **三通道遥测**：`ctx.otel`（普通事件与 Session 日志两条 OTLP 通道）、product telemetry（OTLP/HTTP，Desktop 专用，只发显式选定字段）、session telemetry（ledger 镜像 + redaction + handoff cursor，4MB 上限，feedback-only/disabled 共享模式）；三条通道互不共享队列。
- **i18n 工程契约**：每篇文档 en/zh/`i18n.yaml` 三件套；`verify-translation-pairing` 按 section hash 校验；UI i18n gate、shipped locales、translator 服务与 CoT 翻译前端。

**代价**：文档与生成物本身成为需要维护的系统；1,406 篇 ADR 的学习成本很高；对开源贡献者，理解“哪个事实该放哪个层”比写代码更难。

## 14. 结构性优势与局限

### 14.1 优势

1. **真正的可组合性**：从模型适配器到 agent 循环都可替换；“没有特权内核”不是口号，而是由 Cordis 的 effect/fiber/scope 语义保证的。
2. **事件溯源带来的一致性**：fork、resume、compaction、transcript、遥测、UI replay 全部从同一份日志派生；没有“两套历史对不上”的问题。
3. **类型纪律极强**：merge-extensible map + derived union + branded IDs + Decision 类型，使插件扩展与编译期穷举同时成立；这是大型 TS 工程的上限水平。
4. **能力接缝的抽象质量**：Definition/Provider/Consumer 三元组 + 抽象类（而非 interface）+ 作用域注册，使“换一个 provider 改变整个产品”在工程上可行。
5. **多前端分离彻底**：Host / Remote / Client model / UI adapter / Conversation / Slots 的分层与依赖方向严格；presentation 组件不接触 transport 或别的 feature 实现。
6. **文档与质量门禁产品化**：生成式目录、类型等价校验、ADR、postmortem、持久化变更记录、双语文档——这套体系本身就是竞争力。
7. **安全与权限的接缝化**：sandbox/approval/permission-presets 都是 seam，既能本地跑，也能换成企业策略或远程执行世界。
8. **分发形态完整**：npm、单 exe、Python wheel、Electron 桌面、Web、ACP，全部复用同一核心。

### 14.2 局限与成本

1. **组合复杂度高**：约 424 个 workspace 包（以 `package.json` 计）、55 个包组、多层 patch/profile，启动路径与依赖图对新人极不友好；调试“为什么这个插件没加载”需要专门的 dump-config/inspector 工具。
2. **Cordis 学习曲线**：fiber/effect/scope/waterfall 的语义需要时间；错误使用会导致“注册泄漏”或“卸载顺序错误”，而这类 bug 往往在长会话中才暴露。
3. **事件溯源的成本**：每个模型可见事实都要设计事件、surface op、投影与迁移；对简单功能是过度设计，对性能敏感路径也需要缓存与增量折叠（dsh 用 `contentGeneration`、cached deriveMessages 等缓解）。
4. **包粒度细**：好处是边界清晰，代价是 424 个 package.json、版本与发布矩阵、循环依赖治理。
5. **TypeScript 运行时**：1.59M 行 TS 带来启动与内存开销；原生部分只有 small addon（Landlock/flock），核心仍是 Node。
6. **developer preview**：官方明示破坏性变更；`persistence-changes/` 记录了大量格式演进，说明稳定化仍在进行。
7. **文档体量本身**：430+425 篇文档、1,406 篇 ADR，维护成本高；对 AOX 这种新项目，照搬这套体系会拖慢起步。

## 15. 对 AOX 的架构启示

### 15.1 值得直接借鉴的

1. **事件日志为唯一真相**：AOX 核心应把 session 建模为只追加事件日志 + `derive_messages()` 纯投影；fork/resume/compaction/transcript/遥测全部从同一日志派生。这是 CC 与 dsh 的共同方向，但 dsh 的类型化做得更彻底。
2. **surface op 与 replace 语义**：压缩不是删除历史，而是在 surface 上做 `replace(start,end)`；读时投影。AOX 应把“日志（不可变） / surface（可替换视图） / 派生消息（模型所见）”三层分开。
3. **turn / step 词汇**：一次 turn = 零或多个 step；step = 模型请求 + 工具执行；turn-stopping 是数据决定的终局检查点。这套词汇比 CC 的 `queryLoop` 更清晰，适合作为 AOX 的核心状态机命名。
4. **seam 三元组**：AOX 的每个能力（fs/shell/sandbox/approval/subagent/compaction/web）都应定义“服务契约 + provider + consumer”三层；Rust 用 `trait` 定义契约，用注册表挂 provider，用 per-session scope 控制可见性。
5. **工具管线**：pre-execute waterfall（ask 走一次性审批）→ 单调 guard → execute around → post-execute → finalize → result 通知；**guard 只能拒绝，不能允许**，这是防止“监听器顺序翻转安全结论”的关键设计。
6. **tool schema 与执行回调永不泄漏到模型请求**：`schemas()` 用 allowlist 投影；AOX 应在类型层把 `ToolDefinition`（含 execute）与 `ToolSchema`（模型可见）分开。
7. **品牌化 ID 与 merge-extensible 词汇**：Rust 用 newtype（`SessionId(Uuid)`）与 `#[non_exhaustive]` enum/registry 实现同等效果；避免字符串 ID 混用。
8. **profile/bundle/patch 的思想**：AOX 不必照搬 YAML 层叠；能力集由编译期 feature + 运行时配置组合，使 TUI/GUI 共享核心而按需裁剪；ACP/SDK adapter 留到 post-v1。
9. **文档即测试**：生成式 catalog、类型等价校验、ADR、持久化迁移记录——AOX 从第一天就该把“架构决策记录 + 生成式清单 + 预算门禁”纳入 CI，而不是事后补。
10. **多前端依赖方向**：Host 权威状态 → 传输 → Client 模型 → UI 适配器 → 渲染；presentation 不接触核心对象。AOX 的 TUI 与 GUI 都应消费内核事件流（如 `assistant/stream` 帧）与视图模型，而不是直接读内核。

### 15.2 需要改造或避开的

1. **不要照搬数百个包的粒度**：AOX 应以 Rust crate 为单位，按“核心 / 能力 / 适配器 / 前端”粗粒度分层，避免包爆炸。
2. **动态插件与 Rust 的张力**：Cordis 的动态加载依赖 JS 运行时；Rust 若要做动态插件，需在 WASM（沙箱、跨平台）或 out-of-process JSON-RPC（安全、可隔离）之间选型。核心能力先编译期组合；v1 不做动态插件，post-v1 先出 ADR 二选一。
3. **事件溯源不能教条化**：对高频 token 流、工具输出增量，事件化会带来写放大；AOX 应把“durable 事件”与“瞬态流”分开（dsh 的 `agent/assistant-stream` vs `assistant/message` 正是这个思路）。
4. **Cordis 式 waterfall 要用 Rust 类型表达**：Rust 没有声明合并；用 `enum Decision` + `trait Middleware` + 显式 `next()` 组合，避免运行期字符串事件。
5. **文档体系要裁剪**：保留“architecture / subsystem reference / ADR / 生成式 catalog / 持久化变更”五层即可；1,406 篇 ADR 的规模对新项目是负担。
6. **避免“一切皆插件”走到极端**：AOX 的核心循环、事件日志、工具管线应当是稳定的编译期骨架；插件化应集中在能力 provider、工具、模型适配器、UI 扩展点，而不是连循环本身都动态替换。

### 15.3 对 AOX 核心/TUI/GUI 的具体建议

| 层 | 建议 |
|---|---|
| 核心 | `aox-core`：`session`（事件日志 + surface + derive_messages）、`agent`（turn/step 状态机 + inbox）、`tools`（定义/注册表/管线）、`llm`（StreamChunk 协议 + adapter trait）、`prompt`（section 装配）、`policy`（权限/审批/沙箱）、`compaction`（seam + 默认实现）、`subagent`（seam + in-process provider） |
| 传输 | `aox-api`：进程内 `CoreHandle` + 事件流 + `ConversationView`；TUI 与 GUI 直接消费类型化句柄；未来远程客户端再加 IPC/WebSocket；消息 schema 由核心类型生成（serde + schemars） |
| TUI | `aox-tui`：ratatui/crossterm 交互界面；只依赖 `aox-api`，不直接依赖核心内部；没有子命令、headless print 或 SDK server |
| GUI | `aox-gui`：egui/eframe 原生界面，消费同一 `aox-api` 视图模型；用户提供的模板在本地适配层接入；不复制业务逻辑 |
| 组合 | 不设 profile：v1 由独立二进制 `aox`（TUI）与 P6 的 `aox-gui`（egui）选择前端，能力集用编译期 feature + 运行时配置组合 |
| 质量 | `aox-doc`：生成式 tool/config/module catalog；ADR 目录；持久化迁移记录；类型契约测试 |

**一句话总结 dsh**：它把“agent 运行时”做成了一个**可组合、可替换、可解释**的平台——代价是极高的抽象成本与工程纪律要求。AOX 应当学习它的**分层与契约**，而不是它的**包数量与动态性**。
