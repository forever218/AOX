# 02 · Claude Code 架构详解

> 分析对象：`@anthropic-ai/claude-code@2.1.88` 的 source map 恢复树（`E:/AOX/claude-code`），`src/` 共 2,040 个文件 / 554,160 行。
> 本章引用格式为 `src/...:行号`，行号沿用恢复树物理行号；部分类型在恢复过程中被擦除，文中标注“待确认”。
> 本章是机制级拆解：讲清每个子系统的职责、数据流、契约、失败语义与设计取舍；逐文件索引可回查 `docs/22-源码全量索引.md`。

---

## 0. 摘要

Claude Code 不是“聊天客户端加插件”，而是一台**面向本地工作区的 agent 运行时**。它的架构可以概括为十句话：

1. **单一内核、多形态外壳**：整个会话由 `query()` 这一个 async generator 状态机驱动；交互 REPL、`-p/--print` 无头模式、Agent SDK、`mcp serve`、IDE 扩展、Bridge 远程与 CCR 云端全部复用它，差异只在消息映射与权限 UI。
2. **四层入口收敛**：`dev-entry.ts` → `entrypoints/cli.tsx`（零依赖 fast-path）→ `main.tsx` 的 `main()`（模式判定）→ `run()`（Commander 命令树），交互路径最终挂载 `<App><REPL/></App>`。
3. **工具即对象插件**：唯一契约 `Tool<Input,Output,P>` 把 JSON schema、执行函数、权限自检、只读/并发标记、进度与 React 渲染收进同一对象；`buildTool()` 用 fail-closed 默认值补齐缺席成员。
4. **权限是分层管线**：规则引擎（8 种来源、allow/deny/ask）→ 工具自检 → 7 种模式 → auto 分类器 → 人工对话框/hook/远程 bridge 竞速；不变量是 **deny > ask > allow**，且 bypass 模式不能绕过 deny、内容级 ask、必须交互与安全路径检查。
5. **上下文是缓存优先工程**：系统提示词是带缓存边界的字符串数组；工具池按名称分区排序；动态内容尽量走附件而不是改系统提示词——一切都是为了不打破 prompt cache 的字节稳定性。
6. **压缩是一条分层防线**：工具结果预算 → snip → microcompact → context collapse → autocompact（会话记忆优先，回退全量摘要）→ 阻塞上限；压缩后按固定顺序重建文件/skill/plan/agent 附件与 SessionStart hooks。
7. **持久化是只追加 JSONL**：每会话一个 `<sessionId>.jsonl`，消息以 `parentUuid` 组成 DAG，元数据混写同行；`Project` 单例 100ms 批量写、UUID 去重、叶子回溯恢复。
8. **两套状态容器**：进程级单例 `bootstrap/state.ts`（sessionId/cwd/遥测/latch）与 React 侧 `AppState`（85 个顶层字段，34 行 `createStore`），后者通过 `useSyncExternalStore` 以 selector 切片订阅；会话消息 `Message[]` 刻意不在 AppState 中。
9. **横切能力全部内建**：27 种 Hooks、90 个编译期 feature flag、两套遥测后端、GrowthBook 远程开关、AbortController 取消语义、SessionEnd 预算化退出。
10. **复杂度高度集中**：`utils`（18.2 万行）与 `components`（10.6 万行）合计占全库 51.9%，是典型的“上帝 utils + 巨石 UI”；这既是它工程完成度的来源，也是移植与维护的最大成本。

---

## 1. 产品定位与运行形态

**定位。** Claude Code 是 Anthropic 官方的 agentic coding 工具，运行在终端里，直接操作本地工作区：

- **模型侧**：Anthropic Messages API（含 Bedrock/Vertex/Foundry 三类企业 provider），流式 SSE + 工具调用循环。
- **本地侧**：文件读写/编辑、shell 执行、ripgrep 搜索、LSP 代码智能、Jupyter、WebFetch/WebSearch、MCP 外部能力。
- **会话侧**：JSONL transcript、恢复/分叉、文件级回滚检查点、成本与统计、30 天清理。
- **协作侧**：子代理/fork/teammate/swarm、coordinator 模式、cron 定时任务、Bridge 远程控制与 teleport。
- **界面侧**：自研 Ink（React 19 reconciler + 纯 TS Yoga + 单元级 diff），交互 REPL 与无头 NDJSON 流双形态。

**运行形态。** 同一个可执行文件通过参数与环境分流为至少七种形态：

| 形态 | 触发 | 入口 | 特点 |
|---|---|---|---|
| 交互 REPL | 默认（stdout 为 TTY） | `screens/REPL.tsx` | Ink 渲染、键位、权限对话框 |
| 无头打印 | `-p/--print` 或 stdout 非 TTY | `cli/print.ts` + `QueryEngine` | NDJSON 事件流，供脚本/CI 消费 |
| Agent SDK | SDK 库调用 | `QueryEngine.submitMessage()` | 以 `AsyncGenerator<SDKMessage>` 暴露会话 |
| 反向 MCP 服务器 | `mcp serve` | `entrypoints/mcp.ts` | 把 Claude Code 自己当作 MCP server |
| IDE 扩展 | IDE 启动 + lockfile | `useIDEIntegration` | IDE 以 MCP server（`sse-ide`/`ws-ide`）接入 |
| Bridge 远程 | `claude remote-control` 或 `/remote-control` | `bridge/` | 手机/claude.ai 控制本地会话 |
| 云端 CCR | `--sdk-url` / 云端环境 | `cli/print.ts` + `remote/` | 容器内运行、上游代理、teleport |

这些形态共享同一 `query()` 内核，区别只在于：消息如何映射为 UI/SDK 事件、权限 ask 如何被回答（本地对话框、hook、远程控制消息或自动拒绝）。

## 2. 规模、代码布局与总体分层

### 2.1 规模

| 维度 | 数值 |
|---|---:|
| `src/` 文件数 / 行数 | 2,040 / 554,160 |
| `.ts` / `.tsx` | 1,422 / 380,821 行；566 / 173,222 行 |
| 一级目录 / 目录总数 | 38 / 340 |
| `src/` 根文件 | 20 个 / 14,370 行 |
| ≥400 行 / ≥1000 行文件 | 355 个（63.55% 行数）/ 102 个（35.52% 行数） |
| 最大文件 | `screens/REPL.tsx` 7,087；`main.tsx` 6,744；`cli/print.ts` 5,592；`utils/messages.ts` 5,511；`utils/sessionStorage.ts` 5,105 |
| feature flag | 90 个不同 flag、970 处 `feature('X')` 调用、212 个文件 |
| 环境变量 | 197 个不同的 `CLAUDE_CODE_*` 变量 |

集中度：`src/utils`（574 文件 / 181,768 行）与 `src/components`（406 / 106,015）合计占全库 51.9%；再加 `services`、`tools`、`commands`，前五个一级目录占 76.9%。

### 2.2 分层

```mermaid
flowchart TB
  subgraph L1["入口层"]
    DE["dev-entry.ts"]
    CLI["entrypoints/cli.tsx<br/>fast-path 分发"]
    MAIN["main.tsx<br/>Commander 与模式判定"]
    PRINT["cli/print.ts<br/>无头 / SDK"]
  end
  subgraph L2["会话与编排层"]
    REPL["screens/REPL.tsx"]
    QE["QueryEngine.ts"]
    Q["query.ts<br/>查询循环"]
    APP["components/App.tsx"]
  end
  subgraph L3["能力层"]
    TOOLS["tools/ 与 Tool.ts"]
    CMDS["commands/"]
    SVC["services/<br/>API / MCP / compact / oauth / analytics"]
    BRIDGE["bridge/ remote/ server/"]
    TASKS["tasks/ 与 swarm/"]
  end
  subgraph L4["基础设施层"]
    UTILS["utils/"]
    STATE["state/ 与 bootstrap/"]
    INK["ink/ 与 components/"]
    NATIVE["native-ts/ vendor/ shims/"]
  end
  DE --> CLI --> MAIN
  MAIN --> REPL
  MAIN --> PRINT
  MAIN --> APP
  REPL --> Q
  QE --> Q
  PRINT --> QE
  Q --> TOOLS
  Q --> SVC
  REPL --> CMDS
  REPL --> INK
  TOOLS --> UTILS
  SVC --> UTILS
  TASKS --> Q
  BRIDGE --> SVC
```

**依赖方向的经验规则**（源码没有强制检查，但实际代码基本遵循）：

1. 入口层只做参数嗅探与模式分发，重模块全部 `await import()`；`--version` 路径零依赖返回（`src/entrypoints/cli.tsx:47-59`）。
2. 会话层只依赖“能力接口”：`query()` 通过 `QueryDeps` 注入 `callModel/microcompact/autocompact/uuid` 四个 I/O（`src/query/deps.ts:21-39`）。
3. 能力层共享 `utils` 与 `state`，但存在跨层引用（工具直接 import analytics 与 token 估算）；横切关注点不单独成层，而是以“hook 点 + 全局单例 + 编译期开关”弥散在各层。

## 3. 启动链与模式判定

### 3.1 四层收敛

```mermaid
sequenceDiagram
  autonumber
  participant DE as dev-entry.ts
  participant CLI as entrypoints/cli.tsx
  participant MAIN as main.tsx
  participant CMD as commander
  participant INIT as entrypoints/init
  participant SETUP as setup.ts
  participant UI as interactiveHelpers
  participant REPL as screens/REPL
  DE->>CLI: 探测缺失导入 + --version/--help 快路径 + 转发
  CLI->>MAIN: 动态 import 后调用 main()
  MAIN->>MAIN: argv 重写 / 模式判定 / eagerLoadSettings
  MAIN->>CMD: run() 构建 program
  CMD->>INIT: preAction → init()
  INIT->>INIT: config / safe env / CA / mTLS / proxy / preconnect
  CMD->>MAIN: 默认 action(prompt, options)
  MAIN->>MAIN: 权限上下文 / MCP 配置 / 工具池
  MAIN->>SETUP: setup()
  SETUP->>SETUP: setCwd / hooks 快照 / worktree / 预取
  MAIN->>UI: showSetupScreens()
  UI->>UI: Onboarding → TrustDialog → MCP 审批
  MAIN->>REPL: launchRepl()
```

- **模式判定**在 `src/main.tsx:1113-1120`：`-p/--print`、`--init-only`、`--sdk-url` 任一存在，或 stdout 非 TTY，即走无头路径。
- **信任边界**：信任前只应用安全环境变量；用户在 TrustDialog 确认后，才应用完整 env、启动 LSP、连接 MCP、执行 SessionStart hooks（`src/entrypoints/init.ts:71-84`、`src/interactiveHelpers.tsx:250-260`）。这是“打开一个陌生仓库不执行仓库代码”的核心保证。
- **优雅退出**统一走 `gracefulShutdown()`：终端恢复 → cleanup 2s → SessionEnd hooks → 分析刷新 500ms → failsafe `max(5000, hookTimeout+3500)`（`src/utils/gracefulShutdown.ts:391-528`）。

### 3.2 启动期资产

启动过程会并行预取：设置与托管策略、GrowthBook 远程开关、OAuth 凭据、模型能力元数据、MCP 配置、技能与插件缓存、CLAUDE.md。预取的共同约束是“不得改变 prompt cache 前缀”：能延后的内容一律延后到首次需要时，或改为附件增量注入。

## 4. 查询内核：单一 async generator 状态机

### 4.1 `query()` 与 `queryLoop()`

整个查询生命周期由 `query()`（`src/query.ts:219`）驱动，它只是包住 `queryLoop()` 并在正常返回时把本轮消费过的队列命令标记 `completed`。`queryLoop()`（`src/query.ts:241`）是一个 `while (true)` 循环，用不可变快照式 `State` 加 6 个显式 `continue` 站点与 1 个循环末尾的 `next_turn` 状态写回（源码注释统称 “7 continue sites”，`src/query.ts:289-290`）构成状态机，最终 `return` 一个 `Terminal` 原因对象。

`State` 的字段（`src/query.ts:204-217`）：

| 字段 | 含义 |
|---|---|
| `messages` | 本轮完整历史（含工具结果/附件） |
| `toolUseContext` | 工具执行上下文（abort、工具表、readFileState、AppState 读写） |
| `autoCompactTracking` | 压缩跟踪：`{ compacted, turnId, turnCounter, consecutiveFailures }` |
| `maxOutputTokensRecoveryCount` | max_output_tokens 续写次数（上限 3） |
| `hasAttemptedReactiveCompact` | 防止 compact→413→compact 死循环 |
| `maxOutputTokensOverride` | 单轮 max_tokens 覆盖（如 64k 升级） |
| `pendingToolUseSummary` | 上一轮工具摘要的未决 Promise |
| `stopHookActive` | Stop hook 阻断后是否重进 |
| `turnCount` | 从 1 开始的轮数 |
| `transition` | `Continue`：记录“为什么继续” |

**Terminal 终态**（从所有 return 站点穷举，类型定义在恢复树中丢失）：`blocking_limit`、`image_error`、`model_error`、`aborted_streaming`、`prompt_too_long`、`completed`、`stop_hook_prevented`、`aborted_tools`、`hook_stopped`、`max_turns`。

**Continue 继续原因**：`next_turn`、`collapse_drain_retry`、`reactive_compact_retry`、`max_output_tokens_escalate`、`max_output_tokens_recovery`、`stop_hook_blocking`、`token_budget_continuation`。

状态机骨架：

```ts
while (true) {
  let { toolUseContext } = state
  const { messages, autoCompactTracking, ... } = state
  // ...每一轮：预处理 → 模型流 → 工具循环 → 收尾判定...
  state = next   // continue 站点整体替换
}
```

`queryLoop` 内部不直接修改 `state`，而是整体替换——这是为将来抽出纯 reducer 做准备（`src/query/config.ts:8-14` 注释）。

### 4.2 每轮迭代的八个阶段

1. **轮次准备**（`src/query.ts:307-363`）：解构 `state`；先 `yield { type: 'stream_request_start' }` 让 UI 切到 requesting；生成/递增 `queryTracking`；以新对象替换 `toolUseContext`。
2. **上下文预处理**（`365-543`）：
   - `getMessagesAfterCompactBoundary(messages)` 只保留最近一次 compact 之后的消息；
   - `applyToolResultBudget(...)` 对聚合工具结果做消息级预算替换；
   - `HISTORY_SNIP` → `snipCompactIfNeeded`，并把 `tokensFreed` 传给 autocompact；
   - `microcompact`（缓存编辑或时间触发）；
   - `CONTEXT_COLLAPSE` → `applyCollapsesIfNeeded`；
   - `autocompact`（成功则 yield 全部 post-compact 消息并重置 tracking，失败累计 `consecutiveFailures`）。
3. **构造请求参数**（546-590）：写回 `toolUseContext.messages`；初始化 `assistantMessages/toolResults/toolUseBlocks/needsFollowUp`；按权限模式与 200k 判断决定 `currentModel`。
4. **阻塞上限预检**（615-648）：超过 `isAtBlockingLimit` 直接 yield `PROMPT_TOO_LONG_ERROR_MESSAGE` 并 `return { reason: 'blocking_limit' }`，为手工 `/compact` 保留空间。
5. **流式 API 调用**（652-954）：`deps.callModel(...)` 逐条消费；可恢复错误先扣留；`tool_use` 块交给 `StreamingToolExecutor`；捕获 `FallbackTriggeredError` 切模型重试。
6. **错误兜底**（955-997）：图片错误 → `image_error`；其余错误先补齐缺失 tool_result，再产出合成 API error 消息，返回 `model_error`。
7. **收尾判定**（999-1357）：post-sampling hooks → 流中止处理 → 若无 tool_use：413 恢复（collapse drain → reactive compact）→ max_output_tokens 恢复（8k→64k 或续写提示）→ Stop hooks → token 预算续写 → `completed`。
8. **工具执行与下一轮**（1359-1723）：流式或批处理执行工具；中止检查；hook 停止检查；附件注入（队列命令、记忆/技能预取）；刷新工具；`maxTurns` 检查；构造 `next` State 继续。

### 4.3 状态机总图

```mermaid
flowchart TD
    A["query 入口：初始化 State 与 QueryConfig"] --> B["yield stream_request_start"]
    B --> C["预处理：compact 切片 / 结果预算 / snip / microcompact / collapse / autocompact"]
    C --> D{"达到阻塞上限？"}
    D -- 是 --> Z1["return blocking_limit"]
    D -- 否 --> E["deps.callModel 流式调用"]
    E --> F{"可恢复错误被扣留？"}
    F -- prompt too long --> G["collapse drain → reactive compact"]
    G -- 恢复 --> B
    G -- 失败 --> Z2["yield 错误；return prompt_too_long"]
    F -- max output tokens --> H["升级 64k 或注入续写提示"]
    H -- 重试 --> B
    H -- 耗尽 --> I["露出错误"]
    E --> J{"有 tool_use 块？"}
    J -- 否 --> K["Stop hooks + token 预算"]
    K -- blocking --> B
    K -- prevent --> Z3["return stop_hook_prevented"]
    K -- 预算续写 --> B
    K -- 完成 --> Z4["return completed"]
    J -- 是 --> L["执行工具：流式执行器 或 runTools"]
    L --> M{"已中止？"}
    M -- 是 --> Z5["return aborted_tools"]
    M -- 否 --> N["附件 + 队列命令 + 预取"]
    N --> O{"超过 maxTurns？"}
    O -- 是 --> Z6["return max_turns"]
    O -- 否 --> B
```

### 4.4 流式事件到消息的映射

`queryModel()`（`src/services/api/claude.ts:1017-2892`）把 SSE 事件累积到 `contentBlocks[]`：

| SSE 事件 | 处理 |
|---|---|
| `message_start` | 保存 `partialMessage`，记录 TTFT，更新 usage |
| `content_block_start` | 以 `part.index` 为下标建立可变内容块副本（tool_use.input=''、text=''、thinking+signature） |
| `content_block_delta` | 按 delta 类型累加：`input_json_delta → input += partial_json`、`text_delta`、`thinking_delta`、`signature_delta`；类型不匹配直接抛错 |
| `content_block_stop` | 用 `partialMessage` + 单块内容构造一条 `AssistantMessage`，规范化后 push 并 yield |
| `message_delta` | 更新 usage；`stopReason = delta.stop_reason`；**原地修改**最后一条消息的 `usage/stop_reason` |
| `message_stop` | 空操作 |
| 任意事件 | 额外 `yield { type:'stream_event', event, ttftMs }` 供 UI 增量渲染 |

关键设计：**一条 assistant 响应会被拆成 N 条 `AssistantMessage`（每个 content block 一条）**，它们共享同一个 `message.id`；发回 API 前 `normalizeMessagesForAPI()` 按 `message.id` 合并。`message_delta` 必须原地修改而不是替换对象，因为 transcript 写队列持有该消息引用并延迟 100ms 序列化（`claude.ts:2236-2241`）。

**流式回退（非流式兜底）**：流消费期失败时，若未被禁用，则 `onStreamingFallback()` 通知 `query.ts`，`query.ts` 为已产出的 assistant 消息 yield `tombstone`、清空缓冲、`discard()` 旧工具执行器并重建，然后以非流式请求重发（`claude.ts:2464-2594`、`src/query.ts:712-741`）。这解决“流式副产物不可撤销”的问题。

### 4.5 工具循环：两条路径，一个内核

**流式执行器**（默认，受 `tengu_streaming_tool_execution2` gate 控制，`src/query.ts:561-568`）：

- 收到 assistant 消息时，把其中每个 `tool_use` 块交给 `StreamingToolExecutor.addTool()`；模型还在输出时工具就可能开始执行。
- 调度规则（`StreamingToolExecutor.ts:129-151`）：无执行中的工具 → 可执行；否则只有“本工具并发安全且所有执行中工具都并发安全”才可执行；`processQueue()` 顺序扫描，遇到非并发安全且不能执行的工具就 `break`，保证互斥工具顺序。
- **只有 Bash 工具的错误会级联**：Bash 失败时 `siblingAbortController.abort('sibling_error')`，取消兄弟工具（`StreamingToolExecutor.ts:347-364`）。
- 结果严格按 `tools` 顺序输出；进度消息走旁路立即输出，不阻塞结果顺序。
- 并发工具不支持 `contextModifier`；只有非并发工具的 modifier 会顺序应用。

**非流式编排**（`toolOrchestration.ts:19-82`）：`runTools()` 把 `tool_use` 按 `isConcurrencySafe` 分区——连续的安全工具合并为一个并发批，非安全工具各自单独成批；并发上限 `CLAUDE_CODE_MAX_TOOL_USE_CONCURRENCY` 或默认 10。

**共享内核**：两条路径最终都走 `runToolUse()`；工具结果 yield 后立即被 `normalizeMessagesForAPI([message], tools)` 转成 API 形态。若流式在工具中途失败/中止，`yieldMissingToolResultBlocks()` 为每个 `tool_use` 生成 `is_error: true` 的合成结果，保证 API 配对完整。

### 4.6 中断语义

`AbortController` 是唯一取消原语，语义靠 `reason` 承载：

| reason | 触发 | 行为 |
|---|---|---|
| `'interrupt'` | 用户在“可中断工具执行中”再次提交输入 | 只取消 `interruptBehavior === 'cancel'` 的工具；`block` 工具继续跑；随后注入排队消息 |
| 默认/其他 | 用户 ESC | 取消一切；产出 `createUserInterruptionMessage` |

`createChildAbortController`（`utils/abortController.ts:68-99`）用 `WeakRef` 建立父→子单向传播：父 abort 会 abort 子；子 abort 不影响父；子被 abort 时自动移除父上的监听，避免长会话监听器泄漏。工具权限对话框拒绝时，子控制器会**上抛** abort 到 query 级控制器，从而结束 turn。

### 4.7 重试、错误扣留与模型降级

**`withRetry`**（`src/services/api/withRetry.ts:170-517`）：

- 重试上限 10 次（`DEFAULT_MAX_RETRIES`；循环为 `maxRetries + 1`，即最多 **11 次尝试**），指数退避 `500ms * 2^(n-1)` 封顶 32s，加 0–25% jitter；`retry-after` 头优先。
- 客户端刷新：首次、401、OAuth revoked 403、Bedrock/Vertex 凭据错误、ECONNRESET/EPIPE 时重建 client。
- **529 处理**：非前台 querySource（摘要、标题、分类器）立即 `CannotRetryError`，避免容量雪崩时放大请求；前台累计连续 529，达到 3 次且配置了 `fallbackModel` 时抛 `FallbackTriggeredError`。
- **上下文溢出自适应**：匹配 “input length and max_tokens exceed context limit” 的 400，计算可用窗口并下调 `max_tokens` 重试。
- **持续重试模式**（ant-only）：429/529 无限重试，最大退避 5min，每 30s 切块 sleep 并 yield keep-alive。

**流空闲看门狗**：`CLAUDE_ENABLE_STREAM_WATCHDOG` 开启时，流循环上设 `STREAM_IDLE_TIMEOUT_MS`（默认 90s），一半时间发 warning；超时后 abort 流并检查 `streamIdleAborted` 转非流式回退，而不是当作正常完成（`claude.ts:1868-1930`、`2305-2325`、`2405-2415`）。

**错误扣留（withhold-then-recover）**：可恢复错误先不 yield 给消费方，避免 SDK 看到中间错误就终止会话；恢复失败才露出（`src/query.ts:166-179` 长注释）。扣留的错误类型包括 `isWithheldPromptTooLong`、`isWithheldMediaSizeError`、`isWithheldMaxOutputTokens`。

**模型降级**：`FallbackTriggeredError` 到达 `query.ts` 后：切 `currentModel = fallbackModel`；为旧 assistant 消息补齐合成 tool_result；`discard()` 并重建流式执行器；更新 `toolUseContext.options.mainLoopModel`；ant 用户重建 history 时 `stripSignatureBlocks`（thinking 签名与模型绑定，换模型会 400）；yield “Switched to X due to high demand for Y”。

**stop hooks**：模型自然结束且无 tool_use 时执行 `handleStopHooks()`，返回 `{ blockingErrors, preventContinuation }`。blocking 错误作为 `isMeta` 用户消息注入并重跑；prevent 直接返回 `stop_hook_prevented`。最后一条是 API error 消息时**跳过** Stop hooks，避免 “error → hook 阻断 → retry → error” 螺旋。

### 4.8 QueryEngine：SDK/headless 会话引擎

`QueryEngine`（`src/QueryEngine.ts`）每个会话一个实例，状态跨 turn 持久：`mutableMessages`、`abortController`、`permissionDenials`、`totalUsage`、`readFileState`、`discoveredSkillNames`、`loadedNestedMemoryPaths`。

`submitMessage(prompt, options)` 的要点：

1. 解析模型/thinking 配置，取 system prompt 三件套（默认提示词 / userContext / systemContext），拼装最终 systemPrompt。
2. 构造 `ProcessUserInputContext`，`processUserInput({ mode:'prompt', querySource:'sdk' })`，把产物 push 进 `mutableMessages`。
3. **在进入 query 前先持久化 transcript**：即使进程在 API 响应前被杀，用户消息也可 resume。
4. `for await (const message of query({...querySource:'sdk'}))`，把 `tombstone` 丢弃、assistant/user 映射为 SDK 消息、`stream_event` 累计 usage、`compact_boundary` 裁剪历史释放 GC。
5. 结果 `subtype` 五种：`success`、`error_max_turns`、`error_max_budget_usd`、`error_max_structured_output_retries`、`error_during_execution`。

`QueryEngine` 的价值在于把“查询内核”与“UI/传输”彻底解耦：SDK 消费方只依赖 `AsyncGenerator<SDKMessage>`，不依赖任何 React 或 Ink 类型。

## 5. 工具系统

### 5.1 Tool 契约

唯一契约 `Tool<Input, Output, P>`（`src/Tool.ts:362`）。核心成员：

| 成员 | 作用 |
|---|---|
| `name` / `aliases` / `inputSchema` | 模型可见的工具名、别名、zod schema |
| `call(input, context, canUseTool, parentMessage, onProgress)` | 执行函数；返回 `ToolResult` |
| `description()` / `prompt()` | 工具说明（说明文本本身也是提示词工程的一部分） |
| `checkPermissions(input, context)` | 工具自检：返回 allow/deny/ask/passthrough |
| `isEnabled()` / `isReadOnly(input)` / `isConcurrencySafe(input)` | 能力与调度标记 |
| `interruptBehavior()` | `'cancel'` 或 `'block'`：用户插话时能否取消 |
| `maxResultSizeChars` | 超过则结果落盘，只把预览返回模型 |
| `renderToolUseMessage` / `renderToolResultMessage` / `renderToolUseProgressMessage` | Ink 渲染三件套 |
| `userFacingName(input)` | 权限对话框/审批 UI 的展示名 |

`buildTool()`（`src/Tool.ts:783`）用 **fail-closed 默认值**补齐缺席成员：默认非并发安全、默认非只读、默认 `checkPermissions` 返回 passthrough、默认不渲染。这意味着“忘记声明”得到的是更保守的行为，而不是更放行。

### 5.2 注册表与工具池

- `getAllBaseTools()` 穷举内置工具（约 53 个目录），按 feature flag 条件导入。
- `getTools()` 按权限模式、agent 类型、MCP 连接状态过滤。
- `assembleToolPool()` 合并内置工具与 MCP 工具，**按名称分区排序**（内置前缀 + MCP 分区），保证工具 schema 的字节序稳定，从而保护 prompt cache（`src/tools.ts:193/271/345`）。
- 工具 schema 会在会话级缓存；MCP 工具的新增/移除通过附件增量宣告，而不是重建整个工具列表。
- **Tool Search / 延迟加载**：`ENABLE_TOOL_SEARCH` 三态——默认 `tst` 总是延迟 MCP 与 `shouldDefer` 工具；`auto:N` 在工具描述占上下文比例超过阈值（默认 10%）时走 `tst-auto`；`standard` 关闭。被延迟工具以 `defer_loading: true` 下发；模型只有先在历史中出现对应 `tool_reference`（来自 `ToolSearch` 工具调用或 `compact_boundary.preCompactDiscoveredTools`）后，该工具才会重新加入请求。`extractDiscoveredToolNames` 专扫 user `tool_result` 与 compact boundary；`buildSchemaNotSentHint` 在 schema 未下发时提示模型先调用 `ToolSearch(select:<name>)`（`src/utils/toolSearch.ts`、`src/services/api/claude.ts:1120-1330`）。

### 5.3 单次工具调用的固定管线

每一次工具调用都经过同一管线：

```mermaid
flowchart TD
  A["模型产出 tool_use 块"] --> B["zod inputSchema.safeParse"]
  B --> C["tool.validateInput（可选）"]
  C --> D["PreToolUse hooks"]
  D --> E["resolveHookPermissionDecision<br/>hook allow 仍需规则子集检查"]
  E --> F["hasPermissionsToUseTool / canUseTool<br/>规则 → 自检 → 模式 → 分类器 → 人工/hook/bridge 竞速"]
  F -->|allow| G["tool.call() 执行"]
  F -->|deny| H["合成 is_error tool_result"]
  G --> I["结果映射 + normalizeMessagesForAPI"]
  I --> J["结果预算 / 落盘（maxResultSizeChars）"]
  J --> K["PostToolUse hooks"]
  K --> L["tool_result 进入下一轮消息"]
```

关键不变量：

- **管线补充步骤**：完整顺序是 `zod 解析 → validateInput → backfillObservableInput → PreToolUse hooks → checkPermissions/canUseTool → tool.call → mapToolResultToToolResultBlockParam → 结果预算/落盘 → PostToolUse hooks`（`src/services/tools/toolExecution.ts:599`）。`backfillObservableInput` 只在浅克隆上补齐 legacy/derived 字段（如 `file_path` 展开），**供 hooks/canUseTool 观察**；除非 hook/权限返回 `updatedInput`，否则不进入 `tool.call()`——这样 transcript、VCR fixture 与工具结果里的输入路径保持字节一致（`toolExecution.ts:775-793`）。
- **PreToolUse hook 的 `allow` 不能绕过 settings 的 deny/ask**：`resolveHookPermissionDecision()` 仍先跑 `checkRuleBasedPermissions`；规则 deny 则 deny，规则 ask 则仍进入 `canUseTool`（`services/tools/toolHooks.ts:332-431`）。
- **工具自检异常不放行**：`checkPermissions` 抛非 abort 异常时只记日志，结果保持 passthrough，最终变成 ask。
- **结果落盘而非截断**：每个工具声明 `maxResultSizeChars`，实际阈值取 `min(声明值, 50_000)`（`src/utils/toolResultStorage.ts:55`）；超限结果写入会话 `tool-results/` 目录，模型只收到 `<persisted-output>` 预览。Bash 另受 30K（可配到 150K）内联输出上限与 64MB 落盘上限约束。另有**消息级聚合预算**（默认 200,000 字符/条 API user 消息），对同一条消息里多个工具结果的总大小做裁剪，并用 `ContentReplacementState` 冻结历史决策，保证跨轮次、跨 resume 的逐字节一致。
- **PostToolUse 只能“补充”不能“撤销”**：hook 可以附加内容或阻断后续，但已执行工具的副作用无法回滚（文件检查点负责回滚，而不是 hook）。

### 5.4 代表性工具族

| 工具族 | 关键设计 |
|---|---|
| Bash / PowerShell | Bash 及其 17 个辅助文件合计 12,819 行：tree-sitter AST allowlist（`parseForSecurity`，fail-closed 到 `too-complex`）+ 20+ 正则/字符级校验器双轨；只读判定用 `CommandConfig.safeFlags` 逐 flag 校验（共享 `GIT_READ_ONLY_COMMANDS`/`GH_READ_ONLY_COMMANDS` 表），拒绝含 `$`、brace expansion、未引用 glob 的参数；子命令逐个校验；重定向与路径约束；沙箱自动放行；失败级联兄弟取消。PowerShell 与之对称（68 个 cmdlet 的 flag allowlist、24 个安全校验器） |
| Read / Edit / Write | “读后写事务”：`readFileState` 缓存上次读取的内容、mtime、offset/limit；Edit/Write/Notebook 写入前校验“读过且未被外部修改”，否则拒绝；同范围重复 Read 返回 `file_unchanged`；`findActualString` 支持弯引号归一化，`old_string` 必须唯一或 `replace_all`；Edit 保留原编码与行尾，Write 原样写入；文件上限 1 GiB |
| Glob / Grep | ripgrep 前端；结果排序与截断；大结果落盘 |
| Agent | 五条派生路径：同步子代理、异步后台、teammate、远程 CCR、worktree 隔离；fork 模式复用父前缀命中缓存 |
| WebFetch / WebSearch | 域名白名单、SSRF 防护、内容截断、引用格式 |
| AskUserQuestion | 必须交互的工具：`requiresUserInteraction()` 为真，auto 模式也保留 ask |
| Skill | SKILL.md 加载、inline/fork 两种执行、1% 列表预算 |
| MCP 资源 | MCP 工具/资源/prompt 发现与命名空间 |
| LSP | 按文件扩展名路由语言服务器；同步 `didOpen/didChange/didSave/didClose`；`PublishDiagnostics` 转 `DiagnosticFile` 并经 pending 注册表注入上下文/附件；`LSPTool` 由 `ENABLE_LSP_TOOL` 门控（`src/services/lsp` 约 2,462 行） |

## 6. 权限与安全

### 6.1 规则引擎

**规则模型**（`src/types/permissions.ts:44-79`）：

```ts
type PermissionBehavior = 'allow' | 'deny' | 'ask'
type PermissionRuleSource =
  | 'userSettings' | 'projectSettings' | 'localSettings'
  | 'flagSettings' | 'policySettings'
  | 'cliArg' | 'command' | 'session'
type PermissionRule = {
  source: PermissionRuleSource
  ruleBehavior: PermissionBehavior
  ruleValue: { toolName: string; ruleContent?: string }
}
```

- 规则来源按 `userSettings → projectSettings → localSettings → flagSettings → policySettings` 读取，再叠加 `cliArg`、`command`、`session`。
- 规则是**叠加**而非覆盖：任意来源的 deny 都能否决任意来源的 allow。
- 判定优先级不按来源，而按行为：**deny > ask > allow**。
- `ruleContent` 是工具私有语义：Bash 用 `prefix:*`/通配、文件工具用 glob、WebFetch 用 `domain:...`、Agent 用 agentType。

**7 种权限模式**（`src/types/permissions.ts:16-38`）：

| 模式 | 行为要点 |
|---|---|
| `default` | 规则 + 工具自检；ask 弹窗 |
| `acceptEdits` | 工作目录内写 allow；`mkdir/touch/rm/rmdir/mv/cp/sed` 自动 allow |
| `plan` | 默认不自动放行；`prePlanMode` 记录来源 |
| `bypassPermissions` | 第 2a 步直接 allow，但 1a–1g 仍先执行 |
| `dontAsk` | 外层把 ask 转 deny |
| `auto` | ask 走安全分类器；有 acceptEdits 快路径、安全工具白名单、拒绝追踪 |
| `bubble` | fork 子代理内部模式，权限提示冒泡到父终端 |

`auto` 受编译期 `TRANSCRIPT_CLASSIFIER` 控制；`bubble` 不在用户可设置集合中。这个“用户可寻址集合 vs 内部合成模式”的分离值得借鉴。

### 6.2 判定顺序

`hasPermissionsToUseToolInner`（`src/utils/permissions/permissions.ts:1157`）按以下顺序执行：

1. **1a 工具级 deny** → deny。
2. **1b 工具级 ask**（Bash + sandbox 自动允许时跳过，交给自检）→ ask。
3. **1c 工具自检**：`tool.inputSchema.parse` 后 `tool.checkPermissions`；异常保持 passthrough。
4. **1d 工具 deny** → deny。
5. **1e 必须交互**：`requiresUserInteraction?.()` 且工具返回 ask → ask，即使 bypass 模式也 ask。
6. **1f 内容级 ask 规则** → ask，优先于 bypass。
7. **1g 安全路径检查**（`safetyCheck`）→ ask，优先于 bypass。
8. **2a bypass** → allow。
9. **2b 工具级 allow** → allow。
10. **3 passthrough → ask**，并生成请求消息。

这个顺序是“deny 不可被 bypass 绕过”的核心保证。

### 6.3 交互审批竞速

ask 分支同时运行多个竞速者：PermissionRequest hooks、Bash 允许分类器、CCR bridge、MCP channel、本地交互对话框；以 `createResolveOnce.claim()` 做原子仲裁，先到者胜（`hooks/toolPermission/PermissionContext.ts:75-94`）。

- 用户开始操作对话框会设置 `userInteracted` 并清除分类器指示；前 200ms 的按键被忽略以免误取消。
- 规则变更后，REPL 会重新检查权限队列中的所有 pending 项；若变为 allow 则自动 `claim` 并移除。
- 选项覆盖“仅本次”“本会话”“始终（写入 settings）”三档，具体目的地因工具和来源而异（session/localSettings、`acceptEdits` 模式、目录、精确/前缀规则）。

### 6.4 Bash 安全与路径安全

**Bash 是最复杂的工具自检**（`src/tools/BashTool/bashPermissions.ts:1663`）：

- 打开 `TREE_SITTER_BASH` 时先用 tree-sitter 解析；`simple` 得到子命令与重定向；`too-complex`（命令替换、控制流、解析器差异）直接进入 ask/deny 检查；AST 不可用才退回 legacy `splitCommand`。
- 规则三态：`exact`、`prefix`（`npm:*`）、`wildcard`（`npm *`）。
- **环境变量剥离的不对称策略**：deny/ask 额外剥离所有前导环境变量，防止 `FOO=bar denied_command` 绕过；allow 只剥离安全列表，避免 `DOCKER_HOST=evil docker ps` 命中 `Bash(docker ps:*)`。
- 前缀规则不能匹配复合命令，防止 `Bash(cd:*)` 命中 `cd /path && python3 evil.py`；deny/ask 可以匹配复合命令。
- 子命令数量上限 50；超过则 ask；多个 `cd` 命令 ask；含 `cd` 且含 `git` 的复合命令 ask，防止裸仓库 `core.fsmonitor` 逃逸。
- `rm/rmdir` 对根目录、家目录、根的直接子目录、Windows 盘根/直接子目录、`*`、`dir/*` 强制 ask，且不提供建议。
- 沙箱自动允许：sandbox 启用且 `autoAllowBashIfSandboxed` 时，无显式规则即可 allow，理由 `Auto-allowed with sandbox`；但 deny/ask 仍先检查。

**路径安全**（`src/utils/permissions/filesystem.ts`）：

- 读路径顺序：UNC 检查 → 可疑 Windows 路径 → 读专用 deny → 读专用 ask → “编辑权限意味着读权限” → 工作目录内 → 内部可读路径 → 读 allow 规则 → 默认 ask。
- 写路径顺序：编辑 deny → 内部可编辑路径（plan/scratchpad/job dir/agent memory）→ `.claude/**` 仅 session 来源 allow → 危险路径安全检查 → 编辑 ask → `acceptEdits` → 编辑 allow → 默认 ask。
- 危险文件：`.gitconfig`、`.gitmodules`、`.bashrc`、`.zshrc`、`.mcp.json`、`.claude.json` 等；危险目录：`.git`、`.vscode`、`.idea`、`.claude`。
- 大小写归一化防绕过；`.claude/worktrees/` 是结构性路径，跳过危险判定。
- 路径校验同时检查原始路径与全部 symlink 中间目标；拒绝 UNC、`~user`、`$VAR`/`%VAR%`、写操作中的 glob、NUL 字节；symlink 链最多 40 层并去重环。

### 6.5 auto 分类器与 fail-closed

`auto` 模式通过独立 Anthropic API 调用做安全分类（`src/utils/permissions/yoloClassifier.ts:1012-1308`）：

- 把对话、工具调用与待执行动作压缩成 transcript，用 `classify_result` 工具强制结构化输出 `{ thinking?, shouldBlock, reason }`。
- 支持单阶段 tool_use 与两阶段 XML 分类（stage 1 快速 yes/no，block 则 stage 2 带 thinking 复核）。
- **分类器不可用时默认 fail-closed**：`tengu_iron_gate_closed` 默认 true，即 deny 并提示模型；可用 GrowthBook 改成 fail-open 回到普通 ask。
- 连续拒绝 3 次或累计 20 次 → `handleDenialLimitExceeded`：headless 直接 abort；交互模式转人工 ask。
- 进入 auto 前会**剥离危险 allow 规则**（工具级 `Bash`、解释器前缀、任何 `Agent` allow），离开时恢复；`disableAutoMode` 可由托管策略强置。

### 6.6 沙箱与企业策略

**沙箱**（`src/utils/sandbox/sandbox-adapter.ts`）封装 `@anthropic-ai/sandbox-runtime`：

- 设置项：`enabled`、`failIfUnavailable`、`autoAllowBashIfSandboxed`、`allowUnsandboxedCommands`；network 允许/拒绝域名、Unix socket、本地绑定、HTTP/SOCKS 代理端口；filesystem 读写白名单/黑名单。
- 权限规则会转换为 runtime 配置：默认 `allowWrite` 含工作目录与临时目录；`denyWrite` 含所有 settings 文件、managed drop-in 目录、`.claude/skills`；`Edit(...)` 规则映射到写白名单/黑名单，`Read(...)` deny 映射到读黑名单，`WebFetch(domain:...)` 映射到网络域名。
- 裸仓库文件 `HEAD/objects/refs/hooks/config` 存在则 denyWrite，不存在则命令执行后 scrub，防止 `core.fsmonitor` 逃逸。
- 策略锁定：`flagSettings/policySettings` 设置 sandbox 关键项时，本地修改无效。

**企业策略**：`policySettings` 采用“第一个有内容的来源胜出”：远程托管设置 → 平台 MDM（macOS plist / Windows HKLM）→ `managed-settings.json` + drop-ins → HKCU。托管开关包括 `allowManagedPermissionRulesOnly`、`disableBypassPermissionsMode`、`disableAutoMode`、`sandbox.network.allowManagedDomainsOnly` 等。远程设置的危险变更（新增 shell 设置、环境变量、hooks）会弹阻塞对话框；用户拒绝则进程退出。

## 7. 上下文工程

### 7.1 系统提示词：带缓存边界的字符串数组

系统提示词不是一个大字符串，而是有序的 `string[]`（品牌类型 `SystemPrompt`），块与块之间由 `\n\n` 连接（`src/constants/prompts.ts:444` 的 `getSystemPrompt()`）。

一条**缓存边界标记** `SYSTEM_PROMPT_DYNAMIC_BOUNDARY`（`src/constants/prompts.ts:114-115`）把它切成“静态可全局缓存段”和“动态段”；只有第一方 API 且未禁用实验性 beta 时才插入该标记。

动态段通过**段注册表** `systemPromptSection()` / `DANGEROUS_uncachedSystemPromptSection()` 声明（`src/constants/systemPromptSections.ts:20-38`），默认计算一次并缓存在 `bootstrap/state` 的 `systemPromptSectionCache` 中；在 `/clear`、`/compact`、EnterWorktree/ExitWorktree 与会话恢复等路径清空（`src/constants/systemPromptSections.ts:65-68`；`EnterWorktreeTool.ts:99`；`sessionRestore.ts:364`）。

**上下文的三条注入通道**：

1. **系统提示词内**：环境信息、memory 索引、output style、MCP 指令。
2. **消息头部 meta 用户消息**：CLAUDE.md + 当前日期（`prependUserContext`，`src/utils/api.ts:449-474`）。
3. **对话中尾部附件**：skill 列表、agent 列表增量、MCP 指令增量、日期变更、嵌套 CLAUDE.md、相关记忆等（`getAttachments()` 管线）。

**为什么大量内容放在附件而不是系统提示词**：agent 列表曾占 fleet cache_creation 的约 10.2%；把它移到附件后，系统提示词与工具 schema 的字节保持稳定，prompt cache 命中率显著提高。

**CLAUDE.md 四级加载**：Managed → User → Project（从根目录向下遍历到 CWD，含 `CLAUDE.md`、`.claude/CLAUDE.md`、`.claude/rules/*.md`）→ Local（`CLAUDE.local.md`），另有 `@include`（最大深度 5）、frontmatter `paths` 条件规则、`claudeMdExcludes`、外部 include 审批、AutoMem/TeamMem。

**缓存策略**：系统块最多 4 块（注释明确“再加块会 400”）；消息级 `cache_control` 整个请求只有一个，打在最后一条消息上；有 `promptCacheBreakDetection.ts` 对系统/工具/模型/beta/TTL 变化做归因统计。

### 7.2 压缩防线

每次模型调用前，按固定顺序执行（`src/query.ts:365-648`）：

```text
工具结果消息级预算（applyToolResultBudget）
→ 历史剪辑（HISTORY_SNIP，ant-only）
→ 微压缩（时间触发 / 缓存编辑）
→ 上下文折叠（CONTEXT_COLLAPSE，ant-only）
→ 自动压缩（会话记忆压缩优先，失败回退全量摘要）
→ 阻塞上限兜底
```

调用之后若仍收到 prompt-too-long/媒体超限，再进入折叠排空 → 反应式压缩（`src/query.ts:1061-1182`）。

**阈值是纯算术推导**（`src/services/compact/autoCompact.ts:30-91`）：

| 名称 | 公式 | 200k 模型（maxOutput 32k） |
|---|---|---:|
| effectiveWindow | contextWindow − min(maxOutput, 20k) | 180,000 |
| autoCompactThreshold | effectiveWindow − 13,000 | 167,000 |
| warningThreshold | threshold − 20,000 | 147,000 |
| blockingLimit | effectiveWindow − 3,000 | 177,000 |

注：表中的 167k 只是 “200k 模型 + maxOutput 32k” 的示例。若 `tengu_otk_slot_v1` 的 8k 输出 cap 生效，`effectiveWindow = 192k`、`threshold = 179k`；实际阈值是随 `min(maxOutput, 20k)` 变化的区间，不是固定值。

**全量压缩 `compactConversation` 的核心技巧是 fork 主对话以复用 prompt cache**：

- 优先用 `runForkedAgent`（同 system prompt/tools/model，`maxTurns:1`，拒绝一切工具）生成摘要；失败才退回独立流式请求（`src/services/compact/compact.ts:1136-1396`）。
- 摘要请求本身若 prompt-too-long，会从最老的 API round 截断重试最多 3 次。
- 压缩后的上下文固定拼接：**boundary 系统消息 → summary 用户消息 → messagesToKeep → attachments → hookResults**（`buildPostCompactMessages`，`compact.ts:330-338`）。
- 压缩后立即重建关键上下文：最近 5 个读过的文件（每个 ≤5k tokens、总预算 50k）、已调用 skill 内容（每 skill ≤5k、总 25k）、plan 文件、plan 模式提醒、后台 agent 状态；重新宣告 deferred tools/agent 列表/MCP 指令；执行 `SessionStart(compact)` hooks 重新注入 CLAUDE.md。
- 自动压缩连续失败 3 次熔断（注释给出动因：1,279 个会话曾连续失败 50+ 次，全局约 25 万次/天无效调用）。

**微压缩有两代实现**：

- **cached microcompact**（当前生效）：不改本地消息，而是在 API 层插入 `cache_edits`（按 `cache_reference` 删除）并“钉”在原始 user 消息位置，下一轮原样重发以保住缓存前缀；删除量以响应里的 `cache_deleted_input_tokens` 增量为准生成边界消息。
- **时间触发**：距最后一条 assistant 消息超过 60 分钟（缓存必然过期）时，直接把除最近 5 条外的可压缩工具结果内容替换为 `[Old tool result content cleared]`。

**会话记忆（SessionMemory）**：每会话一份 markdown 文件（`{projectDir}/{sessionId}/session-memory/summary.md`），由 post-sampling hook 在后台 fork 子代理增量维护**十个固定小节**（Session Title、Current State、Task specification、Files and Functions、Workflow、Errors & Corrections、Codebase and System Documentation、Learnings、Key results、Worklog）；当 token 增长 ≥5k 且（工具调用 ≥3 或上轮无工具调用）时触发。压缩时 `trySessionMemoryCompaction` 直接拿这份文件充当摘要，并按“至少 10k tokens / 5 条含文本消息、上限 40k tokens”回溯保留尾部消息，避免调用摘要模型。保留窗口还要修正 API 不变量：含 `tool_result` 的保留区要向前纳入包含对应 `tool_use` 的 assistant 消息，共享 `message.id` 的流式分块要一起纳入，否则 normalize 后会出现孤儿 tool_result 或 thinking 合并失败。

### 7.3 记忆系统（memdir）

**跨会话记忆**是一个纯文件式记忆库：`~/.claude/projects/<sanitized-git-root>/memory/`，`MEMORY.md` 作为 ≤200 行 / ≤25,000 字节（约 24.4KiB）的索引常驻系统提示，正文是按 `user/feedback/project/reference` 四类分类的 topic 文件。

- **相关性预取**：每轮用户输入到来时并发做一次——扫描 ≤200 个文件的 frontmatter，让 Sonnet 以 JSON schema 选择 ≤5 个最相关文件，注入为 `<system-reminder>` 附件；每文件 ≤200 行 / 4KB，整会话累计 ≤60KB；>1 天的记忆附“可能过期”提示。
- **写入有两条互斥通道**：主 agent 依系统提示直接写；若某轮没写，回合结束时 `extractMemories` 以 fork 子代理（≤5 轮、仅允许 Read/Grep/Glob/只读 Bash/记忆目录内写）补写，游标按消息 UUID 前进。
- **autoDream**：每 ≥24h 且 ≥5 个新会话后做一次全库去重整合。
- **保存禁区**：代码模式/架构/文件结构、git 历史、调试修复、CLAUDE.md 已有内容、临时状态——即“repo 已记录的东西不重复存”。

### 7.4 token 计量

规范计数 `tokenCountWithEstimation(messages)`（`src/utils/tokens.ts:226-261`）：

1. 从尾部向前找第一条带真实 usage 的 assistant（排除合成消息与 `SYNTHETIC_MODEL`）。
2. 若该消息有 `message.id`，继续向前越过同一 id 的兄弟分片（流式并行工具调用会产生多条同 id 记录）。
3. 返回 `usage(input + cache_creation + cache_read + output)` + 其后所有消息的粗略估算。
4. 完全无 usage 时退回全量粗略估算。

API 精确计数走 `countTokens` / Haiku fallback / Bedrock `CountTokensCommand`；估算统一按 4 chars/token 并保守放大 4/3。

## 8. 会话持久化与恢复

### 8.1 JSONL 与 DAG

- 每会话一个只追加 JSONL 文件：`~/.claude/projects/<sanitize(cwd)>/<sessionId>.jsonl`，每行一个 `Entry`。
- 消息之间用 `parentUuid` 组成可回溯的 DAG；元数据（标题、标签、模式、PR、快照等）也以独立行混写在同一文件中。
- `Entry` 分四族：转录消息、会话级元数据、状态/快照、队列/控制。
- 两个字段顺序是“隐性协议”，被字节级优化依赖：转录行总以 `{"parentUuid":` 开头；顶层 `uuid` 之后紧跟 `","timestamp":"`；`isSidechain` 位于第 2/3 个键。

### 8.2 写侧

`Project` 单例（`src/utils/sessionStorage.ts:532`）统一收口写入：

- 100ms 定时批量刷盘（远端/CCR 模式 10ms），单批约 100MB，`appendFile` 以 0600 权限追加。
- 常规消息路径下首个 user/assistant 消息才真正创建文件（`materializeSessionFile`），此前元数据进入 `pendingEntries` 缓冲，避免产生“只有元数据”的会话文件。
- 去重以“会话文件内已有 UUID 集合”为准，并配合 `recordTranscript` 的前缀跟踪维持正确的 `parentUuid` 链；子代理 sidechain 写入独立文件。

### 8.3 读侧与恢复

- 读取端是一条**叶子回溯链**：`loadTranscriptFile` 解析所有行 → 计算叶子 UUID → `buildConversationChain` 从最新叶子沿 `parentUuid` 回溯到根，并修复流式输出造成的并行 `tool_result` 悬空分支。
- 大文件三级优化：>5MB 时 1MB 分块前向扫描，在 fd 层丢弃 `attribution-snapshot` 行并在最后一个非 preserved 的 compact boundary 处截断；补扫边界前的元数据行；按 50% 死分支字节阈值做字节级链裁剪后再 `JSON.parse`。
- 恢复不是简单读文件：`loadConversationForResume` 负责选源、补全 lite log、复制 plan/file-history、修复未完成 tool_use/thinking/空白消息、识别“中断的轮次”并注入继续消息；`processResumedConversation` 再原子切换 sessionId/projectDir、接管原文件、恢复成本、worktree、agent、mode 与 context-collapse 状态。
- 分叉（`--fork-session` / `/branch`）保留新 sessionId，靠 `useLogMessages` 在 REPL 挂载后把源消息重新 `recordTranscript` 到新文件。

### 8.4 文件检查点与清理

- 文件检查点独立于 JSONL 正文：备份实体存 `~/.claude/file-history/<sessionId>/<sha256-16>@v<n>`，JSONL 里只存按 messageId 索引的 `file-history-snapshot`；恢复时用硬链接（失败回退 copy）迁移备份，最多保留 100 个快照。
- 清理默认保留 30 天；`cleanupPeriodDays=0` 同时禁用写入并删除历史转录。
- 成本按“项目配置 + lastSessionId”持久化；用量统计另建版本化缓存 `stats-cache.json`（v3，原子写 + 进程内锁）。

## 9. 扩展体系

### 9.1 斜杠命令

`Command` 是三种形态的判别联合（`src/types/command.ts:175,205`）：

| 类型 | 行为 |
|---|---|
| `prompt` | 展开为模型文本（支持 `$ARGUMENTS`、内嵌 shell） |
| `local` | 本地函数，返回 `text/compact/skip` |
| `local-jsx` | 渲染 Ink 组件，通过 `onDone` 回传 |

七层来源（`loadAllCommands(cwd)` 按 cwd 记忆化，`src/commands.ts:449-517`）：**bundled skills → builtin plugin skills → `/skills/` 目录 → workflow commands → plugin commands → plugin skills → 内置 `COMMANDS()`**。另有 MCP `prompts/list` 被转换为 `name: mcp__server__prompt` 的 prompt 命令，但不属于这七层。

可见性由三层正交机制决定：`availability`（认证/供应商，静态）、`isEnabled()`（运行时开关，GrowthBook/env）、`isHidden`（仅从 typeahead 与帮助隐藏，仍可直接执行）。名称解析依次匹配 `name`、`getCommandName()`、`aliases`；找不到时 `getCommand` 抛 `ReferenceError` 并列出全部可用命令。

命令队列是进程级单例，优先级 `now > next > later`、同级 FIFO；查询进行中，带 `immediate: true` 的 `local-jsx` 命令可绕过队列直接执行，其余输入进入统一队列，由 `useQueueProcessor` 在 queryGuard 空闲时出队。斜杠命令不参与 turn 中途注入（除非显式 `skipSlashCommands`）。

### 9.2 技能与插件

- **技能**：带 YAML frontmatter 的 `SKILL.md`；启动期 + 动态两级发现；inline（内容注入当前上下文）或 fork（子代理执行）；技能列表有 1% 上下文预算，超出截断。
- **插件**：marketplace/manifest 模型；版本化缓存与孤儿回收；插件可贡献命令、技能、agent、hooks、MCP server；安全与企业管控（`allowManagedPluginsOnly` 等）。

### 9.3 Hooks

**27 种 Hook 事件**（完整列表，`src/entrypoints/sdk/coreTypes.ts:25-53`）：

```text
PreToolUse, PostToolUse, PostToolUseFailure, Notification, UserPromptSubmit,
SessionStart, SessionEnd, Stop, StopFailure, SubagentStart, SubagentStop,
PreCompact, PostCompact, PermissionRequest, PermissionDenied, Setup,
TeammateIdle, TaskCreated, TaskCompleted, Elicitation, ElicitationResult,
ConfigChange, WorktreeCreate, WorktreeRemove, InstructionsLoaded,
CwdChanged, FileChanged
```

**执行器**：4 种可持久化（`command` shell 子进程、`prompt` 模型调用、`agent` 子代理、`http` POST）+ 2 种仅内存（`callback`、`function`）。全部汇聚到单一 `executeHooks()` 异步生成器（`src/utils/hooks.ts:1951`），统一做信任检查、配置合并、matcher/`if` 过滤、并发执行、结果聚合与遥测。

**配置来源**：启动时捕获的 settings 快照（user/project/local/policy）、`STATE.registeredHooks`（插件 hooks + SDK 回调 + 内部回调）、`AppState.sessionHooks`（agent/skill frontmatter 与 function hooks，按 sessionId 隔离）。

**执行语义**：

- 同一批 hooks 由 `all()` 全并发执行（并发上限默认 Infinity），每个 hook 用组合 AbortSignal 绑定父取消与自身超时：`command`/`http` 默认 10 分钟、SessionEnd 1.5 秒、`prompt` 30 秒、`agent` 60 秒且最多 50 轮、`function` 5 秒（由 session hook 注册时的默认值写入）。
- 返回值协议两层：退出码（0 成功、2 阻塞、其他非阻塞错误）与 stdout JSON（`continue`/`decision`/`hookSpecificOutput` 等）；聚合优先级 `deny > ask > allow`。
- **PreToolUse 的 allow 不能绕过 settings 的 deny/ask**：`resolveHookPermissionDecision` 仍执行 `checkRuleBasedPermissions`（`toolHooks.ts:332-433`），这是关键安全不变量。
- **异步 hooks**：配置 `async`/`asyncRewake` 或首行输出 `{"async":true,...}` 即转入 `AsyncHookRegistry`；之后由 attachments 轮询把结果转成 `async_hook_response` 注入模型上下文；`asyncRewake` 在 exit 2 时直接唤醒模型。
- **HTTP hooks 的 SSRF 防护**：拒绝私网/link-local/CGNAT、允许 loopback；URL allowlist、环境变量白名单插值、CRLF 清洗。
- **安全闸门分层**：交互模式下所有 hooks 要求 workspace trust；托管策略可 `disableAllHooks`、`allowManagedHooksOnly`、`strictPluginOnlyCustomization:["hooks"]`；`ConfigChange` 对 `policy_settings` 永远不可阻断。
- `/hooks` 是只读浏览器，编辑通过 settings.json 或让 Claude 代改。

### 9.4 MCP

**三重角色**：MCP 客户端（连接外部服务器，把 tools/prompts/resources 注入工具池）、MCP 服务器（`claude mcp serve` 把内置工具反向暴露）、SDK 桥（通过控制消息承载 SDK 进程内的 MCP 服务器）。

- **8 种传输**：`stdio`、`sse`、`sse-ide`、`ws`、`ws-ide`、`http`（Streamable HTTP）、`sdk`、`claudeai-proxy`。
- **7 个配置作用域**：`local`、`user`、`project`、`dynamic`、`enterprise`、`claudeai`、`managed`；合并优先级 **plugin < user < project（已批准） < local**，claude.ai 连接器最低；enterprise 配置存在时具有排他控制权。
- **命名空间**：工具名 `mcp__<normalizedServer>__<normalizedTool>`，prompt 命令同形，MCP 技能为 `<server>:<skill>`；非 `[A-Za-z0-9_-]` 字符统一替换为 `_`。
- **连接状态机**：`pending → connected / needs-auth / failed / disabled`；`connected` 才携带 Client、capabilities、instructions、cleanup；UI 层对远程传输做 5 次指数退避重连。
- **结果转换**：text/image/audio/resource/resource_link 统一转换、Unicode 清洗、图片缩放、超限截断或落盘。
- **OAuth/XAA**：`ClaudeAuthProvider` 实现 DCR/CIMD、PKCE、RFC 9728→8414 发现、5 分钟提前刷新、跨进程 lockfile、403 `insufficient_scope` step-up、RFC 7009 撤销，以及 XAA（RFC 8693 token exchange + RFC 7523 JWT bearer）。
- **协议扩展**：roots（返回 cwd）与 elicitation（form/url 两种模式，含 `-32042` URL elicitation 重试、hooks 前后拦截）；sampling/createMessage 在本恢复树中未见处理（待确认）。
- **自愈**：HTTP 404 + JSON-RPC `-32001` 视为 session 过期，清缓存并重试一次；SDK 不回调 `onclose` 的缺口用连续 3 次 terminal error 补齐。
- **连接与超时**：`connectToServer` 以完整 config（含 scope）为 memoize key（`getServerCacheKey(name + jsonStringify(serverRef))`）；工具调用默认超时 `100,000,000ms`（约 27.8 小时），`MCP_TIMEOUT` 默认 30,000ms 用于连接（`services/mcp/client.ts:209-222、573-586`）。
- **安全边界**：enterprise allow/deny 列表、项目服务器人工批准、`headersHelper` 执行前的工作区信任检查、stdio 环境变量收敛、OAuth 参数脱敏、渠道（channels）GrowthBook 门控。

## 10. 终端 UI 与状态管理

### 10.1 自研 Ink 渲染管线

这套 UI 不是“打印字符串”，而是一条完整渲染管线：

```text
React 19 reconciler
→ 自研 DOM（ink-root/ink-box/ink-text/ink-virtual-text/ink-link/ink-raw-ansi）
→ resetAfterCommit 中跑 Yoga 布局（纯 TS 移植版）
→ onRender 把 DOM 树绘制进 Int32Array Screen 单元缓冲
→ 与上一帧做单元级 diff（damage 区域）
→ LogUpdate 虚拟光标状态机生成 ANSI Patch
→ 写入 stdout
```

性能核心是**三级缓存 + 双缓冲**：

- `nodeCache`：每个节点上一帧矩形，干净子树直接 blit。
- `Screen.damage`：把 diff 限制在写过的矩形并集。
- `frontFrame/backFrame`：双缓冲避免每帧分配。
- `CharPool/StylePool/HyperlinkPool`：字符串与 SGR 样式驻留。
- 帧调度：`throttle(..., 16ms)`；滚动排空帧用 4ms 单独定时器。

全屏模式通过 `<AlternateScreen>`（DEC 1049 + SGR 鼠标）实现；`ScrollBox` 在绘制期做视口裁剪，并用 DECSTBM 硬件滚动 + blit/shift 快路径把“纯滚动”降为 O(边缘行)。**虚拟消息列表**在 React 层再做一次虚拟化：只挂载视口 + 上下各 80 行 overscan 的消息，用上下 spacer 维持滚动高度；高度缓存按 itemKey 保存，列宽变化时按比例缩放而非清空。

复杂度主要不在“画字符”，而在终端差异性与增量正确性：宽字符/emoji/软换行、DECSTBM 与 BSU/ESU、滚动回卷、resize 重排、鼠标选择/搜索覆盖层、IME 光标固定、tmux/xterm.js 特殊路径。

### 10.2 输入编辑

- `Cursor` 是不可变光标模型 + `MeasuredText`（按 grapheme 测量宽度）。
- 受控输入：所有编辑操作产生新的 Cursor，而不是原地改字符串。
- Keybinding 系统和弦与作用域；Typeahead 多提供者（命令/文件/agent/MCP resource）。
- 粘贴/图片 chip、历史与 Ctrl-R、Vim 状态机、Esc/Ctrl-C 双击语义、FuzzyPicker。
- `useTextInput` 负责 kill ring/yank、Ctrl 键位映射；`useVimInput` 是独立状态机。
- **键位优先级**由监听器注册顺序 + `stopImmediatePropagation` 实现上下文与和弦的覆盖关系；一次按键批处理为一次 `discreteUpdates`，同时喂给旧 `useInput` 通道与新的 DOM 捕获/冒泡 Dispatcher（`onKeyDown`/`onClick` 等 prop 走后者）。

### 10.3 状态管理

- 自研 34 行 `createStore`：同步 `setState(updater)`、`Object.is` 短路、单一 `onChange` 回调、`Set` 监听器（`src/state/store.ts:10`）。
- 全局 `AppState` 树 85 个顶层字段：32 个 `DeepImmutable` 只读字段，53 个允许函数/Map/Set/class 实例的可变字段。
- React 侧只注入 store 实例；组件用 `useAppState(selector)` 经 `useSyncExternalStore` 订阅选择器切片，按 `Object.is` 决定是否重渲染；`useSetAppState()` 返回永不变化的 `setState`。
- **会话消息 `Message[]` 不在 AppState 中**，而是 REPL 自己的 `useState`；AppState 只承载跨组件共享的 UI/运行时状态。这是整个架构最重要的边界。
- `onChangeAppState` 是唯一全局变更副作用出口：权限模式→CCR/SDK、模型与 verbose/expandedView→磁盘、settings 变化→清缓存与重放环境变量。
- 通知系统是基于 AppState 的优先队列状态机：`immediate/high/medium/low` 四级、同 key 折叠、8000ms 默认超时。

## 11. 任务、子代理与多代理

### 11.1 统一任务框架

7 种任务类型：`local_bash`、`local_agent`、`remote_agent`、`in_process_teammate`、`local_workflow`、`monitor_mcp`、`dream`，共享 `TaskStateBase`：

```ts
type TaskStateBase = {
  id: string; type: TaskType; status: TaskStatus; description: string
  toolUseId?: string; startTime: number; endTime?: number
  outputFile: string; outputOffset: number; notified: boolean
}
```

- 任务 ID = 类型前缀 + 8 位 base36 随机串（抵抗符号链接暴力猜测）。
- 每个任务有一个磁盘输出文件；agent 类任务的输出是符号链接，指向其 sidechain transcript。
- **完成通知走消息队列而非回调**：任务在终态调用 `enqueuePendingNotification('<task-notification>…')`，以 `priority: 'later'` 进入统一命令队列，在下一轮被当作 user-role 消息注入模型上下文。

**注意：有两套“任务”概念，不可混淆。** 一套是上面说的运行时 `TaskState`（AppState 与任务实现类管理生命周期）；另一套是 **Task V2 持久任务列表**（`<claude-config>/tasks/<sanitized taskListId>/<id>.json` + `proper-lockfile` + `.highwatermark` 防 ID 复用），由 `TaskCreate/Get/List/Update` 操作。两者共享 “Task” 前缀，但存储、ID、状态机完全不同。

### 11.2 AgentTool 的五条派生路径

`AgentTool.call`（`src/tools/AgentTool/AgentTool.tsx:383`）统一处理：

1. **同步前台**：`runAgent(isAsync=false)`，结果作为 tool_result 返回。
2. **异步后台**：`registerAsyncAgent()` + 分离生命周期，立即返回 `async_launched` + `output_file`，完成时发 task-notification。
3. **teammate**：spawn 到 tmux/iTerm2 分屏或 in-process，通过邮箱通信。
4. **远程 CCR**：注册云端会话，1s 轮询。
5. **worktree 隔离**：为子代理创建独立 git worktree。

**fork 子代理**是缓存驱动设计：省略 `subagent_type` 时，`buildForkedMessages()` 复制父 assistant 消息的全部 `tool_use` 块，再为每个 `tool_use` 填相同占位 `tool_result`，仅最后一段 directive 不同；子代理复用父工具池与 thinking 配置（`useExactTools`），以命中 prompt cache。

### 11.3 teammate、邮箱与任务板

- **三种后端**：`in-process`（同进程 AsyncLocalStorage 隔离）、`tmux`、`iTerm2`，统一 `TeammateExecutor` 接口。
- **身份/成员表/邮箱**都落在 `~/.claude/teams/<team>/` 下的文件里，可跨进程、跨会话恢复。
- **邮箱协议**是 swarm 的神经系统：`inboxes/<agent>.json` + `proper-lockfile` 文件锁；普通消息、`idle_notification`、`permission_request/response`、`sandbox_permission_*`、`plan_approval_request/response`、`shutdown_request/approved/rejected` 全是同一条 JSON-in-text 通道上的判别式消息。
- **共享任务板**（Team=Project=TaskList）：文件级任务、认领、依赖、agent 状态；与运行时任务（`AppState.tasks`）是两套东西。
- **in-process 队友**是常驻循环：每轮 `runAgent`，轮间 `waitForNextPromptOrShutdown()`（500ms 轮询），优先级 shutdown > team-lead 消息 > 其他 FIFO > 共享任务板认领。
- **coordinator 模式**：主代理变 orchestrator，worker 一律异步，结果以 `<task-notification>` 回流。
- **cron 定时任务**：`scheduled_tasks.json` + 1s tick + 文件锁 owner + 确定性抖动；teammate 创建的 cron 只在会话内有效。

## 12. Bridge 远程与 IDE 集成

### 12.1 双平面架构

- **控制面**：Environments API（注册/轮询/确认/停止/心跳/重连/注销）。
- **数据面**：Session Ingress WebSocket（v1）或 CCR v2 的 SSE 读取 + `POST /worker/*` 写入。二者由 work item 的 `work secret` 串起来。

三种桥接形态：独立进程 `claude remote-control`、REPL 内嵌 `/remote-control`、env-less v2（跳过 Environments 层，直接 `POST /v1/code/sessions/{id}/bridge` 换 worker JWT）。

**执行方式是 spawn 子进程**：`claude --print --sdk-url <...> --session-id ... --input-format stream-json --output-format stream-json --replay-user-messages`，通过环境变量注入会话 token，父进程解析子进程 stdout 的 NDJSON 提取工具活动、权限请求与首条用户消息。

**恢复分层**：传输自动重连（约 10 分钟预算）→ 轮询指数退避 → 环境 404 时原地复用或新建（最多 3 次）→ JWT 提前 5 分钟刷新 → 崩溃恢复指针 `bridge-pointer.json`（4h TTL）。顺序与去重由 `FlushGate`（初始回放期间排队）、`BoundedUUIDSet`（回声/重投递去重）、`completedWorkIds`（防重复 spawn）三层保证。

**CCR 容器网络边界**：`src/upstreamproxy` 从 `/run/ccr/session_token` 读会话令牌、`prctl(PR_SET_DUMPABLE,0)` 阻断同 UID ptrace、下载 MITM CA 并拼接系统 bundle、启动本地 CONNECT→WebSocket relay、确认 relay 后 unlink token、导出 `HTTPS_PROXY`/`SSL_CERT_FILE`，全程 fail-open。

### 12.2 Teleport 与 IDE

- `teleportToRemote`：创建云端 CCR 会话（GitHub clone 或 `git bundle` 种子）。
- `teleportResumeCodeSession`：把云端会话拉回本地（校验仓库、checkout 分支、注入续接提示）。
- `/desktop`：通过 `claude://resume` Deep Link 把会话交给 Claude Desktop。
- **IDE 集成不是 LSP**：IDE 扩展被注册为名为 `ide` 的 MCP server（`sse-ide`/`ws-ide`），通过 `openDiff`、`closeAllDiffTabs`、`getDiagnostics` 等 RPC 实现 diff 展示、诊断读取与选区同步。

## 13. 服务层、遥测与横切机制

- **SDK 只负责传输，重试完全自研**：模型请求路径上 `maxRetries: 0`，重试/退避/错误分类/模型降级全部由 `withRetry` 承担。
- **四种 provider 分流**：Bedrock/Vertex/Foundry/第一方，惰性 import 对应 SDK，共享 headers/timeout/fetch。
- **流式解析不用 `BetaMessageStream`**：直接消费原始事件，自行按 index 累积；理由是 `BetaMessageStream` 对每个 `input_json_delta` 做 partial JSON 解析，属 O(n²)。
- **遥测三套后端、一个入口**：业务代码只调 `logEvent`（零依赖队列），sink 扇出到 Datadog（白名单、15s/100 条批量）与 1P OTel logs（批量 + 磁盘重放 + 401 去鉴权重试）。
- **GrowthBook 是运行时开关主通道**：`remoteEval: true`；客户端自行缓存并整表写入 `~/.claude.json`；外部 6 小时、ant 20 分钟刷新。影响缓存键的开关会话锁存（latch）。
- **feature flag 是编译期常量**：`feature('X')` 来自 `bun:bundle`，打包时替换为 true/false，未启用分支被 DCE；必须内联在 if/三元中，不能存变量；运行时灰度用 statsig/env（`QueryConfig`），两者分离。
- **可观测性内建**：启动检查点贯穿 55 个点、`tengu_*` 事件、OTel span（interaction/llm_request/tool/hook）、Perfetto trace、doctor 命令。

### 13.1 配置与设置体系

- **全局配置**：单一 `~/.claude.json`（设置 `CLAUDE_CONFIG_DIR` 时改为 `$CLAUDE_CONFIG_DIR/.claude.json`），项目配置以 canonical git root 为 key 内嵌其中；`getGlobalConfig` 启动后走纯内存快路径，1 秒 `fs.watchFile` 轮询感知其它进程写入。写入用“写穿缓存 + 文件锁 + 原子写 + 备份/自愈”。
- **设置分层**：`userSettings → projectSettings → localSettings → flagSettings → policySettings` 五源深合并；数组“拼接去重”、`undefined` 表示删除键；policy 源采用“第一个有内容的源获胜”（remote > MDM > managed 文件 > HKCU），并支持 `managed-settings.d/*.json` drop-in。
- **settings 与 config 分离**：前者是分层策略（权限规则、sandbox、auto mode、hooks、插件策略等都在 settings schema 内），后者是单文件运行时配置；两者缓存与变更检测独立。

## 14. 结构性优势与局限

### 14.1 优势

1. **单一内核、多形态外壳**：查询逻辑只有一份，REPL/print/SDK/Bridge 都是外壳。这使行为一致性、测试覆盖与功能演进成本都显著优于“每个入口一套实现”。
2. **安全工程深度**：权限分层、deny-first、fail-closed、Bash AST、路径 symlink 全链检查、企业托管策略、沙箱——这是同类产品中最完整的。
3. **上下文工程的缓存纪律**：系统提示词分段、工具池排序、附件化动态内容、决策冻结、beta latch，每一项都在减少 prompt cache 失效。
4. **压缩体系成熟**：多级防线、算术阈值、fork 摘要复用缓存、session memory、memdir、extractMemories、autoDream，形成“会话内 + 跨会话”的完整记忆闭环。
5. **终端 UI 达到渲染器级别**：单元级 diff、blit、alt-screen、硬件滚动、虚拟列表——把 TUI 做到了接近 GUI 的刷新效率。
6. **多代理与远程协作完整**：任务框架、五条子代理路径、teammate 三后端、邮箱协议、任务板、coordinator、Bridge/teleport，覆盖从本地并发到跨设备协作。
7. **错误处理“错误即消息”**：API 错误、hook 阻断、中断、压缩失败都被建模为消息或显式状态，便于 UI、SDK 与遥测统一消费。

### 14.2 局限

1. **复杂度高度集中**：`utils` 18.2 万行、`components` 10.6 万行，上帝模块与巨石 UI 使新人理解成本极高；跨层引用普遍，没有强制分层检查。
2. **feature flag 组合爆炸**：90 个编译期 flag × 运行时 gate，导致“源码树 ≠ 发布产物”，恢复/审计/移植都必须以行为契约而非字面代码为准。
3. **缓存优化渗透业务逻辑**：为了缓存字节稳定，附件化、冻结、latch 等策略散落在各子系统，增加了隐性耦合与调试难度。
4. **恢复树不完整**：`src/ssh/*`、`src/jobs/classifier.ts`、`src/coordinator/workerAgent.ts` 等缺失或为桩；部分类型（Terminal/Continue）在恢复中丢失，只能从调用点反推。
5. **平台差异代码量大**：Windows 路径/终端/沙箱、macOS/Linux 终端能力探测、tmux/iTerm2 集成等，占用了大量工程预算。
6. **闭源与许可约束**：源码来自 source map 恢复，版权归 Anthropic；AOX 只能学习其架构与工程方法，不能直接复制代码或受保护文本。
7. **恢复树无测试/CI 证据**：`package.json` 仅有 dev/format 等少量脚本，仓库中没有测试目录或 CI 入口；这不能说明真实仓库没有测试，只说明本报告无法据恢复树评价其质量门禁，只能评价其运行期可观测性与诊断能力。

## 15. 对 AOX 的架构启示

1. **内核形态**：用 Rust 的 `enum QueryState` + `step(state, event) -> (State, Vec<Event>)` 重建查询状态机；`Terminal`/`Continue` 用显式枚举，便于测试与遥测断言。查询内核只暴露 `Stream<QueryEvent, Terminal>`，TUI/GUI 都是消费者。
2. **工具协议**：`trait Tool` 对齐 CC 的成员集（schema、execute、check_permissions、is_read_only、is_concurrency_safe、max_result_size、render hints）；默认实现必须 fail-closed（默认非并发、非只读、需审批）。
3. **权限引擎纯函数化**：`PermissionEngine::check(tool, input, ctx) -> PermissionDecision`，把 1a–3 的顺序写成显式 match；`Passthrough` 必须是独立枚举值，禁止误当 allow；规则解析器独立成 crate。
4. **取消语义**：用 `tokio_util::sync::CancellationToken` + `enum AbortReason { Interrupt, UserCancel, SiblingError, StreamingFallback }`；保留“子 abort 上抛父”的权限拒绝语义。
5. **持久化**：事件日志 + `parentUuid` DAG 的思想可以保留，但 Rust 侧建议从一开始就带格式版本与迁移链；写入用“单写者句柄 + 批量 append + 显式 flush 屏障”，读取用“叶子回溯 + 修复未完成工具调用”。
6. **上下文压缩**：阈值公式、压缩后重建顺序、fork 摘要复用缓存、session memory 优先——这些是可直接借鉴的行为契约；但 AOX 应从第一天就把“压缩是事件日志上的 surface 替换”建模清楚，而不是事后打补丁。
7. **前端架构**：CC 的教训是“UI 状态与会话消息分离”。AOX 的 TUI 与 GUI 都应消费内核事件流（类似 `agent/assistant-stream`），而不是直接读内核内部状态；两个前端共享同一套事件投影。
8. **安全边界**：deny-first、fail-closed、工作区信任、路径/symlink 全链检查、沙箱独立进程——这些应作为 AOX 的一等公民，而不是后期加固。
9. **不要照搬的部分**：上帝 utils、巨石组件、编译期 flag 组合爆炸、把缓存优化散落到业务逻辑；AOX 应在 Rust 侧用模块边界与 trait 把这些问题前置解决。
10. **工程质量体系**：CC 的遥测、启动检查点、缓存破坏归因、严格的 hook 超时与失败语义，值得作为 AOX 的可观测性基线。
