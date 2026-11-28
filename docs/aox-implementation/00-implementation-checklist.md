# AOX Implementation Checklist

> Status note (2026-11-27): this file is the original specification and is no
> longer the status source. Its checkboxes are historical and known stale.
> The verified work list is [../aox-task-list.md](../aox-task-list.md).

Version: 0.12 (P8-05b plugin host and P8-06 evaluation, 2026-11-27)
Status: P0 through P5 are implemented and pass the local gates. P6 (GUI) is skipped by user decision; P7 Windows-only hardening is implemented: the TUI baseline, benchmark/RSS/size harnesses, a fixed-budget mutation fuzz runner, the Windows restricted-token sandbox, Windows packaging, English/Chinese architecture docs, and an internal security review with fixes. P8 has started: `aox-mcp` provides a local stdio MCP client with tools and resources, ADR-011 selects out-of-process JSON-RPC as the dynamic plugin mechanism, and `aox-acp`/`aox-sdk` provide ACP v1 and SDK automation servers over stdio. P8-05 adds the plugin security model, project-config capability narrowing, protocol hardening, default read-only restricted-token MCP children, and an offline conformance corpus. P8-05b adds the data-only general plugin manifest, strict install registry, capability grants, digest/tree checks, and MCP-backed host; the TUI loads enabled records but installation remains API-only. P8-06 adds an offline, evaluation-only risk classifier with a versioned corpus and fixed gates; it is not connected to policy or auto mode. The v1 tool set, safety blocks, sandbox contract, real provider adapters, retry/idle handling, usage projection, baseline compaction, trusted project instructions and memory, deterministic session memory, and in-process subagents are in place. libFuzzer execution on this host, an independent external audit, Linux/macOS sandbox backends, interactive OAuth discovery/PKCE and WebSocket MCP transports, remote sessions (P8-04 skipped by user decision), plugin marketplace/signatures, and live classifier/auto mode remain open; partial and image-offload compaction remain deferred.
Source material:
- [Architecture research index](../aox-architecture-research/README.md)
- Part 02: Claude Code architecture
- Part 03: DeepSeek Harness architecture
- Part 04: comparison and AOX architecture recommendations
- Part 05: evidence and verification appendix

---

## 0. Review Gate

Revision 0.2 records the 2026-11-26 user decisions: a ratatui TUI replaces the
CLI product, the P6 GUI uses egui, dynamic plugins are deferred to a post-v1
ADR, and the license is MIT.

Revision 0.3 records the 2026-11-26 decision to skip P6 and proceed to P7
hardening after completing the TUI usability baseline. The GUI skeleton remains
in the workspace but is not on the v1 critical path.

Revision 0.4 records the Windows restricted-token sandbox helper. It is the only
crate allowed to use `unsafe`; the rest of the workspace still forbids it.
Revision 0.5 records the subagent task registry and the F5 TUI task panel with
output viewing and a stop action. Revision 0.6 records the user's Windows-only
P7 scope: Linux/macOS sandbox backends and cross-platform packaging stay
deferred while the benchmark, fuzz, and documentation harnesses are added.
Revision 0.7 records the completed Windows hardening pass: benchmark, RSS, and
binary-size snapshots; the stable fixed-budget fuzz runner; Chinese
architecture and ADR documents; and internal security fixes for project-config
trust gating, session-rule replay, PowerShell resolution, quote-aware shell
rules, git approval, sandbox outcome ordering, and shell environment
allowlisting. Revision 0.8 records the start of P8: the local stdio MCP client,
server-scoped MCP permission rules, ADR-011 (out-of-process JSON-RPC), and the
MCP trust/security boundaries. Revision 0.9 records the ACP v1 automation
server: session create/list/resume/close, one prompt per session, committed
message/tool updates, permission bridging, stdout purity, and the ACP trust
model. Revision 0.10 records the SDK adapter: durable prompt receipts, wait and
resume, session events/status, reverse approvals, shared adapter framing, and
the SDK trust model. Revision 0.11 records P8-05: project-config capability
narrowing, deny unioning, strict security configs, MCP identity/protocol
hardening, a restricted-token stdio child with direct handle forwarding, and a
versioned offline security corpus with policy end-to-end tests.
Revision 0.12 records P8-05b and P8-06: the data-only plugin manifest, strict
install registry, capability grants, digest/tree checks, API-only host, TUI
enabled-record loading, and the offline heuristic classifier corpus. Neither
slice adds an install UI or live auto mode.

Approve these before any code is written:

- [ ] Scope and non-goals (Section 1)
- [ ] Hard project rules (Section 2)
- [ ] Target metrics (Section 3)
- [ ] Workspace and crate map (Section 4)
- [ ] Architecture decisions ADR-001..ADR-010 (Section 5)
- [ ] Core contracts (Section 6)
- [ ] Phase order P0..P7 for v1, with P6 skipped; P8 post-v1 (Section 21)
- [ ] Decisions D1..D10 (Section 23; recorded 2026-11-26)

Review outcome:
- [ ] Approved as-is
- [ ] Approved with changes recorded in Section 25
- [ ] Rejected; revise and resubmit

---

## 1. Product Goal

AOX is a small, fast coding agent with:

1. **DSH-like freedom**: capabilities are replaceable, composable, and observable. Users can swap providers, tools, policies, prompts, and frontends without forking the core.
2. **DSH-like modifiability**: the session log is the source of truth; every model-visible fact is reconstructable; behavior can be replayed, audited, and extended.
3. **CC-like safety**: deny-first permissions, explicit approval, sandboxed execution, path and shell validation, fail-closed defaults.
4. **CC-like stability and long-task accuracy**: deterministic turn/step state machine, durable session log, crash recovery, context compaction, retry and cancellation semantics.
5. **Small and fast**: the primary product binary is `aox` with no Node/Python runtime; predictable memory; fast startup; low idle overhead. The separate `aox-gui` binary remains deferred.
6. **TUI-first product**: the `aox` binary opens a ratatui TUI immediately; the TUI is the reference frontend and the primary v1 product surface. The P6 egui GUI is skipped.

### 1.1 Non-goals for v1

- [ ] No dynamic third-party code plugins (WASM or out-of-process JSON-RPC) in v1; at P8, write one ADR choosing between them, then prototype only the chosen mechanism.
- [ ] No remote/cloud session relay in v1.
- [ ] No cross-process teammates in v1 (in-process subagents only).
- [ ] No auto permission classifier in v1 (rules + explicit approval only).
- [ ] No PTC / programmatic tool calling in v1.
- [ ] No IDE extension in v1.
- [ ] No multi-user collaboration in v1.
- [ ] No GUI before P6; P6 is skipped, so v1 ships the ratatui TUI only.
- [ ] No CLI product: no subcommand suite, no headless `exec`/`print` mode, no shell completion, and no exit-code contract. The `aox` binary launches the TUI; launch flags are limited to `--version`, `--help`, `--resume`, `--session`, `--config`, `--locale`, and `--trust-project`.

v1 scope = P0-P7. P8 is post-v1 ecosystem work.

### 1.2 Definition of "v1 complete"

- [ ] A user can run `aox` in a project directory and complete a multi-turn coding task with a real LLM in the TUI.
- [ ] The user can approve/deny tool calls, inspect diffs, cancel a turn, resume or fork a session, and recover from a crash.
- [ ] The core is consumed by the TUI; the native egui GUI is deferred with P6.
- [ ] Headless tests drive `CoreHandle` without a terminal and produce the same durable events as the TUI.
- [ ] All safety gates and performance gates pass.

---

## 2. Hard Project Rules

- **R1 — English only in the project.** Source code, identifiers, comments, logs, error messages, commit messages, and English docs are English. Chinese appears only as an internationalization locale (`locales/zh-CN`, `docs/zh-CN`) and in the read-only reference-research archive (`docs/aox-architecture-research/`, `docs/dsh-*`).
- **R2 — Minimal comments.** Comments state only non-obvious constraints, invariants, or reasons. No narration, no section banners, no restating code. Public items get short doc comments.
- **R3 — One core, two native frontends.** The core crates and `aox-api` are the only business core. `aox-tui` and `aox-gui` are thin clients. No business logic in frontends.
- **R4 — No runtime code evaluation in configuration.** Configuration supports only typed values and `${ENV}` interpolation. No `eval`, no embedded scripts, no JS expressions.
- **R5 — Deny-first and fail-closed.** Unknown permission outcomes deny. Sandbox unavailable denies confined execution. Unknown required session events refuse the log. Policy component failure denies.
- **R6 — Session log is the source of truth.** Model-visible facts are derived from the log. No second mutable message truth.
- **R7 — Single writer per session.** All appends go through one `SessionHandle`. Cross-process writers are rejected by a lock file.
- **R8 — Small and fast by default.** No heavy runtime dependencies in the core path. Expensive features are feature-gated.
- **R9 — Tests are part of the feature.** A task is not done without its acceptance tests.
- **R10 — Stable error codes.** Every user-visible failure has a stable machine code and an English message key.
- **R11 — No unsafe in core crates.** `#![forbid(unsafe_code)]` in all crates except platform sandbox/native adapters.
- **R12 — Deterministic replay.** Given the same session log and configuration, `derive_messages()` and projections must produce byte-identical results.
- **R13 — Reference-first behavior.** Treat each feature as a reference block: before implementing it, read its counterparts in `claude-code/` and `deepseek-harness/` and preserve the block's internal behavior and semantics in Rust. AOX may compose blocks and adapt interfaces differently, but must not hand-roll block behavior from general knowledge or copy reference source. Record intentional divergences and their reasons in [02-reference-divergences.md](02-reference-divergences.md).

---

## 3. Target Metrics (decided; see Section 23)

| Metric | Target | Gate |
|---|---:|---|
| Release binary size (`aox`, stripped, one platform) | <= 20 MB | `P7` |
| Release binary size (`aox-gui`, stripped, one platform) | <= 35 MB (separate budget; confirm at P6) | `P6` |
| Cold start to `aox --version` (binary sanity; no TTY) | <= 30 ms | `P7` |
| Cold start to TUI first frame (session picker, empty state) | <= 200 ms | `P4` |
| TUI keystroke-to-render latency (p95, 120x40) | <= 50 ms | `P4` |
| TUI streaming delta-to-render latency (p95, 120x40) | <= 100 ms | `P4` |
| TUI idle tick | 250 ms; no redraw without a state change | `P4` |
| Idle RSS after startup | <= 40 MB | `P7` |
| Active RSS with 100k-token context | <= 150 MB | `P7` |
| Session open (10k events) | <= 150 ms | `P7` |
| Append 1k small events + flush | <= 80 ms | `P7` |
| Cached surface tail append (10k-event surface) | <= 5 ms | `P1` |
| Tool scheduling overhead per call | <= 1 ms | `P2` |
| Crash recovery of an open turn | 100% in fixtures | `P1` |
| Permission matrix pass rate | 100% of fixtures | `P2` |

Notes:
- [x] Targets are measured on the same reference machine and recorded in `benchmarks/baseline.json`; RSS is in `benchmarks/rss.json`.
- [x] A regression over 20% fails the benchmark check.
- [x] Size is measured with `cargo bloat` and `cargo llvm-lines` snapshots in `benchmarks/size.md`.
- [ ] `--version` and `--help` short-circuit before terminal, runtime, and session initialization; they work without a TTY.
- [ ] TUI latency is measured in a release build at 120x40 with scripted input and a `TestBackend` frame; redraw is dirty-driven and token deltas are coalesced per frame.
- [ ] `aox-gui` is a separate P6 binary; its size is tracked separately and does not consume the `aox` 20 MB budget.

---

## 4. Workspace and Crate Map

### 4.1 Repository layout

```text
E:/AOX/
  Cargo.toml                 # workspace
  rust-toolchain.toml        # pinned stable
  crates/
    aox-types/
    aox-session/
    aox-session-jsonl/
    aox-agent/
    aox-llm/
    aox-llm-openai/
    aox-llm-anthropic/
    aox-tools/
    aox-tools-builtin/
    aox-policy/
    aox-sandbox/
    aox-prompt/
    aox-compact/
    aox-memory/
    aox-subagent/
    aox-config/
    aox-api/
    aox-tui/
    aox-gui/                 # P6 (egui/eframe)
    aox-i18n/
    aox-testkit/
  locales/
    en-US/
    zh-CN/
  docs/
    en/
    zh-CN/
  benchmarks/
  tests/
```

- [ ] `claude-code/` and `deepseek-harness/` are reference-only, excluded from the workspace, and listed in `.gitignore`.
- [ ] `aox-tui` defines `[[bin]] name = "aox"`; `aox-gui` is a separate P6 binary and has no eframe dependency until P6.
- [ ] The workspace has one `Cargo.lock` committed.
- [ ] `rust-toolchain.toml` pins one stable Rust version.

### 4.2 Crate responsibilities and dependency direction

| Crate | Owns | May depend on | Phase |
|---|---|---|---|
| `aox-types` | IDs, messages, content blocks, errors, decisions, cancellation types | none (serde only) | P0 |
| `aox-session` | event model, surface, projections, session store traits | `aox-types` | P0 |
| `aox-session-jsonl` | JSONL provider, header, crash recovery, migrations | `aox-session` | P0 |
| `aox-config` | config schema, sources, validation | `aox-types` | P0 |
| `aox-llm` | `StreamChunk`, adapter trait, assembler, retry policy | `aox-types` | P1 |
| `aox-llm-openai` | OpenAI-compatible provider adapter | `aox-llm` | P3 |
| `aox-llm-anthropic` | Anthropic Messages adapter | `aox-llm` | P3 |
| `aox-prompt` | prompt sections, context providers, assembly | `aox-types`, `aox-session` | P1 |
| `aox-agent` | turn/step loop, inbox, cancellation, retry orchestration | `aox-session`, `aox-llm`, `aox-prompt`, `aox-tools`, `aox-policy` | P1 |
| `aox-tools` | tool contracts, registry, pipeline, scheduler, spill | `aox-types`, `aox-policy` | P1 (contracts) / P2 (full) |
| `aox-tools-builtin` | fs, shell, search, todo, ask-user tools | `aox-tools`, `aox-policy`, `aox-sandbox` | P2 |
| `aox-policy` | rules, modes, path/shell safety, approval traits | `aox-types` | P1 (decision types) / P2 (engine) |
| `aox-sandbox` | sandbox trait, `ConfinedArgv`, local providers | `aox-types`, `aox-policy` | P2 |
| `aox-compact` | compaction pipeline and events | `aox-session`, `aox-llm`, `aox-prompt` | P3 |
| `aox-memory` | project instructions, session memory, retrieval | `aox-session`, `aox-prompt` | P5 |
| `aox-subagent` | in-process subagent provider, task notifications | `aox-agent`, `aox-session` | P5 |
| `aox-api` | `CoreHandle`, `CoreEvent`, `ConversationView`, `ToolCardView`, protocol version | `aox-agent`, `aox-session`, `aox-tools`, `aox-policy` | P1 |
| `aox-tui` | binary `aox`, ratatui TUI, launch flags | `aox-api`, `aox-config`, `aox-i18n` | P1/P4 |
| `aox-gui` | eframe/egui native GUI, user-supplied template adapter | `aox-api`, `aox-config`, `aox-i18n` | P6 |
| `aox-i18n` | locale loading, key validation, `t!` macro | none | P0 |
| `aox-testkit` | mock LLM, fixtures, scripted streams, scripted approval answerer, assertions | `aox-types`, `aox-llm`, `aox-policy`, `aox-session` | P0 (skeleton) / P1 (mock LLM) / P2 (answerer) |

Rules:
- [ ] `aox-types` has no dependency on any other AOX crate.
- [ ] `aox-agent` does not depend on `aox-tui`, `aox-gui`, or `aox-api`.
- [ ] `aox-api` does not depend on `aox-tui` or `aox-gui`.
- [ ] `aox-tui` and `aox-gui` depend on no AOX crates other than `aox-api`, `aox-config`, and `aox-i18n`; `aox-api` re-exports the frontend-visible types (`SessionId`, `ApprovalOutcome`, view models).
- [ ] Frontends never fold `SessionEvent`s, derive messages, evaluate policy, or write session state; they render `aox-api` view models and send commands.
- [ ] `aox-policy` does not depend on concrete tools; tools depend on policy traits.
- [ ] No crate depends on `aox-testkit` in non-dev builds.
- [ ] Every crate has a short `README.md` with purpose, public API, and invariants.

### 4.3 Technology baseline

- [ ] `tokio` multi-thread runtime.
- [ ] `serde` + `serde_json` for all durable data.
- [ ] `schemars` for JSON Schema generation.
- [ ] `uuid` v7 for time-ordered IDs (SESS-02).
- [ ] No CLI framework and no subcommands. A minimal parser (`lexopt`, no derive) handles `--version`, `--help`, `--config`, `--session`, and `--locale`; clap is intentionally absent.
- [ ] [ratatui](https://ratatui.rs/) + `crossterm` for the TUI; `tui-textarea` for the multiline composer behind a small `InputEditor` adapter.
- [ ] `eframe` + `egui` only in `aox-gui` at P6; never linked into the `aox` binary.
- [ ] `tracing` + `tracing-subscriber` for diagnostics.
- [ ] `reqwest` (rustls) + `eventsource-stream` for LLM HTTP/SSE.
- [ ] `futures` + `async-stream` for stream handling.
- [ ] `thiserror` for typed errors; `anyhow` only at `aox-tui` and `aox-gui` binary boundaries.
- [ ] `insta` for snapshots, `proptest` for properties, `criterion` for benchmarks.
- [ ] `ratatui::backend::TestBackend` + `insta` for TUI render tests; `egui_kittest` for GUI tests; no `assert_cmd`/`predicates` (one `std::process::Command` test covers `aox --version`).
- [ ] `wiremock` or `httpmock` for provider tests.
- [ ] `fluent-bundle` + `unic-langid` for i18n (Fluent `.ftl`; see I18N-02/I18N-08).

---

## 5. Architecture Decisions (ADRs)

Each ADR is short; details live in the referenced sections.

### ADR-001: Session log is the only source of truth

- **Decision**: append-only `SessionEvent` log; model history is `derive_messages()`.
- **Consequences**: replay, audit, fork, resume, compaction are all log operations; no separate message store.
- **Reject**: mutable `Vec<Message>` as primary state; dual writes.
- **Checkpoint**: `SESS-01..SESS-08`.

### ADR-002: Turn/step state machine

- **Decision**: a turn contains zero or more steps; each step is one model request plus its tool batch.
- **Consequences**: explicit `StepOutcome`, `TurnEndReason`, cancellation boundary; retries happen inside a step at a durable boundary.
- **Reject**: one flat “while tool_calls” loop with implicit state.
- **Checkpoint**: `AGT-01..AGT-08`.

### ADR-003: Split tool contracts

- **Decision**: `ToolSpec` (model-visible), `ToolRuntime` (execute), `ToolPolicy` (permission self-check), `ToolPresenter` (UI-neutral cards).
- **Consequences**: model schema never leaks execution; UI never imports tool internals.
- **Reject**: one giant `Tool` object with render methods.
- **Checkpoint**: `TOOL-01..TOOL-10`.

### ADR-004: Deny-first policy and closed approval

- **Decision**: rule engine with deny > ask > allow; approval outcome is closed `allowed_once | rejected | cancelled | unavailable`; only `allowed_once` grants.
- **Consequences**: unknown and failures deny; bypass never skips safety checks.
- **Checkpoint**: `POL-01..POL-12`.

### ADR-005: Capability seams via traits

- **Decision**: every replaceable capability has a service-definition trait plus providers: LLM, filesystem, shell, sandbox, approval, compaction, subagent, memory, presenter.
- **Consequences**: compile-time providers in v1; post-v1 dynamic providers use the single mechanism chosen by the P8 ADR.
- **Checkpoint**: `TOOL-03..TOOL-05`, `LLM-06`, `POL-15`, `POL-24`, `POL-29`, `CMP-01`, `CMP-11`, `SUB-01`, `PRM-12`.

### ADR-006: One core, TUI first, native GUI second

- **Decision**: the primary product binary is `aox`, which opens the ratatui TUI. P6 was planned to add `aox-gui`, a separate eframe/egui binary; P6 is now skipped. Each frontend consumes `aox-api` in-process and contains no business logic.
- **Consequences**: one event and view-model contract serves both native frontends; no web runtime, TypeScript bridge, or WebSocket server in v1. The TUI lands features first; the GUI cannot start before `aox-api` view models stabilize. API types stay serializable for diagnostics, fixtures, and a future out-of-process client. Automation drives `CoreHandle` in tests, not a CLI.
- **Reject**: CLI-first product; subcommand suite; headless product mode; Tauri/React/TypeScript GUI; WebSocket-required GUI; dynamic plugin runtime in v1.
- **Checkpoint**: `API-01..API-10`, `TUI-01..TUI-15`, `GUI-01..GUI-09`.

### ADR-007: English-only source, localized UI

- **Decision**: source, comments, logs, errors are English; user-facing strings go through `aox-i18n`; Chinese lives in `locales/zh-CN`.
- **Consequences**: no hardcoded Chinese; locale key parity enforced in CI.
- **Checkpoint**: `I18N-01..I18N-08`.

### ADR-008: Minimal comments

- **Decision**: comments only for non-obvious constraints, invariants, or reasons; no narration or banners.
- **Consequences**: review enforces; `#![deny(missing_docs)]` only on public APIs.
- **Checkpoint**: `TEST-01`, review checklist.

### ADR-009: No runtime configuration code

- **Decision**: config is typed data; only `${ENV}` interpolation.
- **Consequences**: no JS expressions, no scripts in configuration or manifests; plugin manifests are data.
- **Checkpoint**: `CFG-01..CFG-08`.

### ADR-010: Fail-closed defaults everywhere

- **Decision**: tools default to non-concurrent, non-read-only, approval-required; sandbox unavailable denies; unknown events refuse; provider errors are classified, not guessed.
- **Consequences**: explicit opt-in for anything permissive.
- **Checkpoint**: security fixtures `SEC-01..SEC-12`.

---

## 6. Core Contracts

### 6.1 IDs and primitives

- [ ] `SESS-01` Define newtypes: `SessionId`, `TurnId`, `StepId`, `ToolCallId`, `ApprovalId`, `EventSeq`, `MessageId`.
- [ ] `SESS-02` Use UUID v7 for IDs; generate only through `aox-types::id`.
- [ ] `SESS-03` Define `Timestamp` as Unix epoch milliseconds (`i64` or `u64`) with serde transparent.
- [ ] `SESS-04` IDs are `Serialize`/`Deserialize` as strings; no numeric IDs in logs.

**Done when**: IDs cannot be constructed from arbitrary strings outside validated constructors; round-trip tests pass.

### 6.2 Messages and content

- [ ] `MSG-01` Define `ContentBlock` enum: `Text`, `Reasoning`, `Image`, `File`, `ToolCall`, `ToolResultRef`.
- [ ] `MSG-02` Define `MessageRole`: `System`, `Developer`, `User`, `Assistant`, `Tool`.
- [ ] `MSG-03` Define `Message { id, role, source, content, created_at }`.
- [ ] `MSG-04` Define `MessageSource`: `User`, `Model { provider, model }`, `Tool { call_id }`, `System`, `Plugin { name }`.
- [ ] `MSG-05` Define `ToolResult { call_id, content, is_error, meta }`.
- [ ] `MSG-06` Content blocks are immutable after creation; projections clone only on change.

**Done when**: a normalized message can be serialized and round-tripped byte-identically.

### 6.3 Session events

Core variants required in v1:

```rust
pub enum SessionEventData {
    TurnStart { turn: u32 },
    TurnEnd { turn: u32, reason: TurnEndReason },
    StepStart { turn: u32, step: u32 },
    StepEnd { turn: u32, step: u32 },
    UserMessage { message: Message },
    DeveloperMessage { turn: u32, step: u32, message: Message },
    SystemMessage { turn: u32, step: u32, message: Message },
    AssistantMessage { turn: u32, step: u32, message: Message, usage: Option<TokenUsage>, interrupted: bool },
    AssistantAttempt { turn: u32, step: u32, stream: Vec<StreamRecord> },
    ToolCall { turn: u32, step: u32, call_id: ToolCallId, name: String, arguments: String },
    ToolResult { turn: u32, step: u32, result: ToolResult },
    RequestHeader { header: RequestHeader, reason: RequestHeaderReason },
    RequestContext { context: RequestContext },
    CompactionStart { turn: u32 },
    CompactionSummary { summary: Vec<ContentBlock>, shadowed: Vec<EventSeq>, tokens: u64 },
    CompactionEnd { turn: u32, error: Option<String> },
    ApprovalAsked { request: ApprovalRequest },
    ApprovalDecided { id: ApprovalId, outcome: ApprovalOutcome },
    SessionEndSeed { inherited: bool },
    Custom { type_name: String, payload: serde_json::Value },
}
```

- [ ] `SESS-05` Implement `SessionEventData` with `#[serde(tag = "type", content = "data", rename_all = "snake_case")]`.
- [ ] `SESS-06` Define `SessionEvent { seq, time, data, surface: Option<SurfaceIntent>, ignorable: bool }`.
- [ ] `SESS-07` Enforce contiguous `seq` on append.
- [ ] `SESS-08` Unknown `Custom` events with `ignorable: false` are rejected on read.

**Done when**: every core event has a golden serialization; unknown non-ignorable events fail with a stable code.

### 6.4 Surface and derivation

- [ ] `SURF-01` Define `SurfaceOp::Append {}` and `SurfaceOp::Replace { start, end }`; the empty struct variant keeps the internally tagged JSON form `{"op":"append"}`.
- [ ] `SURF-02` Define `SurfaceIntent { op, source_event_seqs }`.
- [ ] `SURF-03` Implement `derive_messages(&[SessionEvent]) -> Vec<Message>`.
- [ ] `SURF-04` Skip empty assistant messages.
- [ ] `SURF-05` Tool results become first-class `Tool` messages.
- [x] `SURF-06` `SurfaceCache` is the generation-stamped fold: a tail append is O(new nodes), and `try_derive_surface` rebuilds the same fold.
- [ ] `SURF-07` Replacement rebuilds the surface deterministically.

**Done when**: golden tests cover append, replace, empty assistant, interrupted turn, compaction replacement.

### 6.5 Projections

- [ ] `PROJ-01` Define `ProjectionDefinition { key, init, apply, snapshot }`.
- [ ] `PROJ-02` `ProjectionRegistry` subscribes once to committed events.
- [ ] `PROJ-03` `snapshot(session) -> ProjectionSnapshot { as_of_seq, values }`.
- [ ] `PROJ-04` v1 projections: model selection, token usage, todo list, permission mode, approval queue, session status.
- [ ] `PROJ-05` Projections are pure and synchronous; no I/O.

**Done when**: snapshot is consistent at one `as_of_seq`; projection replay matches live fold.

### 6.6 Error taxonomy

```rust
pub enum ApiErrorClass { Retryable, Fallback, Fatal, Abort }
pub enum TurnEndReason { Completed, Aborted { reason: AbortReason }, Blocked, Error { code, message }, MaxTokens, MaxTurns, Interrupted, Forked }
pub enum AbortReason { UserCancel, Interrupt, SiblingError, StreamingFallback, Disposed }
```

- [x] `ERR-01` Define `AoxError`. Actual shape: `{ code: ErrorCode, message_key: MessageKey, detail: Option<String>, source: Option<Arc<dyn Error + Send + Sync>> }`. Fields are private; detail is redacted in constructors and on deserialization; source is never serialized. The closed key enum and `Arc` source strengthen the literal shape (D-36).
- [x] `ERR-02` Every error has a stable `ErrorCode`. 109 condition codes cover app, session/store, core, approval/tool, file, LLM, MCP, and subagent failures; producers use typed variants and persisted strings are read back through `parse`. Code strings are append-only.
- [x] `ERR-03` User-facing messages are i18n keys. `MessageKey::ALL` is one-to-one with the code table and the en/zh bundles; TUI footer, diagnostics, tool cards, turn-end, and the F6 details overlay localize. Provider/tool detail text stays English technical text.
- [x] `ERR-04` API errors are classified once at the adapter boundary. LLM adapters classify provider conditions; `aox-api` maps `CoreError`/`StoreError`/`AgentError`; ACP/SDK put `{code, messageKey, detail}` in JSON-RPC error data; malformed protocol frames keep numeric codes.

### 6.7 Cancellation

- [ ] `CAN-01` Every turn has a root `CancellationToken`.
- [ ] `CAN-02` Child tokens for each tool call and LLM stream.
- [ ] `CAN-03` Cancellation propagates down; tool-level denial may propagate up as `SiblingError`.
- [ ] `CAN-04` A cancelled stream with visible content records `AssistantMessage { interrupted: true }`.
- [ ] `CAN-05` A cancelled stream with no visible content records `AssistantAttempt`.

---

## 7. Session Log and Persistence

### 7.1 File layout

```text
<data_dir>/sessions/<session_id>/
  header.json
  events.jsonl
  artifacts/
    tool-results/<call_id>.txt
  memory/
    summary.md
```

- [ ] `PERS-01` `header.json` contains `format`, `version`, `id`, `created_at`, `cwd`, `parent`, `seeded`, `delegation_depth`.
- [ ] `PERS-02` `events.jsonl` is one event per line, UTF-8, newline terminated.
- [ ] `PERS-03` Artifacts use atomic writes; tool results are content-addressed by call id.
- [ ] `PERS-04` Session directory permissions are `0700`; files `0600` on Unix.

### 7.2 Write path

- [ ] `PERS-05` `SessionHandle::append(&[SessionEventInput])` validates and appends.
- [ ] `PERS-06` Append is best-effort and buffered; `flush()` is the durability barrier.
- [ ] `PERS-07` The writer actor owns the file handle; no concurrent writers.
- [ ] `PERS-08` A lock file (`writer.lock`) prevents cross-process writers.
- [ ] `PERS-09` `close()` drains and flushes.

### 7.3 Read path and recovery

- [ ] `PERS-10` Read returns a contiguous valid prefix; a torn tail is never returned.
- [ ] `PERS-11` Write-open truncates a torn tail before the first new append.
- [ ] `PERS-12` Crash recovery appends synthetic closers for an open turn: missing tool results, `step/end`, `turn/end { interrupted }`.
- [ ] `PERS-13` Read-only observation does not write recovery events.
- [x] `PERS-14` A future format version is refused with a stable error and path (`StoreError::FutureFormat`).

### 7.4 Fork and resume

- [ ] `PERS-15` `fork(session, boundary)` copies a prefix and appends a seeded marker.
- [ ] `PERS-16` Resume reconstructs projections and pending state.
- [ ] `PERS-17` Resume never mutates the source log.

### 7.5 Format migration

- [x] `PERS-18` `format_version` starts at 1.
- [x] `PERS-19` `migrations/vN_to_vN+1` modules; one step per module (production chain empty while v1 is current; a committed v0->v1 fixture step exercises it).
- [x] `PERS-20` Migration reads old events, writes a new generation, never rewrites the source events.
- [x] `PERS-21` Unknown event types are rejected unless `ignorable`.

### 7.6 Retention

- [x] `PERS-22` Default retention: 30 days (`[session].retention_days`; 0 disables the age filter).
- [x] `PERS-23` Core exposes `aox_api::prune_sessions(root, keep, retention_days, dry_run)`; the TUI session picker offers prune with a dry-run preview.

**Done when**: crash fixtures (torn tail, open turn, interrupted tool) recover deterministically; a fork is byte-compatible at the cut.

---

## 8. Agent Loop

### 8.1 States and ownership

```rust
pub enum AgentStatus { Idle, Running, Maintenance, Disposed }
```

- [ ] `AGT-01` One `Agent` per session; one active turn at a time.
- [ ] `AGT-02` `Inbox` with `next_turn` and `next_step` queues.
- [ ] `AGT-03` Commands: `submit`, `steer`, `inject`, `follow_up`, `cancel`, `when_idle`, `run_maintenance`.

### 8.2 Turn lifecycle

- [ ] `AGT-04` Open turn: claim next-turn input, snapshot model selection.
- [ ] `AGT-05` Assemble prompt; run `pre_step` hooks; allow reject or enter.
- [ ] `AGT-06` Run one step: prepare call, log request header, stream, tools.
- [ ] `AGT-07` Close step; decide whether another step is owed.
- [ ] `AGT-08` Run `turn_stopping`; close turn with `TurnEndReason`.

### 8.3 Retry and error withholding

- [ ] `AGT-09` Retry only at the `request_error` boundary; retries do not re-run `pre_step` or user admission.
- [ ] `AGT-10` Log `AssistantAttempt` for failed/retried/cancelled attempts.
- [ ] `AGT-11` Withhold recoverable errors (context overflow, media size, max tokens) from the frontend until recovery is exhausted.
- [ ] `AGT-12` Model fallback is a control signal, not an ordinary error.

### 8.4 Cancellation

- [x] `AGT-13` `cancel(reason, keep_inbox)` aborts the active turn and durably clears queued input unless kept; the first cause wins.
- [ ] `AGT-14` Tool bodies observe `exec.signal`; the scheduler synthesizes `ABORTED_BEFORE_DISPATCH` for unstarted calls.
- [x] `AGT-15` `when_idle()` waits for maintenance and every queued next-turn turn, and fails once the core is disposed; a turn-limit pause counts as idle.

### 8.5 Limits

- [x] `AGT-16` `max_turns` per submitted activity; `max_steps` per turn; `max_tokens` per request. The step limit ends the turn with `MaxSteps`; a turn-limit pause reports `TURN_LIMIT` and retains queued input.
- [x] `AGT-17` On a step limit close the turn with `MaxTokens` or `MaxSteps` (legacy `MaxTurns` stays readable) and a stable notice; a per-activity turn limit pauses with `TURN_LIMIT` and retains queued input.

**Done when**: a scripted mock conversation completes; cancel mid-stream, cancel mid-tool, retry, and resume all have golden tests.

---

## 9. Tools

### 9.1 Contracts

- [ ] `TOOL-01` `ToolSpec { name, description, parameters: JsonSchema, output: JsonSchema, capabilities }`.
  - `output` is an empty `{}` for every tool; no output schema is declared or validated.
- [x] `TOOL-02` `ToolCapabilities { read_only, concurrency_safe, destructive, open_world }` with fail-closed defaults.
- [ ] `TOOL-03` `ToolRuntime::execute(args, ctx) -> Result<ToolOutput, ToolError>`.
- [ ] `TOOL-04` `ToolPolicy::check(args, ctx) -> PermissionResult`.
- [ ] `TOOL-05` `ToolPresenter::present_call/present_result -> ToolCard`.
- [x] `TOOL-06` `ToolError { code, message, retryable }`.

### 9.2 Registry

- [x] `TOOL-07` Global registry plus per-agent scoped registrations.
- [x] `TOOL-08` Scoped tools shadow globals by name.
- [x] `TOOL-09` `restrict({ allow, deny })` filters inherited globals; scoped registrations stay.
- [ ] `TOOL-10` Conditional activation: `when(context) -> bool`; resolved once per step; disposed after the batch.

### 9.3 Pipeline

- [x] `TOOL-11` Stages: validate args -> pre-execute -> approval (if ask) -> guards -> execute -> post-execute -> finalize -> result.
- [x] `TOOL-12` `PreToolDecision::{Allow, Deny, Cancel, Ask}`.
- [x] `TOOL-13` `ToolGuard` can only deny; no allow return.
- [x] `TOOL-14` `PostToolDecision::{AcceptContent, AcceptValue, Block}`.
- [x] `TOOL-15` `finalize_content` runs exactly once per normalized outcome.
- [x] `TOOL-16` Arguments are frozen before policy; policy cannot rewrite arguments.

### 9.4 Scheduling

- [x] `TOOL-17` One scheduler for streaming and non-streaming paths.
- [x] `TOOL-18` `JoinSet` + `Semaphore`; default parallelism 8.
- [x] `TOOL-19` `concurrency_safe == true` may overlap; everything else is an exclusive barrier.
- [x] `TOOL-20` Results are emitted in model order; progress is out-of-band.

### 9.5 Result governance

- [x] `TOOL-21` Single result threshold: 50,000 chars; preview: 2,000 bytes.
- [x] `TOOL-22` Message-level aggregate budget: 200,000 chars.
- [x] `TOOL-23` Oversized results spill to `artifacts/tool-results/<call_id>.txt` and return a locator.
- [ ] `TOOL-24` `ContentReplacementState` freezes replacement decisions across turns and resume.

### 9.6 v1 built-in tools

- [x] `TOOL-25` `read_file`, `write_file`, `edit_file`, `list_dir`.
- [x] `TOOL-26` `glob`, `grep`.
- [x] `TOOL-27` `shell`.
- [x] `TOOL-28` `todo_write`.
- [ ] `TOOL-29` `ask_user`.
- [x] `TOOL-30` `task` (subagent; P5).
  - `task` is registered by `aox-api` only after the parent agent is built; it delegates to a fresh in-process read-only child session with its own JSONL log. Default mode asks once per spawn; `wait=false` runs in the background and delivers a task notification.
- [x] `TOOL-31` `lsp` (read-only navigation; F4-07).
  - New `aox-lsp` crate: a blocking `LspProvider` seam, extension routing with lazy stdio servers, Content-Length framing, server-request replies, 10 MB files, 1-based positions converted to UTF-16, and shutdown/exit on drop. `goToDefinition`, `findReferences`, `goToImplementation`, and `hover` only; no file writes. `[lsp]` is disabled by default and the tool is registered only when enabled with servers. D-56.
- [ ] `TOOL-32` Every tool has: spec, runtime, policy, presenter, and fixtures.

**Done when**: the permission matrix passes; a tool batch with mixed concurrency/exclusive tools preserves model order; spill tests pass.

---

## 10. Policy, Approval, Sandbox

### 10.1 Rules

- [x] `POL-01` `PermissionRuleSource`: `Default`, `User`, `Project`, `Local`, `Policy`, `Session`, `Launch`.
- [x] `POL-02` `PermissionBehavior`: `Allow`, `Deny`, `Ask`.
- [x] `POL-03` Rule syntax: `Tool`, `Tool(content)`, with escaped parentheses.
- [x] `POL-04` Precedence: deny > ask > allow; sources are additive, not overriding.
- [ ] `POL-05` Policy source is read-only and highest priority.

### 10.2 Modes

- [x] `POL-06` Modes: `Default`, `AcceptEdits`, `Plan`, `BypassPermissions`, `DontAsk`.
- [x] `POL-07` Bypass never skips deny rules, content-level ask, `requires_interaction`, or safety checks.
- [x] `POL-08` `DontAsk` converts all asks to deny.

### 10.3 Check order

- [x] `POL-09` Implement the explicit order:
  1. tool-level deny rule
  2. tool-level ask rule
  3. tool policy self-check
  4. tool deny
  5. `requires_interaction`
  6. content-level ask
  7. safety check
  8. bypass
  9. tool-level allow
  10. passthrough -> ask
- [x] `POL-10` A hook or plugin `allow` cannot override settings deny/ask.
  - Declarative pre/post tool hooks are advisory allow; a policy deny wins, a hook deny short-circuits, and a hook ask forces approval. Audited as `hook_result` events. D-50.

### 10.4 Approval

- [x] `POL-11` `ApprovalOutcome` closed: `AllowedOnce`, `Rejected`, `Cancelled`, `Unavailable`.
- [x] `POL-12` `ApprovalPolicy`: `Ask`, `Never`; `Never` denies without dispatching.
- [x] `POL-13` Every approval appends `ApprovalAsked` + `ApprovalDecided` audit events.
- [ ] `POL-14` Approval request requires an open turn.
- [x] `POL-15` UI-agnostic answerer trait; the TUI and GUI implement it through `aox-api`; `aox-testkit` provides a scripted answerer.

### 10.5 Path safety

- [x] `POL-16` Canonicalize paths; resolve every symlink in the chain.
- [x] `POL-17` Reject UNC, `~user`, `$VAR`/`%VAR%`, NUL, device names, trailing dots, ADS on Windows.
- [x] `POL-18` Workspace boundary; writes outside require explicit approval.
- [x] `POL-19` Protect `.git`, `.aox`, `.vscode`, `.idea`, shell profiles, and settings files.
- [ ] `POL-20` Write paths reject globs; read globs validate only the base directory.

### 10.6 Shell safety

- [x] `POL-21` Shell rules: exact, prefix (`cmd:*`), wildcard (`cmd *`).
- [ ] `POL-22` Deny/ask strip all leading environment variables; allow strips only a safe list.
- [ ] `POL-23` Prefix rules never match compound commands; deny/ask may.
- [ ] `POL-24` Parse with `brush-parser` or `tree-sitter-bash`; unparsable commands require approval.
- [x] `POL-25` Read-only allowlist is declarative and test-covered.
- [x] `POL-26` Dangerous patterns: `rm -rf /`, `dd`, `mkfs`, fork bombs, reverse shells, `curl | sh`.

### 10.7 Sandbox

- [x] `POL-27` `SandboxMode`: `ReadOnly`, `WorkspaceWrite`, `DangerFullAccess`.
- [ ] `POL-28` `SandboxPolicy` is per call; resolution: explicit approved mode > session mode > deployment default.
- [x] `POL-29` `SandboxProvider::confine(argv, policy) -> ConfinedArgv`.
- [x] `POL-30` `ConfinedArgv { argv, enforcement, denial_signatures, runner_failure_rules }`.
- [x] `POL-31` No silent unconfined passthrough; unavailable backend -> `SANDBOX_UNAVAILABLE`.
- [ ] `POL-32` Network egress is a separate policy dimension; not part of `SandboxMode`.
- [ ] `POL-33` Local backends: Linux Landlock, macOS Seatbelt; Windows restricted token/AppContainer (decision D2).
- [ ] `POL-34` `enforcement == partial` fails high-assurance callers.

### 10.8 Secrets

- [ ] `POL-35` Credentials stored in OS keychain when available; encrypted file fallback.
- [x] `POL-36` Secrets are redacted from logs, errors, diagnostics, and non-conversation session events; model-visible conversation content stays verbatim (D-13).
- [ ] `POL-37` The TUI diagnostics panel checks credential presence without printing values.

**Done when**: `SEC-01..SEC-12` fixtures pass; bypass mode still blocks protected paths; sandbox denial and runner failure are distinguished.

---

## 11. LLM Layer

### 11.1 Protocol

- [ ] `LLM-01` `StreamChunk` closed enum: `BlockStart`, `TextDelta`, `ReasoningDelta`, `ToolCallDelta`, `BlockEnd`, `Usage`, `Finish`.
- [ ] `LLM-02` `FinishReason`: `Stop`, `ToolCalls`, `MaxTokens`, `Aborted`, `Error`.
- [x] `LLM-03` `LlmFailure { code, message, status, retry_after_ms, request_id }`.
  - AOX's `LlmError` carries class, code, message, retry_after_ms, status, and request_id; HTTP adapters populate status and request id.
- [ ] `LLM-04` `BlockAssembler` folds chunks into blocks, usage, finish, replay state.
- [ ] `LLM-05` `max_tokens` truncation drops incomplete tool calls.

### 11.2 Adapter contract

- [ ] `LLM-06` `LlmAdapter::stream(request) -> Stream<Item = Result<StreamChunk, LlmError>>`.
- [ ] `LLM-07` Usage before finish; nothing after finish.
- [ ] `LLM-08` Tool arguments remain raw JSON strings end to end.
- [ ] `LLM-09` One adapter call = one provider attempt; no library-level retries.
- [ ] `LLM-10` Idle watchdog: default 90 s; timeout maps to a retryable transport error.
- [x] `LLM-11` Context overflow has a canonical code: `CONTEXT_WINDOW_EXCEEDED`.
- [x] `LLM-12` Empty completion maps to `EMPTY_RESPONSE` and is retryable.

### 11.3 Providers

- [ ] `LLM-13` `openai-compatible` adapter: OpenAI, DeepSeek, local gateways.
- [ ] `LLM-14` `anthropic` adapter: Messages API, tool use, cache_control.
- [ ] `LLM-15` `mock` adapter with scripted chunks for tests.
- [x] `LLM-16` Model catalog: provider, id, context window, max output, reasoning effort, modalities.
  - `aox_types::MODEL_CATALOG` covers the Claude 5 family and DeepSeek flash/pro; unknown models fall back to 200,000 context and 8,192 output. Explicit config pins a value, otherwise limits follow the active model and a fallback switch recomputes them. D-47.
- [x] `LLM-17` Provider config supports base URL, API key reference, headers, timeouts.
  - `[provider].headers` and `request_timeout_ms` feed both adapters; forbidden hop-by-hop headers are rejected and header values are never logged. D-47.

### 11.4 Retry and fallback

- [ ] `LLM-18` `ApiErrorClass` drives retry: `Retryable`, `Fallback`, `Fatal`, `Abort`.
- [x] `LLM-19` Default retry: 5 attempts, exponential backoff with jitter, cap 30 s.
  - Four retries after the first attempt; equal-jitter backoff from 500 ms with a 30 s cap. `max_retries` changes the count. D-48.
- [x] `LLM-20` `retry-after` header wins.
  - A provider `retry-after` replaces the computed backoff and is capped at five minutes. D-48.
- [x] `LLM-21` Fallback model is a control signal; the agent switches and rebuilds the step.
  - `fallback_provider`/`fallback_model` can change both routes; the destination limits and effort are applied, and the request is re-estimated against the destination blocking threshold before the switch. D-48.
- [ ] `LLM-22` Non-foreground calls (titles, summaries) fail fast on overload.

### 11.5 Token accounting and cache

- [x] `LLM-23` `TokenUsage { input, output, cache_read, cache_write, reasoning }` with disjoint counts.
  - DeepSeek cache hit/miss fields map into cache-read/input; `CompactionEnd.usage` adds the summary call to the usage projection. D-47.
- [x] `LLM-24` Stable system prefix and tool ordering; schema cache per session.
- [ ] `LLM-25` Provider cache hints behind capability flags; no behavior change when unsupported.
- [x] `LLM-26` Request header logged for reconstruction.

**Done when**: mock SSE fixtures cover text, tool calls, usage, errors, abort; retry/fallback tests pass; provider smoke tests are optional in CI.

---

## 12. Prompt and Context

### 12.1 Sections

- [ ] `PRM-01` `PromptSection { name, order, text, cache_scope, scope }`.
- [ ] `PRM-02` Section registry with nearest-scope shadowing.
- [ ] `PRM-03` `PromptContext` dynamic user-role snapshots.
- [ ] `PRM-04` Tool schema providers join assembly.
- [ ] `PRM-05` Assembly output: system blocks, tool schemas, context messages, conversation messages.
- [ ] `PRM-06` Cache boundary sentinel separates static and dynamic blocks.
- [ ] `PRM-07` Deterministic ordering: order, then name; tool schemas sorted.

### 12.2 Project instructions

- [x] `PRM-08` Load `AGENTS.md` from workspace root and parent directories.
  - The instruction root is the nearest ancestor containing `.git`, or the workspace when no marker exists; `AGENTS.md` loads broad-to-specific from root through the workspace. Machine-level files above the marker are ignored.
- [x] `PRM-09` Load `.aox/rules/*.md` with optional `paths:` frontmatter.
  - Workspace `.aox/rules` is discovered recursively in deterministic path order. Unconditional rules join the instructions message; `paths:` rules load as separate Plugin context messages only after a successful `read_file`/`write_file`/`edit_file` reaches a matching workspace path, using gitignore semantics.
- [x] `PRM-10` Include depth limit 5; cycle detection.
  - `@path` and `@./path` resolve against the including file, are canonicalized and contained to the instruction root; the root is depth 0 and at most four nested hops are followed; a canonical visited set breaks cycles. Fenced code and inline comments are not include sites.
- [x] `PRM-11` Project instructions are untrusted until the workspace is trusted (interactive trust).
  - P5 defaults to untrusted: no AGENTS.md, rules, memory index, or project bootstrap is injected until the workspace is trusted. The TUI now prompts at startup and persists a grant in `~/.config/aox/trust.json`; `--trust-project` is the non-interactive path. Project config cannot grant trust; diagnostics and settings show the effective value.

### 12.3 Context providers

- [ ] `PRM-12` `ContextProvider` trait: `name`, `collect(ctx) -> Option<Message>`.
- [ ] `PRM-13` v1 providers: date/time, working directory, git status, model, todo list.
- [ ] `PRM-14` Providers have per-call timeouts and fail open with a diagnostic.

**Done when**: prompt assembly golden tests are stable; changing a dynamic section does not alter the static prefix.

---

## 13. Compaction and Memory

### 13.1 Compaction pipeline

- [ ] `CMP-01` `PreRequestCompactor` trait chain:
  1. tool-result budget
  2. micro-compaction (clear old tool results)
  3. auto-compaction (summary)
  4. blocking limit
  - AOX implements stages 3 and 4, tool-paired retention, and deterministic tool-result pruning: a durable head/marker/tail micro-compaction before the summary, plus a 160-character excerpt in the summary prefix. Time-based and cache-editing micro-compaction are deferred.
- [x] `CMP-02` Thresholds: `effective = context - min(max_output, 20k)`; `trigger = effective - 13k`; `block = effective - 3k`.
- [ ] `CMP-03` Summary uses a forked LLM call with no tools and `max_turns = 1`.
  - AOX uses a single summary request with no agent turn loop; it keeps the parent tool declarations for history validity while instructing text-only output.
- [x] `CMP-04` Summary failure retries with truncation up to 3 times.
- [x] `CMP-05` Compaction writes `CompactionStart`, `CompactionSummary`, `CompactionEnd`.
- [x] `CMP-06` The summary replaces a surface range; it never rewrites the log.
- [x] `CMP-07` After compaction, rebuild: recent files, plan, skills, context providers.
  - AOX rebuilds context providers (runtime snapshot), project instructions, the memory index, conditional rules for touched paths, and recent read files inside the same turn through `PostCompactContext`. Skills are a stable system-prompt catalog, so compaction cannot shadow them; plan mode does not exist, and the todo list is covered by the runtime snapshot. D-42, D-51.
- [x] `CMP-08` Circuit breaker: 3 consecutive failures disable auto-compaction for the session.

### 13.2 Memory

- [x] `CMP-09` Project memory: `.aox/memory/*.md` with an index.
  - `MEMORY.md` is injected when trusted and non-empty, capped at 200 lines then 25,000 UTF-8 bytes with a truncation notice. Topic files use simple frontmatter (`name`, `description`, `type`); the root must canonicalize inside the workspace.
- [x] `CMP-10` Session memory: `memory/summary.md` updated after significant turns.
  - The sectioned summary is a deterministic projection of the session log, capped and redacted per section and written atomically at core start and after terminal turns when the digest changes. Empty and duplicate sections and repeated list entries are omitted. A non-surface `session_memory_updated` Custom event records the covered seq, digest, bytes, and path; a matching digest lets a manual compaction use the memory as its checkpoint without a model call, and a failed LLM summary falls back to it. D-43.
- [x] `CMP-11` Memory retrieval: keyword or embedding-free first; top N files.
  - Deterministic lexical scoring over ASCII terms and CJK bigrams selects at most five files (4,000 bytes each, 20,000 per injection), sorted by score then relative path; no LLM selector, embeddings, mtime ordering, or age text.
- [x] `CMP-12` Memory writes require approval outside the memory directory.
  - `write_file`/`edit_file` targeting a `.md` file under a canonical `<workspace>/.aox/memory` root are allowed without approval (explicit deny/ask rules and Plan mode still win); writes elsewhere keep the normal ask/deny path.
- [x] `CMP-13` Never store secrets or credentials in memory.
  - Memory content is checked with `redact_secrets` before writes (the `memory_write` tool and the memory-path write_file/edit_file policy) and before injection; detected secrets deny the write and are redacted at egress. This is a heuristic backstop, not a cryptographic guarantee.

**Done when**: compaction golden tests cover trigger, summary, failure, resume; memory retrieval has a deterministic fixture.

---

## 14. API and Frontends

### 14.1 Core API

```rust
pub struct CoreHandle { /* cloneable */ }
impl CoreHandle {
    pub async fn submit(&self, input: SubmitInput) -> Result<()>;
    pub fn subscribe(&self) -> broadcast::Receiver<CoreEvent>;
    pub async fn respond_permission(&self, id: ApprovalId, outcome: ApprovalOutcome);
    pub async fn cancel(&self, session: SessionId, reason: AbortReason);
    pub async fn snapshot(&self, session: SessionId) -> Result<ProjectionSnapshot>;
    pub async fn conversation(&self, session: SessionId) -> Result<ConversationView>;
    pub async fn list_sessions(&self) -> Result<Vec<SessionSummary>>;
    pub async fn prune_sessions(&self, dry_run: bool) -> Result<PrunePreview>;
    pub async fn open_readonly(&self, session: SessionId) -> Result<SessionView>;
}
```

- [ ] `API-01` `CoreCommand` channel and `CoreEvent` broadcast.
- [ ] `API-02` `CoreEvent`: durable session event, transient stream frame, status, approval request.
- [ ] `API-03` `ProjectionSnapshot { as_of_seq, values }`; consumers may not re-fold events.
- [ ] `API-04` `aox-api` exposes the protocol version; a frontend built against an incompatible version refuses to start. No in-process handshake is required in v1.
- [ ] `API-05` Request IDs for commands; idempotent `respond_permission`.
- [ ] `API-06` Backpressure: bounded event buffer; slow consumers drop transient frames, never durable events.
- [ ] `API-07` API types are serializable for diagnostics, fixtures, and future remote clients; v1 frontends consume typed handles in-process.
- [ ] `API-08` Expose `ConversationView` and UI-neutral `ToolCardView` view models; frontends render them and never fold raw logs or inspect tool internals.
- [x] `API-09` Expose module-level `list_sessions` and `prune_sessions(root, keep, retention_days, dry_run)`; the TUI session picker uses them and never reads session directories.
- [ ] `API-10` `open_readonly` takes no writer lock and writes no recovery events; it is the only way the GUI opens an existing session.

### 14.2 TUI (P1 shell, P4 product)

The TUI lives in `aox-tui` and is the reference frontend. It renders `aox-api`
view models and sends commands; it never folds raw session logs.

**Layout** (minimum 80x24; right sidebar at 100+ columns):

```text
+ AOX - session 01J... - model <provider/model> - [RUNNING] -----------+
| user  Refactor the session writer and keep the log compatible.        |
| aox   I'll inspect the writer first.                                  |
| + tool read_file - src/session/writer.rs - [OK] - 34 lines ---------+ |
| |  12  fn append(&mut self, events: &[SessionEventInput]) ...       | |
| +-------------------------------------------------------------------+ |
| aox   Writing the patch...                                            |
|                                                                       |
+-----------------------------------------------------------------------+
| > _                                                                   |
| [Enter] send  [Alt+Enter] newline  [Ctrl+C] cancel  [F1] help         |
+-----------------------------------------------------------------------+
```

At 72+ columns, a right sidebar shows the non-empty todo plan projection; below
that the transcript keeps the full width. Approval is a modal and token/status
live in the header rather than in the sidebar.

**Event loop**: a dedicated blocking input thread reads crossterm events and
forwards `TuiEvent`s over a bounded channel. The UI task selects over input,
`CoreEvent`, and a 250 ms tick. Input and `CoreEvent` mark the view dirty and
render immediately; the tick only advances spinners and elapsed time. Token
deltas are coalesced per frame; never redraw once per token. An RAII guard and a
panic hook restore raw mode, cursor, and the alternate screen on every exit path.

**Approval modal**: shows tool name, risk label, sanitized arguments, cwd,
sandbox mode, and a diff for file writes. Focus defaults to deny. `y`/`Enter`
allows once, `n`/`Esc` denies, `a` requests a session-scoped allow rule (the core
may refuse), `d` expands details. The TUI sends `respond_permission` and never
evaluates policy. `Ctrl+C` cancels the turn (`Cancelled`), distinct from deny
(`Rejected`).

**Session picker**: lists sessions with id, cwd, age, turn count, and title.
`Enter` opens, `n` creates, `f` forks, `/` filters, `Esc` returns. `--session`
skips the picker; a locked or unknown session shows a stable error, not a panic.

**Resume and fork**: resume reconstructs projections from the log through the
core; fork copies a prefix at a turn boundary and opens the child. The TUI never
reads or writes `events.jsonl`.

**Locale**: `--locale` > `AOX_LOCALE` > config > OS locale > `en-US`. Every
user-facing string goes through `aox-i18n`; `--help` is localized after launch
flags are parsed. CJK and emoji width use ratatui and `tui-textarea` display
width; the composer must not split wide characters.

**Accessibility**: no color-only signaling. Status, risk, and diff lines carry
text labels (`[RUNNING]`, `[DENIED]`, `+`/`-`) in addition to color. `NO_COLOR`
and a monochrome high-contrast theme are supported. Every action is
keyboard-reachable; mouse capture is off by default so terminal text selection
works. A terminal smaller than 80x24 shows a readable notice.

**Errors**: every user-visible failure shows an i18n message and a stable
`ErrorCode`; details are available in an overlay. Fatal startup errors print to
stderr with the terminal restored. No `unwrap` on terminal or core calls; no
panic crosses the event loop.

- [x] `TUI-01` `aox` launches the TUI in the current directory. `main` handles only `--version`, `--help`, `--resume`, `--session`, `--config`, `--locale`, and `--trust-project`; no subcommands. `--version`/`--help` work without a TTY and before runtime init.
  - The startup flow prompts for workspace trust when needed, then opens the picker or session. Help lists every flag.
- [ ] `TUI-02` Alternate-screen raw mode with a panic-safe restore guard; minimum 80x24; resize handling.
- [ ] `TUI-03` Layout: header (cwd, session, provider/model), transcript, composer, footer; sidebar at 100+ columns.
  - The header now shows provider/model, workspace, session, and usage when a core is attached. The 100+ column sidebar remains open.
- [ ] `TUI-04` Event loop: input thread, `CoreEvent`, 250 ms tick; dirty-driven redraw; per-frame delta coalescing; no per-token redraw.
- [ ] `TUI-05` Transcript: streaming assistant text, tool cards, diff cards, notices, errors; virtualize visible lines and cache wrapped heights.
- [ ] `TUI-06` Composer: multiline, history, bracketed paste, file/image path references, Unicode width, IME-safe editing; `Enter` sends, `Alt+Enter`/`Ctrl+J` inserts a newline.
  - `@path` tokens become image or file blocks (D-46); IME-specific handling has not been exercised on this host.
- [ ] `TUI-07` Approval modal: queued approvals, sanitized preview, one-shot allow, session-scoped allow with preview, deny default focus; sends `respond_permission`; no local policy.
- [ ] `TUI-08` Cancellation and steering: `Ctrl+C` cancels; `Esc` only closes overlays; queue or steer while running; resume and fork from the session picker.
- [x] `TUI-09` Session picker: list, filter, new, resume, fork, prune with dry-run preview, cwd/time/title; crash-recovery banner; `--session` bypass; locked/unknown session errors.
  - F2 opens the picker; Enter resumes, Ctrl+N creates, Ctrl+F forks, Ctrl+D previews and prunes, typing filters, and Esc returns. Unknown or locked sessions keep a stable error in the picker.
- [ ] `TUI-10` Overlays: help/keymap, command palette, settings (locale, theme, model), diff viewer; no shell subcommands.
- [ ] `TUI-11` Accessibility: no color-only status, high-contrast/mono theme, `NO_COLOR`, labeled states, keyboard-only path, CJK width.
- [ ] `TUI-12` i18n: every label from `aox-i18n`; locale resolution as above; switch applies without restart; help localized.
- [x] `TUI-13` Error handling: stable `ErrorCode` plus i18n message; details overlay; terminal restored on every path; fatal startup errors to stderr.
  - Footer, diagnostics, and tool cards localize the key; F6 opens the error-details overlay (Esc closes) with code, localized message, and redacted detail. Startup/terminal/trust/locale failures carry codes; `TerminalGuard` restores on normal, error, and panic paths.
- [x] `TUI-14` No business logic: only `aox-api`, `aox-config`, `aox-i18n`; never fold logs, decide policy, or write session state; no direct core-crate dependencies.
  - The trust prompt calls `TrustStore` through `aox-api`; the TUI does not read session logs or evaluate policy.
- [ ] `TUI-15` Tests and metrics: pure state reducer, key handling, `TestBackend` snapshots at 80x24/120x40; first-frame/keypress/stream budgets; keymap/help consistency.

| Context | Key | Action |
|---|---|---|
| Global | `Ctrl+Q` | Quit; confirm if a turn is running |
| Global | `Ctrl+C` | Cancel the active turn; no-op with a hint when idle |
| Global | `F1`, `?` (composer not focused) | Help and keymap |
| Global | `Ctrl+L` | Repaint after terminal damage |
| Global | `Tab` / `Shift+Tab` | Move focus between transcript, composer, sidebar |
| Global | `Esc` | Close the top overlay or clear focus; never cancels a turn |
| Composer | `Enter` | Send |
| Composer | `Alt+Enter`, `Ctrl+J` | Insert a newline; `Shift+Enter` only when keyboard enhancement is available |
| Composer | `Up` / `Down` | History when empty; cursor movement otherwise |
| Composer | `Ctrl+U` / `Ctrl+W` | Clear line / delete word |
| Transcript | `Up`/`Down`, `PageUp`/`PageDown`, `Home`/`End` | Scroll |
| Transcript | `Enter` on a tool card | Expand/collapse |
| Global | `F2` | Session picker |
| Global | `Ctrl+P` | Command palette |
| Global | `F3` | Diagnostics |
| Session picker | `Up`/`Down`, `Enter` | Select/open |
| Session picker | `n` / `f` / `/` | New / fork / filter |
| Session picker | `Esc` | Back |
| Approval | `y`, `Enter` | Allow once |
| Approval | `n`, `Esc` | Deny (default focus) |
| Approval | `a` | Allow for this session; core may refuse |
| Approval | `d` | Toggle details |
| Approval | `Ctrl+C` | Cancel the turn (`Cancelled`, not `Rejected`) |

Function keys vary by terminal and multiplexer; the command palette exposes the
same actions, so no flow depends on a single key.

### 14.3 GUI (P6)

The GUI lives in `aox-gui` and uses eframe/egui. It consumes the same `aox-api`
view models as the TUI and contains no business logic.

- [ ] `GUI-01` eframe/egui native shell; default layout behind a local `template` adapter for the user-supplied UI template.
- [ ] `GUI-02` Session list, chat, streaming text, tool cards, diff cards, approval dialog, diagnostics.
- [ ] `GUI-03` Run the core in-process; no WebSocket/HTTP server, no TypeScript types, no web runtime required for v1.
- [ ] `GUI-04` Approval decisions are arbitrated by the core, not the GUI; the GUI renders the closed outcome and sends `respond_permission`.
- [ ] `GUI-05` One writer per session (R7). The GUI may open an existing session read-only through an `aox-api` read-only handle that takes no writer lock and writes no recovery events (PERS-13); live cross-process streaming is not required in v1.
- [ ] `GUI-06` Local-only by default; no network listener in v1.
- [ ] `GUI-07` egui interaction/snapshot tests (`egui_kittest`) and keyboard navigation for the primary flows.
- [ ] `GUI-08` No business logic: only `aox-api`, `aox-config`, `aox-i18n`; egui dependencies stay out of `aox-tui` and the core.
- [ ] `GUI-09` Template integration is a P6 milestone; if the template is late, the default layout ships. `aox-gui` has a separate size budget.

**Done when**: the TUI drives a scripted turn and renders the expected view models; the egui GUI renders the same projection and approval state from the same session without a server; no frontend contains business logic.

---

## 15. Subagents and Tasks

- [x] `SUB-01` `SubagentProvider` trait: `start(request) -> SubagentRun`.
  - `SubagentProvider::start` validates depth, name, prompt, and capacity, creates the child synchronously, then runs it on a dedicated two-or-more-worker Tokio runtime; the run carries a child session id, name, cancellation token, and result receiver.
- [x] `SUB-02` v1 provider: in-process child session with its own log and cancellation token.
  - Fresh one-shot children use their own JSONL session (origin `subagent`, parent id, depth+1) and never share the parent writer or approval gate. A child failure resolves as a result stop reason rather than a provider error.
- [x] `SUB-03` Child inherits a restricted tool set and policy scope.
  - Children receive only `read_file`, `list_dir`, `glob`, `grep`, and `todo_write`; `task`, file mutation, and shell are absent. A named preset can narrow this set, choose a model, and lower the step cap, but cannot add a tool. The child policy uses the parent mode or a stricter preset mode; asks fail closed because no approval gate is attached. D-53.
- [x] `SUB-04` Parent receives a task notification as a queued user message.
  - Background completions are `Plugin { name: "aox.subagent" }` user-role messages with deterministic message ids. The core drains the parent inbox only at turn boundaries, starts one notice turn when idle, and the session log remains the only message store.
- [x] `SUB-05` `task` tool: prompt, optional name, optional wait.
  - `task` accepts a required prompt, an optional 1–32 character lowercase name, `agent` (a preset name, default `explore`), and `wait` (default true). Foreground runs return the child result; `wait=false` returns immediately and notifies on settlement. Both include `meta.subagent` with id, name, agent, status, usage, tool uses, and duration.
- [x] `SUB-06` Child result: final assistant content, usage, stop reason.
  - The provider reads the child log after the turn, extracts the last assistant text and usage projection, maps turn end to completed/aborted/error/blocked/limits, and drops the child writer before notifying.
- [x] `SUB-07` No cross-process teammates in v1; the trait leaves room.
  - Fork/continuable children, send-message, teams, worktrees, and remote providers are deferred. The task registry, stop action, output view, and F5 TUI panel are implemented. Background children are cancelled and joined on core shutdown.

**Done when**: a child agent runs with a mock LLM, reports a result, and can be cancelled without corrupting the parent log.

---

## 16. Configuration

- [x] `CFG-01` Sources: launch flags > env > project `.aox/config.toml` > user `~/.config/aox/config.toml` > defaults.
- [ ] `CFG-02` Policy file `aox-policy.toml` is read-only and highest priority.
- [ ] `CFG-03` Typed schema via serde + schemars; a library function generates `docs/schema/config.json` in CI. No CLI subcommand.
- [x] `CFG-04` Only `${ENV}` interpolation; no code evaluation.
- [ ] `CFG-05` Frontends are selected by binary, not profiles: `aox` (TUI) and `aox-gui` (P6); Cargo features gate heavy optional code.
- [ ] `CFG-06` The TUI diagnostics panel shows effective values and the source origin per key.
- [ ] `CFG-07` Hot reload only for safe keys; policy and sandbox require restart.
- [x] `CFG-08` Validation errors include key, source, and expected type.

**Done when**: precedence tests cover every source; the diagnostics panel matches resolved values.

---

## 17. Observability and Diagnostics

- [ ] `OBS-01` `tracing` spans: `session`, `turn`, `step`, `llm.request`, `tool.call`, `approval`.
- [ ] `OBS-02` JSONL trace option; human-readable default.
- [x] `OBS-03` Stable error codes and message keys. The closed table and `docs/errors.md` map every code to its key and English text; the key-parity and one-to-one tests enforce it.
- [ ] `OBS-04` TUI diagnostics panel: config, credentials, provider reachability, sandbox availability, disk, locale.
- [ ] `OBS-05` Metrics: turn latency, step latency, tool latency, tokens, cache hit, compaction count.
- [ ] `OBS-06` Session log is the audit trail; exported telemetry is opt-in.
- [ ] `OBS-07` Secret redaction in traces and errors. Errors, notices, request headers, approval reasons/previews/rules, compaction errors, custom payloads, and subagent diagnostics are redacted (tests in `aox-types`, `aox-session`, `aox-api`, `aox-mcp`, `aox-memory`); tracing spans/JSONL traces are OBS-01/02 (F6-05).

---

## 18. Internationalization

- [x] `I18N-01` English is the source language and the default locale.
- [x] `I18N-02` `locales/en-US/*.ftl` and `locales/zh-CN/*.ftl`.
- [x] `I18N-03` All user-facing strings go through `aox-i18n`. Labels, statuses, recovery text, errors, and help use Fluent keys; error details keep English technical text by design.
- [x] `I18N-04` No Chinese in source, comments, logs, or error messages.
- [x] `I18N-05` Locale key parity check in CI; missing keys fail.
- [ ] `I18N-06` Docs: `docs/en/` and `docs/zh-CN/`; pairing check.
- [ ] `I18N-07` CI rejects CJK in source and English docs. Allowed paths: `locales/zh-CN/`, `docs/zh-CN/`, and the read-only reference-research archive (`docs/aox-architecture-research/`, `docs/dsh-*`).
- [x] `I18N-08` Fluent message IDs use hyphens (`app-name`), never dots; the key-parity test parses both locale files.

---

## 19. Testing and Quality Gates

### 19.1 Test layers

- [ ] `TEST-01` Unit tests per crate.
- [ ] `TEST-02` Golden tests for `derive_messages`, prompt assembly, compaction.
- [ ] `TEST-03` Fixtures: normal turn, tool loop, cancel mid-stream, cancel mid-tool, crash, resume, fork.
- [ ] `TEST-04` Property tests: path normalization, rule parser, shell splitter, JSONL parser.
- [ ] `TEST-05` Fuzz targets: JSONL, rule parser, path validator, shell parser.
- [ ] `TEST-06` Integration: mock LLM scripted conversation; TUI end-to-end through `TestBackend`.
- [x] `TEST-07` Security corpus: `SEC-01..SEC-12`.
- [ ] `TEST-08` Provider tests with `wiremock`: SSE, errors, usage, retry-after.
- [ ] `TEST-09` Benchmarks: startup, TUI first frame, keypress-to-render, streaming delta-to-render, session open, append, derive, prompt assembly, tool scheduling.
- [ ] `TEST-10` Snapshot tests with `insta` (golden data and TUI `TestBackend` buffers); review every snapshot change.
- [ ] `TEST-20` TUI state reducer and key handling tests.
- [ ] `TEST-21` TUI `TestBackend` snapshots for primary screens at 80x24 and 120x40.
- [ ] `TEST-22` egui interaction/snapshot tests for the primary GUI flows.
- [ ] `TEST-23` TUI event-loop unit tests: scripted `TuiEvent` input and a mock `CoreEvent` receiver; pause the tokio clock for the 250 ms tick; assert screen transitions, dirty flags, frame coalescing, and terminal restore.
- [ ] `TEST-24` Keyboard-driven integration tests: drive `App` with key sequences against the `aox-testkit` mock LLM and scripted approval answerer; cover submit, stream, approve, deny, cancel, resume, fork, locale switch, and quit.
- [ ] `TEST-25` Headless core tests: no terminal and no TUI; drive `CoreHandle` directly and assert durable event sequences and projections. This is the primary integration path; TUI tests stay thin over it.
- [ ] `TEST-26` TUI accessibility and layout tests: monochrome theme, `NO_COLOR`, and 80x24 minimum; assert text labels accompany every status and diff marker; no color-only signaling.
- [ ] `TEST-27` Launch tests: unit-test `LaunchArgs` for every flag and unknown input; one `std::process::Command` test for `aox --version` without a TTY; no `assert_cmd`/`predicates`.

### 19.2 CI gates

- [ ] `TEST-11` `cargo fmt --check`.
- [ ] `TEST-12` `cargo clippy -- -D warnings`.
- [ ] `TEST-13` `cargo test --workspace`.
- [ ] `TEST-14` `cargo doc --no-deps` with warnings denied.
- [ ] `TEST-15` `cargo deny check` (licenses, advisories, bans).
- [ ] `TEST-16` `cargo llvm-cov`: core crates >= 80% lines.
- [ ] `TEST-17` Benchmark smoke test on PR; full benchmark on main.
- [ ] `TEST-18` Windows, Linux, macOS matrix; at least build + unit tests.
- [ ] `TEST-19` Locale key parity and doc link checks.

### 19.3 Security fixtures

- [x] `SEC-01` deny rule wins over allow rule.
- [x] `SEC-02` bypass mode still blocks protected paths.
- [x] `SEC-03` hook allow cannot override deny.
- [x] `SEC-04` symlink escape denied.
- [x] `SEC-05` UNC and device paths denied.
- [x] `SEC-06` shell env-var bypass denied.
- [x] `SEC-07` compound command prefix rule does not match.
- [x] `SEC-08` sandbox unavailable denies.
- [x] `SEC-09` approval unavailable denies.
- [x] `SEC-10` unknown non-ignorable event refuses the log.
- [x] `SEC-11` secrets redacted from logs.
- [x] `SEC-12` tool result spill path traversal denied.

---

## 20. Packaging and Performance

- [ ] `PKG-01` Release profile: `lto = "thin"`, `codegen-units = 1`, `strip = true`, `panic = "unwind"`.
- [ ] `PKG-02` Binary names `aox` (TUI) and `aox-gui` (P6); version from Cargo.
- [ ] `PKG-03` `--version` prints version, commit, target, and build profile.
- [ ] `PKG-04` Cross-platform builds: Windows x64 first; Linux x64; macOS arm64.
- [ ] `PKG-05` CI artifacts; reproducible builds where possible.
- [ ] `PKG-06` Installer: `cargo install`, GitHub release archive, optional winget/homebrew later.
- [ ] `PKG-07` Size budget check in CI.
- [ ] `PKG-08` Startup benchmark in CI.
- [ ] `PKG-09` TUI smoke tests on Windows Terminal/ConPTY, xterm-256color, and tmux; minimum 80x24; `NO_COLOR`.
- [ ] `PKG-10` Native egui GUI packaging on the primary platform.

---

## 21. Phase Plan

Each phase ends with a demo and a gate. No phase starts before the previous gate passes.

### P0 — Foundation

- [x] `P0-01` Create workspace, toolchain pin, `.gitignore`, and the MIT `LICENSE`.
- [x] `P0-02` Create crates with `#![forbid(unsafe_code)]` (platform sandbox/native adapter crates excepted, R11) and README stubs.
- [x] `P0-03` Implement `aox-types` IDs, content blocks, messages, errors.
- [x] `P0-04` Implement `aox-session` events, surface, `derive_messages`.
- [x] `P0-05` Implement `aox-session-jsonl` header, append, read, flush.
- [x] `P0-06` Implement crash fixtures and recovery closers.
- [x] `P0-07` Implement `aox-config` sources and schema skeleton.
- [x] `P0-08` Implement `aox-i18n` loader and locale parity test.
- [x] `P0-09` Set up CI: fmt, clippy, test, doc, deny.
- [x] `P0-10` Golden test: log -> derive_messages -> snapshot.
- [x] `P0-11` Create the `aox-tui` skeleton: launch flags, terminal guard, static session-picker screen, and a `TestBackend` smoke snapshot. No live-terminal test in CI; `aox-api` wiring lands in P1.

**Exit criteria**: `cargo test` green; the `aox-tui` smoke snapshot passes; a fixture log replays byte-identically; a torn tail is truncated; CI passes.

### P1 — Engine (mock LLM)

- [x] `P1-01` Implement `aox-llm` protocol, assembler, mock adapter.
- [x] `P1-02` Implement `aox-prompt` sections and assembly.
- [x] `P1-03` Implement `aox-agent` turn/step loop, inbox, cancellation.
- [x] `P1-04` Implement `aox-api` CoreHandle and events.
- [x] `P1-05` Implement the `aox-tui` shell: launch, submit a prompt, render mock events, and cancel; no subcommands.
- [x] `P1-06` Implement `aox-policy` decision types and an allow-all test policy.
- [x] `P1-07` Implement `aox-tools` contracts and a test tool.
- [x] `P1-08` Tests: normal turn, tool loop (test tool), cancel mid-stream, retry, resume.
- [x] `P1-09` TUI event-loop tests: scripted input, mock `CoreEvent` stream, and `TestBackend` snapshots for conversation and status.

**Exit criteria**: scripted mock conversation produces expected events; tool loop, cancel mid-stream, retry, mid-tool cancellation, and JSONL resume pass.

### P2 — Tools and Safety

- [x] `P2-01` Implement `aox-policy` rules, modes, check order.
- [x] `P2-02` Implement path safety and security fixtures.
  - Canonicalization, workspace boundaries, protected paths, device names, expansion rejection, and case-insensitive Windows checks are covered by tests.
- [x] `P2-03` Implement shell safety (exact/prefix/wildcard, env stripping).
  - The read-only classifier validates unsafe flags, git subcommands, compound commands, environment prefixes, and path arguments; the shell executes asynchronously with timeout and cancellation.
- [x] `P2-04` Complete tool registry scopes, pipeline, scheduler, and spill.
  - Schema validation, post-execute content replacement, activation at dispatch, cancellation/abort results, and best-effort spill are implemented.
- [ ] `P2-05` Implement built-in tools: fs, shell, search, todo, ask_user.
  - fs, shell, search, and todo are registered in the product core and tested end-to-end; `ask_user` is intentionally not advertised until its interaction seam lands in P4.
- [x] `P2-06` Implement the approval service and a scripted test answerer; the TUI approval modal lands in P4.
- [ ] `P2-07` Implement sandbox trait and first local backend.
  - The trait, fail-closed portable provider, `DangerFullAccess` path, and classification tests exist; no OS confinement backend exists yet.
- [x] `P2-08` Security corpus `SEC-01..SEC-12` passes.
  - The corpus covers path expansion, protected paths, shell flag escapes, workspace reads, bypass immunity, and sandbox fail-closed behavior. Search tools reject absolute/`..` patterns, check each result for containment, and do not follow symlinks.

**Exit criteria**: permission matrix green; sandbox deny/runner-failure tests pass; no silent unconfined execution.
Current status: the permission and sandbox tests pass and no confined mode executes unconfined; a real OS backend is P7 work.

### P3 — Real LLM and Context

- [x] `P3-01` Implement OpenAI-compatible adapter.
- [x] `P3-02` Implement Anthropic adapter.
- [x] `P3-03` Implement retry, fallback, idle watchdog.
  - Retries honor provider Retry-After and use bounded exponential backoff; fallback switches models on fallback signals or exhausted overloads; a 90 s idle watchdog aborts stalled streams and resets on transport heartbeats. OpenAI `insufficient_quota` is terminal.
- [x] `P3-04` Implement token accounting and request header log.
  - Assistant usage is projected into a session projection and the TUI header; request headers record provider, model, tools, context window, and parameters.
- [x] `P3-05` Implement compaction pipeline and events.
  - Automatic, overflow, and manual compaction write start/summary/end events, a user checkpoint surface replacement, retain a tool-paired tail, use the CC threshold arithmetic, and close interrupted brackets on recovery. Repeated compaction over a checkpoint is supported through position-addressed replacements; summary requests use the latest answered model and fall back like foreground requests; failed compactions keep the usage anchor. A manual compaction with a current session-memory digest skips the model call, and a failed summary falls back to the digest. Partial and image-offload compaction are deferred.
- [x] `P3-06` Implement the TUI transcript, streaming assistant text, and tool progress.
  - Transient text/reasoning deltas and tool-call activity render live and clear on the committed message; committed reasoning and tool-call lines are shown. Messages preserve line breaks and expand tabs; the transcript follows new output at the tail and Up/Down scroll back. Resume seeds usage and the last turn end. Full tool/diff cards are P4.
- [x] `P3-07` Provider smoke tests and compaction golden tests.
  - Wiremock HTTP/SSE tests cover both adapters, request shapes, usage, tool calls, error/retry-after mapping, usage-only deltas, heartbeats, quota handling, and an OpenAI-format tool turn through `CoreHandle`. Agent tests cover cancelled-step tool pairing. Compaction tests cover thresholds, range/tool pairing, summary framing, automatic and overflow-triggered runs, and crash recovery.

**Exit criteria**: a provider wire fixture completes a tool-using turn; compaction triggers and resumes; retry/fallback/idle tests pass; an optional live-provider smoke test requires configured API keys.

### P4 — TUI Product

- [x] `P4-01` Ratatui shell: alternate screen, panic-safe restore, resize, `--version`/`--help`, launch flags.
  - Raw mode and the alternate screen are restored once through an idempotent guard; a panic hook restores the terminal before the default hook runs. Resize marks the app dirty and redraws; `--resume` opens the picker.
- [x] `P4-02` Transcript: message list, streaming text, tool cards, diff cards, virtualization.
  - Committed rows are wrapped once per width into a cached line buffer; each frame only clones the viewport lines. Scrolling away from the tail stores an absolute top-line anchor, so incoming output does not move the viewport. Tool cards correlate calls and results by `call_id`, show Running/Succeeded/Failed/Denied/Aborted, bounded output, and edit/write diff hunks with context adjacent to the change; calls that survive only in a durable assistant message still get a card. Reasoning and multi-line text preserve breaks and expand tabs.
- [x] `P4-03` Composer: multiline, history, paste, Unicode width.
  - Byte-safe cursor editing, Home/End/Delete, Ctrl+P/N history that stops at the oldest entry, bracketed paste with CRLF normalization, Alt+Enter/Ctrl+J newlines, visual-row wrapping with internal scroll, and a hardware cursor placed by Unicode width. AltGr characters (Ctrl+Alt or Alt on Windows) insert text, while Ctrl/Alt letter shortcuts stay commands.
- [x] `P4-04` Approval modal: allow once, always allow with rule preview, deny; default focus deny.
  - The async approval gate registers before the audit event, so a decision cannot race the request. Deny is the default focus; `y` allows once, `a` always allows with a session rule preview, `n`/Esc denies, Ctrl+C cancels the turn; shortcuts ignore Ctrl/Alt chords. The input preview is bounded by the popup's inner height, so the rule, all three choices, and the hint stay visible for large write inputs. Always-allow rules are recorded on `ApprovalDecided` and re-applied when the session is resumed.
- [x] `P4-05` Session picker, resume, fork, prune with dry-run preview, and crash-recovery banner.
  - F2 lists sessions with title, cwd, message count, time, and current marker; typing filters; Enter resumes, Ctrl+N creates, Ctrl+F forks at the last ended turn (or the visible prefix when no turn has ended, closing open calls), Ctrl+D previews then prunes exactly the previewed ids. Recovery closes interrupted turns, aborted tool calls, and orphan approvals and reports counts plus discarded bytes in a banner.
- [x] `P4-06` Help/keymap, command palette, settings and diagnostics panels; locale switch.
  - F1 help, Ctrl+K command palette, F4 settings, and F3 diagnostics; F4 switches en-US/zh-CN immediately and re-renders overlays. User-facing labels, queue/token counts, and turn states are Fluent messages with arguments; technical values stay untranslated.
- [x] `P4-07` End-to-end coding task demo.
  - A TUI-driven test submits a prompt, approves a `write_file` call, asserts the changed file and succeeded card, then completes a second turn through the same core.
- [x] `P4-08` Crash recovery demo.
  - A torn JSONL tail with an interrupted turn, unpaired tool call, and open approval reopens through the core, reports recovery, clears the pending approval, and accepts a new turn.
- [x] `P4-09` `TestBackend` snapshots for every primary screen; first-frame, keystroke-to-render, and streaming delta-to-render benchmarks.
  - `insta` snapshots cover empty shell, transcript, tool card, approval, picker, prune preview, help, palette, settings, diagnostics, and recovery. The release-mode latency test with 500 messages measures first frame in the 1.2–1.5 ms range, keystroke p95 in the 0.3–0.6 ms range, and streaming p95 in the 0.3–0.6 ms range against the 200/50/100 ms budgets.

**Exit criteria**: a multi-turn coding task succeeds in the TUI; resume after kill works; first frame <= 200 ms; keystroke-to-render <= 50 ms p95; streaming delta-to-render <= 100 ms p95; primary screens have snapshots.
Status: met by the P4 demo, recovery demo, snapshots, and latency budgets.

### P5 — Memory and Subagents

- [x] `P5-01` Project instructions and memory files.
  - Trusted workspaces load the `.git`-bounded AGENTS.md chain and workspace `.aox/rules` (with lazy `paths:` rules) as durable Plugin user messages; `.aox/memory` supplies a capped index and deterministic lexical recall. Includes are depth-limited, cycle-checked, and contained to the instruction root. `--trust-project` grants and persists trust; untrusted workspaces inject nothing.
- [x] `P5-02` Session memory.
  - Each session gets a deterministic ten-section `memory/summary.md` derived from its log, with secret redaction, caps, atomic replacement, and an ignorable Custom marker recording coverage and digest. Session-memory compaction remains deferred.
- [x] `P5-03` In-process subagent provider.
  - `aox-subagent` implements the provider, child factory seam, read-only child composition, depth/name/capacity checks, a dedicated child runtime, cancellation, bounded shutdown, and result extraction.
- [x] `P5-04` `task` tool and notifications.
  - The tool supports foreground and background runs; background settlement becomes a queued user-role Plugin notice consumed by the core. Task results carry structured metadata for the parent model and tool cards.
- [x] `P5-05` Tests for child isolation and cancellation.
  - Provider tests cover synchronous/background results, one notification, cancellation, depth/capacity, task metadata, and the child runtime. API tests cover trust gating, context injection and dedupe, conditional rules, session-memory markers, origin isolation, and the child read-only tool set.

**Exit criteria**: subagent test suite passes; memory retrieval is deterministic.
Status: met by 363 workspace tests; trust, instructions, memory, session-memory, conditional-rule, notification, isolation, cancellation, task-panel, MCP discovery/call, MCP timeout/cancellation, MCP environment scrub, MCP .cmd launcher, ACP prompt/list/resume/close, SDK prompt receipt/wait/event/restart-resume, P8-05 config trust, MCP corpus, policy E2E, restricted-token MCP, helper stdio, P8-05b plugin lifecycle/digest/grant/host paths, and the P8-06 classifier corpus are covered.

### P6 — Native GUI (egui) — skipped

Skipped by user decision on 2026-11-26. The `aox-gui` skeleton remains in the
workspace but is not on the v1 critical path; the TUI is the v1 product.

- [ ] `P6-01` `aox-gui` binary with an eframe/egui shell and the user-supplied template adapter.
- [ ] `P6-02` Session list, chat, streaming text, tool cards, diff cards, approvals.
- [ ] `P6-03` In-process `aox-api` consumption; no WebSocket server or TypeScript layer.
- [ ] `P6-04` Approval decisions arbitrated by the core; GUI renders closed outcomes.
- [ ] `P6-05` One writer per session; the GUI may open an existing session read-only; TUI and GUI share the same `aox-api` view-model contracts.
- [ ] `P6-06` Local-only default; no network listener in v1.
- [ ] `P6-07` egui interaction/snapshot tests for primary flows.

**Exit criteria**: the egui GUI renders the same session projection and approval state as the TUI; no business logic in the GUI; `aox-gui` release size <= 35 MB (Section 3, P6 gate).

### P7 — Hardening

- [x] `P7-00` TUI usability baseline: interactive workspace-trust prompt, header context (provider/model, workspace, session, usage), settings trust/config hints, and complete launch help.
- [x] `P7-01` Benchmarks meet Section 3 targets.
  - `crates/aox-bench` records a five-round median baseline for `aox --version` startup, 10k-event derivation, 10k-event session open, 1k-event append+flush, and one scheduler dispatch in `benchmarks/baseline.json`; `--check` fails a >20% regression. TUI latency remains covered by the release latency test. `scripts/measure-rss.ps1` recorded idle 10.1 MB and 100k-token active 13.6 MB against 40/150 MB budgets (P8 binary). `benchmarks/size.md` records the stripped size and `cargo bloat`/`cargo llvm-lines` snapshots. All Section 3 budgets pass.
- [ ] `P7-02` Fuzz targets run for a fixed budget.
  - `fuzz/` shares `parse_event`/`parse_rule` between the `cargo-fuzz` targets and a stable `mutation_runner`. This Windows host cannot link libFuzzer: the MSVC ASan thunk library is absent and the no-sanitizer mode lacks sancov symbols. The stable runner executed 100,000 deterministic mutations per target with 0 crashes in 94 ms; the `cargo-fuzz` commands remain the canonical CI path and must run on a host with LLVM/ASan.
- [x] `P7-03` Cross-platform packaging of `aox`; `aox-gui` packaging on the primary platform.
  - Windows: `scripts/package.ps1` builds `dist/aox-<version>-<host>.zip` with `aox.exe`, `aox-sandbox-win.exe`, README, LICENSE, SECURITY, docs, config example, build info, and a SHA-256 file. The helper must stay next to `aox.exe`.
  - Per the 2026-11-26 user decision, P7 is Windows-only; Linux/macOS packaging and `aox-gui` packaging are deferred.
- [x] `P7-04` Docs: English + Chinese locale, architecture, ADRs.
  - English: `docs/architecture.md` and the `docs/adr/README.md` index, with the canonical ADR text in Section 5. Chinese: `docs/zh-CN/README.md` quickstart, `docs/zh-CN/architecture.md`, and `docs/zh-CN/adr.md`. Locale parity tests pass.
- [ ] `P7-05` Final security review.
  - `SECURITY.md` records trust boundaries, reporting, and the Windows partial-sandbox limits. An internal adversarial review was completed on 2026-11-26; its fixes and residual risks are in `docs/security-review-2026-11-26.md`. An independent external audit is still open.
- [x] `P7-06` Sandbox backends for all target platforms (D2).
  - Windows (completed scope): `aox-sandbox-win` creates a per-workspace write SID, grants an inheritable write ACE on the workspace and private temp directory, lowers the process to a write-restricted token, resolves PowerShell from the system directory, and owns the process tree with a kill-on-close Job Object. Enforcement is reported as partial: reads and network are not confined, and a standard user cannot set the Low integrity label. Workspace ACL edits are standing; temp edits disappear with the temp directory.
  - Linux and macOS remain fail-closed. Per the 2026-11-26 user decision, P7 is
    Windows-only; those backends and their packaging are deferred.

**Exit criteria**: all gates green; v1 definition of done met.

### P8 — Post-v1 Ecosystem (prototype)

These items are explicitly outside v1; they start only after P7 ships.

- [x] `P8-01` MCP client (tools/resources/prompts).
  - `crates/aox-mcp` implements local stdio MCP: initialize, paginated tools/list, tools/call, paginated resources/list, resources/read, and prompts/list/get. Tools register as `mcp__<server>__<tool>`; resource-capable servers get list/read tools; server instructions become bounded framed Plugin context. Timeouts, cancellation, environment allowlisting, per-server startup isolation, and Windows process-tree termination are covered by tests. HTTP/SSE/WebSocket, OAuth, reconnect, list_changed, binary content, and prompt UI are deferred.
- [x] `P8-02` Dynamic plugin ADR: choose exactly one of WASM or out-of-process JSON-RPC, then prototype only the chosen mechanism.
  - ADR-011 selects out-of-process JSON-RPC and records why WASM and in-process native/JS plugins are rejected. The `aox-mcp` stdio host is the first prototype of the mechanism: a separate process exposes tools/resources over line JSON-RPC and enters the normal policy pipeline. P8-05b adds the data-only manifest, registry, grants, and host; an install UI and marketplace remain later work.
- [x] `P8-03` ACP/SDK adapter.
  - ACP v1: `aox-acp` is a separate stdio JSON-RPC binary. It implements initialize/authenticate, session/new/list/resume/close, session/prompt with text and resource links, session/cancel, committed assistant/reasoning updates, tool lifecycle updates, and request_permission with allow-once/always/reject. One prompt per session, serialized updates, stdout purity, project trust gating, absolute ACP MCP commands, and fail-closed permission timeouts are covered by tests. Images and session configuration options are rejected.
  - SDK: `aox-sdk` is a separate stdio JSON-RPC binary shaped after the DSH SDK. It implements initialize with a validated provider/model route, session/prompt with a durable receipt, session/wait, session/resume, session/working-directory/get, shutdown, session.event, session.status, and reverse approval/request. Non-UUID SDK session names map to stable UUIDv5 AOX identities; resumed sessions must match the initialized workspace; approvals disabled fail closed. Native commands, working-directory mutation, user questions, subagent notifications, prompt time zones, reasoning effort, and capability uploads are deferred. `aox-adapter` shares framing, config loading, and MCP validation with ACP.
- [ ] `P8-04` Remote session transport (skipped by user decision on 2026-11-27).
- [x] `P8-05` Plugin security model and tests.
  - The model is [p8-plugin-security.md](../p8-plugin-security.md). Project configuration may add deny rules and steer non-capability settings but cannot add allow rules, switch to bypass/accept-edits, define/enable MCP servers, or interpolate arbitrary parent secrets; deny lists union across sources. MCP names cannot cross `__` scopes, content-scoped MCP rules are rejected, annotations are ignored, frames are capped incrementally, stderr is bounded/redacted, instructions are escaped and framed, protocol versions/capabilities are allowlisted, duplicate tools and oversized schemas are rejected, and host errors use exact MCP codes. The default `read-only`/explicit `workspace-write` helper forwards stdio through a restricted token and kill-on-close Job Object, pre-creates `.aox`, protects `.aox`/`.git` control paths, and has no unsandboxed fallback. `tests/corpus/p8-05-v1.json` is the offline corpus; security, policy, sandbox, helper stdio, and core E2E tests cover it. HTTP/OAuth and broader containment remain deferred.
- [x] `P8-05b` General plugin manifest, trust, and host.
  - `crates/aox-plugin` implements a data-only `plugin.json` (strict schema, semver, relative native entrypoint, tools/resources/instructions, sandbox request), a user-level `installed.json` registry with exclusive locking and atomic replacement, disabled-by-default install, explicit capability grants no broader than the manifest, digest binding of the canonical manifest/entrypoint/bounded tree, and install/enable/disable/uninstall lifecycle. Install is by reference and re-hashes on every load. `PluginHost` maps granted plugins to MCP configs; the TUI loads only enabled records, logs registry/digest failures, and reports process handshake failures through MCP diagnostics. `tests/corpus/p8-05b-v1.json` is the offline manifest corpus. A TUI install UI, marketplace, signatures, publisher trust, updates/rollback, project-scoped grants, and hooks/skills/commands remain deferred. The model is [p8-plugin-host.md](../p8-plugin-host.md). Hooks and skills are now core features (D-50, D-51); slash commands are a bounded built-in and markdown registry in the TUI (D-52), while plugin and MCP prompts remain deferred. Manifest v2 adds API negotiation and grant-bound contribution refs for commands, skills, agents, hooks, LSP, and prompt sections (D-54); the `/plugin` panel and shared plugin API provide install/enable/disable/uninstall, digest status, grants, and MCP status (D-55), while contribution consumption remains deferred.
- [x] `P8-06` Auto permission classifier evaluation (D6).
  - `aox-policy` has a versioned deterministic risk classifier (strict score, signal codes, `allow`/`ask`/`deny` actions) and a 30-case offline corpus with gates `max_critical_false_allows=0`, `min_action_accuracy=0.95`, and `min_deny_recall=0.90`. The corpus currently reports accuracy 1.000, deny recall 1.000, and zero critical false allows. It is evaluation-only: no model call, no policy/auto-mode integration, no TUI setting, and no production authority. A closed wire contract, strict duplicate-key parsing, audit replay, denial limits, and an independent corpus remain before live use. The model is [p8-classifier.md](../p8-classifier.md).

**Exit criteria**: an external MCP server works; the chosen plugin mechanism cannot bypass policy.
Status: the external-process MCP fixture works end to end; the P8-05 corpus proves project-config narrowing, policy/approval enforcement, protocol bounds, stderr redaction, sandbox boundaries, and fail-closed startup. P8-05b adds an API-only plugin registry/host with a manifest corpus, and P8-06 adds an offline classifier evaluation with fixed gates. The ACP adapter runs prompt/list/resume/close and the SDK adapter runs prompt/wait/event/resume against a mock core. A real third-party MCP server smoke test, a TUI plugin installer/marketplace, live classifier/auto mode, remote transport (P8-04 skipped), and broader read/network containment remain.

**Ordering constraints**:
- [x] `P1-05` lands after `P1-04` (`CoreEvent` and transient frames) so streaming does not block the TUI.
- [x] `P2-06` lands before `P4-04`; approval tests use the `aox-testkit` answerer.
- [ ] `P4-05` uses `SessionStore::list()` and stable locked/unknown errors from `aox-api`; the picker never reads session directories.
- [ ] P6 starts after `ConversationView` and `ToolCardView` stabilize in P4.
- [ ] `aox-gui` has no eframe dependency before P6, keeping P0-P5 workspace builds and the `aox` size budget clean.

---

## 22. Risk Register

| ID | Risk | Impact | Mitigation |
|---|---|---|---|
| R-01 | Event-sourcing complexity slows v1 | High | Keep v1 event set small; derive only what is needed; add projections incrementally |
| R-02 | Sandbox platform gaps | High | Trait + fail-closed; ship one solid backend first; document unsupported modes |
| R-03 | Permission bypass | Critical | Deny-first; security corpus; property tests; independent review |
| R-04 | Shell parsing escapes | Critical | Parser-based checks; conservative deny; sandbox as second layer |
| R-05 | Tool output explosion | Medium | Spill + budgets + message-level cap |
| R-06 | LLM provider drift | Medium | Adapter isolation; contract tests with recorded fixtures |
| R-07 | Compaction loses task state | High | Golden tests; recent-file rebuild; session memory; manual review |
| R-08 | Scope creep into plugins/remote | High | Non-goals; phase gates; decisions D4/D5 |
| R-09 | Binary size growth | Medium | Feature gates; `cargo bloat` budget; no heavy deps in core |
| R-10 | Bilingual docs drift | Low | Locale key parity; docs pairing check |
| R-11 | Crash during write | High | Torn-tail truncation; flush barrier; fixtures |
| R-12 | Windows path quirks | High | Dedicated path test corpus; canonicalization; ADS/device checks |
| R-13 | TUI terminal incompatibility | Medium | crossterm abstraction; 80x24 minimum; TestBackend snapshots; Windows Terminal/ConPTY, xterm, tmux smoke tests |
| R-14 | egui template drifts from core contracts | Medium | Template adapter and view-model boundary; no business logic in GUI; snapshot tests |

---

## 23. Decisions (Recorded 2026-11-26)

D1, D2, D4, D5, and D8 were decided by the user on 2026-11-26. D3, D6, D7, D9,
and D10 remain recommended defaults; no objection was recorded, and they can be
revisited without blocking P0.

### D1 — GUI stack (decided)

- [x] egui (eframe), pure Rust native UI. The user supplies the visual template in P6; the plan integrates it behind a local adapter.
- [ ] Tauri 2 + React/TypeScript.
- [ ] Tauri 2 + Svelte.

### D2 — Sandbox platform order (decided)

- [ ] Linux/macOS first (Landlock/Seatbelt), Windows restricted-token later.
- [ ] Windows first (user platform), accept a narrower sandbox initially.
- [x] Interface first, one backend in P2, all platforms by P7.

### D3 — LLM providers in v1 (recommended default)

- [ ] OpenAI-compatible only (DeepSeek/OpenAI/local) — fastest.
- [x] OpenAI-compatible + Anthropic.
- [ ] Add Gemini/others (scope increase).

### D4 — Dynamic plugins (decided)

- [x] None in v1. In post-v1 P8, write an ADR and choose exactly one of WASM or out-of-process JSON-RPC.
- [ ] None in v1; WASM in v2.
- [ ] None in v1; out-of-process JSON-RPC in v2.
- [ ] Prototype both in P8.

### D5 — MCP timing (decided)

- [x] P8 after core.
- [ ] P2 alongside tools (more integration risk).
- [ ] Not in v1.

### D6 — Auto permission classifier (recommended default)

- [x] P8 (needs real model calls and evaluation).
- [ ] P2 (riskier; less data).
- [ ] Never (rules + approval only).

### D7 — Binary size target (recommended default)

- [x] <= 20 MB stripped for `aox`; `aox-gui` has a separate budget.
- [ ] <= 10 MB (requires dropping features).
- [ ] No hard target; monitor only.

### D8 — License (decided)

- [ ] MIT OR Apache-2.0.
- [x] MIT only.
- [ ] Other (record in Section 25).

### D9 — Instruction file name (recommended default)

- [x] `AGENTS.md` (ecosystem standard).
- [ ] `AOX.md` (brand-specific).
- [ ] Support both, `AGENTS.md` first.

### D10 — Comment policy detail (recommended default)

- [x] Public items get short doc comments; internal comments only for constraints.
- [ ] Doc comments on everything.
- [ ] Minimal comments only; no doc comments.

---

## 24. Definition of Done (v1)

- [ ] The TUI completes a real multi-turn coding task.
- [ ] Session log replays deterministically.
- [ ] Crash recovery works for open turn, torn tail, interrupted tool.
- [ ] Permission matrix and security corpus pass.
- [ ] Sandbox backends available on all target platforms; unavailable backend fails closed.
- [ ] Compaction triggers and preserves task state in golden tests.
- [ ] Subagents run in-process and report results.
- [ ] The TUI first frame and `TestBackend` screen snapshots pass.
- [ ] The egui GUI renders the same session projection and approval state through `aox-api`.
- [ ] English source, Chinese locale; locale parity passes.
- [ ] No `unsafe` outside platform adapters.
- [ ] Binary size (`aox` and `aox-gui` budgets), startup, RSS, session-open, and TUI latency benchmarks meet targets.
- [ ] Docs: architecture, ADRs, user guide (English; Chinese locale).

---

## 25. Review Notes and Changes

### Revision 0.2 — 2026-11-26

- [x] User rolled back all P0 code; planning restarts from this revision.
- [x] Frontend: the CLI product is replaced by a ratatui TUI. `aox-cli` becomes `aox-tui`; `aox` launches the TUI. No subcommands, no headless `exec`/`print`, no completion. Launch flags are limited to version, help, resume, config, session, locale, and workspace trust.
- [x] GUI: P6 uses eframe/egui, pure Rust. The user supplies the template later. No Tauri, React, TypeScript, web UI, or WebSocket server in v1.
- [x] D1: egui selected.
- [x] D2: sandbox interface first, one backend in P2, all platforms by P7.
- [x] D4: none in v1; post-v1 P8 ADR chooses exactly one of WASM or out-of-process JSON-RPC.
- [x] D5: MCP stays P8.
- [x] D8: MIT only; remove Apache-2.0 and `LICENSE-APACHE`.
- [x] D3, D6, D7, D9, D10 remain recommended defaults; no objection recorded.
- [x] The primary product binary is `aox` (TUI); P6 adds the separate `aox-gui` binary. Profiles are removed in v1; frontends are selected by binary.
- [x] TUI keymap: `Esc` only closes overlays; `Ctrl+C` is the single turn-cancel path; `Alt+Enter`/`Ctrl+J` inserts a newline (`Shift+Enter` only with keyboard enhancement).
- [x] TUI and GUI run in separate processes; the GUI may open an existing session read-only under the single-writer rule. No live cross-process streaming in v1.
- [x] Fix i18n key grammar: Fluent identifiers use hyphens (`app-name`), not dots (`app.name`).
- [x] Fix event wire naming: serde tags are snake_case (`turn_start`); prose may refer to `turn/start`.
- [x] Add TUI snapshot, key-handling, and egui interaction tests; remove CLI end-to-end and `assert_cmd` tests.
- [x] Add risks R-13 (terminal compatibility) and R-14 (egui template drift).

---

## Appendix A — P0 File Manifest (first PR)

### Workspace files

- [ ] `Cargo.toml` — workspace members `crates/*`, resolver 2, shared package metadata with `license = "MIT"`.
- [ ] `rust-toolchain.toml` — pinned stable channel.
- [ ] `.gitignore` — `target/`, `claude-code/`, `deepseek-harness/`, local session data.
- [ ] `LICENSE` — MIT.
- [ ] `README.md` — build, test, TUI launch, and architecture links.
- [ ] `docs/adr/0001-event-log.md` .. `docs/adr/0010-fail-closed.md`.
- [ ] Skeleton crates for P1+ (`aox-llm`, `aox-llm-openai`, `aox-llm-anthropic`, `aox-agent`, `aox-tools`, `aox-policy`, `aox-sandbox`, `aox-prompt`, `aox-compact`, `aox-memory`, `aox-subagent`, `aox-api`, `aox-tui`, `aox-gui`, `aox-testkit`): `Cargo.toml`, `src/lib.rs` or `src/main.rs`, `README.md`.
- [ ] `aox-gui` stays a README/lib skeleton with no eframe dependency until P6.

### crates/aox-types

- [ ] `Cargo.toml`
- [ ] `src/lib.rs`
- [ ] `src/id.rs` — newtypes and generators.
- [ ] `src/content.rs` — `ContentBlock`, `ToolResult`.
- [ ] `src/message.rs` — `Message`, `MessageRole`, `MessageSource`.
- [x] `src/error.rs` — `AoxError`, `ErrorCode`, `MessageKey` (one generated table).
- [ ] `src/decision.rs` — `PermissionDecision`, `ApprovalOutcome`, `AbortReason`.
- [ ] `tests/roundtrip.rs` — serde round-trip for every public type.

### crates/aox-session

- [ ] `Cargo.toml`
- [ ] `src/lib.rs`
- [ ] `src/event.rs` — `SessionEvent`, `SessionEventData`, `SurfaceIntent`.
- [ ] `src/surface.rs` — `SurfaceOp`, surface fold.
- [ ] `src/derive.rs` — `derive_messages`.
- [ ] `src/projection.rs` — `ProjectionDefinition`, `ProjectionRegistry`.
- [ ] `src/store.rs` — `SessionStore` trait.
- [ ] `tests/derive_golden.rs` — append, replace, interrupted, empty assistant.

### crates/aox-session-jsonl

- [ ] `Cargo.toml`
- [ ] `src/lib.rs`
- [ ] `src/header.rs` — header read/write/validate.
- [ ] `src/reader.rs` — contiguous read, torn-tail handling.
- [ ] `src/writer.rs` — append, flush, lock file.
- [ ] `src/recovery.rs` — interrupted turn closers.
- [x] `src/migrations/mod.rs` — adjacent `format_version` chain; `src/migrations/vN_to_vN+1.rs` per step.
- [ ] `tests/crash.rs` — torn tail, open turn, interrupted tool.
- [x] `tests/fixtures/migrations/v0_to_v1/` — migration fixture pair.

### crates/aox-config

- [ ] `Cargo.toml`
- [ ] `src/lib.rs`
- [ ] `src/schema.rs` — typed config and JSON Schema.
- [ ] `src/source.rs` — launch flags, env, project, user, defaults.
- [ ] `tests/precedence.rs` — every source pair.

### crates/aox-i18n

- [ ] `Cargo.toml`
- [ ] `src/lib.rs`
- [ ] `src/locale.rs` — locale loading, fallback.
- [ ] `tests/parity.rs` — key parity between `en-US` and `zh-CN`.
- [ ] Locale files are workspace-level: `locales/en-US/main.ftl`, `locales/zh-CN/main.ftl` (Section 4.1).

### crates/aox-tui

- [ ] `Cargo.toml` — `[[bin]] name = "aox"`.
- [ ] `src/main.rs` — launch flags, terminal guard, runtime start.
- [ ] `src/lib.rs` — `App`, `TuiEvent`, `run`.
- [ ] `src/launch.rs` — `--version`, `--help`, `--session`, `--config`, `--locale`.
- [ ] `src/screens.rs` — static session picker and conversation placeholders.
- [ ] `src/keymap.rs` — keymap table used by the help overlay.
- [ ] `tests/smoke.rs` — `TestBackend` render plus `insta` snapshot; no live terminal.

### tests/fixtures

- [ ] `normal_turn.jsonl`
- [ ] `tool_turn.jsonl`
- [ ] `crash_open_turn.jsonl`
- [ ] `compaction.jsonl`
- [ ] `fork_turn.jsonl`

### P0 acceptance commands

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test -p aox-session-jsonl --test crash
cargo test -p aox-session --test derive_golden
cargo test -p aox-tui --test smoke
```

---

## Appendix B — Naming and Comment Rules

### Naming

- Crates: `aox-<domain>`; one responsibility per crate.
- Modules and functions: `snake_case`.
- Types and traits: `PascalCase`.
- Constants: `SCREAMING_SNAKE_CASE`.
- Event wire tags: snake_case (`turn_start`, `tool_result`, `approval_asked`); prose may use `turn/start`.
- Tool names: `lower_snake_case` (`read_file`, `shell`, `todo_write`).
- Permission rules: `tool_name` or `tool_name(content)` (`shell(git status:*)`).
- Error codes: `SCREAMING_SNAKE_CASE` (`SESSION_FORMAT_UNSUPPORTED`); docs map codes to messages.
- Message keys: `area-key` (`error-session-format-unsupported`); Fluent identifiers use hyphens, not dots.
- Config keys: `snake_case`.
- Locale keys: `area-key`; same keys in every locale.

### Comments

Allowed:
```rust
// Deny before approval: bypass must not skip this check.
```

Not allowed:
```rust
// First we validate the input, then we run the policy, then we execute.
// This function was added in PR #42 to fix the old behavior.
```

Rules:
- [ ] One-line comments only for non-obvious constraints, invariants, or reasons.
- [ ] No section banners, no commented-out code, no changelog comments.
- [ ] Public items get one short `///` sentence; add `# Errors` only when the caller must handle specific failures.
- [ ] Prefer names and types over comments.
- [ ] Any comment that explains *what* the next line does is deleted in review.
