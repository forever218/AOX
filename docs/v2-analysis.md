# AOX V2 Analysis Report: Fusing Claude Code and DeepSeek Harness

**Baseline:** AOX 0.1.1 at `60e6509`; reference trees `claude-code/` and `deepseek-harness/` at their current checkouts. **Method:** six subsystem analyses covering the CC query/message/tool/permission/prompt/compaction/session stack, CC product surfaces, DSH composition/lifecycle/tools/capabilities/compaction/subagents/streaming, DSH product subsystems, AOX V1 architecture, and the two V2 changes. All paths are relative to `E:/AOX`.

## 0. Executive summary

AOX V1 is a real event-sourced agent runtime, not a prototype. V2 should be additive: keep the JSONL log, surface fold, projection registry, tool pipeline, and deny-first policy skeleton, then close the gaps that matter.

Two V2 requirements dominate the design: a session must be able to change its working directory at runtime, and tool approval must default to automatic rather than ask. Neither is a local toggle. The working directory is currently the session identity, the policy root, the sandbox write root, and the skill/memory discovery root, all bound at open. Auto is currently impossible because the final policy fallback is `ask`; turning that fallback into allow without new ordering would be unsafe.

The most important defect found in this analysis: live permission-mode switching is cosmetic. `PolicyEngine.mode` is an immutable field set at construction (`crates/aox-policy/src/engine.rs:14,28-35`), while `CoreHandle::set_permission_mode` updates only the `PermissionProjection` and emits a snapshot (`crates/aox-api/src/lib.rs:2694-2708`). TUI settings and ACP `session/set_mode` therefore change the display without changing enforcement, and the mode is not persisted across resume. Two documents claim the opposite (`docs/architecture.md:333-336`, `docs/aox-task-list.md:164`). V2 must fix this before Auto can mean anything.

The recommended shape is one per-turn `RuntimeContext` derived from the log (authoritative working directory, original project root, trust state, permission mode/profile, sandbox policy, provider route, budgets); three new durable events (`WorkingDirectoryChanged`, `PermissionModeChanged`, `PolicyDecided`) under a session-format v2 migration; and a single composition root that lets the TUI, ACP, SDK, and tests assemble the same runtime without `aox-api` depending on every provider crate.

## 1. V1 closure and what changes in V2

### 1.1 Closure state

V1 is closed as a product baseline, not as a finished fusion. The 0.1.1 verification record is green: 696 tests on Windows and 667 on Linux, `cargo fmt --all --check`, clippy with `-D warnings`, rustdoc with `-D warnings`, and `cargo deny` clean; line coverage is 77.64% against a 60% gate (`docs/aox-task-list.md:31-38`, `docs/quality.md:6-19,61-63`). v0.1.0 published a ZIP with SBOM, third-party notices, SHA-256, and provenance attestation; v0.1.1 is prepared at `60e6509`; its tag exists locally but is not yet published (`docs/release.md:41-62`).

The structural baseline is strong: an append-only JSONL log with contiguous-sequence enforcement, torn-tail truncation, poisoned-handle behavior, and recovery closers (`crates/aox-session-jsonl/src/lib.rs:319-410,707-726,779-816`); a pure surface fold with replace generations (`crates/aox-session/src/derive.rs:83-117`); a seq-watermarked projection registry (`crates/aox-session/src/projection.rs:29-98`); an explicit turn/step machine with durable `ToolStarted` markers, steer admission, retry/fallback, idle watchdog, and compaction brackets (`crates/aox-agent/src/lib.rs:692-1202`); and a tool pipeline of validate, pre-hooks, self-check, policy, approval, deny-only guards, scheduler, post-hooks, finalize, and spill (`crates/aox-tools/src/pipeline.rs:84-138`).

Two V1 limitations carry directly into V2. BASE-06 is PARTIAL: the Windows sandbox confines writes only; reads, network, and same-user IPC are unconfined, the workspace ACL grant is standing, and `SandboxPolicy.network` is never enforced (`docs/aox-task-list.md:49`, `crates/aox-sandbox/src/lib.rs:256-287`). F6-07 is BLOCKED on an independent human audit and an external-author plugin; the internal reviews fixed high-severity issues but are not an external audit (`docs/aox-task-list.md:170`).

### 1.2 What changes in V2

V2 has three layers.

1. **Required product changes.** A session can change its working directory without reopening, and tool approval defaults to Auto. Both must be durable, auditable, and visible; both must preserve deny-first ordering and protected paths.
2. **Fusion depth.** Adopt CC's withhold-and-recover loop, streaming tool admission, cache-stable prompt assembly, arithmetic compaction, and frozen tool-result replacement; adopt DSH's capability seams, per-step tool admission, cache-aware compaction, working-directory service, job registry, and durable approval policy. Keep AOX's log, surface, projection, and pipeline rather than porting a second architecture.
3. **Quality and evidence.** Raise coverage and fuzzing, add fault injection and real soak, enforce budgets that are currently only documented, and re-run external evidence on V2 HEAD instead of inheriting V1 status.

V2 is explicitly not a rewrite. The existing event vocabulary, surface semantics, tool split, and policy order are the foundation. The first implementation task is not `/cd` or `Auto`; it is making mode and workspace genuinely per-turn state, because both required changes and most fusion items depend on that.

## 2. Claude Code: strengths and portable semantics

### 2.1 Query loop and failure semantics

CC's query engine is one async generator over an immutable `QueryParams` snapshot and a `State` value replaced wholesale at seven continue sites; `transition.reason` records why the loop continued, so recovery is testable without reading message contents (`claude-code/src/query.ts:181-217,219-241`). The pre-request pipeline has a fixed, semantics-bearing order: compact-boundary slice, tool-result aggregate budget, snip, microcompact, context collapse, autocompact, then blocking-limit precheck (`claude-code/src/query.ts:365-468,592-648`).

The portable invariant is **withhold recoverable failures until recovery is exhausted**. Prompt-too-long tries a collapse drain, then reactive compact; `max_output_tokens` escalates from 8k to 64k and then issues up to three resume prompts; the last message is normally withheld (`claude-code/src/query.ts:166-179,799-825,1061-1255`). AOX currently compacts after `CONTEXT_WINDOW_EXCEEDED` but surfaces other recoverable stream errors and output truncation as terminal step/turn failures (`crates/aox-agent/src/lib.rs:884-1048`). V2 should implement a closed `RecoveryAction` enum (truncate-retry, compact, escalate-output, resume-output, surface) and never hand intermediate recoverable errors to adapters or the UI.

### 2.2 Messages and streaming tools

The message model is a nine-variant discriminated union decoupled from the wire shape; a streamed assistant response becomes one message per content block sharing `message.id`, and normalization merges them and repairs `tool_use`/`tool_result` pairing before every request (`claude-code/src/types/message.ts:126-135`, `claude-code/src/utils/messages.ts:1989-2370,5132-5459`). This is a correctness property AOX already partly has through its own message enum and pairing repair, but CC's pre-request normalization is stricter and worth matching in behavior.

`StreamingToolExecutor` starts tools while the model is still streaming, schedules by `isConcurrencySafe`, emits progress immediately but results in `tool_use` order, cancels only Bash siblings on error, and honors per-tool `interruptBehavior` (`claude-code/src/services/tools/StreamingToolExecutor.ts:129-151,219-241,359-364,412-440`). AOX has no streaming admission: it collects the complete response, then dispatches through `ToolScheduler` (`crates/aox-agent/src/lib.rs:980-1048,2067-2110`). The portable semantics are: start concurrency-safe calls as their blocks arrive; publish progress immediately; commit results in call order; cancel only shell siblings; discard and reissue on fallback.

### 2.3 Tool contract and permission ordering

CC keeps schema, execution, permission self-check, capability flags, result mapping, and UI rendering in one `Tool` object; `buildTool` defaults to non-concurrent and non-read-only and delegates permission to the general engine (`claude-code/src/Tool.ts:362-466,757-769`). A single call has a fixed pipeline: schema parse, `validateInput`, `PreToolUse` hooks, permission merge, call, result mapping, spill/budget, `PostToolUse` (`claude-code/src/services/tools/toolExecution.ts:599`). A hook `allow` still cannot override settings deny or ask (`claude-code/src/services/tools/toolHooks.ts:332-431`).

The permission engine is deny-first: tool deny, tool ask, tool self-check deny, `requiresUserInteraction`, content-level ask, and safety checks all precede `bypassPermissions`; passthrough is promoted to ask only at the end (`claude-code/src/utils/permissions/permissions.ts:1157-1318`). CC's `auto` mode is a classifier layer, not blanket allow: safety checks can be classifier-immune, `acceptEdits` and a safe-tool allowlist are fast paths, classifier unavailability is fail-closed by default, and 3 consecutive or 20 total denials fall back to human prompting (`claude-code/src/utils/permissions/permissions.ts:505-927`, `claude-code/src/utils/permissions/denialTracking.ts:12-14`). This is the exact model AOX should use for its default Auto.

### 2.4 Prompt assembly and cache

Prompt assembly is an ordered string array with an explicit cache boundary; named sections are memoized, only `DANGEROUS_uncachedSystemPromptSection` recomputes, and user context, git context, and attachments use separate channels chosen to protect cache bytes (`claude-code/src/constants/prompts.ts:114-115,444-576`, `claude-code/src/constants/systemPromptSections.ts:20-68`, `claude-code/src/utils/api.ts:321-474`). Prompt-cache stability is first-class: tool schema bytes are session-cached, built-in and MCP tools are partitioned and sorted, one message-level `cache_control` is emitted, and beta headers latch for the session (`claude-code/src/utils/api.ts:119-266`, `claude-code/src/tools.ts:345-367`, `claude-code/src/services/api/claude.ts:3063-3110,3213-3237`).

AOX already has stable/dynamic sections and a byte `cache_boundary` (`crates/aox-prompt/src/lib.rs:15-115`), but it lacks CC's meta-user context and attachment channel. AOX appends a runtime context snapshot only when it changes, so it cannot express incremental tool/skill/MCP announcements or deduplicated, budgeted attachment injection (`crates/aox-prompt/src/context.rs:82-160`). V2 should add one meta user message for instructions/date and an incremental announcement channel with dedup and budgets, invalidated on compaction or cwd change.

### 2.5 Compaction and tool-result governance

Compaction is arithmetic and layered: threshold = window minus output reservation minus 13k, warning minus 20k, blocking minus 3k; a three-failure circuit breaker, session-memory compaction before an LLM summary, and a fixed post-compact assembly of boundary, summary, kept messages, attachments, and hooks (`claude-code/src/services/compact/autoCompact.ts:62-70`, `claude-code/src/services/compact/compact.ts:330-338,387-624`, `claude-code/src/utils/messages.ts:4529-4554`).

Tool results are governed for both context and resume: over-threshold results spill with a 2KB preview, a 200k per-message aggregate budget applies, and `ContentReplacementState` freezes decisions byte-for-byte so a resumed prefix stays cache-identical (`claude-code/src/utils/toolResultStorage.ts:55-77,390-393,769-936`, `claude-code/src/constants/toolLimits.ts:13,49`). AOX has per-result spill and compaction pruning but no aggregate cap or frozen replacement state (`crates/aox-tools/src/spill.rs`, `crates/aox-compact/src/plan.rs`). This is a P1 fusion item: a durable `ToolResultReplaced` event, a per-request aggregate cap, and byte-identical replay on resume.

### 2.6 Session persistence and resume

CC's JSONL is append-only and reconstructable: `parentUuid` plus `logicalParentUuid` form the chain, metadata rows share the file, writes batch at 100ms with lazy materialization, and `preservedSegment`/snip/orphan-parallel-tool-result repair happens on read (`claude-code/src/utils/sessionStorage.ts:532,976,1039,1839-1956,2118-2206,3472`). Resume is a repair pipeline rather than a file read: unresolved tool_use, orphan thinking, whitespace-only messages, and interrupted turns are detected and a continuation is injected; resume atomically switches session id and project dir and re-seeds content-replacement records on fork (`claude-code/src/utils/conversationRecovery.ts:164,272-333`, `claude-code/src/utils/sessionRestore.ts:409-463`).

AOX's log is already strong, but its chain metadata is thinner: no `parentUuid`/`logicalParentUuid` semantics, no preserved-segment relink, and metadata lives in `header.json` rather than co-located rows (`crates/aox-session/src/event.rs:12-127`). V2 does not need to copy CC's schema, but should add the equivalent repair guarantees and a `ToolResultReplaced` log record.

### 2.7 Product surfaces

CC's command system is one tagged union of `prompt`, `local`, and `local-jsx` with aliases, availability filters, argument hints, allowed-tools, model/effort overrides, and seven aggregation sources (`claude-code/src/types/command.ts:205-211`, `claude-code/src/commands.ts:449-517`). Skills support `paths` activation, dynamic discovery, inline/fork execution, allowed-tools injection, post-compaction restoration, and a 1% delta catalog (`claude-code/src/skills/loadSkillsDir.ts:861-915`, `claude-code/src/tools/SkillTool/prompt.ts:20-29,70-171`). Hooks cover 27 events with command, prompt, agent, and HTTP executors plus async/rewake, `if` matchers, `updatedInput`, and `additionalContext`; deny precedence is invariant (`claude-code/src/entrypoints/sdk/coreTypes.ts:25-53`, `claude-code/src/utils/hooks.ts:1614-1669,2743-2928`, `claude-code/src/services/tools/toolHooks.ts:332-433`).

MCP spans client, reverse `mcp serve`, and an SDK bridge, with eight transports, seven config scopes, OAuth DCR/PKCE/refresh/step-up/revocation, elicitation, reconnect state, and annotation mapping (`claude-code/docs/16-MCP集成.md:10-19,311-339,514-621`). Tasks are first-class with seven types, disk output streams, Ctrl+B backgrounding, and completion notices (`claude-code/docs/18-任务子代理与多代理协作.md:12-20,505-556`). Teams add in-process/tmux/iTerm2 backends, mailboxes, a shared task board, coordinator mode, and permission relay (`claude-code/docs/18-任务子代理与多代理协作.md:606-711`). The TUI has mouse selection and OSC 52 copy, transcript search, sticky prompt, modal bottom layer, and virtual lists (`claude-code/docs/13-终端UI与Ink渲染体系.md:573-579,636-672`).

Not portable: the remote bridge/teleport/CCR plane and cloud APIs (`claude-code/docs/17-Bridge远程控制与IDE集成.md:9-18`). Portable: typed commands, skill fork/invocation policy, hook breadth with deny precedence, MCP OAuth/elicitation, durable task outputs, and the TUI interaction model.

## 3. DeepSeek Harness: strengths and portable semantics

### 3.1 Event-sourced core

DSH makes the session event log the only truth and separates surface ops (append/replace) from storage; `deriveMessages()` is a pure projection, so fork, resume, compaction, transcript, and UI read the same log (`deepseek-harness/packages/core/session/src/types.ts:297,486`). Unknown events are fail-closed: an event without `ignorable: true` that the reader does not know refuses reconstruction (`types.ts:76-82,531`). `request/header` records call config and assembled tool schemas as log-only data, so each request is a pure function of the log and retry, resume, and compaction are reconstructible (`docs/aox-architecture-research/03-DeepSeek-Harness-架构详解.md:269-273,482-487`).

AOX already matches the first two properties with its event enum and fail-closed reader. It does not yet match the third fully: request headers record tool digests (`docs/architecture.md:199-205`), but tool additions/removals are not declared as developer messages referencing a historical header, so a mid-conversation tool-set change loses the cached prefix. DSH logs these changes as durable developer messages (`deepseek-harness/packages/core/session/src/types.ts:331-333`); V2 should adopt that.

### 3.2 Loop, inbox, and step

The loop is small: a turn opens before claiming input, a step is one request plus its tool batch, and every model request derives from the log (`deepseek-harness/docs/agent-lifecycle.md:8-93`, `packages/core/agent-loop/src/agent.ts:322-429,645-733`). `agent/pre-step` is authoritative: listeners can reject a proposed step or rewrite the claimed batch before admission, and the step's admitted tool set is resolved once and disposed after the batch (`agent.ts:286-320,387-389`). Retries are confined to the open step: `agent/request-error` can retry without repeating pre-step or user admission, and compaction recovery retries only when a durable surface replacement actually advanced (`agent.ts:531-554`, `packages/compaction/compaction-basic/src/index.ts:228-272`).

The inbox is a durable projection: next-turn and next-step lists change only through splice/replace/remove events, claims are per message, and wake/abort latching is explicit (`packages/core/agent/src/types.ts:280-344`, `agent.ts:168-254`). AOX has durable inbox splices, but DSH's claim/rewake semantics are a better model for queue editing and parked sessions.

The portable invariant is **per-step tool admission**. AOX resolves tool visibility from the registry and policy at request time, so plan/auto/subagent narrowing cannot change between steps without re-registering (`crates/aox-tools/src/lib.rs:222-240`). V2 should resolve an admitted snapshot at pre-step with async conditions, model selection, and the step signal; expose it to prompt assembly and dispatch; dispose it after the batch; and re-check registration/restriction at execution. This is needed for Plan, Auto, and subagent narrowing.

### 3.3 Tool pipeline and scope

DSH separates model-visible schema from execute, mandatory canonical output schema/render, timeout, concurrency, and presentation hooks; execute/render never leak into the model request (`packages/core/tools/src/contracts.ts:27`). The pipeline is pre-execute waterfall, monotonic guards that may only deny or abstain, execute, post-execute, finalize; approval accepts only `allowed-once`, so listener order cannot flip a denial into an allow (`contracts.ts:375-413`). Tools are scope- and step-resolved: `ctx.tools.resolve(context)` decides the declaration set, executor partition, and call admissibility per step; restrictions intersect and scoped registrations shadow globals (`docs/aox-architecture-research/03-DeepSeek-Harness-架构详解.md:386-391`).

AOX's split `ToolSpec`/`Tool`/`ToolPipeline` is close, but post-execute `AcceptValue` only sets meta and fallback text and is not revalidated or re-rendered through a canonical output contract (`crates/aox-tools/src/pipeline.rs:114-138`). V2 should declare an output schema plus render and presentation-meta projectors; validate and freeze every successful value; recompute content/meta when post-execute replaces a value; carry structured error identity; then hand the result to spill, compaction, and cards.

### 3.4 Capability seams, approval, and sandbox

DSH capability seams have explicit definition/provider/consumer roles and per-call policies, so swapping the filesystem, subprocess, or sandbox provider moves Bash, PTY, and LSP together. The sandbox must wrap argv or fail closed and reports enforcement completeness plus backend-specific denial and runner-failure signatures (`deepseek-harness/docs/architecture.md:144-151`, `packages/sandbox/sandbox/src/index.ts:98-161,201-225`). Approval is a closed, fail-closed vocabulary (`allowed-once`/`rejected`/`cancelled`/`unavailable`) with a per-session ask/never policy and an ask/decided audit pair (`docs/subsystems/approval.md:11-47,84-88`). Permission presets keep sandbox mode and approval policy as independent durable knobs and derive `custom`; the optional Auto preset reviews each call before its body, allows ordinary project work, asks on medium risk, always denies exfiltration, and fails closed on malformed reviewer output (`docs/subsystems/permission-presets.md:9-11,47-51`, `packages/experimental/auto-review/README.md:66`).

AOX has the approval seam but not the durability: `ApprovalPolicy` is Ask/Never, `AllowedOnce` is the only grant, and `ApprovalAsked`/`ApprovalDecided` are logged (`crates/aox-policy/src/approval.rs:5-41`, `crates/aox-session/src/event.rs:108-114`). What is missing is a durable per-session policy selection and a preset that pairs sandbox mode with approval policy. AOX also lacks a generic `SandboxProvider::confine(argv, policy)` seam; its sandbox is policy/path checks plus a Windows restricted-token helper (`docs/architecture.md:230-254`). V2 needs a per-call `SandboxExecutionPolicy` carrying mode, workspace root, additional roots, and session id, plus enforcement completeness and denial signatures.

### 3.5 Compaction, spill, and prompt context

DSH compaction is replay- and cache-aware: model-free pruning runs first, range selection never splits a tool pair and retains a priced tail, the summarizer replays the last routed request prefix plus one instruction so the provider's KV cache is reused, and shrink/stability checks reject useless or stale summaries (`packages/compaction/compaction-basic/src/index.ts:360-388`, `region.ts:118-160,416-474`, `summarizer.ts:28-34,143-160`).

Spill bounds model-facing output with head/tail previews and a recoverable locator, applied in post-execute and to PTC log copies while the canonical program value stays intact (`packages/spill/spill-policy/src/index.ts:91-132,134-157`). `ctx.systemPrompt` is a scoped section registry with shadowing, complete replacement, retirement, dynamic `PromptContext` snapshots, and a rebuild after compaction (`docs/subsystems/system-prompt.md:5-9,100-138`). Dynamic operational state is logged as a user-role snapshot, not placed in the system prompt.

AOX has model-free pruning, tool-pair-balanced selection, checkpoint framing, and post-compact context rebuild, but its summarizer uses a separate `SUMMARY_SYSTEM` with `cache_boundary: None`, so it cannot reuse the conversation's KV prefix (`crates/aox-compact/src/prompt.rs:9-34`, `crates/aox-compact/src/plan.rs:18-45`). V2 should make the summary request the last routed prefix plus one instruction (same provider, model, system, tools, and message prefix; tools denied in policy), and gate overflow retry on a durable replace-generation advance.

### 3.6 Working directory and services

DSH owns a session working-directory service: the immutable header keeps the original project identity, `workspace-root/change` records host-initiated moves, relative paths/instruction and skill discovery/the sandbox write boundary follow the active directory, and each change is injected as user context (`deepseek-harness/docs/subsystems/working-directory.md:5-17,29-69`, `packages/session/working-directory/src/index.ts:88-238`). The header remains the origin; `set` resolves relative paths against the current directory, requires an existing directory, canonicalizes, serializes per session, commits the event, and queues a JSON-quoted user-context notice; an unchanged path is a no-op (`index.ts:204-253`). `ensure` validates before prompt assembly and restores the original project when the current directory disappears, committing the recovery as a new change (`index.ts:168-189`).

This is the reference design for V2's first required change. DSH deliberately gives the model no move tool; AOX can diverge by exposing a host-driven TUI/ACP/SDK move and optionally a policy-gated `change_directory` tool, recorded as an intentional divergence.

DSH's background jobs are a service contract: each job owns a bounded output ring consumed through a registry cursor, job events, completion notices, and model-facing `job_output`/`job_list`/`job_kill` tools with spill and archive admission (`packages/jobs/jobs/src/index.ts:2-13,52-143`, `packages/jobs/tool-jobs/src/index.ts:2-8`). Schedules are durable tasks with cron/one-shot rules, time zones, delivery history, target session or new-session delivery, minimum intervals, and restart recovery (`packages/schedule/schedule/src/runtime.ts:67-127`, `domain.ts:561-603`). Attachments are content-addressed, normalized, digest-verified, and projected per route (`packages/attachment/attachment/src/index.ts:77,135-155,186`). Subagents are a provider registry with capacity, identity, depth, input admission, cold resume, and child-first disposal (`docs/subsystems/subagent.md:150,353,364-391`).

### 3.7 Composition: take the seams, not the runtime

DSH composes everything from replaceable plugins with profiles, bundles, ordered patches, and HMR (`deepseek-harness/docs/architecture.md:9-27`). AOX rejected Cordis (SKIP-06) and should keep that rejection (`docs/aox-task-list.md:184`). The transferable idea is profile-like configuration presets and per-capability seams as plain Rust, not a plugin runtime. V2 should not add a second assembly language.

## 4. AOX current architecture and gaps

### 4.1 What is strong

- **Durability.** One append-only JSONL log rejects non-contiguous sequences, truncates a torn tail, poisons a failed handle, and synthesizes recovery closers (`crates/aox-session-jsonl/src/lib.rs:319-410,707-726`; `recovery.rs:52-194`).
- **Derivation.** The surface is a pure append/replace fold with generation counters; projections are a seq-watermarked replay registry, so resume, fork, compaction, and the TUI share one truth (`crates/aox-session/src/derive.rs:83-117`; `projection.rs:29-98`).
- **Loop.** The agent is an explicit turn/step machine with durable tool markers, pairing, steer admission, retry/fallback, idle watchdog, and compaction brackets, covered by crash and replay tests (`crates/aox-agent/src/lib.rs:692-1202`; `tests/loop.rs`).
- **Tool seam.** Validate, pre-hooks, self-check, policy, approval, deny-only guards, bounded scheduler, post-hooks, finalize, and spill are ordered and testable (`crates/aox-tools/src/pipeline.rs:84-138`; `scheduler.rs:56-112`).
- **Audit intent.** Deny-first, safety-before-allow, protected paths, managed policy, and durable approval audit are stricter than the references in places (`crates/aox-policy/src/engine.rs:162-264`).

### 4.2 P0 defects and gaps

**Working directory is immutable.** `SessionHeader.cwd` is set at create and never updated (`crates/aox-session/src/store.rs:19-50`); the agent re-reads it every turn for the system prompt, tool scope, runtime context, policy request, hooks, compaction, and spill (`crates/aox-agent/src/lib.rs:554,603-604,651-663,1219-1220,1865-1867,1894,1914,2075`); `PolicyEngine`/`PathPolicy` capture the workspace at construction (`crates/aox-policy/src/engine.rs:28-33`; `path.rs:12-22`); `ToolContext` carries cwd/workspace per call (`crates/aox-tools/src/lib.rs:83-131`); MCP, LSP, skills, memory, subagents, the TUI, and the SDK all bind at open (`crates/aox-mcp/src/manager.rs:60-130`; `crates/aox-lsp/src/lib.rs:265-284`; `crates/aox-api/src/lib.rs:2131-2145`; `crates/aox-sdk/src/server.rs:155-161`). `session/working-directory/set` is a typed error (`crates/aox-sdk/src/server.rs:679-683`), and ACP rejects `additionalDirectories` (`crates/aox-acp/src/server.rs:953-963`).

**Approval is ask-by-default and Auto does not exist.** The five modes are `Default`, `AcceptEdits`, `Plan`, `BypassPermissions`, `DontAsk` (`crates/aox-types/src/decision.rs:8-14`); `default_permission_mode()` returns `Default` (`crates/aox-config/src/lib.rs:403-405`); the fallback is `ask("no rule allows this tool")` (`crates/aox-policy/src/engine.rs:263`). Only eight tools are pre-allowed (`crates/aox-api/src/lib.rs:795-805`), so write/edit/shell/MCP/task ask. `BypassPermissions` is the only permissive mode and is not equivalent to Auto because it skips tool-wide ask and plain safety asks (`crates/aox-policy/src/engine.rs:225-237`). There is no `permissions.ask` in user/project config, only managed policy (`crates/aox-config/src/lib.rs:193-203,466-473`).

**Live mode switching is cosmetic.** This is the highest-leverage defect. `CoreHandle::set_permission_mode` updates only `PermissionProjection` (`crates/aox-api/src/lib.rs:2694-2708`); `PolicyEngine.mode` has no setter (`crates/aox-policy/src/engine.rs:14,28-35`); the projection's `apply` is a no-op (`crates/aox-session/src/projection.rs:667-684`). ACP `session/set_mode` calls that setter (`crates/aox-acp/src/server.rs:930-932`), and the TUI settings editor does the same (`crates/aox-tui/src/app.rs:858-925`). Resume falls back to configured defaults. Docs claiming live application (`docs/architecture.md:333-336`, `docs/aox-task-list.md:164`) are wrong at HEAD.

### 4.3 Depth gaps (P1/P2)

- **Loop recovery.** No withhold/recover protocol; recoverable errors and output truncation surface as terminal failures.
- **Streaming admission.** No start-while-streaming, no Bash-only sibling cancellation.
- **Result governance.** No per-request aggregate budget, no frozen replacement state, no byte-identical replay.
- **Prompt context.** No meta-user context/attachment channel, no incremental tool/skill/MCP announcements.
- **Deferred tools.** All registered schemas are sent each step; no ToolSearch equivalent for large MCP catalogs (`crates/aox-tools/src/lib.rs:222-240`).
- **Compaction cache.** The summary request has a separate system prompt and no cache boundary, so it cannot reuse the conversation prefix.
- **Canonical output.** Successful values are not validated against a declared schema; post-execute replacement does not recompute content/meta.
- **Session chain.** No parent/logical-parent semantics, preserved-segment relink, or orphan parallel tool-result repair; metadata lives in `header.json`.
- **Subagent isolation.** Children are in-process, inherit parent cwd, and run with the same user token; Auto would give them unattended writes and shell (`crates/aox-api/src/subagents.rs:41-76`; `crates/aox-subagent/src/lib.rs:197-244`).
- **Frontend contract.** `CoreEvent` broadcasts a full `ConversationView` on every view-changing event; ACP re-diffs snapshots and a lagged TUI refreshes only status/queue (`crates/aox-api/src/lib.rs:188-226,3562-3636`; `crates/aox-tui/src/app.rs:607-641`).
- **Scale.** Every turn re-reads the log and rebuilds `SurfaceCache`; every step clones the whole message list into `ModelRequest`; session listing reads and derives every log (`crates/aox-agent/src/lib.rs:596-601,866-876`; `crates/aox-session-jsonl/src/lib.rs:515-587`).
- **Commands/skills/hooks/MCP.** 11 built-ins, two hook events, one executor, skills without fork/invocation policy, MCP without OAuth/elicitation/on-demand loading, plugins without distribution.
- **Teams/jobs/schedule.** In-memory team board, no generic job registry, no scheduler.
- **Sandbox.** Writes only; network policy unenforced; the portable provider fails closed.

### 4.4 Structural risks

`aox-api` is the de facto composition root: a flat 40-plus-field `CoreSettings` and a 4.5k-line `lib.rs` wire every provider, MCP server, plugin, LSP, skill, subagent, and rule (`crates/aox-api/src/lib.rs:279-327,1019-1064`; `crates/aox-api/Cargo.toml:11-32`). This makes cwd/mode changes touch everything and prevents a headless or second frontend from reusing assembly. V2 should extract a runtime builder without adding a plugin runtime.

Docs are also a risk: `docs/architecture.md` claims live mode application, a pending read-only view, and no ACP user/Plugin updates, all contradicted by code (`docs/architecture.md:323-324,333-336,462-464`). V2 needs a symbol-based documentation check, not another manual pass.

## 5. Fusion matrix

| Dimension | Keep from CC | Keep from DSH | AOX V1 today | V2 decision |
|---|---|---|---|---|
| Agent loop | Withhold/recover, transition reasons, fixed pre-request order | Turn/step lifecycle, pre-step authority, request-error retry confined to the step | Turn/step machine with retry/fallback, no recovery enum | Add `RecoveryAction` and withhold semantics; keep AOX loop shape |
| Messages/session | Normalization and pairing repair, chain metadata, resume repair | Log-only truth, surface replace, fail-closed unknown events, request header | Log + surface + projections, format v1, no chain metadata | Format v2 events: cwd, mode, policy decision, result replacement; add repair invariants, not CC's schema |
| Tools | Streaming admission, interrupt behavior, per-call pipeline | Canonical output schema/render, monotonic guards, per-step admission | Split spec/tool/pipeline, eight-way scheduler, no streaming | Add streaming admission (concurrency-safe only), output contract, per-step admitted set |
| Permissions | Deny-first 1a-3 order, auto classifier fast paths, denial tracking | Durable approval policy, fail-closed outcomes, presets | Five modes, deny-first, ask fallback, cosmetic mode switch | Add `Auto` as default; wire mode/enforcement; durable `PermissionModeChanged`/`PolicyDecided`; open-world guard |
| Context/compaction | Arithmetic thresholds, cache boundary, summary fork, frozen replacements | Prune-first, tool-pair-safe ranges, prefix-replay summary, shrink checks | Policy-driven compaction, separate summary prompt, per-result spill | Cache-safe summary fork, durable result replacement, attachment channel |
| Memory | Session-memory summary before LLM compaction | User-role dynamic context snapshots | AGENTS.md/rules/memory index and digest | Keep AOX model; restore instructions and invoked skills after compact |
| Subagents/teams | Fork prefix reuse, task output streams, mailbox/board | Provider registry, capacity/depth, output schema, durable board | In-process one-shot children, in-memory board | Sandbox/out-of-process children, output schema, durable board (P2) |
| MCP/plugins/skills | OAuth/elicitation, 27 hooks, skill fork/paths | On-demand tool loading, provider seams, market index, credential refs | stdio/HTTP/WS, data-only plugins, SKILL.md catalog, two hook events | OAuth + elicitation + hook event bus + skill invocation; market conditional |
| ACP/SDK | Typed control protocol, init payloads, live reload | cwd get/set, user questions, durable approvals | ACP v1, SDK JSON-RPC, cwd set rejected, no ask_user | Implement cwd set/get, mode in session config, user-question bridge |
| TUI | Mouse/OSC 52, search, sticky prompt, keymaps, Vim | Working-folder row, directory picker, thin client | ratatui panels, fixed keymap, no search/mouse | `/cd`, mode badge/cycle, search, mouse copy; keep TUI-only product |
| Config | Managed policy, mode restrictions | Presets pairing sandbox and approval, credential refs | Typed TOML, managed policy, project widening guard | Add `permissions.ask`, Auto in widening guard, presets, credential store |
| Observability | Cache-break attribution, turn error semantics | Request log fold, audit pairs | JSONL trace, metrics, diagnostics export | Add auto-decision audit, cache/compaction counters, budgeted traces |
| Cross-platform | Windows path/UNC/junction rules | Provider seams, remote worlds | Windows product, Unix fail-closed | Windows-first V2; Unix compile/test lane, sandbox deferred |
| Release | Not a CC strength | Per-file coverage, real-entry tests, performance gates | 0.1.1 baseline, Windows ZIP, SBOM, provenance | Publish 0.1.1, then V2 SemVer, sign, boot packaged TUI, rerun evidence |

## 6. Target V2 architecture and crate/module changes

### 6.1 Principles

1. **The log remains the only truth.** No second mutable store. Working directory, permission mode, policy decisions, goals, and jobs are log events plus projections.
2. **One `RuntimeContext` per turn.** Derive it from the log and header: project root, active working directory, trust, permission mode/profile, sandbox policy, provider route, budgets, admitted tool set. Pass it explicitly to agent, policy, tools, prompt, hooks, and compaction.
3. **One composition root.** A `RuntimeBuilder` (inside `aox-api` first, extractable to `aox-runtime` later) assembles providers; the TUI, ACP, SDK, and tests use it. `aox-api` stops being the only place that knows every crate.
4. **No process-wide chdir.** Multiple parked TUI sessions and multi-session SDK/ACP hosts share a process; cwd is per-session data, not process state.
5. **Deny and safety stay before any automatic allow.** Auto changes only the final fallback.

### 6.2 Core changes by crate

- `aox-types`: add `PermissionMode::Auto`; add a typed `PermissionRequest` replacing the single `policy_content` string; define a `PolicyDecision` audit payload.
- `aox-session`: add `WorkingDirectoryChanged`, `PermissionModeChanged`, `PolicyDecided`, and `ToolResultReplaced`; add a `WorkingDirectoryProjection`; make `PermissionProjection` fold events; bump `CURRENT_FORMAT_VERSION` to 2 with an identity v1-to-v2 migration (`crates/aox-session/src/store.rs:8`).
- `aox-session-jsonl`: add the migration fixture and keep future-version fail-closed reads.
- `aox-policy`: mutable mode and workspace (`set_mode`, `set_working_directory`); an `auto` module; typed safety; deeper shell analysis; path-rule re-evaluation on move.
- `aox-agent`: `RuntimeContext`; recovery enum; streaming admission; per-step admitted tool set; a reused request assembler.
- `aox-tools`: output schema/render; result governance; per-call sandbox policy; token-budgeted spill.
- `aox-compact`: cache-safe summary request; replace-generation gating; restoration of invoked skills and instructions.
- `aox-prompt`: meta-user context and incremental attachment channel.
- `aox-api`: runtime builder, `set_working_directory`, durable mode setter, user-question seam.
- `aox-acp`: cwd get/set extension, HTTP MCP, paginated list (P2).
- `aox-sdk`: `session/working-directory/set`, user questions, live mode in initialize.
- `aox-tui`: `/cd` with argument parsing, directory picker, mode badge/cycle, auto-decision audit view.

### 6.3 New crates

- **`aox-jobs` (P1):** bounded output ring, registry cursor, `job_output`/`job_list`/`job_kill`, completion notices, Ctrl+B backgrounding. Modeled on DSH (`packages/jobs/jobs/src/index.ts:2-13,52-143`).
- **`aox-attachment` (P2):** content-addressed store, image normalization, digest verification, route-sized projections. Removes inline base64 from the JSONL log.
- **`aox-schedule` (P2, optional):** durable cron/one-shot tasks with delivery history, only if the product accepts that delivery runs while AOX is open.
- **`aox-runtime` (optional refactor):** extract the builder from `aox-api` once the seams are stable; do not create it prematurely.

## 7. V2 change 1: freely changing cwd

### 7.1 Semantics

A session has two directory concepts. `project_root` is the immutable header cwd: it anchors trust, replayed `.aox` rules, MCP approval records, LSP startup, session storage, and project identity. `working_directory` is the live directory: it drives policy path checks, shell cwd, sandbox write root, relative tool paths, instruction/skill discovery, memory recall, runtime context, and newly spawned subagents. A move changes only the second. This matches DSH's header-origin plus `workspace-root/change` model (`deepseek-harness/docs/subsystems/working-directory.md:5-17`).

### 7.2 Design

1. **Event.** Append `SessionEventData::WorkingDirectoryChanged { cwd }` as a log-only event with no surface intent; fold it into a `WorkingDirectoryProjection` initialized from `header.cwd`. Add `session_working_directory(header, events)` as the single read.
2. **Validation.** Resolve relative paths against the current directory; require an existing directory; canonicalize; reject filesystem roots, UNC/device paths, and broad ancestors; reject symlink escapes; serialize changes per session.
3. **Trust.** A move inside the project tree may reuse origin trust. A move outside requires explicit trust or a confirmation; without it, keep the old directory and return a typed error. Do not load the new root's `AGENTS.md`, `.aox` rules, memory, or skills under the old trust flag.
4. **Atomic commit.** Validate, append the change event and a model-visible notice in one batch, flush with `sync_all`, then publish in-memory state. Never rewrite `header.json`. An unchanged path is a no-op.
5. **Turn boundary.** Apply only while idle, or queue and apply at the next turn boundary; return `Busy` during an active turn. This avoids mid-tool path ambiguity.
6. **Rebinding.** Rebuild `RuntimeContext`, `ToolScopeContext`, the policy workspace, shell policy, sandbox policy, context providers, skill catalog, memory workspace, and file completion from the new directory. Existing shells and MCP/LSP children keep their old cwd; new ones use the new directory.
7. **Session store.** Do not let the default `.aox/sessions` follow the move and orphan history. Use a stable user-level store or a global index over per-workspace stores; keep the picker grouped by `project_root`. `crates/aox-adapter/src/config.rs:46-53` shows the current trap.
8. **Subagents.** Give a child a host-chosen start cwd (default: the parent's effective cwd) recorded in its header. Existing children stay frozen. Resume children by parent lineage, not by comparing cwd strings; `crates/aox-api/src/subagents.rs:270` currently rejects a legitimate child after a parent move.
9. **Adapters and TUI.** Add `CoreHandle::working_directory` and `set_working_directory`; handle the command in every match site and in `drain_idle_commands`, or the reply channel hangs (`crates/aox-api/src/lib.rs:3144-3159,3277-3299,3403-3451,3718-3745`). Add TUI `/cd <path>` with a directory picker, recent directories, and a header showing active directory versus origin. Add SDK `session/working-directory/set {sessionId, path} -> {cwd}`; make get return the effective directory. Add an AOX ACP extension `session/set_working_directory`; standard ACP clients still use `session/new` and `session/resume`.
10. **Resume and recovery.** Fold the effective directory before building policy, MCP, memory, and skills. If it is missing, recover to `project_root` and append a recovery event in write mode; in read-only mode fail with `WORKING_DIRECTORY_UNAVAILABLE`. Treat logged cwd values as untrusted and re-validate them.

### 7.3 Risks and mitigations

- **Trust widening.** Loading project content from a new root is the main security risk. Mitigation: an explicit trust boundary, no automatic rule/memory/skill load outside `project_root`, and a typed error instead of a silent downgrade.
- **Permission-root widening.** Execution cwd must not widen write scope. `PathPolicy` remains anchored to `project_root` plus explicit additional directories; outside-project writes still require a grant, matching CC's `originalCwd` plus `additionalWorkingDirectories` check (`claude-code/src/utils/permissions/filesystem.ts:667-707`).
- **Windows ACL.** The helper grants a per-workspace write SID (`crates/aox-sandbox-win/src/sid.rs:13-18`). A new workspace needs a new grant, and a root-level move could create a standing broad ACE. Mitigation: reject roots and broad ancestors, grant only the selected directory, and document the standing-grant caveat.
- **Path-scoped rules.** `AllowAlways` path rules match through the current cwd/workspace; a move silently changes their scope. Re-evaluate or clear path-scoped auto-allow rules on a move (`crates/aox-policy/src/engine.rs:100-125,350-380`).
- **Compaction history.** Historical relative tool paths were resolved against one workspace; after a move they can resolve under the wrong root (`crates/aox-memory/src/context.rs:170-224`). Record the workspace with each tool result or resolve at append time.
- **Format migration.** A typed event forces v2, makes v1 sessions non-prunable until write-opened, and needs a fixture. If V2 cannot absorb that cost, use the sanctioned `Custom` escape with `type_name = "aox.working_directory"`, but prefer v2.
- **Concurrency.** Parked TUI sessions and multi-session adapters must not observe each other's moves. Per-session state plus no `process.chdir` is mandatory.

## 8. V2 change 2: default-auto tool approval

### 8.1 Semantics

Auto means "approve ordinary, workspace-bounded work automatically; ask for risky work; deny what rules forbid." It is not `BypassPermissions`. The existing check order already implements most of the safety: deny rules, Plan, tool-wide ask, self-check deny/ask, interaction ask, content ask, and safety Deny/AskProtected/Ask all precede bypass and allow (`crates/aox-policy/src/engine.rs:162-264`). Auto changes only the final fallback at line 263 from ask to allow, with guards.

### 8.2 Decision procedure

Add `PermissionMode::Auto` with strictness between `BypassPermissions` and `AcceptEdits`. In the final branch:

1. If `capabilities.open_world` and no explicit allow rule matches, return `Ask`, or `Deny` when no approval channel exists. This preserves the documented MCP/plugin invariant that tool calls ask by default (`docs/p8-mcp-security.md:28-35`; `crates/aox-mcp/src/tool.rs:55-62`).
2. If the call is read-only and inside `project_root`, allow: read/list/glob/grep/todo/memory/skill/team.
3. If the call is write/edit inside the active workspace and not a protected path, allow. Protected `.aox`/`.git`, destructive operations, and outside-workspace paths remain ask or deny.
4. Shell is the sharp edge. Allow only the read-only allowlist (`ls`, `pwd`, `cat`, `head`, `tail`, `wc`, `rg`, `grep`) and simple parsed commands inside the workspace; compound, unparseable, network, destructive, or outside-workspace commands ask (`crates/aox-policy/src/shell.rs:1-70`).
5. Unknown or unclassified capabilities ask, not allow.

### 8.3 Classifier and denial tracking

`RiskClassifier` is a trait behind Auto with two providers: the existing deterministic offline corpus classifier first, and an optional CC-style model classifier for the gray zone. The current classifier is explicitly not consulted by the policy engine (`docs/p8-classifier.md:1-4`), so V2 must wire it, version its contract, and recalibrate thresholds for the new decision contract. A classifier error or unavailability falls back to `Ask` (fail closed), not allow. Track denials per session: 3 consecutive or 20 total auto denials fall back to human prompting, following CC's denial tracking (`claude-code/src/utils/permissions/denialTracking.ts:12-14`). Provide a kill switch that forces `Default` even when config says Auto.

### 8.4 Durability and audit

Append `PermissionModeChanged { mode }` and `ApprovalPolicyChanged { policy }` events; the projection is the UI view, the log is the truth. DSH does exactly this with `approval/policy` and preset events (`deepseek-harness/packages/interaction/user-approval/src/index.ts:31-47,205-223`; `permission-presets/src/index.ts:239-257`). Append `PolicyDecided { tool, decision, reason, classifier, rule }` for every auto decision, not only approvals, so an auto-allow is attributable. Make the mode change model-visible as a durable user or developer context notice, as DSH announces policy changes.

### 8.5 Default migration, config, and adapters

Set `default_permission_mode()` and `CoreSettings::default()` to Auto only after the deny-first test matrix exists. Keep `Default` as the explicit manual mode with `manual`/`ask` parse aliases. Add `permissions.ask` to user config; project config must reject `auto`, `bypass_permissions`, and `accept_edits` as widening (`crates/aox-config/src/lib.rs:862-871`). Update `examples/config.toml`, README, SECURITY, MCP/plugin security docs, architecture EN/ZH, ADR-010, locales, and the task list. Update SDK/ACP mode parsers and tests that currently expect ask (`crates/aox-sdk/src/server.rs:1109-1119`; `crates/aox-acp/tests/acp.rs:184,481-571`). Require a one-time confirmation when migrating an existing config with no explicit mode.

### 8.6 Risks and mitigations

- **MCP/plugin auto-run.** `check_permissions` returns `Passthrough` for MCP tools, and `safety_for` returns `Allow` for unknown names. Without the open-world guard, Auto would auto-run every MCP call. Mitigation: guard before allow; test with a fake MCP tool.
- **Subagent unattended writes.** Children inherit cwd and use the same token. Mitigation: give children a policy profile frozen at spawn; default child Auto to read-only unless the parent explicitly grants write; sandbox or move children out of process before enabling Auto for them.
- **Safety-rule suppression.** Allow rules cannot suppress safety asks because safety precedes allow; this is correct and must remain. Auto must not reorder safety after allow.
- **Test breakage.** `sdk_reverse_approval_allows_the_tool` expects `write_file` to ask with no permission config (`crates/aox-sdk/tests/sdk.rs:512-610`), and ACP asserts `currentModeId = default`. Update these tests to opt into manual mode where they exercise approvals, and add Auto cases.
- **Audit volume.** Every auto decision is an event; cap or coalesce repeated identical decisions while preserving per-call attribution.
- **Kill switch and managed policy.** Managed policy must be able to force `Default` or disable Auto, as CC's managed policy can disable bypass and auto (`claude-code/docs/06-权限与安全模型.md:730-738`).

## 9. Phased roadmap and quality bar

| Phase | Deliverables | Exit gate |
|---|---|---|
| V2-0 Foundation | Wire mode enforcement, add `RuntimeContext`, design session format v2, extract a runtime-builder skeleton, fix docs truth claims | Mode matrix proves deny/protected/plan/self-check/safety still win; fmt/clippy/test/doc green |
| V2-1 Free cwd | Durable cwd event/projection, policy/sandbox rebinding, TUI `/cd`, SDK set/get, ACP extension, resume/recovery, session-store decision | Replay, trust-escape, Windows grant, subagent, and adapter tests; no process chdir |
| V2-2 Auto default | `PermissionMode::Auto`, fallback guards, open-world guard, audit events, denial tracking, config migration, kill switch | Deny-first matrix, MCP/subagent, resume-durable mode, docs/tests updated |
| V2-3 Loop/context depth | Withhold/recover, streaming admission, result governance, cache-safe compaction, attachment/meta-user channel, canonical output | Fault-injection tests; cache replay byte-identical; streaming-order tests |
| V2-4 Extension depth | Commands `Prompt/Local/Panel`, skill fork/paths, hook event bus, MCP OAuth/elicitation/on-demand, job service | Adapter and provider tests; no hook allow overrides deny; job completion notices |
| V2-5 Scale/product | Durable team board, schedule (optional), TUI search/mouse, SDK user questions and live reload, frontend cursor/delta | Real-entry-path tests; soak; SDK/ACP parity matrix |
| V2-6 Release/evidence | 0.1.1 publication, V2 versioning, signing, packaged TUI boot, external audit, live provider/MCP rerun | Gates on the tagged commit; audit scope includes Auto and cwd; no inherited evidence |

**Quality bar.** Keep V1's fmt/clippy/test/doc/deny gates. Raise coverage per crate to at least 85% line and 75% branch, with per-file 90% for policy, JSONL recovery, approvals, and sandbox access; add a Windows coverage lane. Expand fuzzing from two targets to policy parse and evaluate, JSONL recovery, plugin manifest/digest, MCP/LSP framing, shell parsing, markdown, and path/cwd policy; run libFuzzer plus ASan nightly with a checked-in corpus and keep the deterministic runner for PRs. Add fault injection for torn tails, disk-full, fsync/rename failure, kill-mid-tool, fork/prune races, and poisoned handles. Replace the 2,000-frame render soak with an 8-hour headless soak plus a 1-hour TUI soak covering streaming, compaction, resume/fork, MCP reconnect, subagents, and repeated cwd switches. Enforce the published budgets (startup, 10k append/open, first frame, keystroke p95, streaming p95, idle/active RSS, binary size) on a recorded runner; delete budgets that cannot be enforced. Re-run live provider, third-party MCP, and packaged-TUI evidence on V2 HEAD; do not inherit V1 status.

## 10. Non-goals and external blockers

**Non-goals.** Do not adopt the Cordis plugin runtime, profiles, bundles, patch layers, or HMR (SKIP-06); plain Rust configuration and capability seams are sufficient. Do not add a second mutable message store or a parallel transcript. Do not port CC's cloud bridge, teleport, CCR, or remote-control plane; they depend on Anthropic services. Do not build SSH execution worlds, computer-use providers, Office rendering, or a native browser provider in V2; a browser MCP preset with a per-session lifecycle is the maximum. Do not port Tauri/React/TypeScript or the web/desktop GUI; the ratatui TUI remains the product surface. Do not build a marketplace or signatures until a distribution decision is made. Do not make Unix sandbox backends a V2 deliverable; keep the design and fail-closed behavior.

**External blockers.** F6-07 remains BLOCKED on an independent human security audit and an external-author plugin install; internal reviews do not satisfy it. v0.1.1 is tagged but unpublished; publication and a hosted-provider live run must happen before V2 evidence is meaningful. The external audit scope must expand to Auto and cwd switching, and the audit kit needs an engaged auditor. Until these clear, V2 can ship as a local Windows product but cannot claim the same external-verification status as a GA release.

**Bottom line.** V2 is achievable without a rewrite because AOX already has the right skeleton. The two required changes are cross-cutting but bounded: cwd needs a durable projection and per-turn rebinding; Auto needs an enforcement-correct mode and a guarded fallback. The rest of V2 is depth: CC's loop and cache discipline, DSH's seams and admission discipline. Fix the mode-enforcement defect first, add `RuntimeContext`, then implement cwd, then Auto, then the loop and context work. Do not let Auto become Bypass, and do not let cwd become a trust bypass; those are the two invariants that decide whether the fusion is safe.