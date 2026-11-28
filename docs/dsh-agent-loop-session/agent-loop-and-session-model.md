# DeepSeek Harness（dsh）— Agent 循环与会话模型

> 研究对象：DeepSeek Harness（dsh）v0.2.3-alpha.2，TypeScript monorepo，位于 `E:/AOX/deepseek-harness`（根 `package.json` 版本已核实为 `0.2.3-alpha.2`）。
> 本文覆盖子系统：Agent 循环与会话模型（`packages/core/agent`、`agent-loop`、`session`、`tools`、`system-prompt`、`scope`、`tool-executor-native`、`tool-executor-ptc`、`packages/llm/llm`、`packages/llm/token-meter`、`packages/core/agent-default-model`）。
> 方法：先读 `docs/architecture.md` 的 Turn flow / Session log / Capability seams 三节、`docs/agent-lifecycle.md`、`docs/event-producer-consumer.md` 与 `docs/subsystems/*`，再逐一回读源码。文中【源码】= 直接读源码核实；【文档】= 文档声称但未逐行回源码（或文档与源码并列给出）。源码是最终事实。

---

## 1. 一句话定位

dsh 的“心脏”是六个包组成的一条环：**`session` 是唯一事实源（append-only 事件日志），`agent-loop` 是唯一默认驱动（状态机），`agent` 是公共 `Agent` 契约与注册表，`system-prompt` 组装请求前缀，`llm` 执行流式模型调用，`tools` 执行工具批次**；`scope` 是让“一个 agent 一个注册世界”成立的底层原语。所有模型可见的事实必须先写入 `SessionEvent` 日志，再由 `deriveMessages()` 投影成模型历史——即 “Model-visible means logged”。【源码 `docs/architecture.md:85-110`；`packages/core/agent-loop/src/index.ts:291`（`static inject = ['agents','sessions','llm','tools','systemPrompt','sessionProjections']`）】

关键依赖方向：

- 消费方只依赖 `dsh-agent`（`ctx.agents`），从不依赖 `dsh-agent-loop`；loop 通过 `ctx.agents.setFactory()` 把自己注册为 `AgentFactory`，因此驱动可替换。【源码 `packages/core/agent-loop/src/index.ts:335,290-291`；`packages/core/agent/src/index.ts:182-217`】
- `agent-loop` 在 `ctx.agents.withInitiator(agent, () => this.kick())` 中运行整个驱动生命周期，使下层代码能沿异步链读取“发起方 Agent”。【源码 `packages/core/agent-loop/src/agent.ts:253`】
- `session` 不依赖任何 agent/loop 概念；`llm` 不知道循环；`tools` 不知道循环，只通过 `ToolBatchInput.agent/log` 可选接回。能力通过 Cordis 事件（`tools/*`、`llm/stream`、`system-prompt/assemble`、`agent/*`）拼接，而不是 import 循环。

---

## 2. 组件清单

| 组件 | 职责 | 关键文件 |
|---|---|---|
| `@deepseek-ai/dsh-agent` | 公共 `Agent` 接口、`AgentHandle`、`AgentRegistry`、`AgentFactory`、`agent/*` 活事件声明、`Inbox`/`Model` 契约、`agent/inbox/spliced` 与 `model/selection` 的持久事件合并 | `packages/core/agent/src/{types.ts,runtime-types.ts,index.ts,dispatch.ts,model-selection.ts}` |
| `agent-loop` | 唯一具体驱动 `ReactLoopAgent`：turn/step 状态机、inbox 实现与投影、assistant 流发布、请求构造、取消/唤醒收敛、创建/恢复/销毁事务 | `packages/core/agent-loop/src/{agent.ts,index.ts,inbox.ts,assistant-stream.ts,runtime-context.ts,constants.ts}` |
| `session` | append-only `SessionEvent` 日志、`SessionStore`、surface 投影、`deriveMessages()`、fork、`request/header` fold、tool history、修复 closers | `packages/core/session/src/{index.ts,types.ts,surface.ts,request-header.ts,fork.ts,repair.ts,tool-history.ts,validation.ts,preparation.ts}` |
| `tools` | 作用域工具注册表、`ToolDefinition`、schema DSL、三级瀑布执行管线、批次调度（exclusive 屏障 + 有界并行池）、`defineTool` | `packages/core/tools/src/{index.ts,contracts.ts,pipeline.ts,batch.ts,schema.ts,json-schema.ts,executor.ts,events.ts}` |
| `system-prompt` | section/context/variable/tool-provider 注册与协作式装配、admission 差分（append vs rebuild） | `packages/core/system-prompt/src/{index.ts,admission.ts,projection.ts}` |
| `scope` | `ScopeKey`/`Scoped<T>`/`scopeTarget`/`createScope`/`ScopedLayers`：per-agent 可见性与生命周期所有权合一 | `packages/core/scope/src/{index.ts,store.ts}` |
| `tool-executor-native` | 直接执行可见工具：`describe()` 全量 schema，`execute()` = `executeToolBatch` | `packages/core/tool-executor-native/src/index.ts` |
| `tool-executor-ptc` | 只暴露 `run_code`，生成 TypeScript SDK，程序内嵌套调用走同一管线；子调用日志 `tool/ptc-dispatch*` | `packages/core/tool-executor-ptc/src/{index.ts,ptc.ts,ptc-calls.ts,ts-types.ts,types.ts,config.ts}` |
| `llm` | `Message`/`ContentBlock`/`StreamChunk` 词汇、adapter 注册表、`prepareCall()` 绑定、`llm/stream` 瀑布、`BlockAssembler`、`AssistantStreamAccumulator` | `packages/llm/llm/src/{index.ts,types.ts,message.ts,assembler.ts,assistant-stream.ts,retry-policy.ts}` |
| `token-meter` | 从日志重放测量请求压力与 surface 定价（provider usage 锚点 + 启发式增量） | `packages/llm/token-meter/src/{index.ts,measurement-projection.ts,surface-fold.ts,usage-projection.ts,estimate.ts}` |
| `agent-default-model` | 无 session 选择时的默认模型选择（独立于 Host/transport） | `packages/core/agent-default-model/src/index.ts` |
| `session-projection`（依赖） | 日志派生状态的注册/快照/变更feed；loop 的 `inbox`、`modelSelection`、system admission、token measurement 都是投影单元 | `packages/session/session-projection/src/index.ts` |

`agent-loop` 还依赖 `session-persistence` 的写句柄：fresh create 先落盘构造历史，resume 先取得写句柄再读日志、修复中断尾巴。【源码 `packages/core/agent-loop/src/index.ts:691-717,770-841`】

---

## 3. 公共契约（类型层）

### 3.1 `Agent`、`AgentHandle`、`AgentFactory`

`Agent` 刻意拆成两层：`types.ts` 里只声明身份（`{ readonly id: SessionId }`），`runtime-types.ts` 通过 `declare module './types.ts'` 合并出完整运行时面。这样需要类型引用（workspace registry、typert 协议）的包可以只依赖身份，不拖入运行时能力。【源码 `packages/core/agent/src/types.ts:15-19`；`runtime-types.ts:190-273`】

```ts
interface Agent {
  readonly id: SessionId
  readonly options: AgentOptions          // provider/model/reasoningEffort/maxTokens（live accessor 允许直到 Session 记录选择）
  readonly session: Session               // 该 agent 驱动的活日志
  readonly model: Model                   // current() / select()，持久 model/selection
  readonly inbox: Inbox                   // nextTurn / nextStep 两个有序 pending 列表
  readonly status: AgentStatus            // 'idle' | 'running'
  readonly ctx: Context                   // agent 作用域注册世界
  cancel(cause: AgentCancelCause, options?: CancelOptions): void
  whenIdle(): Promise<void>
  runMaintenance<T>(task: (signal: AbortSignal) => Promise<T>): Promise<T>
  send(message: UserMessage, target: InboxTarget, wakeup: boolean): void
  followup(message: UserMessage): void    // = send('next-turn', true)
  steer(message: UserMessage): void       // = send('next-step', true)
  inject(message: UserMessage): void      // = send('next-step', false)
}
interface AgentHandle { agent: Agent; dispose(): Promise<void> }
```

- **投递语义**：`send` 先做一次“唤醒分类”——若在活动取消后提交唤醒输入，该输入被改投 `next-turn`，不能加入已中止的活动；随后 `inbox.splice` 追加（持久 `agent/inbox/spliced`），`wakeup` 时调用 `wakeDriver`。【源码 `agent.ts:168-175`】
- **取消语义**：默认清空 inbox（`next-step` 先、`next-turn` 后）并 abort 当前 phase 的 `AbortController`；`keepInbox` 只中止活动、保留队列。`cause` 是 `AgentCancelCause = user | parent | hook{reason} | disposed`，活动 holder 以同一对象作为 `signal.reason`；`turn/end` 只复制 `kind`（与 hook 的 `reason`）写入日志，避免把 transport 附加的 `stack` 等不可序列化字段带进日志。【源码 `agent.ts:93-108,189-199`；`session/src/types.ts:203-211`】
- **空闲语义**：`whenIdle()` 跟随“整个 agent 活动”收敛（可能跨连续 queued turns 或 maintenance），不标识某条消息的结算；`runMaintenance()` 从真正 idle 阶段同步占用 agent，运行非 turn 任务，期间到达的唤醒输入留在 inbox，任务结束后再唤醒。【源码 `agent.ts:201-222,256-261`】
- **生命周期所有权**：`create()/resume()` 返回 `AgentHandle`；`dispose()` 是 capability——只有持有者能拆掉该 agent；注册的 factory provider 是结构性共同所有者。`ctx.agents.get(id)` 只返回裸 `Agent`。【源码 `agent/src/index.ts:171-174`；`docs/subsystems/core.md:22-51`】
- **创建事务**：`initializeAgent` 的顺序是：构造 `ReactLoopAgent` 与 scope → 存储构造历史 → `sessions.enter` + `announce`（`session/created`）→ 可选 `setup(agentCtx, agent)` 及其同步 `commit()` → `agents.enter` + serial `agent/created` → 释放 queued input。失败/取消/owner dispose 走 memoized 反向 teardown：stop/drain driver → unwind scope → close write handle → detach agent/session。【源码 `agent-loop/src/index.ts:464-658`】

### 3.2 `Inbox` 与拦截决策

`Inbox` 是两个有序列表的结构化门面；`MessageId` 是唯一身份，跨两列表唯一。所有变更（append/prepend/replace/remove/clear/splice）都归一化为一条持久 `agent/inbox/spliced` 事件；普通删除/`clear()` 记 `outcome:'canceled'` 并发 `agent/inbox/discarded`，loop 的 claim 用纯删除 splice（无 outcome）并发 `agent/inbox/claimed`。【源码 `packages/core/agent-loop/src/inbox.ts:186-231,108-113`；`packages/core/agent/src/runtime-types.ts:74-127`】

`agent/pre-step` 是 turn 内唯一“进入请求派生之前”的瀑布：payload 携带被独占领取的 `messages`、`turn`,`step`、`signal`、`modelSelection`；返回

```ts
type PreStepDecision =
  | { kind: 'reject' }
  | { kind: 'enter'; messages: UserMessage[]; startsRequestSeries?: true }
```

`reject` 不开 step；`enter` 的 batch 是权威的，被省略的已领取消息保持删除，领取后新插入的消息留在 inbox 等下个边界。`startsRequestSeries: true` 声明一个新的 model-message 系列（会写 `request/header`，见 §5.3）。【源码 `packages/core/agent/src/runtime-types.ts:139-146,339-351`】

`agent/request-error` 是失败尝试的唯一重试缝：listener 返回 `{ kind: 'retry' }`（且不调用 `next()`）即拥有恢复；默认 `undefined` 使失败终止。`agent/turn-stopping` 是 serial（无 `next()`），在 turn 即将关闭前运行；监听者若反对就 `agent.steer(...)`，机器重读 inbox——“data decides, listener order cannot change outcome”。【源码 `packages/core/agent/src/runtime-types.ts:374-418`】

### 3.3 `SessionEventMap`（代表变体）

核心 map 在 `session/src/types.ts`，按 `type` 判别；surface 事件额外携带 `surfaceOp` 与可选 `sourceEventSeqs`，log-only 事件禁止这两者。**源码实际有 14 个核心变体**（`turn/start`、`turn/end`、`step/start`、`step/end`、`user/message`、`developer/message`、`system/message`、`assistant/message`、`assistant/attempt`、`tool/call`、`tool/result`、`request/header`、`request/context`、`session/end-seed`）。注意：`docs/subsystems/core.md:419` 声称“thirteen core event variants”，其列表漏掉了后加的 `developer/message`——**文档与源码不一致，以源码为准**。

```ts
interface SessionEventMap {
  'turn/start': { turn: number }
  'turn/end': { turn: number; reason: TurnEndReason }          // completed | blocked | error{...} | max-tokens | aborted{reason} | interrupted | forked
  'step/start': { turn: number; step: number }                 // 一次模型调用 + 其请求的工具执行
  'step/end': { turn: number; step: number }
  'user/message': UserMessage                                  // 直接 prompt / inject 上下文 / goal continuation
  'developer/message': { turn; step; message: DeveloperMessage; headerSeq?: SessionSeq } // 工具增删（incremental）
  'system/message': { turn; step; message: SystemMessage }     // 系统头部与增量 section 更新
  'assistant/message': { turn; step; message: AssistantMessage; stream: AssistantStreamRecord[]; usage?: TokenUsage; interrupted?: true }
  'assistant/attempt': { turn; step; stream: AssistantStreamRecord[] }   // 未产生 surface message 的失败/重试/取消尝试
  'tool/call': { turn; step; callId: ToolCallId; name: string; arguments: string }   // arguments 是模型原始 JSON 字符串
  'tool/result': { turn; step; message: ToolResultMessage; error?: { name; code; reason? }; meta?: JsonValue }
  'request/header': { header: EpochHeader; reason: 'initial'|'resume'|'change'|'series'; startsSeries?: true }
  'request/context': RequestContext                            // provider/model/contextWindow/systemPromptUpdate
  'session/end-seed': { inherited?: true }                     // fork/restore 边界标记（log-only）
}
type SessionEvent<K extends SessionEventType> = {
  type: K; seq: SessionSeq; time: number; data: SessionEventMap[K]; ignorable?: true
} & (K extends SurfaceEventType
  ? { surfaceOp: 'append' | { op:'replace'; startSeq; endSeq }; sourceEventSeqs?: SessionSeq[] }
  : { surfaceOp?: never; sourceEventSeqs?: never })
```

- `SurfaceEventType` 只有五种：`system/message`、`developer/message`、`user/message`、`assistant/message`、`tool/result`；它们必须声明 `surfaceOp`，是 `deriveMessages()` 的唯一来源。`assistant/message` 禁止 `sourceEventSeqs`（其嵌入 stream 是精确证据）。【源码 `session/src/types.ts:454-536`；`surface.ts:120-152`】
- `assistant/message` 记录每次**成功** provider 调用，包括无内容与 `max-tokens` 结束；空内容事件仍保留以承载 usage/stream，但不进入派生历史。`assistant/attempt` 保留未产生 surface message 的失败/重试/取消/流错误尝试，且不加入模型历史。【源码 `session/src/types.ts:346-370`；`surface.ts:138-143`；`docs/agent-lifecycle.md:85`】
- `developer/message` 的工具增删区块（`tool-addition`/`tool-removal`）必须与 developer role 同时出现；有 addition 时 `headerSeq` 必填并指向更早的 `request/header`，且每个名字在该 header 中恰有一个完整 schema。【源码 `surface.ts:166-220,376-403`】

### 3.4 `TurnEndReasonMap`

```ts
interface TurnEndReasonMap {
  completed: { kind: 'completed' }
  aborted: { kind: 'aborted'; reason: TurnEndCancelCause }   // AgentCancelCause | {kind:'legacy'}
  blocked: { kind: 'blocked' }
  error: { kind: 'error'; error: LlmFailure }                 // LlmError facts 或 {message: errorChain, code: TOOL_ACTIVATION_FAILED|UNKNOWN}
  'max-tokens': { kind: 'max-tokens' }                        // sticky：任一步触顶，整个 turn 不得降级为 completed
  interrupted: { kind: 'interrupted' }                        // 仅 resume/crash 修复合成
  forked: { kind: 'forked' }                                  // 仅 fork seed 合成
}
```

【源码 `session/src/types.ts:216-248`；loop 的 sticky 逻辑 `agent.ts:364-369`】

### 3.5 `ToolDefinition`

```ts
interface ToolDefinition extends ToolSchema {           // ToolSchema = {name, description, parameters, deferLoading?}
  output: {
    schema: JsonSchemaNode
    render(args: unknown, value: JsonValue): ContentBlock[]
    presentationMeta?(args: unknown, value: JsonValue): JsonValue
  }
  execute(args: unknown, exec: ToolRunContext): Promise<unknown>   // 只返回 canonical JSON value
  projectContent?(exec, result): ContentBlock[] | undefined        // post-execute 之前安装执行期内容
  finalizeContent?(exec, result): ContentBlock[] | undefined        // 最后一次纯内容变换（含失败路径）
  timeoutMs?: number                                                // 声明式；由 timeout-policy wrapper 执行，永不下发模型
  isConcurrencySafe?(args: unknown): boolean                        // 仅精确 true 才并行，其余一律 exclusive
  presentCall?(args): ToolCallView | undefined                      // 纯、可回放：流式与日志重放都可调用
  presentResult?(args, result): ToolResultView | undefined
}
```

`ToolRunContext` 额外提供 `deferContext(message)`（把 context 挂到本次执行自己的结果、等 `tool/result` 之后才进入下一步）与 `concludeTurn()`（成功结果携带 `concludesTurn: true`，使 turn 在该 step 结束）。【源码 `packages/core/tools/src/contracts.ts:17-103,245-262`】

### 3.6 schema DSL

`ValueSchemaSpec` 是 authored DSL：`string|number|integer|boolean|null|array|object|json|oneOf`。对象节点必须显式 `additionalProperties: boolean`（不允许意外默认）；`json` 是 author-only 的无约束 lossless JSON 节点；`oneOf` 至少两支。参数是“隐式开放对象根”，requiredness 写在每个属性的 `required: true` 上。`InferValue`/`InferArgs` 在编译期做有界推断（16 层后回落 `JsonValue`），`defineTool` 在运行时把 DSL 编译成受支持的 raw JSON Schema 子集，并校验 body 返回值符合 `output.schema`。【源码 `tools/src/schema.ts:86-176,417-459,555-633`；`tools/src/json-schema.ts`（`assertSupportedJsonSchema`/`validateJsonSchemaValue`）】

`schema()` 投影到模型时只白名单 `name/description/parameters/deferLoading`；`execute`、`output`、`timeoutMs`、presenter 永不上线。【源码 `tools/src/schema.ts:641-646`；`tools/README.md`“Design concept”】

### 3.7 `StreamChunk` / `Message` / `GenerateOptions` / `LlmAdapter`

```ts
type StreamChunk =
  | { type:'block-start'; index:number; blockType: ContentBlockType }
  | { type:'text-delta'; index:number; text:string }
  | { type:'reasoning-delta'; index:number; text:string }
  | { type:'tool-call-delta'; index:number; id:ToolCallId; name?:string; argumentsDelta:string }
  | { type:'block-end'; index:number; block: ContentBlock }
  | { type:'usage'; usage: TokenUsage }
  | { type:'finish'; reason: FinishReason; replayState?: ReplayEnvelope }
```

```ts
interface GenerateOptions {
  provider: string; model: string; reasoningEffort?: ReasoningEffortId
  messages: RequestMessage[]                 // loop 传入 deriveMessages() 的冻结结果
  system?: string                            // 一手性调用用；loop-built 请求不设，system prompt 是 history 的 system/message
  tools?: ToolSchema[]; toolHistory?: ToolHistory
  temperature?; maxTokens?; stop?; signal?; sessionId?; purpose?
}
abstract class LlmAdapter {                  // 唯一必须实现的方法是 stream()
  providerInfo(provider): LlmProviderInfo
  providerRetryPolicy(provider): ResolvedRetryPolicy | undefined
  imageRequestPricing(provider, model): LlmImageRequestPricing | undefined
  resolveModel(provider, model, signal): Promise<LlmResolvedModelInfo>
  async prepareCall(provider, model, signal): Promise<PreparedAdapterCall>  // 绑定“一次 adapter generation”
  abstract stream(options: GenerateOptions): AsyncIterable<StreamChunk>
}
```

`Message` 是 `MessageRoleMap` 的判别联合（system/developer/user/assistant/tool），每个消息带稳定 `MessageId` 与 producer-owned `MessageSource`；`ContentBlockMap` 是 merge-extensible 的块联合（text/reasoning/image/file/tool-call/tool-addition/tool-removal）。【源码 `llm/src/message.ts:135-221`；`llm/src/types.ts:144-157,496-528,564-606`；`llm/src/index.ts:190-285`】

### 3.8 `AssembleContext` / `PromptAssembly`

```ts
interface AssembleContext {
  session?: Session                 // 有 Session 时 systemUpdates() 才产生写入
  scope?: ScopeKey                  // 参与的 scope；缺省只有 global provider
  signal?: AbortSignal
  agent?: Agent                     // dsh-agent 合并
  modelSelection?: Readonly<ModelSelection>   // 本 step 捕获、重试保留
  toolSet?: ResolvedToolSet          // dsh-tools 合并：本 step 准入的工具集
}
interface PromptAssembly extends PromptPresentation {  // sections/contexts/variables
  systemUpdates(retry: boolean): readonly SystemUpdate[]   // append 差分或 compaction 后 rebuild
  tools: ToolSchema[]
}
```

【源码 `packages/core/system-prompt/src/index.ts:52-62,154-189`；`agent/src/runtime-types.ts:18-25`；`tools/src/index.ts:18-23`】

---

## 4. 主流程：一次 turn = 零或多个 step 的状态机

`ReactLoopAgent` 的 `Phase` 只有三种：`idle | maintenance | running{abort, turn, step, wakeRequested}`。`kick()` 是唯一的驱动循环：`while (await this.turn()) {}`；`turn()` 返回 true 表示 inbox 还有 pending，需要开下一个 turn。【源码 `agent.ts:52-60,271-284,323-429`】

### 4.1 唤醒与收敛

1. `followup/steer/send(wakeup=true)` → `inbox.splice` 写持久事件 → `wakeDriver()`。
2. `wakeDriver()` 有三种收敛：idle 时直接 `setPhase(running)` 并 `withInitiator(agent, kick)`；maintenance 或“已取消活动”时把 `wakeRequested` 闩锁，等收敛后重放；**已取消的 disposed 活动不闩锁**，因此 teardown 不等任何模型 turn。一个在 idle 时提交的 wake 即使消息随后被清掉，也仍会打开 turn 边界。【源码 `agent.ts:232-254`；JSDoc `runtime-types.ts:234-245`】
3. `cancel()` abort 的 phase signal 是 `AbortController`；turn 内所有异步阶段（pre-step、assemble、prepareCall、stream、工具）都检查 `signal.throwIfAborted()`；`abortedCancelCause()` 从 `signal.reason` 复制可持久化的 cause。【源码 `agent.ts:93-108,189-199`】

### 4.2 turn 的开合

```
turn():
  append turn/start{turn}
  loop:
    step = phase.step + 1
    preStep(target, {turn, step})
      claimed = inbox.claim(target, turn)          // next-step 全部 + (turn boundary 时) 1 条 next-turn
      selection = model.current()                  // secure: 无 provider/model 直接抛错
      toolSet = await tools.resolve({agent, modelSelection, signal})   // 每个 proposed step 一次
      assembly = await systemPrompt.assemble({...assembleContextFor(this, signal), modelSelection, toolSet})
      decision = await dispatch.waterfall('agent/pre-step', {messages: claimed, turn, step, signal, modelSelection},
                    default: enter(claimed + runtimeContextProjection.project(renderedSections)))
      reject -> {kind:'reject'}; else {kind:'enter', messages, startsRequestSeries?, assembly, selection, toolSet}
    reject -> turnEnds = blocked; break
    turnEnds && decision.messages.length === 0 -> break          // 续步空批次
    phase.step === 0 && decision.messages.length === 0 -> turnEnds = completed; break   // 首步被清空/改写为空：turn 有边界但无 step
    append step/start{turn, step}; phase.step = step
    toolRecovery = new ToolCallRecovery(); observe session/event
    stepEnd = await step(decision)
    finally: append step/end; decision.toolSet.dispose()
    if turnEnds && inbox.nextStep.length === 0 -> serial agent/turn-stopping
    if turnEnds && inbox.nextStep.length === 0 -> break
    target = 'next-step'
  finally: append turn/end{turn, reason: turnEnds!}
  if inbox.hasPending -> new AbortController; phase.step = 0; return true
```

【源码 `agent.ts:323-429`】

失败路径的细节：

- step 抛错时，`ToolCallRecovery.results()` 先补写缺失的 `tool/result`（`TOOL_NOT_STARTED`/`TOOL_OUTCOME_UNKNOWN`），再关闭 step；`turn/end` 记录 `error{error: LlmError.failure 或 {message: errorChain, code}}`。【源码 `agent.ts:370-385,398-421`；`session/src/repair.ts:105-198`】
- 取消：`turnEnds = aborted{reason: cause}` 并重新抛出，由 `kick()` 的 catch 吞掉（driver 边界 containment）。
- `max-tokens` 具有粘性：任一步触顶后，后续 completed 不能把 turn 原因降级；`blocked` 来自 pre-step 的 reject；首步空为 `completed`（无 step）。

### 4.3 step：一个模型请求系列 + 工具批次

```
step(decision):
  loop (attempts):
    {config, preparedCall} = prepareRequest(turn, step, decision.selection, signal)
      - persisted controls = 本实例已记录 request/header 的 requestProposal()（去掉 adapterDefaults 标记字段），否则 options.maxTokens
      - seedConfig = deepFreeze({...controls, ...selection})
      - proposed = waterfall('agent/request', {turn,step,signal}, default seedConfig)   // 已废弃；不得改 provider/model/effort
      - preparedCall = llm.prepareCall(proposed, signal)   // 绑定 config + retryPolicy + context + systemPromptUpdate/toolUpdate + adapterDefaults
    currentContext = systemPrompt.refreshContext(assembly, {...assembleContextFor, modelSelection})
    context = runtimeContext.project(renderContextSections(currentContext))
    startsRequestSeries = firstAttempt && decision.startsRequestSeries === true
    for systemUpdates(!firstAttempt) -> append system/message
    if firstAttempt: for each entered message -> append user/message (surfaceOp:'append');
                     runtime-context 源的消息由 context 原位替换（只提交一次）
    request = buildRequest(config, preparedCall, assembly.tools, {turn,step}, startsRequestSeries, signal)
      - canonicalHeader(config, adapterDefaults, tools)
      - 首次/变更/新 series -> append request/header（reason initial|resume|change|series；startsSeries 视情况）
      - 若 tools 名字增减 -> append developer/message（tool-addition/removal；有 addition 时带 headerSeq）
      - provider/model/contextWindow/systemPromptUpdate 变化 -> append request/context
      - deriveMessages(); 首次为每条消息做 deepFreeze 并加入 frozenMessages
      - request = markAgentLoopRequest(Object.freeze({...header.config, messages, toolHistory: session.toolHistory(), tools, sessionId, signal}))
    live = new AssistantStreamAttempt(...)  // 发布 agent/assistant-stream start/chunk 帧
    stream = preparedCall?.stream(request) ?? llm.stream(request)
    for await chunk -> live.push(chunk)
    catch:
      signal.aborted -> 若有可见文本: assistant/message{interrupted:true}；否则 assistant/attempt
      否则 assistant/attempt
    finish:
      error|aborted -> assistant/attempt; waterfall('agent/request-error', {failure, retryPolicy, signal});
                        action retry -> continue（同 step 内重试，不重跑 pre-step/users）
                        else throw LlmError.fromFailure
      success -> assistant/message{message, stream, usage}
      max-tokens -> return {kind:'max-tokens'}  // 不执行工具
      toolCalls = message.content.filter(tool-call)
      none -> return {kind:'completed'}
      tools.execute({calls, signal, agent, log:{turn,step}, maxParallelToolCalls, toolSet})
        additionalContexts -> inbox.splice('next-step', end, 0, [context])
        concluded -> {kind:'completed'} else null（继续下一步）
```

【源码 `agent.ts:431-600,603-643,646-734`】

要点：

- **step 的“一次模型请求”实际可以包含多次 attempt**（重试仍在同一 step、同一 `turn` 内）；但每个 attempt 只写一次 durable settlement：成功/中断写 `assistant/message`，失败/取消写 `assistant/attempt`。这保证了“每次结算恰一条事件”，且不把失败流伪装成模型历史。
- 系统提示与用户批次的提交时机被严格放在 `prepareCall()` 成功之后；`agent/request` 或 `prepareCall` 阶段取消/失败**两者都不提交**（文档与源码一致）。【源码 `agent.ts:437-469`；`docs/architecture.md:120`】
- runtime context 的候选消息与已进入批次的 `runtime-context` 源消息做**原位替换**：已有同类消息时用 `context` 替代（不追加），否则尾部追加；这种“快照式”消息在内容未变时不产生新消息。【源码 `agent.ts:450-467`；`runtime-context.ts:76-92`】
- 请求构造会把 header 之外的一切都做成 `deriveMessages()` 的纯函数：`request = header.config + messages + header.tools`，**没有 `system` 字段**；system prompt 是 surface node 0 的 `system/message`。【源码 `agent.ts:716-733`；`session/src/types.ts:250-267`】

### 4.4 请求头与“系列”

`request/header` 是完整快照（`EpochHeader` = config + adapterDefaults + tools），在以下时机写入：

- 本 loop 实例的第一条请求：`reason: 'initial'`（无基线）或 `'resume'`（已有 header）；
- header 变化：`'change'`（可同时 `startsSeries: true`）；
- header 未变但明确开新消息系列（`startsRequestSeries`、surface replacement 或 plugin message projection 导致 `contentGeneration` 变化）：`'series'`。

`adapterDefaults` 标记“由 adapter materialize 的字段”（reasoningEffort/maxTokens），下次请求提案时这些字段被移除，让当前路由重新解析默认值；显式设置则保留。【源码 `agent.ts:77-83,646-681`；`session/src/types.ts:281-289`；`docs/subsystems/session.md:180-205`】

### 4.5 事件域分类

| 域 | 成员 | 是否持久 | 用途 |
|---|---|---|---|
| durable Session events | `SessionEventMap` 的 surface 变体（5）与 log-only 变体（turn/step 边界、assistant/attempt、request/header、request/context、session/end-seed），以及插件合并的 `agent/inbox/spliced`、`model/selection`、`compaction/*`、`image/offload`、`llm/retry*`、`tool/ptc-dispatch*` 等 | 是，经 `session/event` 广播 | 事实、重放、fork/resume、transcript、telemetry、persistence |
| live `agent/*` events | `agent/created`(serial)、`agent/disposed`、`agent/status`、`agent/inbox/{inserted,claimed,discarded}`、`agent/pre-step`(waterfall)、`agent/request`(waterfall, deprecated)、`agent/request-error`(waterfall)、`agent/assistant-stream`(emit)、`agent/turn-stopping`(serial)、`agent/error`(emit) | 否，process-local | 队列/状态、拦截、请求构造、steering、continuation、错误通知；SDK 需要可回放 transcript 时应消费 `session/event` |
| capability events | `tools/*`、`fs/*`、`llm/stream`、`system-prompt/assemble`、`session/{created,disposed,event,flush}` 等 | 否（个别 `session/*` 是日志通知本身） | 把策略/adapter 挂到 seam，不让 loop 反向依赖插件 |

【源码 `packages/core/agent/src/runtime-types.ts:275-431`；`session/src/index.ts:44-95`；`tools/src/events.ts`；`docs/architecture.md:67-81`；`docs/agent-lifecycle.md:6`】

`agent/*` 全部是 scope-filtered：`agentEvents(loopCtx, this)` 在构造时构建 fused dispatcher，以 agent 本身作为 carrier key；`this` 是 `Scoped<Agent>`，payload 注入 `agent`，二者不可能分叉。`emit` 的每个 listener 都被逐一听 contained（一个 listener 抛错不饿死后续），`serial`/`waterfall` 走 Cordis 对应 dispatch。【源码 `agent/src/dispatch.ts:107-149`】

---

## 5. 会话模型：日志为源，历史为投影

### 5.1 “Model-visible means logged”与 `deriveMessages()`

- `Session.surface` 维护一个**有序的 surface event seq 列表**：surface 事件 append 到尾部，或 `replace{startSeq,endSeq}` 用新节点替换一段现有节点。`surface` 的 `replaceGeneration`（位置替换次数）与 `contentGeneration`（替换 + plugin message projection）驱动派生缓存失效。【源码 `session/src/surface.ts:251-261,627-777`】
- `deriveMessages()` 是缓存投影：generation 不变时只对新增 surface 节点调用 `deriveEventMessage()`；返回**每次新数组、共享的深冻结 Message**。投影规则：`user/message` 原样；`system/message`/`developer/message`/`assistant/message` 的空 content 事件投影为 null；`tool/result` 投影为 tool 消息；其他（turn/step/attempt/header）不投影。替换会删除被 shadow 的节点，因此 compaction 只需一条 `replace` 的 `user/message`。【源码 `session/src/index.ts:753-809`；`surface.ts:120-152`】
- `replace` 校验：被替换的节点必须仍在当前 surface、`sourceEventSeqs` 必须完整覆盖被 shadow 的节点；`assistant/message` 不许带 source；`tool/result` 的替换只能改 content；**surface node 0 若是 `system/message`，只允许被“恰好替换该节点的 system/message”改写**——这是 system prompt 头的保护。【源码 `surface.ts:338-374,463-513`】
- plugin 若想改变已有消息内容，必须把事件声明为 `@messageProjection` 并注册纯 `SessionMessageProjection`；Session 在 append 前验证完整决策、按原 seq 替换投影消息、保持消息身份、递增 `contentGeneration`；缺解释器时 append/restore 拒绝。【源码 `session/src/index.ts:839-847`；`surface.ts:34-47,534-546`】
- 请求侧的冻结：`buildRequest()` 首次把每条消息 `deepFreeze` 并记入 `WeakSet`，请求对象与 header 也冻结；`llm/stream` 的 JSDoc 明确 loop-built request 是“log 的纯函数”，listener 只能读不能改。【源码 `agent.ts:716-733`；`llm/src/index.ts:65-81`】

> 这套设计的本质：**模型历史不是可变数组，而是“对不可变日志的一次投影”**。任何“模型看到过什么”的问题，都能通过重放日志回答；任何想改变模型输入的新机制，都必须先发明一条可持久、可解释的事件。

### 5.2 `request/header` 与请求可重建

`Session.requestHeader()` 增量 fold 最新 `request/header` 快照；`request/context()` fold 最新路由元数据；`toolHistory()` fold 工具声明与 `developer/message` 更新（addition 通过 `headerSeq` 解析历史 schema）。这三者和 `deriveMessages()` 一起构成“请求 = f(log)”的全部输入。【源码 `session/src/index.ts:693-751`；`session/src/tool-history.ts`；`request-header.ts`】

### 5.3 fork / resume / compaction 都从日志派生

- **fork**：`SessionStore.fork(source, boundary?, childId?)` 复制 source 的**含 boundary 前缀**，`buildForkSeed()` 在前缀后追加 `session/end-seed{inherited:true}`，再用 `openTurnClosers(prefix, {kind:'forked'})` 补齐缺失 tool results、`step/end`、`turn/end{forked}`；`inheritedEventCount` 只统计复制前缀。子会话是独立 live session（`isSeeded:true`、继承 cwd、不记 `parentSession`）。【源码 `session/src/index.ts:1149-1166`；`fork.ts:21-30`；`repair.ts:53-98`】
- **resume**：`AgentLoop.resumeWith()` 先 `persistence.open(id,'write')`（先拿写所有权，排除并发 resume/repair），再冷读日志；`interruptedTurnClosers(persisted)` 生成同构 closers（缺失 tool errors、open `step/end`、`turn/end{interrupted}`），通过**同一写句柄**作为普通批次 append；随后 `SessionPreparation` + `initializeAgent` 发布。读侧（session-query）只用内存补齐、不写回。【源码 `agent-loop/src/index.ts:770-841`；`docs/subsystems/persistence.md:108-114`】
- **compaction**：日志括号 `compaction/start → compaction/summary(+user/message replace) → compaction/end` 是事务锁；summary 本身只是一条 `user/message`，`surfaceOp: {op:'replace', startSeq, endSeq}`，被 shadow 的节点仍在原始日志；下一次模型尝试由 system-prompt 的 `systemUpdates()` 重建 system head（清空后续 system 节点、替换 node 0）。`image/offload` 是另一条纯 message projection。压力压缩挂在 `agent/pre-step`（在请求派生之前），溢出恢复挂在 `agent/request-error`（仅在 surface replacement generation 前进时 retry），换模型前检查挂在 `agent/request`（prepend，等路由 listener 选定目标）。【源码 `docs/subsystems/compaction.md:9-23,84-103`；`packages/compaction/compaction-basic/src/index.ts:172-272`】

> 三者的共同点：**没有一条旁路状态**。fork 是“前缀 + 合成闭合事件”，resume 是“读日志 + 修复闭合”，compaction 是“日志内 replace + 摘要事件”。因此 transcript、telemetry、UI、token 计费都可以从同一日志以不同投影得到。

---

## 6. 工具：三级瀑布与并发调度

### 6.1 执行管线

`ToolExecutionPipeline` 是内置 native/PTC 执行器共享的调用管线，阶段为：

```
createExecution
  - 快照 arguments（lossless JSON，深冻结）
  - 分配 opaque ToolExecutionToken；捕获 caller signal / finalizeContent / projectContent
prepare(exec)
  - tools/pre-execute waterfall -> PreToolDecision{allow|deny{cancel}?|ask}
    - ask -> ctx.approval.request(...)：allowed-once 才继续，否则 deny（APPROVAL_*）
  - ctx.tools.checkGuards(exec)：monotonic guards，只能 deny/abstain，不能把 deny 翻回 allow
  - 多次 caller cancellation 检查，未启动的 body 直接给 ABORTED_BEFORE_DISPATCH
dispatch(exec)
  - tools/execute waterfall 包裹 body（可换 signal，不可去 signal；执行器在调用 body 前把 caller signal 重新 fuse 进来）
  - tool.execute(args, exec) -> canonical value -> 校验 output.schema -> render + presentationMeta
  - 取消后已启动 body 必须收敛：成功结果可能被替换为 ABORTED
complete(exec, outcome)
  - projectContent（若声明） -> tools/post-execute waterfall -> PostToolDecision{accept(content|value)|block(feedback)}
  - finalizeContent（快照于开始时；对含失败路径的每个归一化结果恰好调用一次）
  - 物化、冻结、发 tools/result（只读观察，listener 失败被 contained）
```

【源码 `packages/core/tools/src/pipeline.ts:117-183,191-234,263-293,306-336,356-409,507-546`；`docs/tool-execution-pipeline.md`】

关键设计点：

- **pre-execute 不能改写参数**：history、audit、UI、执行必须一致，参数在进入 policy 前已日志化/展示化。要改只能 deny/ask 或 post-execute 替换结果/值。
- `PostToolDecision.accept` 可替换 `content`（呈现策略，保留 canonical `value`）或 `value`（重新校验并重算 content/meta），二者不可同时；`block` 把成功结果变成 `isError` 并带 corrective feedback。**content 替换不是保密边界**：要隐藏 programmatic value 必须 block 或替换 value。
- 失败归一化：未知工具与抛错工具都变成结构化 `isError`（`UNKNOWN_TOOL` 等），因此普通工具失败不会结束 turn。
- `timeoutMs` 只是声明，真正执行由 `tool-call-timeout-policy` 作为 `tools/execute` wrapper 提供；这与“能力是插件”一致。

### 6.2 并发与结果顺序

`executeToolBatch()`：每个 call 用 `block.id/name/arguments` 构造 `ToolExecutionInput`；`executionMode()` 只认 `isConcurrencySafe(args) === true` 为 parallel，其他（未声明、抛错、非 true）一律 exclusive。exclusive 形成屏障；parallel 用有界滚动池（`maxParallelToolCalls ?? executor 配置`）。**policy/results/context 都按 model order 提交**，只有 dispatch/body 可以重叠；一个已开始的 group 在启动下一个 call 前会重新分类（registry 变更可以让未启动 call 变 exclusive）。abort 时停止补充、drain 已启动调用、为跳过调用合成 `ABORTED_BEFORE_DISPATCH` 结果；scheduler 内部失败 drain 后以 `ToolBatchExecutionError(partial)` 拒绝，由 loop 补写 recovery results。【源码 `tools/src/batch.ts:50-96,117-234`】

`tool/call` 在 call 实际开始时写；`tool/result` 在模型顺序提交时写，并 `sourceEventSeqs: [callSeq]` 引用其 call。`toolSet` 是每 step 的准入集合：`tools.resolve({agent, modelSelection, signal})` 逐工具评估 `when` 条件一次，step 结束 `dispose()` 后未启动调用不可再用；executor 与 prompt 使用同一 `toolSet`。【源码 `tools/src/index.ts:264-297`；`tools/src/batch.ts:237-285`】

### 6.3 `tools` 的 scope 与 executor

`ToolsService` 用 `ScopedLayers`：global 层 + 每个 agent scope 层；scoped 工具 shadow global，`restrict({allow,deny})` 只作用于继承的 global 工具，mask 交集；`get/definitions/schemas` 都接受 `(scope, toolSet)`。`setExecutor()` 选择最近 scope 的 `ToolExecutor`；`execute()` 在批次开始时选择一次，已接受的批次即使 provider 随后 unload 也按该 provider 结算。【源码 `tools/src/index.ts:99-120,162-189,239-318,326-378`】

---

## 7. System prompt：协作式装配与 admission

`SystemPrompt` 是注册表 + 装配管线：

- **注册输入**：`PromptSection`（name/order/text/interpolate/complete/replacement/retirement）、`PromptContext`（动态运行时事实，最终物化为 user-role snapshot）、`variable`（`{{name}}`）、`tools(provider)`（返回 `ToolProviderResult{schemas, knownNames}`）。`ScopedLayers` 合并 global 与 scope 链：同名 section 最近 scope 胜，同 scope 内最新注册胜；retirement 只在“可见链上没有任何 live 注册且该 Session 曾提交过该 name”时发生，并由最后 disposed 的定义提供 notice。【源码 `system-prompt/src/index.ts:545-647,700-746`】
- **`assemble()`**：先捕获 committed state 与 `sessionSources`（跨 reload 保留可见 owner），解析 sections/retirements，解析 variables，收集所有 tool provider 的 schema（克隆），按 order+name 排序，最多一个 `complete` section，`orderTools()` 应用 `toolOrder`（必须含 `'<unlisted-tools>'`），contexts 按 order 排序，然后跑 `system-prompt/assemble` waterfall（只改 presentation；`complete` section 在 waterfall 后恢复为唯一 section；tool 声明仍由 provider 所有）。有 Session 时返回 `systemUpdates(retry)` 闭包。【源码 `system-prompt/src/index.ts:691-830`】
- **`systemUpdates(retry)`**：`assembleSystemAdmission()` 把捕获的 rendered sections 与 Session 的 committed admission 比较，产出 `append` 增量（每个 contribution 一个 trimmed text block + 结构化 `source.sections`）或 `rebuild`（先清空/替换后续非空 system 节点，最后替换 head；空 head 也会保留）。首次提交即使无指令也保留 node 0；retry 仅在 `state.needsRebuild`（compaction 后）时产生 rebuild。loop 在每次 attempt 前 append 这些写入。【源码 `system-prompt/src/index.ts:833-860`；`admission.ts`；`system-prompt/src/projection.ts`；`docs/subsystems/system-prompt.md:44-48`】
- **`refreshContext(assembly, context)`**：只刷新已接受的 runtime-context 提供者文本；sections/tools/variables 保持已接受装配，不重跑 provider 与 waterfall。这样重试不会重复执行 plugin 回调，又能让运行时事实在每个 attempt 前刷新。【源码 `system-prompt/src/index.ts:659-679`；`README:74`】
- **runtime context**：`RuntimeContextProjection` 从日志恢复“最后一个仍在 surface 上的 runtime-context 消息”，`project(sections)` 只在内容变化时生成候选 `<system-reminder>` user 消息；后续快照带 supersession 文案，空集合输出 `Current runtime context: none...`；关闭标签会被转义。compaction 若 shadow 了原快照，下一次投影会重新发出。该投影由 loop 在 pre-step 的 fallback 中调用，并在 attempt 提交时原位替换/追加。【源码 `agent-loop/src/runtime-context.ts:37-93`；`agent.ts:296-309,441-467`】

---

## 8. LLM：流协议与 adapter 契约

- **请求**：`GenerateOptions`（§3.7）。`LlmRuntime.prepareCall(config, signal, configure?)` 在**当前 adapter generation** 下解析 exact model 信息（context、defaultMaxTokens、reasoning efforts/default、`systemPromptUpdate`、`toolUpdate`、inputModalities），materialize adapter 默认值并返回一次性 `PreparedLlmCall`（`config`、`retryPolicy`、`context`、`adapterDefaults`、`stream()`）；`stream()` 只能 dispatch 一次且 config 必须匹配，否则 `INVALID_PREPARED_CALL`。这保证 header 记录的能力与真正 dispatch 的 adapter 不会在 HMR 中错配。【源码 `llm/src/index.ts:942-1000`】
- **流**：`llm.stream()` → `ctx.waterfall('llm/stream', options, next)` → `adapterStream()`。最终 adapter 边界把 adapter selection/dispatch/iteration 失败归一为 terminal `finish{kind:'error'|'aborted', failure}`；middleware/consumer 失败保持抛出。adapter 契约：`usage` 在 `finish` 前、`finish` 后无内容；tool-call 参数保持原始 JSON string；一次 adapter 调用 = 一次 provider attempt（adapter 禁用库内 retry）；空 completion 是 `EMPTY_RESPONSE` retryable error；context overflow 统一 `CONTEXT_WINDOW_EXCEEDED`；成功 finish 可带 `ReplayEnvelope`（response-level + per-block），只有“历史 provider 与目标 provider 当前注册到同一个 adapter 实例”时才透传，否则退化为 provider-neutral 内容。【源码 `llm/src/index.ts:1050-1139`；`docs/subsystems/llm-streaming.md:298-311`】
- **装配**：`BlockAssembler` 把 chunks 折成 blocks + usage + finish + replay；`max-tokens` finish 会丢弃所有 tool-call 并同步裁剪 replay per-block entries；`interruptedBlocks()` 仅保留已流出的 text/reasoning（非空白），避免为中断的工具调用伪造结果。`AssistantStreamAttempt` 在 loop 侧复用同一 accumulator/assembler，一边 `push` 发 live frame，一边在 settle 前拿到紧凑 stream/assembled blocks。【源码 `llm/src/assembler.ts:49-179`；`agent-loop/src/assistant-stream.ts:19-141`】

---

## 9. Token meter：对日志的重放测量

`TokenMeter` 不是“实时计数器”，而是每个 Session 一份可重建的 `ReplayState`：

- `_sync(session)` 从 `consumedEvents` 游标开始逐事件 fold：记录最新 `request/header`、`image/offload`、surface 节点价格，并在 `assistant/message` 处保存 anchor（anchorHeader + anchorNodes + 该消息 usage）。`measure(session, requestHeader?)` 取有效 header（可被调用方覆盖），按路由解析 image pricing，然后：
  - 若 anchor 存在且 anchor header 与当前 header 相等：基线 = provider usage（当 usage 总量 ≥ 该 anchor 的完整启发式价格时）或启发式 anchor；`surfaceDeltaTokens = 当前 surface 价格 − anchor surface 价格`（带符号，可增可减）；
  - 否则全量启发式重算（`baseline.kind='estimated'`），`surfaceDeltaTokens=0`；
  - `totalTokens = max(0, baseline + delta)`，`surfaceTokens` 等于节点价格和；`nodes` 深冻结、按 surface 位置顺序（replacement 节点可能 seq 更大但位置更早）。
- 复杂度 O(surface)（每次克隆 positional nodes）；provider usage 是权威锚点，启发式只用于增量；`contextPressure()` 读最新 `pressureTokens/contextWindow` 投影（显式“非原子快照”，换模型可能短暂混配旧压力）。【源码 `packages/llm/token-meter/src/index.ts:117-196,231-293`；`docs/subsystems/token-meter.md`】

对 AOX 的含义：**计量必须能从日志重放**，不能依赖进程内累加器；provider usage 与本地估算要有明确的锚点/增量协议，否则 compaction 压力判断会和真实请求不一致。

---

## 10. PTC 执行器 vs Native 执行器

| 维度 | Native | PTC |
|---|---|---|
| 模型可见工具 | 所有可见 `ToolDefinition` 的 schema | 只有保留名 `run_code`（`describe()` 返回 transport schema + knownNames=[run_code]） |
| Prompt | 工具 schema 直接进 header | 额外两个 section：`tools:ptc-only`(order 800) 与 `tools:sdk`(order 5000，`interpolate:false`)，生成 TypeScript SDK |
| 执行 | `executeToolBatch()` 直接调度每个 call | `run_code` body 在 `PtcRuntime` 中运行；SDK 绑定 `tools.name(args)` 通过同一 `ToolExecutionPipeline` 的 per-run scheduler 嵌套调度 |
| 直呼限制 | 全部可见工具可直呼 | 模型直呼非 `run_code` 名字在 policy 前即 `UNKNOWN_TOOL`（`reject: (name, nested) => !nested && name !== RUN_CODE_NAME`） |
| 日志 | `tool/call`/`tool/result` | 外层 `tool/call`/`tool/result` + 每个 started 子调用 `tool/ptc-dispatch-start`/`tool/ptc-dispatch`（log-only；`deriveMessages()` 忽略，不重新进入模型上下文） |
| 并发 | exclusive 屏障 + 有界并行池 | 每个 program 一条 ordered driver lane：`prepare`/`commit`/日志按提交顺序串行，只有 dispatch/body 重叠；`maxParallelSubCalls` 独立于外层 `maxParallelToolCalls` |
| 取消 | caller signal，body 协作收敛 | run-scoped `AbortController`：外层 abort、program 结算、超时、调用配额耗尽都会 abort 并 drain 子调用；queued-unstarted 子调用静默放弃（不写 start） |
| 中间值 | canonical value 执行期局部，日志只存 content/meta | 程序内中间值 execution-local、不可从日志重建；只有外层 `run_code` 结果有硬上限 |

【源码 `tool-executor-native/src/index.ts:8-22`；`tool-executor-ptc/src/index.ts:17-107`；`ptc.ts:217-796`；`tool-executor-ptc/README.md`】

**重试归属**：adapter 只负责一次 provider attempt；`LlmRuntime` 不重试；唯一的重试缝是 `agent/request-error` 瀑布。`dsh-llm-retry` 是挂在该事件上的执行器：normal/always 两种 provider policy，**等待前先写 `llm/retry` 事件**（retry id/provider/mode/policy key/failure/delay），开始前写 `llm/retry-started`，然后返回 `{kind:'retry'}`，loop 在**同一 open turn、同一 step** 内重跑请求；取消/插件卸载会中止 backoff。`compaction-basic` 也挂在同一瀑布上，处理 `CONTEXT_WINDOW_EXCEEDED`（只有 surface replacement generation 前进才 retry）。【源码 `packages/llm/llm-retry/README.md:12,54-58,82-91`；`compaction-basic/src/index.ts:228-272`；`agent.ts:531-554`】

**取消归属**：turn 拥有 `AbortController`；`agent.cancel` 只 abort phase signal；工具 body 必须观察 `exec.signal`；pipeline 将 wrapper 替换的 signal 与 caller signal 融合（`fuseToolSignals`），保证 wrapper 不能脱离 caller 取消；已启动 body 必须收敛后才把成功结果降级为 `ABORTED`；未启动调用得到 `ABORTED_BEFORE_DISPATCH`；PTC 再把这一契约延伸到程序内子调用。`prepareCall`/`agent/request` 阶段取消不会提交 system 或 user 写入。【源码 `tools/src/pipeline.ts:244-293,750-777`；`agent.ts:437-469`】

---

## 11. 与 Claude Code `query()` 内核的类型层本质差异

说明：Claude Code 侧证据来自 `E:/AOX/claude-code/src/query.ts` 的实际源码；只做结构层对比，不复述其全部内部。

| 维度 | dsh（本项目） | Claude Code `query()` |
|---|---|---|
| 事实源 | append-only `SessionEvent` 日志；`Session` 是唯一 source of truth，`deriveMessages()` 投影模型历史 | `QueryParams.messages: Message[]` 进入 loop；`State.messages` 作为跨迭代可变状态（`query.ts:181-217,268-279`） |
| 迭代形态 | `Agent` 驱动的显式 phase 状态机 + durable `turn/*`、`step/*` 边界；每个 step 的请求是日志的纯函数 | `async function* queryLoop(params)`：一个异步生成器，按 `Continue` 转移在循环内完成请求/工具/压缩，向外 yield `StreamEvent | Message | Tombstone`（`query.ts:219-250`） |
| 压缩 | 日志内 `compaction/*` 括号 + `user/message` replace；下一次 attempt 从日志重建；可 fork/resume 重放 | 在 loop 内计算 `messagesForQuery`，压缩后以 `postCompactMessages` 在内存中替换该视图（`query.ts:365,453-535`）；压缩跟踪 `autoCompactTracking` 在 `State` 里 |
| 拦截 | typed waterfall：`agent/pre-step`、`agent/request`、`agent/request-error`、`agent/turn-stopping`；`tools/*` 三级瀑布；决策类型显式 | 通过 loop 参数、hooks/`canUseTool`、服务依赖在循环内部调用；没有“每边界一个声明式事件族”的同一层抽象 |
| 请求表示 | `GenerateOptions`（深冻结、`markAgentLoopRequest`，携带 `toolHistory`），由 header.config + deriveMessages + header.tools 重组 | 由当前 `messages` 数组与系统/上下文参数直接构造；中途的 snip/microcompact/collapse 都是对数组的本地重写 |
| 恢复语义 | fork/resume/repair 都是日志上的合成事件（`forked`/`interrupted` closers）；“模型看到过什么”可精确重建 | 恢复以消息数组/转录为中心；compaction boundary 消息参与后续上下文（`getMessagesAfterCompactBoundary`），重试/恢复计数是 loop state |
| 类型后果 | `SessionEventMap` 是 merge-extensible 判别联合 + `surfaceOp`/`sourceEventSeqs`；消息不可变、共享、深冻结 | `Message[]` 是可变数组；流与消息混合在生成器 yield 联合中；状态对象跨迭代可变 |

**一句话**：dsh 用“事件日志 + 投影”替代“可变消息数组”，把**所有隐式循环状态显式化为可持久、可解释、可合并的事件**；Claude Code 的 `query()` 是“可变消息数组 + 生成器”的直接管线。前者以更多不变量/类型机械换取可重建性、fork/resume/compaction/审计的一致性；后者以更少的中间层换取实现直观。**类型层最本质的差异不是 `Message` 还是 `Event`，而是“request 是否是 log 的纯函数”**：dsh 是（`request/header` + `deriveMessages()`），Claude Code 的 request 依赖循环内当前的 `messagesForQuery` 数组。

---

## 12. 设计取舍（Trade-offs）

1. **事件溯源 vs 直接消息数组**：换来可重建/可 fork/可 compaction/可审计，代价是每个新模型可见输入都必须设计事件、surface 操作和投影规则，类型与不变量数量显著上升。
2. **step 内重试 vs 独立 attempt 记录**：重试不重复 pre-step/用户提交，保持“同一请求系列”；代价是失败尝试必须以 `assistant/attempt` 结算，且 step 的“一次模型调用”语义在类型上其实是“一次请求系列”。
3. **单一 `Agent` 接口 + 可替换 factory**：消费方只依赖契约；代价是 creation/teardown 的 rollback 事务非常复杂（handle/scope/session/persistence 四层所有权）。
4. **scope-filtered events + merge-extensible maps**：一个注册世界同时解决可见性与生命周期；代价是大量 declaration merging、字符串键、运行时校验和“加载顺序影响”的边界。
5. **工具三级瀑布 + monotonic guard**：允许 hooks/approval/sandbox/timeout/retry 等横切能力；代价是参数不可改写（有意）、结果可被多层替换（需要明确“最终权威”）、并发分类只能 unary（无法表达“与兄弟资源互斥”）。
6. **`request/header` 完整快照**：请求可精确重建、支持部分窗口渲染；代价是每个消息系列/变更都增长日志，需要迁移与压缩策略。
7. **PTC 与 native 同为 `ToolExecutor`**：模型交互可整体切换；代价是 PTC 中间值不可重建、内存无硬上限、runtime 状态保留语义依赖实现。
8. **live `agent/assistant-stream` 与 durable `assistant/message/attempt` 双轨**：UI 可即时增量，回放只读 durable settlement；代价是“进程崩溃在 settlement 之前”会丢失该次 attempt 的流（文档明确承认）。

---

## 13. 优势

- **可重建性极强**：任何请求都能由 `request/header` + `deriveMessages()` + `toolHistory()` 精确重建；fork/resume/compaction/telemetry 全部共享同一事实源。
- **边界清晰**：`Agent` 契约、`ToolExecutor` 契约、`LlmAdapter` 契约、`SessionProjection` 契约都以类型显式化；能力替换不需要改 loop。
- **取消与失败语义工程化**：cause 落地到 `turn/end`；失败 attempt 保留流；工具取消区分 before/after body；重试只在 durable 边界发生。
- **协作式装配**：system prompt 的 section 注册、admission 差分、complete/replacement/retirement 通知、runtime context 快照，处理了“提示词变更如何进入历史”的难题。
- **并发结果确定**：policy/结果按 model order 提交，exclusive 屏障 + 滚动池，abort 时合成结果保持日志可回放。
- **文档密度高且很多是生成/核对过的**（如 event matrix、persistence catalog），极大降低理解成本；源码注释把不变量写进类型与 JSDoc。

---

## 14. 局限与风险

- **复杂度**：事件 sourcing + Cordis + scope + 多层 waterfall，学习曲线陡；大量“不可见约定”散落在 JSDoc/Agent Notes。
- **文档漂移**：已发现 `docs/subsystems/core.md:419` 的“thirteen core event variants”漏掉 `developer/message`（源码 14 个）；任何自动生成目录也可能滞后。
- **日志增长**：完整 `request/header` 快照、`assistant/message` 内嵌紧凑 stream、tool 参数/结果全部持久化；长期任务依赖 compaction 与迁移。
- **进程内只保证**：`agent/*` 与 initiator scope 都是 process-local；跨 worker/进程需显式携带身份。硬崩溃在 settlement 前会丢失 attempt 流。
- **根关闭持久性**：agent-loop README 明确记录“root context 关闭时可能有最终 `turn/end` 只在内存、未落盘”的已知限制。
- **无内置 turn 预算**：工具调用/steering 会继续当前 turn；必须由 `agent/turn-stopping` 等扩展点自行限流。
- **token meter 是估算**：启发式 + usage 锚点，`contextPressure` 非原子；跨模型切换可能短暂混配。
- **PTC 可观测性**：中间值不可从日志重建，只有外层结果有硬大小上限；runtime 状态保留依赖 provider。
- **并发策略表达力**：`isConcurrencySafe` 是 unary，无法声明“与某类兄弟互斥”；需要比较兄弟资源的调用只能 exclusive。

---

## 15. 对 AOX（Rust 单一核心 + TUI/GUI 双原生前端）的启示

1. **把事件日志定为单一核心契约**：Rust 侧用 `enum SessionEvent`（serde internally tagged）+ `SessionStore`（单写者、append-only、seq 连续）；`derive_messages()` 作为纯投影。不要用 `Vec<Message>` 充当事实源——否则 fork/resume/compaction/审计会分裂成多套状态。
2. **类型层复用 dsh 的“Map → union”思想**：Rust 的 `enum` + `#[non_exhaustive]` 可表达 merge-extensible 变体；但插件扩展更适合 feature-gated enum + `serde(other)`/版本化，而不是 TS 的 declaration merging。给未知事件加 `ignorable` 语义。
3. **区分 LiveEvent 与 DurableEvent**：TUI 与 GUI 订阅同一 live 流（assistant delta、inbox/status、tool 执行状态）；回放/transcript/fork 只读 durable 日志。`assistant-stream` 的 start/chunk/end 与 `assistant/message|attempt` 的“先结算、后发 committed end”模式值得照搬。
4. **显式状态机**：`Phase = Idle | Maintenance | Running{turn, step, cancel_token, wake_requested}`；wake 闩锁与“取消后唤醒改投 next-turn”是容易漏掉的正确性细节；`whenIdle()` 要跟随替换后的活动。
5. **AgentHandle 作为能力**：`create/resume -> AgentHandle { agent, dispose }`；disposer 只能是 holder；factory 是结构性共同所有者。创建事务按 dsh 的顺序（session enter/announce → setup → agent announce）设计 rollback。
6. **工具层用 trait + 中间件链**：`ToolDefinition`（schema/output/execute/present）+ `pre_execute/execute/post_execute` 三条 middleware；参数不可改写；monotonic guard 只能 deny；结果按模型顺序提交、body 可重叠。并发分类返回 `enum ExecutionMode { Parallel, Exclusive }`，未知/错误一律 Exclusive。
7. **Prompt 作为装配结果而非字符串**：`Vec<Section{name, order, text, complete, replacement, retirement}>` + `ToolSchema` provider + runtime context snapshot；与已提交 admission 做 diff，输出 `SystemUpdate::{Append, Rebuild}`；compaction 后重建 head。
8. **LLM 边界**：`trait LlmAdapter { async fn stream(&self, req) -> Stream<StreamChunk> }`；`prepare_call` 绑定一次 adapter generation（config/retry policy/context/modalities）；adapter 只做一次 attempt，重试只在 `agent/request-error` 等价 seam 上做，并把 retry 计划先写日志再等待。
9. **计量从日志重放**：`measure(session, header_override)` 用 provider usage 锚点 + 启发式增量；token 估算器应是可替换服务，而不是散落在 compaction 里。
10. **PTC 作为可选执行器**：先实现 native；把 `run_code`/程序化工具调用留成 `ToolExecutor` 的一个实现，并保留“子调用也走同一管线、子调用日志 not model-visible”的规则。
11. **TUI/GUI 双原生前端**：Core 暴露（a）durable session API（append/derive/fork/resume/flush），（b）live event bus（agent/status、assistant stream、tool states），（c）projection snapshots（inbox、model selection、token pressure）。TUI 与 GUI 都只依赖这三层，不各自维护会话状态；前端不折叠原始日志。
12. **测试策略**：把“从日志重建请求”做成单元/快照测试（dsh 有 `request-reconstruction.spec.ts` 等）；fork/resume/crash-repair 用固定日志 fixtures；工具调度用有序结果 + abort 的日志断言。

---

## 16. 证据索引（实际读过的关键文件）

**文档**
- `docs/architecture.md`：`#events`(67-81)、`#turn-flow`(83-130)、`#session-log`(132-142)、`#capability-seams`(144-150)
- `docs/agent-lifecycle.md`：整篇（sequence diagram 与 maintenance notes）
- `docs/event-producer-consumer.md`：generated matrix
- `docs/subsystems/core.md`：1-500（Agent/AgentHandle/Inbox/Model/TurnBoundary/ToolDefinition）
- `docs/subsystems/session.md`：9-430（event vocab/surface/types）、700-790（derived history/fork/TurnEndReason）
- `docs/subsystems/tools.md`：220-579（executors/pipeline/DSL）
- `docs/subsystems/system-prompt.md`：1-127
- `docs/subsystems/llm-streaming.md`：255-435（adapter contract/retry/usage/BlockAssembler）
- `docs/subsystems/token-meter.md`：整篇
- `docs/subsystems/compaction.md`：整篇
- `docs/subsystems/persistence.md`：9-114（handle/flush/crash recovery）
- `docs/subsystems/scope.md`：整篇
- `docs/tool-execution-pipeline.md`：整篇
- package READMEs：`core/agent`, `core/agent-loop`, `core/session`, `core/tools`, `core/system-prompt`, `core/scope`, `core/tool-executor-ptc`, `llm/llm`, `llm/llm-retry`, `llm/token-meter`, `compaction/compaction-basic`

**源码（主要）**
- `packages/core/agent/src/types.ts:15-123`；`runtime-types.ts:15-431`；`index.ts:59-217`；`dispatch.ts:107-176`；`model-selection.ts:73-175`
- `packages/core/agent-loop/src/agent.ts:52-735`；`index.ts:290-844`；`inbox.ts:26-232`；`assistant-stream.ts:19-141`；`runtime-context.ts:37-93`
- `packages/core/session/src/types.ts:90-581`；`index.ts:304-810,1149-1218`；`surface.ts:120-777`；`fork.ts:21-30`；`repair.ts:53-211`；`known-event-types.ts:22-93`；`preparation.ts`；`request-header.ts`；`tool-history.ts`
- `packages/core/tools/src/contracts.ts:17-418`；`pipeline.ts:63-807`；`batch.ts:50-285`；`schema.ts:86-646`；`index.ts:99-404`；`executor.ts:19-102`；`events.ts:6-57`
- `packages/core/system-prompt/src/index.ts:52-864`；`admission.ts`；`projection.ts`
- `packages/core/scope/src/index.ts:14-204`
- `packages/core/tool-executor-native/src/index.ts:8-35`
- `packages/core/tool-executor-ptc/src/index.ts:17-107`；`ptc.ts:217-796`；`types.ts:11-70`
- `packages/core/agent-default-model/src/index.ts:1-98`
- `packages/llm/llm/src/types.ts:14-608`；`index.ts:60-1204`；`message.ts:8-350`；`assembler.ts:38-208`；`assistant-stream.ts`；`retry-policy.ts`
- `packages/llm/token-meter/src/index.ts:45-296`
- `packages/compaction/compaction-basic/src/index.ts:162-272`
- 对比：`E:/AOX/claude-code/src/query.ts:181-279,365-535`（`QueryParams.messages`、`State` 可变状态、`messagesForQuery`/`postCompactMessages`）

---

## 17. 未决问题 / 未验证点

- 未运行任何测试或构建；结论来自源码与文档静态阅读。
- 未深入 Cordis 内核（`waterfall`/`serial`/`emit` 的精确调度与 `ctx.effect` 语义仅按 JSDoc 与调用方式理解）。
- 未逐行核对 `session-projection` 的 checkpoint/远端快照机制（只读了 README 概要与本子系统的用法）。
- 未核对 `agent/request` 废弃迁移指南与旧 listener 的兼容行为（只在 JSDoc 中看到 deprecated）。
- 未检查 `assistant-stream.ts`（llm）中 `AssistantStreamAccumulator` 的紧凑化算法细节。
- Claude Code 侧只读了 `query.ts` 的结构性代码；其 compaction/history/persistence 实现细节未展开，因此对比结论限定在“循环内核 + 消息状态”层面。
- 未验证 `docs/subsystems/core.md` 之外其他生成目录（tool-catalog/config-catalog）与源码的一致性。
