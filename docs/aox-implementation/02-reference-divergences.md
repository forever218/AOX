# AOX Reference Divergences

This file records intentional behavioral differences from the reference blocks.
Each entry names the AOX decision, the reference behavior, and the reason.

## D-01 Portable sandbox fails closed

AOX exposes `LocalSandbox`, which returns `SandboxError::Unavailable` for
`ReadOnly` and `WorkspaceWrite`. Only an explicit `DangerFullAccess` command is
executed. Claude Code and DeepSeek Harness both have platform confinement
backends; AOX has not implemented one yet.

Reason: silently executing a confined-mode command without confinement would
violate the safety contract and the P2 exit criterion. A real backend is P7
work.

## D-02 `ask_user` was not advertised (superseded by D-86)

The built-in registry originally omitted `ask_user` because AOX had the
approval seam but not the question/answer protocol for tool calls. V2-21
implements the tool, the host gate, durable projection, and the TUI/SDK/ACP
bridges; see D-86.

Reason: a model-visible tool that always fails is worse than an absent tool.
The tool was added together with the interaction contract and fail-closed
answer path.

## D-03 Approval is unavailable until the P4 modal

`CoreHandle` installs an `ApprovalService` with no answerer. A policy decision
of `ask` therefore records `ApprovalAsked`/`ApprovalDecided` and returns
`APPROVAL_UNAVAILABLE` without running the tool.

Reason: the core must fail closed when no frontend can answer. The TUI approval
modal is a P4 surface. Read-only tools are allowed by default, so the product
remains usable for inspection in the meantime.

## D-04 Policy evaluation ordering separates hard safety from explicit allows and Auto

`PolicyEngine::decide` (`crates/aox-policy/src/engine.rs`) evaluates in order:
explicit `Deny` rules (all sources, highest priority wins), `Plan` mutation
blocks, tool-level `Ask` rules (bypassed in `BypassPermissions` unless
`PermissionRuleSource::Policy`), hard safety blocks (`SafetyVerdict::Deny`),
`self_check` / `requires_interaction`, content-scoped `Ask` rules (gated on
non-Bypass or `Policy`), write-only `SafetyVerdict::AskProtected` (signaled as
`"safety.protected"`, bypass-immune), `memory_write`, `BypassPermissions`,
`AcceptEdits` for in-workspace writes, explicit non-default `Allow` rules
(including `SkillTurn` and `AllowedAlways`, with Windows case-insensitive shell
prefix matching), read-only `SafetyVerdict::AskProtected`, default safe rules,
`PermissionMode::Auto` (`RiskClassifier`), generic `SafetyVerdict::Ask`, and
finally the mode fallback.

Reason: hard safety denials and writes to protected paths must stay guarded even
under `Allow` rules or `BypassPermissions`, while explicit `Allow` rules,
`AcceptEdits`, and `Auto` must be reachable for ordinary workspace shell
commands and outside-workspace paths rather than short-circuiting on generic
`SafetyVerdict::Ask`. `PermissionRequest` hooks cannot override `AskProtected`
or `Policy` `ask` rules.

## D-05 Mock remains the default provider

The default configuration still selects `mock`. OpenAI-compatible and Anthropic
providers are available when explicitly configured with a provider name, model,
base URL, and API-key environment variable.

Reason: a fresh checkout and the test suite must run without network access or
credentials. Real provider calls are opt-in; a missing key fails at startup
before a session is created.

## D-06 File read state is per agent run

Read-before-write and staleness state lives in the `Agent` and is not reloaded
from the session log on resume. The references keep a comparable per-session
read state; AOX has not yet frozen replacement state across resume.

Reason: resume currently reconstructs messages and projections, not every
in-memory tool guard. After resume the model must read a file again before
writing it; `write_file` still rejects an existing file with no read record.
This is safe, though stricter than the references.

## D-07 Retry policy is a simplified composition

AOX retries `Retryable` failures `max_retries` times after the first attempt
(default 2), uses 500 ms exponential backoff capped at 32 s, honors a provider
`Retry-After` verbatim up to 5 minutes, and logs each retry durably. It does not
implement jitter, subscriber/enterprise header rules, `x-should-retry`,
persistent unattended retries, or the reference max-token adjustment loop.

Reason: AOX exposes one predictable policy for both providers. The reference
policies differ between Claude Code and DeepSeek Harness. This is recorded
rather than silently claiming exact parity.

## D-08 Fallback is a model switch, not a 529 counter

On a `Fallback` error, or after overload retries are exhausted, AOX switches the
request to `agent.fallback_model` once and records a `model_fallback` event. It
does not reproduce Claude Code's three-consecutive-529 accounting, tombstoning
of partial assistant messages, or provider-specific foreground rules.

Reason: AOX has one durable assistant message per step, so there are no
per-block tombstones to remove. Failed attempts remain durable as attempts and
never enter the next request.

## D-09 Compaction omits `snipCompact` and time-based microcompact

AOX uses the Claude Code threshold arithmetic (`effective = context -
min(max_output, 20k)`, trigger = effective - 13k, blocking = effective - 3k,
clamped proportionally for small windows, three consecutive failures), paired
with DeepSeek Harness-style user checkpoints (`<compacted-summary>`), API-round
grouping, single giant-round fallback in `plan_compaction`, byte-identical
pre-prune summary prefixes (`assemble_rows`), manual `/compact`,
`prefer_session_memory`, reactive context collapse, and deterministic
threshold-triggered `ToolResultPruned` microcompaction. It intentionally omits
Claude Code's `snipCompact` and wall-clock/time-based microcompaction.

Reason: keeping microcompaction strictly threshold-triggered and avoiding
time-based or heuristic snipping preserves deterministic session replay and
prompt-cache prefix stability without introducing wall-clock dependencies into
surface derivation.

## D-10 Token measurement is heuristic

AOX estimates four characters per token plus fixed block/role overhead, counts
any image or file as 2,000 tokens, and adds system/tool-schema estimates only
when no provider usage exists. Compaction thresholds use the last provider
usage total plus estimated trailing messages. There is no route pricing,
image/file repricing, dual heuristic/route price per node, or persisted
measurement checkpoint.

Reason: The DSH token-meter is a large projection subsystem. AOX's baseline
keeps a single usage projection and a deterministic estimator sufficient for
compaction decisions and the TUI header; the divergence is explicit.

## D-11 Adapter wire parity and single prompt `cache_boundary`

Both adapters now cover full wire parity for their respective transports:
Anthropic (`aox-llm-anthropic`) supports OAuth (`OAuthTokenManager`), AWS Bedrock
SigV4 + EventStream, Google Vertex AI `:streamRawPredict`, thinking budgets with
appended `ReasoningSignatureDelta` chunks, `redacted_thinking`, server tool
blocks, `pause_turn -> FinishReason::PauseTurn`, and `CachePolicy` beta headers
(`extended-cache-ttl-2025-04-11` / global scope); OpenAI-compatible
(`aox-llm-openai`) supports `reasoning_content` history serialization for
DeepSeek tool turns, `"{}"` zero-argument tool materialization, model-gated
`max_completion_tokens`/`stream_options`, and `529 -> Overloaded`. Both emit
`StreamChunk::Heartbeat` on SSE `:` comment lines, apply per-chunk read
timeouts rather than total stream-lifetime timeouts, treat premature SSE EOF
(`StreamClosed`) and truncated SSE JSON frames as `Retryable`, and report
`AdapterTelemetryEvent`s through `LlmTelemetryObserver`.

Intentional divergence (`aox-prompt`): `PromptBuilder` keeps a single
`cache_boundary` split (`Stable`/`Dynamic` system prefix plus message-level
breakpoint) instead of Claude Code's per-block/multi-TTL system-prompt rewrite.

Reason: single `cache_boundary` splitting keeps prompt prefix digests simple and
deterministic while preserving provider prompt caching across turns.

## D-12 Streaming UI is transient

AOX broadcasts text/reasoning/tool-name deltas on a transient `CoreEvent` and
clears the live buffer when a committed conversation event arrives. The durable
AssistantAttempt still records raw chunks without timestamps, so first-token
latency and exact replay timing are not reconstructible. Full tool cards,
diffs, and virtualization remain P4.

Reason: The session log must remain the source of truth; the live buffer is a
view-only convenience. The P4 TUI renders tool and diff cards and a height-
cached virtual transcript, but the API still publishes per-delta events and a
full `ConversationView`; revisioned snapshots, coalesced streaming frames, and
stable row keys are deferred (D-14).

## D-13 Model-visible session content is stored verbatim

The session log is the model conversation: message text, assistant output, tool
arguments, tool results, todo content, and compaction checkpoints are persisted
without secret redaction. Redacting them would corrupt replay and silently
change what the model sees after resume. Redaction applies to diagnostics and
non-conversation fields: turn-end errors and reasons, failed-attempt error
records, compaction errors, request header parameters, approval
reasons/previews, approval decision rules, and custom plugin payloads.

Reason: CC stores its transcripts raw and redacts debug/telemetry output, not
the conversation. Separately, in `aox-credentials`, Windows encrypts the local
`AOXCRED1` (`credentials.bin`) document with user-scoped DPAPI, whereas
non-Windows hosts intentionally store `AOXCRED1` in an owner-only `0o600` file
(rejecting symlinks and verifying `0o600` before `fs::read`) rather than
integrating OS-specific Keychain/libsecret daemons; `SecretString` zeroizes on
drop, and project `.env` loading is gated on explicit workspace trust.

## D-14 TUI uses direct `CoreHandle` calls alongside aligned `aox-ui` contracts

`aox-tui` keeps direct `CoreHandle` interactions (consuming `ConversationView`,
`CoreEvent::Stream` deltas, and `ProjectionSnapshot`) rather than rewriting the
TUI onto `UiController::dispatch`, while `aox-ui` keeps shared controller/model
contracts aligned (including `UiIntent::CancelTurn` passing `keep_inbox = false`
to match `App::cancel_turn` and `aox-sdk`). Implemented runtime/UX alignment
covers `ui.approval_arming_ms` with per-`approval.id` arming reset, `spawn_blocking`
for file/notebook/PDF tools and async `@mention` caching, expandable tool cards
and diffs, modal `HitRegion`s with `mouse_down` gating, `Surface::Help` composer
focus/dismissal, `/plan` policy refusal checks, `SkillTurn` rules + `prompt.fork`,
`Shift+Tab` mode cycling, `/tasks` inspection/steering/`recent_tools`, and
`aox-i18n` Fluent localization (`en-US` / `zh-CN`).

AOX still omits DSH's revisioned `StreamingView` frame coalescing,
`derive_transcript` row keys, and a confirm-quit overlay.

Reason: keeps the responsive ratatui TUI and shared `aox-ui` headless state
models consistent without forcing an unrequested full TUI rewrite onto
`UiController::dispatch`.

## D-15 Project instructions require an explicit workspace trust grant

AOX defaults to untrusted. Project `AGENTS.md`, `.aox/rules`, the project memory
index, and recalled memories are injected only after the TUI startup prompt or
`--trust-project` grants the workspace and persists it in
`~/.config/aox/trust.json`; the effective value appears in diagnostics and
settings. Project `.aox/config.toml` cannot grant trust. Claude Code loads
`CLAUDE.md` without an equivalent gate, and DSH enables workspace instructions
by default in its base profile.

Reason: instructions and memory are repository-controlled text that can steer
the agent. AOX has no managed/user instruction tiers, so an explicit local
decision remains the boundary; the prompt makes that decision visible instead
of requiring a flag. A grant is applied at injection time; context already
logged remains in history after revocation.

## D-16 Instructions are scoped to the repository, not the machine

The instruction root is the nearest ancestor of the workspace containing `.git`,
or the workspace itself when no marker exists. AOX loads `AGENTS.md` from that
root through the workspace and `.aox/rules/**/*.md` only from the workspace.
`@path`/`@./path` includes are canonicalized and contained to the instruction
root; absolute, home, external, and symlink-escaping includes are rejected. The
root is depth 0 and at most four nested include hops are followed. Path-scoped
rules are evaluated lazily after a successful structured file tool call, using
gitignore semantics, and are appended as separate Plugin context messages.

Reason: Claude Code walks parent directories to the filesystem root and supports
managed/user/local tiers and external includes after approval; AOX has none of
those trust tiers in P5. Stopping at a repository marker prevents unrelated
machine-level instructions from entering the prompt, at the cost of not loading
`E:/AGENTS.md` for a workspace without its own marker. Per-file content is
truncated at 40,000 characters and each chain at 65,536 UTF-8 bytes, dropping
broader files before truncating the most specific one.

## D-17 Memory uses deterministic TF-IDF recall and extractive session digests

Instructions, rules, the memory index, and recalled memory are durable user-role
`MessageSource::Plugin` messages in the session log, never system-prompt text.
The core dedupes them by source and exact text and re-injects a missing snapshot
after compaction. `MemoryStore` (`aox-memory`) merges managed, user, and
trust-gated project `.aox/memory` roots with symlink containment; recall
(`recall_excluding`) uses deterministic TF-IDF/IDF lexical scoring (ASCII terms
plus CJK bigrams), metadata/freshness weighting, level precedence, and
already-surfaced exclusion, returning at most five files, 4,000 bytes each,
20,000 bytes per injection. Writes inside a canonical `.aox/memory` root are
auto-allowed for `.md` files after a heuristic secret scan.

Session memory is a deterministic ten-section extractive digest of the session
log written atomically to `<session_dir>/memory/summary.md` with coverage and
digest markers, per-section redaction, and an ignorable `session_memory_updated`
event. Both manual `/compact` and automatic compaction (`prefer_session_memory =
true`) use a fresh session-memory digest before falling back to an LLM summary.
Claude Code uses an LLM-maintained session-memory file and a Sonnet selector
(`findRelevantMemories`) for recall; AOX keeps lexical recall and extractive
digests to guarantee deterministic, zero-cost, offline-testable retrieval while
preserving the `MemoryProvider` trait seam for embedders.

## D-18 Subagents use isolated child logs, presets, team approvals, and inbox steering

`aox-subagent` spawns in-process children with their own JSONL session
(`SessionOrigin::Subagent`), parent id, `DEFAULT_MAX_DEPTH = 2`,
`DEFAULT_CHILD_STEPS = 50` (`MAX_PRESET_STEPS = 200`), and `DEFAULT_MAX_ACTIVE =
8` on a dedicated multi-worker Tokio runtime. Built-in presets include
`explore`, `review`, `plan`, `coordinator`, and read+write+shell
`general-purpose`, plus `model`, `cwd`, and `isolation: "worktree"` options on
`TaskTool`, alongside `list_agents`, `wait_agent` (notify-based, cancellable),
`interrupt_agent`, and `send_message` (which supports steering `Running`
children and resuming idle children). Child agents drain `Agent::inbox()` at
each step boundary so `TeamHandle` wakeups and nested background notices deliver
mid-turn, escalate `Ask` decisions non-blockingly through `TeamHandle` /
`CoreApprovalGate` -> parent `ApprovalProjection` (and questions via
`CoreChildQuestionGate`), preserve partial output on `SubagentLimit`,
deduplicate notices via `(child_id, run_seq)`, and emit real-time
`CoreEvent::Subagent` lifecycle events.

Intentional divergences: child transcripts stay isolated in child JSONL files
(the parent model receives only bounded settlement notices), `AcpSubagentProvider`
remains flat/capability-restricted, and `TeamHandle` coordinates tasks and
mailboxes through a file-locked `team.json` + `team.journal.jsonl` sidecar
rather than tmux/iTerm2 teammate panes.

## D-19 Session origin is additive and selects visibility

`SessionHeader` and `SessionSummary` gained a serde-default `origin`
(`user`, `fork`, or `subagent`) without changing the format version. Fork sets
`fork` and `seeded`; the child factory sets `subagent`. The picker hides
subagent sessions and prune skips them; explicit delete still removes one. Old
logs without `origin` are treated as user sessions, and old child logs are
identified by `delegation_depth > 0` when deciding whether a session may be
opened as a root. This is a small product divergence from treating every JSONL
session as an equal top-level entry.

## D-20 Windows shell uses `pwsh` preference, `--temp`, streaming pipes, and restricted-token confinement

On Windows, `ShellTool` resolves `pwsh.exe` (PowerShell 7) before falling back
to System32 `powershell.exe` and runs confined commands through `aox-sandbox-win`
under a write-restricted token. `WindowsSandbox::confine` passes an explicit
non-workspace `--temp <dir>` (avoiding workspace `TEMP`/`TMP` overrides such as
`.cargo/config.toml`), and `aox-sandbox-win` supports both `pwsh.exe` and
`powershell.exe`, creates a writable private `--temp` directory even in
`ReadOnly` mode, validates `cwd` across `workspace` and all `--root` paths,
serializes ACL mutations with per-path `LockFileEx` (checking `INHERIT_ONLY_ACE`
and avoiding `.aox/` creation in non-AOX workspaces), uses aligned Win32 buffers
with RAII handle/SID guards, owns the process tree with a kill-on-close Job
Object, and forwards stdout/stderr pipes in streaming chunks (`forward_pipe`)
instead of buffering full output in RAM.

This remains a partial boundary (`Partial` enforcement). The helper applies a
Low no-write-up mandatory label to granted roots and lowers the token to Low
only when a Low probe can open the workspace and every `--root`; otherwise it
keeps medium integrity with the write restriction and protected-path denies.
Reads and network access remain unconfined (and requests for `ReadPolicy::Workspace`
or `NetworkPolicy::Deny` fail closed); non-Windows platforms remain fail-closed
(`UnavailableSandbox`) for confined modes. `crates/aox-sandbox-win` is the only
crate allowed to use `unsafe`; every other crate enforces `#![forbid(unsafe_code)]`.

## D-21 P7 reduces ambient authority beyond the reference defaults

The Windows hardening pass makes four conservative choices that differ from a
plain config-source and shell-classifier model:

- Project `.aox/config.toml` is loaded only after the workspace is trusted. An
  untrusted run uses user, flag, and environment configuration; project config
  cannot request bypass permissions or redirect provider credentials.
- Persisted `AllowedAlways` session rules are replayed only for a trusted
  workspace and a trusted launch context. Opening a workspace-local log from an
  untrusted launch directory does not install its historical rules.
- `git` is no longer in the read-only auto-approval set. Repository config can
  invoke external diff, textconv, pager, or fsmonitor programs, so every git
  command requires approval unless bypass is explicitly active.
- Shell children receive an allowlisted environment instead of the full user
  environment, and the Windows helper resolves PowerShell from the system
  directory with `NoDefaultCurrentDirectoryInExePath=1`. Sandbox denial markers
  are checked before an exit-zero result.

Reason: the Windows backend confines writes only. Reducing config-driven policy
changes, repository-controlled helper execution, and credential exposure is the
defense available while reads and network remain unconfined. The trade-off is
more approvals for git and a smaller environment for shell commands.

## D-22 MCP is a trusted stdio surface with default write confinement

P8-01 implements a local MCP client over stdio only. It performs the
`initialize` handshake, paginated `tools/list`, `tools/call`, paginated
`resources/list`, `resources/read`, and prompt list/get API calls. Discovered
tools are registered as `mcp__<server>__<tool>`; resource-capable servers also
receive list/read tools. Server instructions enter the session as a bounded,
framed Plugin context message rather than a system-prompt section. Only user
config, explicit `--config`, and ACP/SDK controller input may define servers;
project configuration cannot define or enable them even after trust. MCP tools
enter the normal deny-first pipeline, with server-scoped rules
`mcp__<server>` and `mcp__<server>__*`.

P8-05 adds source trust and an optional per-server restricted-token child.
Only user config, explicit `--config`, and ACP/SDK controller input may define
or enable MCP servers; a trusted project config may add deny rules and steer
non-capability settings but cannot grant allow rules, switch to bypass or
accept-edits mode, define MCP servers, or interpolate arbitrary parent secrets.
Deny lists are unioned across sources. `sandbox = "read-only"` or
`"workspace-write"` runs an absolute native `.exe` through
`aox-sandbox-win --stdio` with direct stdio forwarding, a private temp,
restricted token, and kill-on-close Job Object; missing helpers, batch
launchers, non-`.exe` commands, and cwd escapes fail closed without fallback.
The default is `read-only`; `off` is an explicit opt-out, and a
`workspace-write` child pre-creates `.aox` and protects `.aox` plus an existing
`.git` directory or worktree file with deny-write ACEs.

The baseline deliberately omits HTTP/SSE/WebSocket transports, OAuth,
reconnection/backoff, `list_changed` subscriptions, resource templates,
sampling/roots/elicitation, binary/image content, prompt commands or UI, and
on-demand tool loading. CC's seven config scopes, digest-bound server approval
store, OAuth, and output-to-file handling are reference behaviors for later
slices, not claims of the baseline. The sandbox is write confinement, not a
read/network containment boundary.

Reason: a local tool surface is the smallest slice that proves the JSON-RPC
plugin mechanism end to end. Remote transports and OAuth need credential and
network policy that AOX has not defined. A project repository must not become a
capability grant merely because the user trusted its instructions, and the
optional sandbox gives users a defense-in-depth choice without breaking
package-manager servers by default.

## D-23 ACP is an automation-only subset

`aox-acp` implements the standard ACP v1 automation surface plus AOX
`session/list`/`resume`/`close`: initialize/authenticate, session creation,
text and resource-link prompts, one prompt in flight, committed assistant and
reasoning updates, tool lifecycle updates, cancellation, and reverse permission
requests with allow-once, always-allow, and reject. Permission responses must
use ACP v1's nested `{outcome:{outcome:"selected",optionId}}` shape; a flat
response, an unknown option id, or a client error/timeout maps to unavailable
or rejected and never grants. `additionalDirectories` on `session/new` and
`session/resume` becomes session-scoped roots; the host is trusted, so the list
is granted durable trust before the session starts (D-79). Updates are
serialized and settle before the prompt response; stdout is protocol-only.

The subset omits image prompts, modes, plans, terminals, commands, session
configuration options, prompt replay, and the full ACP client filesystem or
elicitation surface. Project configuration is loaded only for a trusted
directory, and an ACP-supplied MCP server must use an absolute stdio command.
The controller is trusted and unauthenticated, so the server is local-stdio
only.

Reason: ACP is a stable standard with an automation-only subset that fits the
existing `CoreHandle` event loop. The separate SDK adapter covers the
DSH-specific prompt-receipt/event-stream shape without making ACP pretend to be
wire-compatible with DSH.

## D-24 SDK is a DSH-shaped subset with AOX session identities

`aox-sdk` implements the DSH SDK method family needed for automation:
`initialize`, a durable `session/prompt` receipt, `session/wait`,
`session/resume`, `session/working-directory/get`, `shutdown`, and
`session.event`/`session.status`/`approval/request`. It uses DSH's method names
and approval outcome strings but not its event vocabulary or server identity:
`session.event` carries the AOX `SessionEvent` envelope and `serverInfo.name` is
`aox-sdk-runtime`.

The subset omits working-directory mutation and a session close/cancel method;
user questions use `user-questions/request` when the client opts in with
`userQuestions`. `session/query` and subagent notifications are implemented
(F5-04). `timeZone`, `reasoningEffort`, and `capabilities` are validated but not
applied.
`session/resume.permissionMode` applies to the opened process session only and
is not persisted. Prompt images require non-empty text because the AOX turn
admission still requires visible text. A non-UUID SDK session name derives a
stable UUIDv5 AOX session identity; `session/resume` requires the initialized
workspace and a root session. With `approvalRequests` disabled, asks are rejected rather than
delegated to an in-process answerer that AOX does not have.

Reason: DSH's SDK contract depends on its session-event vocabulary and
attachment store. AOX can preserve the automation semantics it has today without
claiming wire-compatible DSH events or silently accepting inputs that would not
affect execution.

## D-25 General plugins are data-only and API-installed

P8-05b adds `crates/aox-plugin` over the MCP mechanism. A `plugin.json` manifest
declares an id, strict semver, a relative native entrypoint, args/env, three
capability surfaces (tools, resources, instructions), and a sandbox request.
The registry is user-level, stores installs disabled, requires an explicit
capability grant no broader than the manifest, and re-hashes the canonical
manifest, entrypoint, and bounded source tree on every load. Install is by
reference; there is no copy, signature, marketplace, update/rollback, project
scope, or TUI install dialog. `aox-api` turns only enabled records into ordinary
MCP configs, so every frontend shares one assembly path; registry/digest
failures are logged and skipped, while a process handshake failure is visible in
MCP diagnostics.

CC plugins contribute commands, skills, agents, hooks, LSP, and MCP servers and
have project/local/managed scopes. DSH plugins are in-process Cordis modules
with build scripts and compatibility exemptions. AOX rejects both broader code
surfaces for this slice.

Reason: the manifest must not become a grant. An out-of-process MCP process
preserves the single policy pipeline and crash containment, while explicit
install/enable/grant keeps repository content from self-authorizing. The
trade-off is a smaller extension surface and an API-only install flow.

## D-26 The P8-06 classifier is an offline heuristic evaluation

`aox-policy` contains a deterministic risk classifier with a versioned score,
stable signal codes, and `allow`/`ask`/`deny` actions. It is evaluated against
a versioned corpus with gates for action accuracy, deny recall, and critical
false allows. It is not wired to `PolicyEngine`, the TUI, ACP, the SDK, or any
auto mode, and no model call is made.

CC has a feature-gated permission classifier job; DSH relies on presets/rules.
AOX starts with an evaluation-only baseline so the score cannot silently change
approval behavior before its contract, parsing, audit trail, and denial limits
exist.

Reason: a classifier is not a substitute for deny-first policy and explicit
approval. Keeping the baseline offline makes its metrics reproducible and
prevents a heuristic score from becoming an authority grant.

## D-27 P1 hardening is stricter than the references at three boundaries

The Phase 1 corrections mostly reproduce reference behavior: shell results
carry the exit code and semantic failures (CC BashTool/DSH shell), file reads
keep line endings and read large files by line window, and crash recovery
separates `TOOL_NOT_STARTED` from `TOOL_OUTCOME_UNKNOWN` (DSH `repair.ts`).
Three choices are intentionally stricter or narrower:

- A workspace-write sandbox refuses to run when the controller or helper
  executable lives inside the workspace, because a sandboxed child could
  otherwise replace the binary that later runs with user authority. References
  expect the install to be outside the workspace but do not enforce it.
- Plan mode denies any tool declaring destructive or open-world capabilities,
  including MCP/plugin tools, instead of matching tool names. Reading remains
  allowed; a tool that does not declare capabilities is treated as destructive.
- File reads reject NUL bytes, UTF-16LE, and non-UTF-8 content instead of
  guessing an encoding, and `--config` is a launch source above environment
  overrides. Binary formats need a future attachment/file API.

Reason: in a TUI with no remote controller, a false allow is worse than a
refusal, and silently decoding the wrong encoding can corrupt a write.

## D-28 The durable inbox is a projection with two known windows

AOX mirrors DSH's `agent/inbox/spliced` model: two pending lists (next-turn,
next-step), message-id identity, bounds and duplicate checks, pre-append
validation, a claim that writes the removal before the message is admitted,
next-step input admitted before a new prompt, a pending steer continuing a turn
that ended at max tokens, and `canceled` on user edit/remove. The differences:

- AOX writes the claim removal and the following `TurnStart`/`UserMessage` in
  separate appends. A crash between them loses the claimed input. DSH has the
  same claim-then-open sequence; AOX does not add a journal because that would
  be a second mutable store.
- A steer that arrives after a turn's final-step check stays pending for a
  later turn. DSH's driver starts a new turn when only next-step input remains;
  AOX turns require an admitted user message, so the steer waits instead of
  fabricating an empty turn. It is never dropped.
- Recovered next-turn input waits for a frontend to subscribe (or a new submit)
  before the core claims it. DSH's in-process driver can start immediately; AOX
  delivers events over a broadcast channel, so starting before a receiver
  exists would lose the turn. `subscribe()` releases this start gate. The core
  also publishes Running before the claim, and the agent claims pending steers
  inside the turn after TurnStart and input validation, so a waiter never sees a
  false idle and an invalid input never consumes a steer.
- Subagent and plugin notices are still process-local. They are not user input,
  and F5-06 owns notification recovery.
- The byte-prefix fork copies pending `InboxSpliced` entries, request headers,
  usage, and message ids. The seed and closers are child-owned; see D-30.
- An append/flush error marks the inbox writer failed and no further mutation
  is accepted, including an empty claim; the core checks the failure each loop
  and stops. The event may or may not have reached the file, so its outcome is
  ambiguous until a reopen. The durable path is JSONL only: `MemorySession`
  receipts are process-local.
- Each inbox mutation flushes and fsyncs while holding the projection lock, so
  a submit or claim blocks other queue operations and, on the caller's thread,
  the TUI/SDK caller for the duration of the disk write. This buys a durable
  receipt without a second store.

`InboxSpliced` is part of format v1 without a version bump, so an older
0.1 build rejects a log that contains one. Pre-1.0 has no reader compatibility
promise. F2-09 adds the adjacent-version migration framework (D-35); the
current writer still emits v1, so no migration step exists yet.

Reason: user input must be durable before the receipt returns, while the log
stays the only mutable message record. The projection is derived state.

## D-29 Request headers persist digests and full tool schemas

`RequestHeader` now records `system_digest` (SHA-256 hex of the exact system
prompt; absent when there is no prompt), `tools_digest` (SHA-256 hex of the
compact JSON encoding of the full `ToolSchema` list in request order), and
`tool_schemas` (the full list). The agent compares each request with the last
persisted header, so an unchanged resumed turn logs no header; a changed system
prompt, tool set, or provider/model/params logs `SystemChanged`,
`ToolsChanged`, or `ParamsChanged`. `RequestHeaderReason::Initial` is used only
when the session has no prior header.

Divergences from DSH:

- DSH's canonical header uses reasons `initial`/`resume`/`change`/`series` and
  appends a header on the first request after resume even when unchanged. AOX
  keeps its richer reason enum, seeds the comparison from the log, and
  suppresses an unchanged resume header.
- The digest covers the registry's full `ToolSchema` including the `output`
  field, while the OpenAI/Anthropic adapters send only name, description, and
  parameters. An `output`-only edit therefore marks `ToolsChanged` even though
  the wire request is identical. This favors a stable registry fingerprint and
  keeps the persisted schemas self-contained.
- Headers written before this change have no digests. The first request after
  an upgrade logs `SystemChanged`/`ToolsChanged` even when nothing changed, as
  a one-time enrichment; there is no backfill, and the F2-09 migration
  framework has no step because the session format remains v1.
- Full schemas are persisted only when a header is written, not on every
  request. They are model-visible tool metadata, so they are not redacted;
  servers with very large MCP schemas can grow the log on every change.

Reason: a request must be reconstructible from the log, and a resumed session
must show whether the current prompt and tool set still match the last request.

## D-30 Forks copy the full valid prefix

DSH's `buildForkSeed(events, boundary)` copies an inclusive source prefix,
appends a `session/end-seed` at `boundary + 1`, then `openTurnClosers` with a
forked cause. AOX's `SessionStore::fork` has no boundary argument: it copies the
whole contiguous valid prefix (the source's last event) and refuses a torn tail.
The DSH Host controller defaults to the last completed-turn prefix and excludes
queued input; AOX follows the store default, so an open tail is copied and
closed and pending inbox entries are inherited.

- AOX materializes the seed and closers with the current time; DSH reuses the
  boundary event's timestamp. Prefix bytes, sequence numbers, message ids,
  usage, request headers, and pending inbox splices are preserved.
- The child header copies the cwd and sets `parent`, `seeded`, and
  `SessionOrigin::Fork`. The DSH store header has no parent/origin; its Host
  composes lineage separately.
- AOX refuses a source with a torn tail; the DSH store snapshots a valid prefix.
  A source at an older format is migrated first (D-35), so a torn old tail is
  carried as the valid prefix rather than refused.
- Fork-specific tool result wording matches DSH: an inherited started call is
  `TOOL_OUTCOME_UNKNOWN`, an unstarted call `TOOL_NOT_STARTED`, and the open turn
  ends with `Forked`. A balanced log gets only the seed.

Reason: the log is the source of truth, and a byte-identical prefix keeps replay
and provider prefix caching intact.

## D-31 Projections are a simple registry, not a DSH service

DSH's projection seam is a Cordis service with per-session/per-key watermark
cells, persisted checkpoint/restore, wire view schemas, change feeds, and a
client-side merge store. AOX wires the existing `ProjectionRegistry`: pure folds
over the log, one JSON snapshot table with `as_of_seq`, typed access for the
core's views, and no checkpoints or change feeds yet.

- Status and permission mode are runtime/config state, set on the `Status` and
  `Permission` projections by the core; they are not event-sourced. DSH also
  keeps status outside the registry and models permission presets separately.
- `ApprovalProjection` keeps the entire pending queue; `ConversationView` keeps
  the last entry as `pending_approval` for the single-modal frontend.
- Messages and tool cards stay surface folds until F2-07; the registry does not
  own the message surface, matching DSH's separate surface/tool-history folds.
- Replay equality is tested by rebuilding the same registry from a JSONL log;
  there is no restored-prefix cache yet.

Reason: one derived state table removes the ad-hoc usage/turn/approval folds
without introducing a second store or a cache layer before F2-07/F2-09.

## D-32 The store refuses non-contiguous logs and poisoned write handles

DSH's persistence seam states one contiguous-from-zero contract and validates
seeds and append batches against it, but each backend owns its scanner and its
JSONL backend keeps a non-strict recovery mode. AOX has a single reader and a
single writer path, so the contract lives in them:

- A read requires seq 0 and then previous+1 for every row, including unknown
  `ignorable` events. A gap, a reordering, or a first seq other than 0 is
  `Corrupt`, and the session fails to open. DSH's JSONL scanner can preserve a
  prefix across an unreadable committed row outside strict recovery.
- A torn final line is still truncated before the next append, matching DSH's
  `tornTruncateTo`; a complete invalid line is never skipped.
- `append` numbers events from the handle cursor instead of trusting caller
  seqs. After any write or flush failure the handle becomes `Broken` and
  refuses reads and appends. DSH reports the storage error; AOX also poisons
  the handle because its append batch is buffered through `BufWriter`, so a
  caller that caught the error could otherwise append again and reuse a
  sequence that was partially written.
- A read on a write handle flushes the buffer first, so every accepted append
  is visible to `read_all` without an explicit flush. DSH reads through its
  persistence seam rather than through the writer.
- The core derives the surface when it opens a session; an underivable log
  fails the open instead of becoming an empty history. A live derivation
  failure emits a `SESSION_DERIVE` notice and suppresses the conversation
  view. DSH validates surface transitions while adopting stored events and
  throws at load.

Reason: the log is the only message store, so a gap or an unreadable surface
must be an error, never a silently shorter session; the poisoned handle keeps a
partial buffered batch from producing duplicate sequence numbers.

## D-33 The surface cache is an eager fold, not a session manager

DSH's `SurfaceManager` keeps the current node seqs, a tail cursor, and
replacement/content generation counters, applies a validated plan to the tail
lazily, and lets `Session.deriveMessages()` project messages for new nodes or
re-project all nodes when the content generation changes. AOX keeps the derived
rows (seq plus message) eagerly in `SurfaceCache`:

- An append pushes one row and bumps neither generation; a replacement splices
  the inclusive row range in place and bumps `replace_generation` and
  `content_generation`. The stateless `try_derive_surface` delegates to the
  same fold, so live and replayed surfaces share one implementation.
- AOX has no plugin message projections, source-event citations, log windows,
  pending plans, or batch pre-validation in the surface layer. Log admission,
  seq contiguity, and unknown-event refusal belong to the store/reader
  (`F2-06`); the surface fold only checks its own replace endpoints.
- The cache accepts events without enforcing seq contiguity. The API observer's
  slice can omit `InboxSpliced` events that the shared appender writes, and
  those never carry surface intent; rows depend only on observed surface
  events.
- An empty, non-interrupted assistant message that still carries a surface
  marker remains a `NonMessageSurface` derive error. DSH lets such a node exist
  and project to no message. The agent never emits that event, and AOX chooses
  to refuse an underivable history rather than silently drop a row.
- Tool cards are an AOX view fold with no DSH counterpart. They fold
  incrementally in `ToolCardState`: event-created cards in log order, then
  surface-row-created cards in surface order, with a later `ToolCall` event
  promoting a row card into the event group; a surface replacement rebuilds the
  fold from the retained log.
- The API core keeps one `SessionView` across turns (events, surface, card
  fold, and materialized snapshots) instead of rebuilding it at every turn
  boundary; F2-11 shares one log read and one surface catch-up per turn (D-37).
  There is still no second durable store.
- The observer publishes a full `ConversationView` only for events that can
  change it: surface events, tool calls/results, assistant attempts, turn ends,
  and approval decisions. Log-only events update the projection table only.
  The message and card lists are cached behind `Arc` and rebuilt only when their
  own generation changes, so a snapshot shares unchanged history with the
  previous one.
- `aox-bench` separates the fold-only cached append from append plus message
  materialization, and both are checked against the 5 ms cached-derive budget.

Reason: the log remains the only durable state, open still fails closed on an
underivable surface, and every consumer bounds its work to the events appended
since its last tail sync.

## D-34 Lifecycle states, idle joining, limits, and panic health

DSH's agent exposes only `idle` and `running`; maintenance is an internal phase
folded into idle, disposal is not a status, and the loop enforces no turn or
step limits. AOX implements the checklist's four-state surface and adds core
health:

- `AgentStatus` has `Idle`, `Running`, `Maintenance`, and `Disposed`.
  Maintenance wraps session-memory writes. Disposed is set after a graceful
  shutdown, a core panic, or a runtime build failure. The SDK wire stays
  DSH-shaped: only idle/running are emitted, maintenance and disposal are
  local, and a disposed core fails waiters. ACP ignores status and treats a
  disposed pump as a closed session.
- DSH's `whenIdle` joins driver activity and maintenance but not queued-only
  input or subagents. AOX's `CoreHandle::when_idle` also waits for queued
  next-turn input and treats a turn-limit pause as idle; the SDK still adds its
  pending receipts and subagent tasks. `when_idle` releases the start gate so a
  recovered queue runs even when the caller is not also an event subscriber.
- `cancel(reason, keep_inbox)` mirrors DSH: durably clear next-turn then
  next-step with canceled splices, then abort; the first cause wins. Next-turn
  is cleared first so a partial splice failure cannot leave a turn that starts
  work on the next resume. Unlike DSH disposal, AOX shutdown preserves the
  durable inbox for resume; ACP close explicitly cancels with
  `keep_inbox = false`.
- `max_turns` is AOX-specific (DSH has none; CC counts model iterations per
  query). It caps queued next-turn turns per submitted activity. A submit
  during a running turn extends the activity and resets its budget; only input
  already queued when a turn ends without a pending submit (for example a
  queue recovered after restart) counts toward the limit. A limit does not
  close a turn: the activity pauses with a `TURN_LIMIT` notice and the input
  stays queued until a new submit starts a fresh budget. The step limit now
  ends its turn with `MaxSteps`; `MaxTurns` remains readable for old logs, and
  ACP maps both to `max_turn_requests`.
- The SDK `session/wait` joins the core activity and fails only for a disposed
  core or a turn-limit pause; a turn that ends with an error stays a
  `session.event` and does not fail the wait. ACP resolves a prompt that is
  still queued at a limit pause with a `TURN_LIMIT` error and drops that
  prompt, so the client can resubmit instead of waiting for admission.
- A core panic is caught at the thread boundary: `CORE_PANIC` is reported,
  status becomes Disposed, and `when_idle`/adapter waiters fail instead of
  hanging. DSH contains loop errors but has no panic-health surface.

Reason: SDK/ACP waiters join one core activity instead of polling, queue fate
on cancel is explicit and durable, and a dead core is observable rather than
leaving status at Idle forever.

## D-35 Explicit retention and immutable format generations

CC's `cleanupPeriodDays` (default 30) feeds a filesystem sweep that runs about
ten minutes after the first prompt and unlinks transcripts and tool results by
file mtime; 0 disables persistence entirely. DSH has no retention API at all
and keeps every immutable format generation until out-of-band maintenance.

AOX keeps DSH's lazy, per-session migration model and adds an explicit,
previewed retention policy:

- `[session].retention_days` defaults to 30. A session is eligible when its
  latest persisted event time (clamped to `created_at`) is strictly older than
  `now - days * 24h`; 0 disables the age filter, so an explicit prune selects
  every other session. The current session, subagent sessions (origin or a
  legacy delegation depth), sessions whose stored format is not the current
  one, sessions locked by another process, and logs this build cannot decode or
  derive are never selected. The TUI flow is dry-run preview, confirmation,
  then deletion of exactly the previewed ids through `prune_selected`, which
  re-checks age, format, interpretability, and the writer lock at confirmation
  time; the API keeps `delete_session` for one id. There is no background
  sweep: deleting user history always passes through the preview, unlike CC's
  delayed silent sweep. Activity comes from the durable event log, not a
  mutable file mtime, so copying or touching a readable session directory does
  not extend its life. An unreadable log has no interpretable activity; its
  file time is display-only and never authorizes deletion. CC's
  0 = disable-persistence behavior is not copied.
- A format generation is one file: v1 keeps the released `events.jsonl`, and
  any other version uses `events.vN.jsonl`. `header.json` records the
  authoritative version. A write open of an older session reads the source
  generation, applies one adjacent module per vN -> vN+1 step, validates the
  staged target with the current typed reader, renames it into place, and only
  then replaces `header.json` atomically. The source event file is never
  modified; a failure or crash before the header rename leaves the old header
  authoritative and leaves an orphan target that a retry overwrites. A
  read-only open of an older generation returns `MigrationRequired`;
  `check_session`, listing, and deletion never migrate. A future version is
  refused before header deserialization with the session path and the upgrade
  direction, and is not listed or prunable; an older version without a complete
  adjacent chain is refused the same way and is listed but excluded from
  pruning.
- Steps transform raw JSON event envelopes and must preserve the event count,
  order, and sequence numbers, because `SurfaceIntent::Replace` ranges and
  `CompactionSummary::shadowed` reference absolute sequences. A step takes a
  mutable slice, so it cannot add or remove events, and changed sequences are
  rejected. The production chain is empty while v1 is current; a committed
  v0 -> v1 fixture and a test-only step exercise the whole path, and the first
  real format change adds `migrations/v1_to_v2.rs` plus a released fixture.
- DSH names each generation by version and keeps its header inside the
  immutable generation; AOX keeps a separate, atomically replaced header as
  the commit point and gives the v1 generation the unversioned filename, so a
  v0 -> v1 migration targets `events.jsonl` while later versions use
  `events.vN.jsonl`. DSH also migrates a read open in memory; AOX reports
  `MigrationRequired` because its handle is file-backed. Fork migrates its
  source first, then copies the current generation's prefix, so the fork itself
  starts at the current format without rewriting the source's event file.
- Publication is two same-directory renames (generation, then header) without
  a Win32 write-through or a directory fsync on Windows; the best-effort POSIX
  directory sync does not strengthen Windows. A power loss can therefore keep
  the header rename and lose the generation rename. Open, check, and list
  refuse a current header whose declared generation is missing while another
  generation survives, rather than starting an empty log; the surviving source
  stays authoritative and a retry adopts an identical orphan target or refuses
  a conflicting one. A future hardening can publish with a write-through
  primitive. Deletion writes a `deleting` marker first: a partial failure
  leaves the directory hidden and unopenable, and a retry of `delete(id)`
  finishes it.
- A migration reads the valid prefix of its source. A torn old-format tail is
  dropped from the new generation and is not counted in the recovery report;
  fork still refuses a torn tail on a current source, but migrates an older
  source first, so a torn old tail is not refused (see D-30). Unknown rows
  marked `ignorable` pass through a step and satisfy target validation
  unchanged. `SessionEventData::Custom` remains an open, always-skippable
  namespace even when `ignorable` is false (SESS-08), so neither ignorable rows
  nor custom names are evidence of a format version.

Reason: old logs stay readable without a second mutable store or an in-place
rewrite, and destructive cleanup is explicit, age-bounded, and limited to logs
this build can interpret.

## D-36 One closed error taxonomy for every surface

DSH models failures with `HarnessError` (a stable string `code`, message, and
cause) and keeps per-domain closed code lists; persisted codes are treated as an
API compatibility promise. CC formats errors per surface and has no closed code
set. AOX follows DSH's stable-code rule but centralizes one flat enumeration
rather than one union per crate.

- `aox_types::ErrorCode` is a closed set of 109 conditions: configuration,
  session/store, core, approval/queue, agent and tool lifecycle, built-in file
  tools, every LLM provider condition, MCP, and subagents. The wire spelling is
  `SCREAMING_SNAKE_CASE`. `MessageKey` is a parallel closed set of Fluent ids
  (`error-*`) with untranslated English used by SDK/ACP diagnostics and as the
  TUI fallback. One table in `crates/aox-types/src/error.rs` generates both
  enums plus `ALL`, `as_str`, `parse`, `message_key`, and `english`; a test
  checks the released wire order and one-to-one key ownership. Domain-generic
  variants (`CONFIG_ERROR`, `SESSION_ERROR`, `STORE_ERROR`, `LLM_ERROR`,
  `AGENT_ERROR`, `TOOL_ERROR`, `POLICY_ERROR`, `CORE_RUNTIME`) remain as
  fallbacks for failures without a more specific condition.
- Classification happens once, in the layer that understands the condition:
  the Anthropic/OpenAI adapters map HTTP statuses and stream error types,
  built-in tools return their own variants, `StoreError::error_code` (in
  `aox-session`) feeds `aox-api` and `AgentError::Store`, and the ACP/SDK
  adapters put `{code, messageKey, detail}` into
  JSON-RPC error data. Request validation uses `INVALID_INPUT`; malformed
  protocol frames keep the numeric JSON-RPC code and raw text. Routing on a
  message or a code substring is removed: tool-card status, session recovery,
  retry/fallback, and SDK session-exists checks all match enum variants.
- `AoxError` (re-exported as `aox_api::Notice`) holds the code, the key, an
  optional redacted detail, and a non-serialized source. Fields are private and
  deserialization redacts, so a value cannot bypass the constructor's
  `redact_secrets`; `Debug` prints the source as `<source>` rather than its
  payload. The TUI footer, diagnostics, tool cards, and turn-end line
  localize the key; F6 opens an overlay with code, localized message, and
  redacted detail. The codes-to-messages table is `docs/errors.md` (and its
  zh-CN mirror).
- `StoreError::error_code` is the single mapping used by `aox-api`,
  `AgentError::Store`, and the SDK/ACP adapters, so a runtime append or flush
  failure keeps its condition code (`SESSION_BROKEN`, `SESSION_LOCKED`, and so
  on) instead of collapsing to `SESSION_ERROR`. MCP sandbox failure is chosen
  by the transport from the audited helper's stderr marker and carried as an
  implementation-defined `-32003` JSON-RPC code; the client maps that code, not
  message text.
- Persisted shapes stay compatible: `ToolErrorInfo.code` and
  `TurnEndReason::Error::code` remain strings in the log, because a session
  written by another build may contain a code this build does not know.
  Producers can only supply `ErrorCode` through the typed constructors;
  readers parse and fall back instead of failing the session. Existing wire
  values (`LLM_ERROR`, `TOOL_NOT_STARTED`, `APPROVAL_DENIED`, `FILE_*`,
  `MCP_*`, and so on) are unchanged and codes are append-only.
- `ToolErrorInfo.message` is model-visible tool-result text and stays verbatim
  (D-13); the user-visible code is the typed `code`, and a tool card shows the
  localized key plus that message. `AoxError.detail` is the redacted
  diagnostic and never feeds the model.
- Classification boundary: HTTP status codes, `ApiErrorClass` (a retry axis),
  provider/vendor identifiers, classifier signal codes such as `shell.encoded`,
  JSON-RPC numeric codes, and free-text `Blocked` reasons are not application
  codes. Provider conditions become application codes and the provider's own
  wording moves into the redacted detail, unlike DSH where a provider-specific
  code can remain the wire code. The `TurnEndReason::Blocked` reason is status
  text, not a failure code, and stays a string.
- The trade-off against DSH's per-domain unions is a larger single enum and
  one crate that must know every condition name; the benefit is one parse
  function, one stable wire table, and one place for adapters, logs, and TUI to
  agree. The trade-off against CC's per-surface text is losing bespoke
  formatting; the Fluent key is the single presentation source.

Reason: users, logs, SDK/ACP clients, and tests route on one stable identity,
while old logs remain readable and no new string code can enter through the
typed producer APIs.

## D-37 One shared turn view, incremental estimates, and scoped recovery scans

DSH keeps a long-lived `SurfaceManager` per session and projects messages from
it lazily; its agent and frontends read the manager rather than re-reading and
re-folding the log. AOX previously rebuilt a `SurfaceCache`/`SessionView` from
`session.events()` at several points per turn: context assembly, the pre-turn
conversation, the observer, the agent, and the post-turn conversation. F2-11
keeps one API view across turns and passes the turn's events to the agent.

- The core owns one `SessionView` for the lifetime of a session. A turn reads
  `session.events()` once, after context/recall appends, and passes that vector
  to `Agent::run_turn_with_events`. The agent folds one `SurfaceCache` from it;
  the core's view is not folded again. `send_conversation` takes its events and
  message/card snapshots from the view, applying only projection events after
  the registry's sequence to the projection table.
- Direct writes (context messages, session-memory markers, memory recall, and
  inbox splices) update the same view. Inbox events can arrive from another
  thread after a later agent event; they are inserted in sequence order so
  projection catch-up and card rebuilds keep a sorted log. They do not carry
  surface or card changes.
- `SessionView` caches `Arc<Vec<Message>>` keyed by the surface content
  generation and row count, and `Arc<Vec<ToolCardView>>` keyed by the card
  generation and surface content generation. A card-only event reuses the
  message list; a message-only event reuses the card list; `ConversationView`
  carries the Arcs, so subscribers share unchanged history. A replacement
  invalidates both keys and rebuilds the affected list.
- `ContextEstimator` caches one token estimate per surface row by sequence. A
  step only estimates appended rows, and finds the usage anchor with a binary
  search; a replacement (a changed sequence at the splice) rebuilds the cache.
  `context_tokens` no longer clones every message to estimate a request.
- `step_end` scans from the last `StepStart` for its turn and step instead of
  the whole log, so unresolved/started tool-call recovery is bounded by the
  current step rather than the session length.
- The remaining per-turn log read is the one above; session memory and
  `ensure_context` compute from the shared view instead of reading the log
  again. A real `session.events()` read at core start seeds the view. The
  agent's public `run_turn` still reads once for callers that do not have a
  snapshot; the core uses `run_turn_with_events`.
- AOX keeps a disposable view with explicit generation keys rather than DSH's
  manager-owned plan/tail state. The trade-off is that a view-changing event
  still materializes the changed list (AOX has no persistent message vector);
  unchanged lists are shared, and the bench gates one-step estimates at the
  same 5 ms budget as the cached fold.

Reason: a turn's work is linear in the events it appends, not in the session
history, while the log remains the only durable state and old logs stay
readable.

## D-38 A sectioned default prompt with a complete config override

CC composes a system prompt from joined sections (session guidance, memory,
environment, language, output style, MCP instructions, scratchpad, tool-result
rules). DSH registers ordered sections with scoped overrides, variables, dynamic
context snapshots, and complete sections that replace every other section. AOX
keeps the sectioned presentation but a smaller, explicit model:

- `aox_prompt::system_prompt(PromptFacts)` builds the sections identity
  (order 0), operating rules (100), tools (200), tasks (300), safety (400),
  optional constraints (450), and environment (500). Assembly sorts by order
  then name and joins non-empty section text with blank lines. Tool names come
  from the turn's visible schema set, sorted and deduplicated; environment
  carries workspace, platform/arch, shell, and provider/model.
- `[agent].system_prompt` is a complete override: it replaces the whole
  presentation with one `custom` section, matching DSH's complete semantics.
  The embedded subagent path uses an internal `system_prompt_append` for its
  constraints section instead of overriding the default prompt, so a child
  keeps the identity/tool/safety guidance.
- The prompt is rebuilt once per turn from the current tool specs and model, so
  a tool-set or model change naturally changes the header digest (F2-03). The
  requested model is used; a fallback later in the turn changes the request
  header but not the captured prompt until the next turn.
- Not modeled yet: a plugin section registry, scoped shadowing, prompt
  variables, dynamic user-role context snapshots, replacement/retirement
  notices, and a cache-boundary sentinel. Project instructions, rules, memory,
  and MCP instructions remain separate context messages owned by `aox-memory`
  and the core, not system-prompt sections.
- The golden test pins the exact default text and section order; a configured
  override test proves the default guidance is absent. The subagent append test
  pins the constraints placement before environment.

Reason: the model always receives a complete, deterministic operating contract,
while a deployment can replace it explicitly without silently losing the
safety/tool guidance through an additive setting.

## D-39 Runtime context providers refresh one user-role snapshot per turn

CC keeps most environment details in the system prompt and delivers attachments
separately. DSH evaluates ordered `PromptContext` providers per assembly and
materializes them as durable user-role snapshots, logging only changed context.
AOX uses a smaller provider seam with one combined snapshot:

- `aox_prompt::ContextProvider` exposes a stable `name`, an `order`, and a
  `collect(ContextInput)` that returns an optional text fragment. The built-ins
  are the UTC date, the working directory, the provider/model, git status, and
  the carried todo summary. `ContextRegistry` runs them with a wall-clock
  timeout, isolates panics, sorts by order and name, and turns failures into an
  `Unavailable context: name (reason)` line instead of failing the turn.
- The agent refreshes the registry once per turn, before the user prompt, and
  appends at most one `aox.context.runtime` plugin user message. The message is
  durable and model-visible, but the TUI hides `aox.context.*` sources. The
  snapshot is appended only when its text differs from the last one, so a
  static environment does not grow the log every turn. Failures are fail-open
  diagnostics in the snapshot; they do not become error notices.
- Git status runs `git status --porcelain=v1 --branch` with a 1 s child timeout,
  is skipped when the workspace has no `.git`, and is truncated to a compact
  branch/summary. The date is UTC date-only rather than a timestamp so an
  unchanged day does not create a per-minute snapshot. Todos are read from the
  projection before the turn's `TurnStart` clears them.
- The core installs `ContextRegistry::default_environment()`; an embedded
  caller or test can replace it with `Agent::with_context_providers`. Direct
  `Agent::new` users without a registry get no runtime snapshot, so unit tests
  keep their minimal history.
- Not modeled yet: scoped provider shadowing, per-provider `required` and
  suppression, prompt variables, separate snapshots per provider, a provider
  waterfall, and cache-scope metadata. AOX deliberately keeps dynamic context in
  a user-role snapshot rather than the system prompt so the system prompt and
  its digest stay stable for a day/turn.

Reason: the model receives current date, workspace, model, git state, and todos
without a process-spawning provider being able to block or fail a turn, and a
static environment does not inflate the durable history.

## D-40 A byte-stable prompt prefix with provider cache hints

CC marks its static system prompt and tool definitions with Anthropic
`cache_control` blocks and relies on automatic caching for OpenAI-compatible
providers. DSH lets sections carry cache-scope metadata and its adapters emit
the provider-specific cache shape. AOX keeps the cache boundary in the prompt
model and the wire encoding in the adapters:

- `PromptSection` has a `CacheScope` (`Stable` default, `Dynamic`). The builder
  renders sections in order and records `Prompt::cache_boundary`, a byte offset
  at the start of the first dynamic section (after the preceding blank-line
  separator). The standard prompt marks the environment section dynamic, so
  identity, operating rules, tools, tasks, safety, and optional constraints are
  the stable prefix; a complete config override has no dynamic section and no
  boundary. The prompt text is unchanged by the boundary.
- `ModelRequest` carries `cache_boundary`. The Anthropic adapter splits the
  system text into a stable text block with
  `"cache_control": {"type": "ephemeral"}` and a trailing dynamic block without
  it; a single system block is emitted when no boundary is present. Because
  Anthropic caches the prefix up to the breakpoint, the stable system block also
  covers the unchanged tool schemas sent before it. The OpenAI adapter emits no
  extra field; OpenAI prompt caching is automatic and
  `prompt_tokens_details.cached_tokens` / `input_tokens_details.cached_tokens`
  are already parsed into `TokenUsage::cache_read_input_tokens`.
- Cache usage is visible through the usage projection, diagnostics, and the TUI
  usage line (`context_tokens` includes cache reads/creation); the transcript
  does not render token details separately.
- The boundary is derived from section order; a stable section placed after a
  dynamic one is not cached, and the builder does not reorder scopes. AOX has
  one breakpoint, no TTL/`1h` cache option, no per-section cache_scope on the
  wire, no OpenAI `prompt_cache_key`, and no cache-aware compaction. The stable
  prefix is byte-identical across turns; only the dynamic environment and the
  user/assistant messages change.
- Tests pin the boundary and the Anthropic request shape (one cached block plus
  one dynamic block); prompt text golden tests are unchanged by cache metadata.

Reason: providers can reuse the expensive instruction prefix without changing
the prompt content or the session log, while a provider without explicit cache
markers keeps working.

## D-41 Model-free tool-result pruning before an optional summary

CC's microcompaction clears old tool results around a request, and DSH's
tool-result pruner rewrites every over-budget result once a compaction trigger
qualifies; DSH's basic backend then skips summarization when the remeasured
request falls below pressure. AOX ports that observable behavior into the
event-sourced surface:

- Every compaction path (the automatic trigger, an overflow retry, and an
  explicit `CoreHandle::compact()`) first runs `prune_candidates` on the current
  surface. An original `ToolResult` row over 8,192 Unicode code points is
  replaced by a `ToolResultPruned` event that keeps the call id, error flag, and
  error metadata, with 4,096 code points of head, the marker
  `[... tool result middle pruned ...]`, and 1,024 code points of tail.
  Non-text blocks keep their order. The replacement uses
  `SurfaceIntent::replace(seq, seq)` and cites the original event, so the log
  retains the full output and replay reconstructs the pruned surface exactly.
- Tool cards ignore `ToolResultPruned`, so the UI keeps the original output.
- After pruning, the request is remeasured and summarization is skipped when it
  is below `trigger_tokens`; the prune counts as a successful compaction and
  resets the usage anchor. Otherwise the existing plan summary runs over the
  pruned prefix.
- The summary request additionally replaces non-recent tool results with a
  160-character excerpt. That excerpt is never written to the session log; it
  is the CC-style keep-recent rule and is separate from durable pruning.
- Divergences: pruning is textual and deterministic (no semantic middle
  selection); budgets count Unicode code points like DSH; AOX has no
  shadow-price event or separate token meter, so the estimator prices the
  replacement directly; manual compaction runs through the same path instead of
  a separate `/compact` implementation.

Reason: long command output often dominates a session, and removing its middle
can relieve the first trigger without a model call while keeping the complete
record on disk.

## D-42 Post-compaction context rebuild inside the running turn

CC recreates post-compact attachments (recent file contents, plan, plan-mode
instructions, skills, deferred tool and MCP listings, SessionStart hooks) after
clearing its read-file state; DSH's system-prompt service rebuilds instructions
from current sources before the next model attempt, including after overflow
recovery. AOX keeps project context as user-role system-reminder messages, so a
compaction that shadows them needs an explicit rebuild inside the same turn:

- `aox_agent::PostCompactContext` is the agent-side seam. After every successful
  compaction (prune-only or summary) the agent re-runs its `ContextRegistry`
  snapshot (date, cwd, model, git, todo), then asks the seam for messages to
  restore. A message is appended only when its source/text pair is absent from
  the current surface, so visible context is not duplicated.
- The core installs a workspace-backed implementation when the session's
  workspace is trusted. It restores, in order: project instructions, the memory
  index, conditional rules matching paths touched in the session, and the
  current contents of up to five files read or edited in the session whose tool
  result is no longer on the surface (20,000 code points per file, 200,000
  total, with a `[truncated]` marker). Instructions and rules are re-read from
  disk, so edits made during the session are picked up.
- Runtime-context deduplication checks the surface rather than the raw log; a
  shadowed snapshot no longer suppresses a fresh one on the next turn.
- Divergences: AOX has no skills, plan mode, or deferred-tool listings, so the
  CMP-07 "skills"/"plan" items map to project instructions and the todo
  provider; there is no SessionStart hook or transcript reference. File restore
  reads current file contents rather than a cached snapshot and skips paths
  whose non-error tool result is still on the surface.

Reason: compaction must not silently drop the project rules or the files a turn
is working on, and the model's next request in the same turn must still see
them.

## D-43 Session memory gates compaction and survives resume

CC's session-memory compaction reuses the session memory file as the compaction
summary (keeping a recent tail) and falls back to the legacy LLM summary when
the memory is missing or empty; its resumed-session path uses the memory even
when the summarized boundary is unknown. AOX makes the deterministic digest
part of the compaction path:

- `aox_memory::current_session_memory(events)` recomputes the digest from the
  log and returns it only when the latest `session_memory_updated` marker
  carries the same digest. A manual `CoreHandle::compact()` uses that current
  digest as the checkpoint without a model call; on resume the marker is
  replayed from the log, so the first manual compaction in the restarted
  process uses the memory written before the restart.
- Every LLM summary path, in-turn or manual, falls back to the digest when the
  summary request fails (except on cancellation). A
  `session_memory_compaction` Custom event records the digest, bytes, and
  whether it was a fallback.
- The digest omits empty sections and a section whose body exactly repeats an
  earlier one, no longer emits the duplicate "Key results" section, and
  deduplicates repeated workflow commands, errors, and worklog lines while
  preserving first-seen order.
- Divergences: AOX does not track CC's `lastSummarizedMessageId`; currency is
  proven by the digest matching the persisted marker, and the memory is a
  derived projection of the log rather than an independently extracted file.
  There is no separate minimum kept-tail policy for session-memory compaction;
  the normal retained tail and plan still apply.

Reason: session memory was write-only and could not help a resumed or
context-blocked session; using it as a verified deterministic summary removes a
model call and gives compaction a fallback that cannot fail on the provider.

## D-44 Discoverable memory capture through a dedicated tool

CC keeps full memory-save instructions in the main system prompt, lets the main
agent write memory files with its regular Write/Edit tools, and runs a
background extraction fork when a turn did not write memory. AOX keeps the same
model-visible capability but uses one bounded tool and one prompt section:

- When the workspace is trusted, `aox-prompt` adds a stable "memory" section
  before the environment section. It names the absolute `.aox/memory`
  directory, the `memory_write` call shape, the four memory types, the
  check-index-first rule, and the no-secrets rule. An untrusted workspace gets
  neither the section nor the tool.
- `MemoryWriteTool` validates a lowercase file stem, a one-line description
  (200 characters), one of user/feedback/project/reference, and a body of at
  most 8,000 characters; rejects content or descriptions that
  `redact_secrets` changes; writes `<name>.md` with frontmatter atomically; and
  rewrites `MEMORY.md` with one deduplicated line per file. Reusing a name
  updates the file; an identical body under another name is reported as
  already stored instead of duplicated. The directory is capped at 200 files
  and the index at 200 entries with an explicit consolidation error.
- The tool is registered only for trusted workspaces and is not part of the
  read-only subagent registry; child-session config clears the memory prompt.
  The policy allows it outside plan mode (deny and ask rules still win) and
  re-checks the secret scan on content and description.
- Divergences: AOX has no background extraction fork, team memory, or
  automatic memory aging; capture is model-initiated through the tool. The
  memory directory remains writable through write_file/edit_file (CMP-12) for
  manual repair.

Reason: a model that does not know the memory directory exists never uses it;
one bounded tool with server-side validation is easier to instruct and audit
than free-form writes, and the secret scan stays on both paths.

## D-45 Todos persist across turns and are shared by model and TUI

CC's TodoWrite stores the list per session and clears it when every item is
completed; DSH's todo projection feeds both the model's context and the UI. AOX
previously cleared the projection at every `TurnStart`, so a list vanished
between turns, and the TUI had no todo view.

- `TodoProjection` no longer resets on `TurnStart`. A `TodoWrite` whose items
  are all completed clears the stored list (matching `every(completed)`); any
  other write replaces it. The agent's turn-start runtime snapshot and the
  core's projection use the same fold, so the model and UI never disagree.
- The TUI renders a right-hand Plan sidebar from the `todos` projection when it
  is non-empty and the transcript area is at least 72 columns wide; each item
  shows `[ ]`, `[~]`, or `[x]`. Narrower terminals keep the full-width
  transcript, and the sidebar disappears when the list clears.
- The model sees the carried list through the existing `TodoProvider` runtime
  snapshot; because the list now survives turns, it is not re-injected unless
  the text changes or compaction shadowed the earlier snapshot.
- Divergence: AOX has no verification nudge, stale-todo clearing heuristic, or
  per-agent todo files; there is one session-level list. The sidebar does not
  show the approval queue (approval stays modal) or token/status (the header
  shows usage).

Reason: a task list that resets at every turn is useless for multi-turn work,
and one projection feeding both the model and the UI keeps the plan honest.

## D-46 One attachment block set across the TUI, ACP, SDK, and providers

CC accepts image/document attachments and caps media items per request (oldest
first), and DSH keeps rich content blocks in tool results. AOX had the block
types but only the SDK accepted images; ACP rejected them, the TUI had no
attachment path, and both providers flattened tool-result images to text.

- `ContentBlock::Image` carries base64 data or an http(s) URL;
  `ContentBlock::File` is a path reference. The shared policy in
  `aox-types::media` caps an image at 5 MiB of base64 and a request at 20
  images; both providers replace older images with
  `[image omitted: request media limit reached]` instead of dropping them
  silently.
- TUI: composer tokens shaped `@path` that resolve to a file become an image
  block (read, size-checked, base64 encoded) or a file reference; unresolved
  tokens stay text. The limit is 20 attachments per message.
- ACP: `session/prompt` accepts text, image (base64, allowlisted MIME, capped),
  and `resource_link`; a `file://` link becomes a file reference, other links
  stay visible text. At least one non-empty text block is required.
- SDK: `contentBlocks` accepts text, image, and `file` (path plus optional
  MIME) with the same limits and the visible-text rule.
- Providers: Anthropic sends images in tool-result content as native
  `tool_result` image blocks; OpenAI, whose tool messages cannot carry images,
  emits a following user message with the images. Assistant images become an
  explicit `[image omitted from assistant history]` text block instead of being
  dropped. MCP image results become image blocks, and spilling a large tool
  result preserves its non-text blocks.
- Modality: `LlmAdapter::supports_images` gates a turn request before it is
  sent; a text-only adapter fails with `UNSUPPORTED_CONTENT`.
- Divergences: `File` blocks are path references rendered as `[file: path]`,
  not uploaded documents; there is no image offload/store, no audio, and no
  document support. The 20-image cap is fixed rather than provider/model
  specific.

Reason: the same user content should survive whichever frontend submits it, and
every provider should see (or be told about) the attachments the model needs
without silent loss.

## D-47 Model catalog, effort, transport diagnostics, and complete usage

CC resolves model aliases to context/output budgets, maps effort to thinking
budgets, and surfaces provider request IDs; DSH's model catalog carries
context, max tokens, modalities, and reasoning efforts per entry. AOX had a
fixed 1024-token default, provider-only context defaults, no effort, no extra
headers, and discarded summary usage.

- `aox_types::MODEL_CATALOG` lists the Claude 5 family and DSH's DeepSeek
  models with context window, max output, image input, reasoning efforts, and
  default effort. Unknown models use 200,000/8,192. `AgentConfig` tracks
  whether context/output were explicit; when not, the agent resolves limits per
  active model and recomputes them after a fallback switch. An explicit
  override pins the value.
- `[agent].reasoning_effort` (off/low/medium/high/max) is validated at config
  load; unset uses the catalog default. Anthropic maps it to extended-thinking
  `budget_tokens` (capped below max_tokens and omitted when too small);
  OpenAI-compatible requests send `reasoning_effort` (max maps to high).
  Summary requests never reason. SDK `session/new` accepts and normalizes
  `reasoningEffort`.
- `[provider].headers` and `request_timeout_ms` reach both adapters; forbidden
  hop-by-hop headers are rejected. `LlmError` carries the HTTP status and
  `x-request-id`/`request-id`/`x-amzn-requestid`; the message includes the
  request id for the turn-end and diagnostics path. Header values are never
  logged or stored.
- The usage projection now includes the compaction summary call through
  `CompactionEnd.usage`; DeepSeek `prompt_cache_hit_tokens` and
  `prompt_cache_miss_tokens` map to cache-read and input tokens without double
  counting.
- Divergences: no remote model discovery and no per-provider catalog beyond
  the static entries; effort validation is a fixed five-value set; extra
  headers are not part of the request-header digest or session log; the
  fallback output default is 8,192 while catalog entries can exceed it.

Reason: turns should not die at an arbitrary small output cap, a model switch
must not keep the previous model's context budget, and every provider call
should be diagnosable and accounted for.

## D-48 Five attempts, equal-jitter backoff, and provider-routed fallback

CC retries with exponential backoff plus jitter, honors `retry-after`, and can
switch models on overload; DSH routes models per provider and rechecks pressure
on a model switch. AOX used two retries, no jitter, a 32 s cap, and fallback
only within one provider.

- The default is four retries after the first attempt (five provider attempts),
  configurable with `max_retries`. Delays use equal-jitter exponential backoff
  from 500 ms, capped at 30 s; a provider `retry-after` wins and is capped at
  five minutes. The `llm_retry` event records the attempt, code, delay, and
  provider retry-after.
- `[agent].fallback_provider`, `fallback_base_url`, and `fallback_api_key_env`
  add a second route; `provider_adapter` builds a `RoutingAdapter` that
  dispatches on `request.provider`. Primary extra headers are not copied to the
  fallback, and the fallback provider keeps its own credentials and base URL.
- The fallback model's catalog limits and effort are applied before the switch,
  and the request is re-estimated against the destination blocking threshold.
  If it does not fit, the turn gets `CONTEXT_WINDOW_EXCEEDED` and the normal
  overflow compaction runs instead of sending an oversized fallback request.
- A fallback switch updates the request provider and model and records
  `from`/`to` plus `from_provider`/`to_provider` in `model_fallback`; the next
  `RequestHeader` names the new provider. Compaction summary fallback follows
  the same route.
- Tests: delay bounds/provider priority/cap, five-attempt turn, exhausted
  overload fallback, provider switch payload and header, pressure recheck, and
  router dispatch/rejection.
- Divergences: no per-provider retry-policy table; `retry-after` is honored as
  given (up to five minutes) without added jitter; fallback-specific extra
  headers are not configurable.

Reason: transient provider failures should survive normal overload and rate
limits, and an exhausted primary route should be able to continue on another
provider without violating the destination model's context budget.

## D-49 Script-aware token estimates and durable replay state

CC estimates CJK and emoji text separately and keeps provider replay metadata;
DSH's token meter is provider-routed. AOX divided every character by four, so
Chinese sessions compacted roughly four times too late, and it discarded the
provider's finish replay state.

- `estimate_text` counts ASCII code points at four per token and non-ASCII code
  points at one token each; block/message overheads are unchanged. This is
  conservative for accented Latin and emoji but keeps CJK and mixed sessions
  from under-counting. Images and file references stay at 2,000 tokens.
- The agent writes an `AssistantReplayState` event when a provider finish
  carries replay metadata. It is non-surface, stored verbatim, and survives
  JSONL round-trips. It is provider metadata rather than conversation content,
  so it is not redacted, but it must never be treated as a credential store.
- Divergences: there is no provider count-tokens call and no per-provider
  estimator; the heuristic overestimates some non-ASCII text. Replay state is
  preserved for adapters and diagnostics but no current request path consumes
  it yet.

Reason: a localized session must hit its compaction threshold at roughly the
right time, and provider replay metadata should not be lost between a stream
and the persisted log.

## D-50 Declarative lifecycle hooks with strict precedence

CC runs command hooks for tool and session lifecycle events with a timeout and
a JSON/exit-code decision; DSH exposes lifecycle seams. AOX adds a small
registry/executor and wires it at the tool boundary:

- `[[hooks]]` entries select `pre_tool_use` or `post_tool_use` with an exact
  tool name, a `prefix*` pattern, or `*`; each has a PowerShell command and a
  timeout (default 10 s, capped at 60 s). Hooks come from the same trusted
  config sources as the rest of the session; an untrusted project config is not
  loaded, so it cannot contribute hooks.
- A hook receives a bounded JSON payload on stdin and may answer with a JSON
  `decision` (`allow`, `ask`, `deny`) and `reason`; exit code 2 denies with
  stderr, exit 0 with no decision is advisory, and malformed output, other
  non-zero exits, and timeouts are warnings. stdout is capped at 64 KiB and
  stderr at 8 KiB.
- Precedence is fixed: a policy deny always wins; a hook deny short-circuits
  before approval; a hook ask upgrades a policy allow to an approval request; a
  hook allow is recorded but cannot remove a policy deny or an ask. Post-tool
  hooks are advisory and never change the result.
- Every run records a non-surface `hook_result` Custom event with the hook
  index, decision, reason, warning, and elapsed time; Custom payloads are
  redacted. Hook commands run unsandboxed, like user shell commands.
- Divergences: no prompt/session lifecycle hooks, no hook-provided context
  injection, and no parallel execution within one event; a hook failure is
  fail-open by design.

Reason: users need deterministic local policy checks around tool calls without
letting a hook silently weaken a deny or an approval requirement.

## D-51 SKILL.md discovery with a catalog-only prompt and on-demand body

CC discovers `SKILL.md` directories from user and project roots, keeps only
name/description in the prompt, and loads the body through a Skill tool; DSH
ships skill packages. AOX adds a bounded version:

- Roots are `~/.config/aox/skills` (user) and `<workspace>/.aox/skills`
  (project, only when trusted). Each immediate directory with a `SKILL.md` is a
  candidate; frontmatter must provide a non-empty `name` and `description`, and
  invalid entries are skipped. At most 64 skills, descriptions of 200
  characters, an 8 KiB catalog, and a 32 KiB body with a `[truncated]` marker.
- The prompt gets a stable "skills" section listing name and description and
  instructing the model to call the `skill` tool; the body is not in the
  prompt. The tool is registered only when the catalog is non-empty and
  returns the body without frontmatter; an unknown name is an argument error.
- A project skill overrides a user skill with the same name. User skills are
  machine-level and available even in an untrusted workspace; project skills
  require trust. The catalog is captured when the agent is created, so a skill
  added mid-session needs a new session; the tool re-discovers on each call, so
  an edited body is current.
- Divergences: no forked/inline execution modes, allowed-tools frontmatter,
  argument substitution, shell preludes, bundled skills, plugin-provided
  skills, or MCP skills; a skill is instructions returned to the model rather
  than a separate run.

Reason: progressive disclosure keeps the prompt small while making
project-specific procedures discoverable on demand.

## D-52 A bounded slash-command registry over built-ins and prompt files

CC registers three command kinds (prompt, local, local-jsx) from seven sources,
with aliases, availability and feature flags, frontmatter-driven tools/model/
context, embedded shell execution, per-command hooks, and plugin or MCP prompts
as first-class sources. AOX keeps a smaller registry in the TUI:

- Built-ins are `new`, `sessions`, `settings`, `model`, `permissions`,
  `diagnostics`, `plugin`, `compact`, `help`, `cancel`, and `quit`. They map to
  existing TUI actions (panels, session switch, compaction request, cancellation).
- Prompt commands are markdown files in `~/.config/aox/commands` and, only when
  the workspace is trusted, `<workspace>/.aox/commands`. The file stem is the
  command name; the optional `description:` frontmatter or the first non-empty
  body line is the palette label; the body is sent as an ordinary user message.
  `$ARGUMENTS` is replaced, and arguments are appended on a new paragraph when
  the body has no placeholder. Limits: 64 commands, 200 description characters,
  and a 32 KiB body with a `[truncated]` marker.
- The composer parses `/name args` before attachments and submission. A built-in
  ignores its arguments; an unknown name produces an `InvalidInput` notice and
  sends nothing. The Ctrl+K palette lists registry commands (`/name` labels)
  with the existing filter, and selecting one runs the same path. Names match
  case-insensitively; built-ins win over file commands, and the first
  registration wins for later plugin or MCP contributions through
  `CommandRegistry::push`.
- Divergences: no local-jsx commands, aliases, availability or hidden flags,
  argument hints, per-command model/tools/context/hooks frontmatter, embedded
  shell, forked prompt execution, or command queue priority. Plugin and MCP
  prompts can contribute through `CommandRegistry::push` once F4-05 and F4-09
  exist; until then only built-ins and markdown files populate the registry.

Reason: slash commands are a frontend concern; running them through existing
TUI actions avoids a second dispatch path, and untrusted project files cannot
define commands without workspace trust.

## D-53 Read-only agent presets selected through the task tool

CC loads agent definitions from managed, user, project, and plugin markdown into
typed definitions with model, tools/disallowedTools, permissionMode, maxTurns,
skills, MCP servers, hooks, memory, and isolation, and AgentTool forks into
several execution paths. AOX keeps a bounded read-only variant:

- `aox-subagent::AgentCatalog` starts with built-in `explore`, `review`, and
  `plan` presets and merges `~/.config/aox/agents/*.md` plus trusted
  `<workspace>/.aox/agents/*.md`; user and project presets override built-ins of
  the same name. Frontmatter has a required `description` and optional `name`
  (defaulting to the file stem), `tools`, `disallowed_tools`, `model`, `mode`,
  and `max_steps`; the body is the role prompt. Limits: 32 presets, 32-character
  names, 200-character descriptions, 16 KiB prompts, 32 tools, and 32 steps.
- `task` accepts `agent` (default `explore`) and reports the chosen preset in
  its result metadata. The tool description lists the catalog so the model can
  choose; an unknown name is an argument error.
- Children still receive only the read-only builtins. A preset can narrow that
  set; unknown allow entries (including `shell`, `write_file`, or `task`) are
  ignored, and a preset can never add a tool. A preset may choose a model
  (switching limits to that model's catalog defaults), tighten the permission
  mode, and lower the child step cap. The fixed read-only instructions always
  follow the preset prompt, so a preset cannot lift the child above read-only.
- Divergences: no forked/inline execution, skills, MCP servers, hooks, memory,
  isolation, per-agent colors, plugin loading, or TUI preset manager.
  `AgentCatalog::push` is the seam for plugin agents in F4-05.

Reason: named presets make delegation predictable without letting repository
content grant a child more capability than the parent.

## D-54 Plugin manifest v2 contribution references

CC plugins contribute commands, skills, agents, hooks, output styles, MCP
servers, and LSP servers through a broad marketplace manifest; component paths
may also come from conventional directories, and plugin names are namespaced.
AOX adds a smaller data-only contribution layer:

- `schema_version: 2` requires `api_version` (currently `1`). A manifest may
  target an older API; one above `PLUGIN_API_VERSION` is rejected with a typed
  `IncompatibleApi` error. Version 1 keeps its implicit API 1 and remains valid,
  but cannot carry contribution capabilities or references.
- `entrypoint` is now optional. It is still required when `tools`, `resources`,
  or `instructions` are declared; a contribution-only plugin has no process.
- `contributions` holds arrays of relative references: `commands` (`*.md`),
  `skills` (directories containing `SKILL.md`), `agents` (`*.md`), `hooks`
  (`*.json`), `lsp` (`*.json`), and `prompt_sections` (`*.md`). Each kind is
  capped at 64 references, 192 total, with 512-byte traversal-free paths.
  Prompt sections are loaded as text with an 8 KiB per-file and 32 KiB total
  bound.
- Every reference kind needs its matching capability and vice versa. Grants add
  the same six surfaces, default off, and `enable` rejects a grant broader than
  the manifest. `TrustedPlugin` accessors return only granted paths or text, so
  an ungranted contribution is invisible.
- The canonical manifest serialization skips the new fields when absent, so the
  manifest digest of an unchanged v1 plugin is stable. The tree digest already
  covers every file, so editing a contributed command or prompt fails the next
  load with `Untrusted`.
- Divergences: no marketplace, inline command content, plugin namespacing,
  output styles, channels, userConfig, dependency resolution, or automatic
  prompt injection. Consumers for commands, skills, agents, hooks, and LSP
  remain deferred; F4-05 defines and validates the refs and grants only.

Reason: contribution files remain data bound by the install decision, and a
plugin cannot expose a surface it neither declared nor was granted.

## D-55 Plugin and MCP panel with a digest-bound lifecycle

CC ships a large `/plugin` UI with marketplaces, per-component toggles, install
scopes, updates, and policy gates. AOX exposes a bounded product surface over
the data-only registry:

- `aox-api` adds `PluginView`, `PluginSurfaceView`, `PluginContributionView`,
  and `McpServerView`. Plugin views contain the id, name, version, enabled and
  digest state, declared surfaces, current grant, contribution counts, and a
  redacted/truncated error. Environment values and entrypoint paths never enter
  a view.
- `plugin_views_in` re-hashes every installed plugin through
  `PluginRegistry::verify`, so a digest failure is reported per row rather than
  failing the whole list. `install_plugin_in`, `enable_plugin_in`,
  `disable_plugin_in`, and `uninstall_plugin_in` wrap the registry for the TUI;
  default-registry variants serve the product binary. Enabling grants every
  surface the manifest declares, but an unsandboxed plugin still requires an
  explicit grant with `allow_unsandboxed`.
- `/plugin` opens a TUI panel instead of diagnostics: rows show enabled state,
  digest state, and whether an executable exists; the selected row shows the
  declared and granted surfaces and contribution counts. An inline manifest
  path installs with Enter (`i` starts the field), and `e`/`d`/`u`/`r` enable,
  disable, uninstall, and refresh. Installed plugins stay disabled until
  enabled. MCP servers from `DiagnosticsView.mcp_servers` are listed with
  connection, tool count, sandbox, and a bounded redacted error.
- Activation remains shared: `CoreSettings::from_config` calls
  `append_enabled_plugin_servers` for TUI, ACP, and SDK, so every frontend
  starts the same enabled MCP-backed plugins and applies the same policy.
- Divergences: no marketplace, signature, update/rollback path, project scope,
  per-surface grant editor (the TUI grants all declared surfaces; the API
  accepts an explicit `PluginGrant`), live MCP refresh, or contribution
  consumption yet. Command, skill, agent, hook, LSP, and prompt-section
  consumers remain deferred.

Reason: the product surface is a view over the same fail-closed registry, so
installing or enabling from the TUI cannot bypass digest or grant checks.

## D-56 A read-only LSP seam with a standard stdio provider

CC's LSP client speaks JSON-RPC to plugin-provided servers, exposes nine
operations, syncs edited documents back with didChange/didSave, filters
gitignored locations, restarts crashed servers, and feeds diagnostics into the
conversation. DSH keeps LSP behind its subprocess/provider seams. AOX adds a
smaller read-only slice:

- New `aox-lsp` crate. `LspProvider` is the seam: a blocking query interface
  for definition, references, implementation, and hover. `LspManager` routes a
  file by lowercase extension to the first configured server and lazily starts
  one stdio server per configuration.
- The stdio provider speaks Content-Length framed JSON-RPC with an 8 MiB
  message cap, answers server-initiated requests (`workspace/configuration`,
  `workspace/workspaceFolders`, registration/progress) so servers cannot hang,
  ignores notifications, and uses null stderr. Startup and requests default to
  15 s, clamped to 1-120 s; a timeout or closed channel marks the server failed
  and later queries return that error. Drop sends `shutdown`/`exit` and then
  kills the child.
- Files are opened with didOpen; a changed file is resent in full through
  didChange before the next query. That is document synchronization, not a
  filesystem write: the tool never edits, formats, renames, or saves. Files are
  capped at 10 MB and must be valid UTF-8. Input uses 1-based line and 1-based
  Unicode-scalar offsets, converted to UTF-16 LSP positions.
- The `lsp` tool is registered only when `[lsp] enabled = true` and at least one
  server is configured. Server settings are trusted config:
  `command`, `args`, `env`, `extensions` (extension to language id), `root`,
  and `request_timeout_ms`. Results are relative paths with 1-based
  line:character, capped at 100 locations; hover text is capped at 8,000
  characters. Failures become tool-result errors rather than failing the turn.
- Divergences: no document/workspace symbols, call hierarchy, diagnostics,
  retries or restarts, multiple servers per extension with priority, didSave,
  gitignore filtering, dynamic capability registration, plugin-provided LSP
  servers, or a TUI status panel. Only the four navigation operations exist.

Reason: navigation is the highest-value read-only LSP surface; keeping it
behind a provider seam makes a remote or richer provider possible without
changing the model-visible schema.

## D-57 Streamable HTTP MCP with bearer auth, retries, and list_changed

CC supports eight MCP transports plus a full OAuth client (discovery, dynamic
client registration, PKCE, refresh, step-up, revocation) and a five-attempt UI
reconnect loop. DSH runs its LSP/MCP hosts through the subprocess seam. AOX adds
the remote subset needed for a product session:

- `ServerConfig` accepts either a stdio `command` or an HTTP `url`, never both.
  HTTP config adds `headers`, `auth_token_env`, `max_retries` (0-5), and
  `retry_backoff_ms`; URL credentials, non-http(s) schemes, redirects, stdio
  fields, and oversized/control-character headers are rejected. Header values
  and the resolved token are omitted from `Debug`.
- The Streamable HTTP transport POSTs one JSON-RPC object per request with
  `Accept: application/json, text/event-stream`, `MCP-Protocol-Version`, an
  optional `Mcp-Session-Id`, configured headers, and an optional
  `Authorization: Bearer` token read from `auth_token_env`. JSON, JSON arrays,
  SSE POST responses, and 202/204 acknowledgements are accepted. Session ids
  are captured and replayed. Responses are bounded to 16 MiB; errors keep an
  8 KiB redacted body.
- 401/403 is a typed `McpError::Auth` with the new `MCP_AUTH` code and a
  sanitized `WWW-Authenticate` summary. A 404 after a session id is reported as
  session expiry. No interactive OAuth flow exists: the token is supplied by
  the environment.
- Safe requests (`initialize`, list, `ping`) retry network errors, 502-504, and
  connect failures with exponential backoff; tool calls never retry, so a
  duplicate side effect is impossible. A failed server stays failed until a new
  session or manager.
- After initialize, the transport opens a GET SSE stream when the server
  supplies a session. It reconnects with 1-30 s backoff, ignores 404/405 as "no
  stream", forwards notifications, and answers nothing on that channel.
  `notifications/tools/list_changed` triggers the manager to rebuild its tool
  list and swap one `ToolSnapshot` under a lock, so readers never see a partial
  update. Failed servers keep their previous status.
- WebSocket servers use `ws://`/`wss://` in the same `url` field. The transport
  sends/receives one JSON-RPC message per text/binary frame, answers pings,
  honors configured headers and the bearer environment variable, bounds
  messages, and closes on a close frame. Sends and close are time-bounded so a
  peer that stops reading cannot pin the connection task. A failed handshake
  is a typed network failure; there is no replay buffer.
- HTTP response bodies are consumed in chunks and abort at the 16 MiB/8 KiB
  limits instead of buffering the whole body first. The GET SSE parser accepts
  `
`, `
`, and bare `
` separators, bounds pending bytes, uses a bounded
  queue for backpressure, and coalesces `tools/list_changed` refreshes.
- Bearer tokens and `Authorization`/`Proxy-Authorization`/`Cookie` headers
  require `https`/`wss` except for loopback hosts; plaintext remains usable for
  localhost development without credentials.
- Divergences: no SSE-only variant, no OAuth browser flow, discovery,
  registration, refresh, or revocation; only tool list changes are consumed
  (resources and prompts are refreshed by F4-09); the manager snapshot changes,
  but an already-created agent's tool registry is not hot-swapped, so the model
  sees the new set on a new session; there is no session DELETE on close.

Reason: remote MCP is useful with explicit token auth and bounded retry, while
an interactive OAuth implementation would add a credential custody surface that
must be audited separately.

## D-58 MCP prompt and resource fidelity

CC exposes MCP prompts as slash commands, prefetches resources with
`list_changed` invalidation, and preserves attachments through its MCP output
storage. AOX keeps MCP prompts and resources model-facing:

- `PromptInfo` now carries `arguments` (`name`, `description`, `required`). A
  per-server `mcp__<server>__prompt` tool supports `action: list` (names,
  required-argument markers, descriptions) and `action: get` (`name` plus an
  `arguments` object). The returned prompt is rendered as role-tagged content
  blocks, and image content keeps its `Image` block.
- The resource list tool also asks for `resources/templates/list` and prints
  templated URIs with a `[template]` marker. `read_resource` converts contents
  to content blocks: text includes the URI and MIME type; an image blob inside
  the 5 MiB base64 cap becomes an `Image` block; any other blob is an explicit
  `[resource ... omitted: mime=...; binary content is not attached; N base64
  bytes]` text. Audio content is explicitly marked omitted with MIME and size.
  Empty contents produce an explicit message. No content disappears silently.
- A per-resource `mcp__<server>__resource_subscription` tool subscribes or
  unsubscribes by URI. The client also exposes
  `notifications/resources/updated` URIs through
  `McpClient::subscribe_resource_updated`.
- `prompts/list`, `resources/list`, and `resources/templates/list` remain
  bounded (100 results per request, no template pagination) and use the normal
  tool timeout.
- Divergences: MCP prompts are not slash commands in the TUI, prompt/resource
  list changes do not auto-refresh a cached catalog (both are queried on
  demand), subscription update notifications are not injected into the
  conversation, audio is not supported, non-image blobs are not spilled to
  artifacts, and template listing is a single page.

Reason: prompt and resource payloads stay lossless where the model can consume
them, and anything unsupported is visibly rejected with its MIME type and size
instead of being silently dropped.

## D-59 Digest-bound approval for configured MCP servers

CC requires project MCP servers to be approved and re-prompts when their
definition changes, while plugin-provided servers are bound by the plugin's
install record. AOX applies one digest gate to configured servers:

- Every server built from `[mcp]` config sets `requires_approval`. Plugin
  servers do not, because enabling a plugin already records a grant and the
  plugin digest covers its entrypoint, manifest, and tree.
- The user-level store is `~/.config/aox/mcp-approvals.json`. Records are
  workspace-scoped (canonical path, lowercased on Windows) and keyed by a
  SHA-256 of workspace plus server name, so server names cannot collide across
  projects. The stored value is the approval digest; environment values and
  header values never enter the file.
- The digest covers command, URL, args, env, headers, cwd, sandbox, enabled
  surfaces, and the auth-token environment variable name (not its value, so
  token rotation does not re-prompt).
- `open_local` partitions configured servers before starting MCP. A server with
  no record or a different digest is removed and appears in
  `DiagnosticsView.pending_mcp` with its digest and reason. A missing or corrupt
  store fails closed (pending), never open.
- The TUI `/plugin` panel lists pending servers under MCP and `a` approves the
  first pending digest through the same default store; the tools become
  available in the next session because the running agent tool registry is
  built at startup.
- Divergences: approval is required for all configured servers, not only
  project or remote ones, because the runtime settings do not retain config
  provenance; there is no interactive pre-start prompt when a server is first
  added (the panel shows it after startup); approval is not a signature and
  does not defend against same-user replacement of the approval file; there is
  no marketplace, update, rollback, or publisher identity.

Reason: a project or remote definition must not grant itself execution or
network access merely because the workspace was trusted earlier. Binding to the
full authority digest means any change is visible and re-approved.

## D-60 Scoped subagent writes, configurable limits, and a provider registry

CC agents can declare tool allowlists, permission modes, maxTurns, models, and
MCP servers, and AgentTool forks into several providers. AOX extends presets
without giving a child an approval channel:

- A preset may set `write: true` and `shell: <prefix list>`. The child then
  registers `write_file`/`edit_file` and/or `shell` on top of the read-only
  builtins, and `tools`/`disallowed_tools` still narrow the final set. A shell
  tool exists only when at least one prefix is present.
- The child has no approval gate. Its policy rules allow write tools only when
  they survived the preset, and allow `shell(<prefix>:*)` only for each declared
  prefix. Policy deny, protected paths, compound-command rejection, and the
  workspace path boundary still apply. Asks fail closed. The parent `task`
  call is itself approval-gated, so approving it covers the preset's declared
  scope; there is no second prompt inside the child.
- Shell prefixes reject compound separators and `*`; they are exact command
  prefixes. A child with writes or shell runs with
  `SandboxMode::WorkspaceWrite`.
- `[subagent]` adds `enabled`, `max_depth` (clamped 1-4), `max_active` (1-16),
  `model`, and `prompt`. The model applies when a preset does not override it;
  the prompt is appended after the preset prompt and before the fixed scope
  instructions. `enabled = false` omits the `task` tool.
- `SubagentProviderRegistry` maps names to providers. `task.provider` selects
  one and defaults to `in-process`; unknown names are argument errors.
  `TaskTool::with_registry` is the embedding seam.
- Divergences: depth above one has no practical effect yet because children
  have no `task` tool; there is no network or command-argument scoping beyond
  exact prefixes; no fork/continue/resume (F5-02); the parent approval is the
  only approval event.

Reason: a delegated write must be authorized before it happens. Binding the
scope into the preset and the parent task approval keeps the child free of an
interactive gate while still preventing it from acquiring tools the preset did
not declare.

## D-61 Durable child catalog, cold resume, fork, and agent tools

CC keeps sidechain transcripts and exposes AgentTool resume plus SendMessage,
TaskOutput, and TaskStop for running or background agents. AOX adds the durable
subset:

- Every child session records `aox.subagent` Custom metadata with the preset
  name and, at launch, the child name. Custom events are non-surface and do not
  enter model context.
- `ChildFactory::resume` reopens a child session for another turn. It verifies
  the header belongs to this parent (a fork's parent must itself be a root
  child), then rebuilds the same preset, tools, policy, model, and prompt.
  A fork uses `SessionStore::fork` and gets a new session id; a plain resume
  keeps the id. A session with an open turn gets a closing TurnEnd before the
  new turn; the store's own recovery normally writes `Interrupted` first.
- `ChildFactory::catalog` scans up to 64 durable children for the parent,
  including forks whose parent is a known root child, and rebuilds name, prompt,
  status, output, usage, and tool count from the log. The provider seeds its
  task registry from this catalog, so a restart shows prior children and their
  status; an unfinished turn is reported as aborted.
- Model tools: `list_agents` (durable catalog), `wait_agent` (polls the registry
  until a non-running status or 120 s), `interrupt_agent` (cancels a running
  child), and `send_message` (resumes an idle child with a new user turn, or
  forks it first). `send_message` to a running child is rejected rather than
  queued. Background completions still deliver exactly one parent notification
  per run.
- The provider's `continue_session` is a trait method with a default
  unsupported error; a remote provider can implement the same contract.

Divergences: children are one-shot turns, not long-lived teammates; there is no
message queue into a running child, no parent/child mailbox, no streaming task
output, and no cross-process provider. `wait_agent` polls at 100 ms, and the
catalog is capped at 64 children.

Reason: durable session logs already contain the child record. Rebuilding the
catalog from the log keeps the session log as the only source of truth and
makes follow-up possible after a crash without a second mutable catalog.

## D-62 Shared team board, dependency graph, and mailbox

CC's teams use task files, a mailbox, and spawn protocols; DSH composes plugins
around shared services. AOX adds a small in-process board:

- New `aox-team` crate. A task has an id, subject, optional description,
  `pending`/`in_progress`/`completed` status, owner, dependencies, and a
  monotonic version. Claims and completions require the caller's expected
  version (compare-and-swap), so two agents racing on one claim cannot both win.
  Only the owner may complete or release a task, and a claim requires every
  dependency to be completed.
- Tasks can be added with existing dependencies; `set_dependencies` edits a
  pending, unowned task and rejects cycles. Each board is capped at 256 tasks and
  each task at 32 dependencies.
- The mailbox is a bounded list of messages with sender, recipient, body, and a
  read flag. Delivery is per-owner; `mark_read` rejects messages for another
  agent. `inbox` + `projection` give the per-owner unread counts.
- One `team` tool exposes list/add/set_dependencies/claim/complete/release/
  send/inbox/read. The parent registers it with owner `parent`; every child
  registers it with its session id, so multiple children share one board and
  mailbox through the same `TeamHandle`. The tool is allowlisted by default in
  parent and child policy because it touches only local coordination state.
- `BoardProjection` is a serializable snapshot for a future UI; the current TUI
  has no board panel.
- Divergences: the board is in-memory per core session and is not rebuilt from
  the session log; `release`/`set_dependencies` are AOX extras; there is no
  file-based team directory, spawn/teardown protocol, or cross-process
  coordination. Mailbox delivery is pull-based and not injected as a turn.

Reason: CAS plus owner checks are the minimum needed to prevent duplicated
work; keeping coordination state out of the message log avoids a second
model-visible store.

## D-63 ACP/SDK parity for images, modes, and one-shot queries

The adapters had drifted from what they accepted: ACP parsed image and
file-link prompt blocks but advertised `image: false` and
`embeddedContext: false`, rejected every configuration request, and the SDK
returned METHOD_NOT_FOUND for `session/query`. AOX corrects the observable
contract:

- ACP `initialize` now advertises `image: true` and `embeddedContext: true`,
  matching `session/prompt` validation. Audio stays false, and HTTP/SSE MCP
  stays false because ACP-supplied servers are still absolute stdio commands.
- `session/new` and `session/resume` return `modes` with the current mode and
  the five permission modes. `session/set_mode` and
  `session/set_config_option` (with `modeId` or `value`) apply a parsed
  permission mode through `CoreHandle::set_permission_mode`. Unknown modes and
  unknown sessions are explicit errors.
- SDK `session/query` submits the same content blocks as `session/prompt`,
  waits for idle, then returns the last assistant message as a text content
  block. It uses the same session creation/workspace checks; failures are
  normal JSON-RPC errors.
- SDK still streams every session event, including Plugin user messages that
  carry subagent task notifications, through `session.event`.
- ACP emits `user_message_chunk` for injected user messages (steering/queued
  input) and `agent_message_chunk` for `aox.subagent` messages, so subagent
  notifications reach an ACP client. The prompt message itself is suppressed to
  avoid echoing the client's own request; initial history is not replayed.
  Internal `aox.context.*` and other plugin-authored rows are never exposed as
  agent output.
- ACP reads inbound frames incrementally and fails closed above 16 MiB; the
  old `read_until` could allocate the entire line first.
- Divergences: neither adapter implements `ask_user`; SDK
  `session/working-directory/set` remains an explicit METHOD_NOT_FOUND because
  a live core's workspace is immutable. ACP `loadSession` stays false (it
  exposes list/resume rather than session/load).

Reason: capabilities must describe what the adapter actually enforces. Where a
feature does not exist, the method returns a typed error instead of accepting a
field that has no effect.

## D-64 Terminal attention notifications

CC can raise terminal attention for approvals and background completions. AOX
adds a small configurable notifier:

- `[ui] notifications` is `off`, `bell`, `osc`, `title`, or `all` (default
  `bell`). `bell` writes BEL; `osc` writes OSC 9 (`ESC ] 9 ; message BEL`);
  `title` sets the window title (`ESC ] 0 ; message BEL`); `all` writes all
  three.
- Messages are stripped of control characters and capped at 120 characters, so
  a task or approval string cannot inject its own escape sequence.
- The TUI emits a notification when an approval first appears and when a new
  `aox.subagent` Plugin message enters the transcript. The first transcript
  snapshot primes the seen-message set, so resuming a session does not replay
  notifications for old task completions.
- Attention sequences are written between renders; the terminal is restored on
  every exit path as before.
- Divergences: no focus/window-state detection, desktop toast, sound selection,
  or per-event masking. Task notifications are still reconstructed from the
  session log as Plugin messages; the core's durable inbox replay remains the
  recovery path for notifications that arrived while the process was down.

Reason: terminal attention must be opt-out and injection-free; a single
sanitized escape sequence covers bell-only terminals and richer terminals
without an OS-specific integration.

## D-65 Editable settings and persisted user configuration

The settings panel was read-only and locale was the only runtime switch. AOX
adds an editor over the user config:

- `aox_config::update_user_config` rewrites selected keys in
  `~/.config/aox/config.toml`: provider name/model, `api_key_env`, permission
  mode, locale, and notification mode. Unknown keys and their values are
  preserved; comments and original formatting are not. The file is replaced
  atomically.
- The TUI settings panel selects provider, model, API-key environment variable,
  and permission mode with Up/Down, edits with Enter, saves with Enter, and
  cancels with Esc. `l` still toggles locale and now persists it; `r` revokes
  workspace trust through the same trust store used at launch. A successful
  edit shows a notice.
- Permission mode applies to the running core immediately and is reflected in
  diagnostics. Provider/model/key changes are written for the next session;
  the running agent is not reconfigured.
- Diagnostics carries the API-key variable name (never its value) for display.
- Divergences: no first-run wizard, provider reachability test, secret storage,
  comment-preserving TOML edit, live provider swap, theme editor, or project
  config editing. Saving rewrites the user file semantically, not byte-for-byte.

Reason: editing must remain an explicit user action over the same typed config
the loader already reads; refusing to mutate a live provider adapter avoids a
half-switched core.

## D-66 Editable queue panel

The TUI exposed only a queued-input count. AOX adds a queue panel over the
existing inbox projections:

- Ctrl+U opens the panel. It lists next-turn entries first, then next-step
  entries, with the target tag and full text.
- Up/Down select; `e` edits the selected text and writes it back with
  `edit_queued`; `d` removes it; `s` removes it and steers the same text into
  the running turn. `QueueChanged` events refresh the panel while it is open.
  Esc closes, Ctrl+C cancels the turn and closes.
- Edits, removals, and steering are durable through the existing inbox/session
  log; the panel holds only a snapshot for rendering.
- Divergences: approvals are still one at a time because the agent pipeline
  serializes them; there is no approval queue or per-entry target toggle, and
  the panel does not show a separate sidebar.

Reason: the queue already exists as an authoritative projection; the panel is a
thin editor over the same `CoreHandle` queue commands instead of a second
message store.

## D-67 Managed policy layer

AOX adds an organization-controlled policy above the existing rule sources:

- `aox_config::ManagedPolicy` reads `AOX_POLICY_FILE` or
  `%PROGRAMDATA%\AOX\policy.toml`; missing files are an empty policy, and a
  parse error fails core startup. `load_managed_policy_file` is the typed
  entry point used by tests and the schema artifact.
- Managed rules use the existing rule parser and `PermissionRuleSource::Policy`
  (priority 6). Deny is evaluated before every allow, so a user or project
  allow cannot override it. Ask requires approval outside bypass mode.
- Diagnostics reports the resolved source path (or `none`) and rule count. The
  TUI diagnostics panel reloads with `r`.
- Reload is explicit and safe: a valid file replaces only `Policy` rules; a
  parse/I/O failure keeps the old rules. If a turn is running, the replacement
  applies at its next boundary rather than during a tool call.
- Schema artifact: `docs/schemas/managed-policy.schema.json`.
- Divergences: no policy signature/authenticity check, automatic filesystem
  watcher, per-rule origin labels, or Unix default path (use
  `AOX_POLICY_FILE`). The policy cannot grant tools.

Reason: an effective managed layer must be able to deny without a competing
allow winning, and reload must never change authorization mid-tool-call.

## D-68 Transcript and diff depth

The transcript rendered assistant text as plain paragraphs and diffs as a
flat 20-line excerpt. AOX adds:

- A bounded markdown renderer (`aox-tui/src/markdown.rs`) for headings, lists,
  blockquotes, horizontal rules, fenced code, inline bold/italic/code, and tab
  expansion. Unsupported syntax stays literal; fenced code is never processed
  inline. Markdown applies to assistant text and the live stream only.
- Diffs carry optional old/new line numbers computed next to the hunk. The TUI
  shows one gutter number, marks additions/removals with `+`/`-`, and caps the
  excerpt at 20 lines. Ctrl+E expands all diffs to the stored 200-line bound;
  the card reports whether more lines exist or the stored diff is truncated.
- Error details remain the F6 surface with code, localized condition, and raw
  detail; tool-card errors show both condition and code.
- `Theme::{Dark, Light, Mono}` is selected from `NO_COLOR` (wins) or
  `AOX_THEME=light|mono`; it is applied once at the buffer boundary so every
  widget honors it. Modifiers and textual status remain when color is removed.
- Terminals below 40x12 render a stable minimum-size notice instead of a
  clipped layout. Roles, statuses, and diff signs are textual, so meaning does
  not depend on color.

- Divergences: no full CommonMark (tables, reference links, nested emphasis),
  no syntax highlighting, no per-card diff expansion (Ctrl+E is global), and
  the light theme is a contrast mapping rather than a color palette editor.

Reason: the transcript must stay readable and bounded on an 80x24 terminal
without adding a second content store or a heavy rendering dependency.

## D-69 Multi-session host and read-only client

Switching sessions used to shut down the current core, so any running turn was
cancelled. AOX now separates a session from the screen:

- `SessionHost` parks the whole `App` (messages, composer draft, scroll state,
  event receiver, and its `CoreHandle`). Switching does not send `Shutdown`;
  the parked core keeps running and its broadcast events queue. Returning
  drains those events, whose cumulative `Conversation` snapshots restore the
  current view. `App::drop` shuts the core down, including parked apps when the
  host is dropped at quit.
- `CoreHandle::open_local_read_only` opens an existing session with
  `Access::Read`: no writer lock and no recovery append. The session wrapper
  hides its directory and appender from the core, so startup context, session
  memory, and recovery maintenance cannot write. Submit, steer, queue edits,
  compaction, and cancellation are rejected or no-ops; MCP, LSP, and subagents
  are not started because no turn can start. The picker also refuses new, fork,
  and prune actions. Diagnostics and the TUI header mark it read-only.
- `aox --read-only` selects this mode; it requires an existing session and is
  rejected for `--session` ids that do not exist. The TUI picker is the normal
  way to choose the session first.

- Divergences: read-only is a launch mode rather than a per-session picker
  toggle; parked sessions do not surface terminal notifications or approval
  prompts until switched back; there is no host-size cap or hibernation; and
  the future GUI consumes the same API but is not implemented in P6.

Reason: keeping the owning `App` alive is the only way to preserve both the
core thread and its screen state without a second message store, while an
explicit read-only seam gives a future client a lock-free view.

## D-70 Diagnostics trace, metrics, and export

The TUI exposed only static configuration and the session log. AOX adds an
incident-oriented surface without a second durable message store:

- `aox_api::TraceSink` appends JSONL when `AOX_DIAGNOSTICS_FILE` is set. A
  relative path resolves under the session directory; an unwritable file
  disables tracing. Explicit span guards cover the core loop and each turn;
  tool/approval/turn-end events carry names, booleans, status, error codes, and
  durations only. No prompt, tool argument/result, rule text, or path is
  recorded. `redact_value` runs over every field.
- Process-local metrics count turns, steps, tools and failures, approvals,
  tokens, compactions, errors, the last error code, and observed provider
  health. The observer updates them from committed session events; no network
  probe runs.
- Diagnostics now reports credential *presence* and the environment variable
  name, sandbox availability, free disk space, locale, trace path, runtime
  metrics, and observed provider health. It never reads or prints the key.
- `x` in the diagnostics panel writes a pretty JSON export under the session
  directory. It is passed through `redact_value`; local paths and session ids
  remain intentionally because they identify the incident. Nothing is uploaded
  automatically; review the file before sharing.
- Tests cover JSONL shape/redaction, metrics after a mock turn, credential-free
  export, and the TUI diagnostics snapshot. The trace contract is metadata
  only; the redactor is defense in depth, not a replacement for field choice.

- Divergences: no OpenTelemetry/remote sink, rotation/retention, active
  reachability probe, historical metrics, log-level filtering, or automatic
  upload. Trace content is deliberately narrower than the session log.
  Export is a synchronous single write, not an atomic rename.

Reason: local-first production diagnostics need enough structure to explain a
failure while keeping prompts and secrets out of logs by construction.

## D-71 Quality matrix, property/fuzz/soak, RSS and size gates

The repository already had a benchmark harness, RSS and size snapshots, a
stable fuzz runner, cargo-deny, and a Windows package job. AOX completes the
repeated gate set:

- CI now runs Linux format/clippy/test/docs/deny plus line coverage with a 60%
  threshold and `lcov.info` artifact; a deterministic mutation runner at
  200,000 iterations; and Windows helper tests plus the ignored 2,000-frame
  render soak.
- A Windows quality job builds release product+benchmark, runs the baseline regression check with a 2.5x CI tolerance
  (local default 20%), starts the real TUI in a new native console for three
  seconds (requiring a created session and <=60 MB idle RSS), checks shipped
  binary budgets, and uploads bench/RSS/size JSON artifacts.
- A seeded generated-event test round-trips sequences through JSONL, checks
  contiguous ids and derived message count. `aox-tui/tests/soak.rs` drives
  120 messages, markdown, and streaming deltas for 2,000 frames.
- GitHub CI run https://github.com/forever218/AOX/actions/runs/46147575926 (commit `602b5c7`) passed every Linux and Windows job,
  including coverage, fuzz, and the external third-party MCP smoke; run
  46166615153 repeated the full matrix at `1fbaf95`.
- Local evidence: benchmark check passed; idle RSS 11.0 MB; aox 15,741,952 B,
  acp 15,144,448 B, sdk 15,221,760 B, helper 318,976 B; package smoke passed;
  `cargo deny check` reports advisories/bans/licenses/sources ok after updating
  webpki-roots to 1.0.12 and documenting the unmaintained `paste` advisory
  inherited from ratatui. Linux (WSL) clippy and tests pass (667 tests;
  Windows-only tests are cfg-gated), line coverage is 77.64% against the 60%
  threshold, and the fuzz lock is refreshed so `--locked` works.

- Divergences: the console smoke launches a real native console but does not
  script ConPTY keyboard/screen assertions. Active 100k-token RSS remains a
  local script, not a CI gate. The tagged release workflow ran for `v0.1.0`;
  an external-author plugin install remains unrun.

Reason: repeatable local evidence plus CI artifacts catches regressions while
leaving environment-dependent real-world checks to F6-07.

## D-72 Release provenance, SBOM, and tag workflow

- `aox-tui/build.rs` embeds `AOX_BUILD_COMMIT`, `AOX_BUILD_TARGET`, and profile.
  `aox --version` prints `aox <version> <target> <profile> commit=<sha>`.
- `scripts/package.ps1` sets those values, builds only the four shipped
  binaries with `--locked`, writes `BUILD-INFO.txt`, runs the SBOM generator,
  verifies `--version` names a known commit, zips the stage, and writes SHA-256.
- `scripts/sbom.ps1` emits CycloneDX 1.5 with every cargo package and a
  third-party notices list; both are copied beside the ZIP.
- `.github/workflows/release.yml` runs on `v*` tags, builds with the GitHub SHA,
  verifies the packaged version/SBOM/notices, attests build provenance, and
  publishes ZIP/checksum/SBOM/notices.
- Released artifact: `aox-0.1.0-x86_64-pc-windows-msvc.zip`, 19,814,505 bytes,
  SHA-256 `cedebea05aa4bb466e0a12109dc9a8d130d3cfd4094f4384b9c1d1ba309ed74f`,
  published at https://github.com/forever218/AOX/releases/tag/v0.1.0 by run
  46163626890 at commit `2eae1e2`. The job verified BUILD-INFO/version/SBOM/notices,
  attested build provenance, and uploaded the ZIP, `.sha256`, SBOM, and notices.
  The GitHub CI package job passed earlier in
  https://github.com/forever218/AOX/actions/runs/46147575926.

- Divergences: no Authenticode signing (optional and documented), and no
  bit-for-bit reproducible ZIP guarantee (`Compress-Archive` timestamps and the
  build time vary).

Reason: provenance and a machine-readable dependency inventory make an
artifact traceable without claiming byte-identical rebuilds.

## D-73 Working-directory scope and project identity

- A committed move changes execution: file tools, shell, the sandbox write
  root, runtime context providers, and newly spawned subagents follow the live
  directory. Historical relative tool paths resolve against the directory in
  effect when the call ran.
- Project identity stays in `header.cwd`: trust, session storage, MCP approval
  history, LSP startup, skills, project instructions, and memory remain
  anchored there. DSH moves its workspace root for all of them; AOX treats an
  outside move as a scoped execution change, not a project change.
- A move outside the origin needs durable trust (`/cd --trust`, the SDK/ACP
  `trust` flag, or `set_working_directory_trusted`). DSH has no equivalent
  gate because only Host operations may select a directory.
- A recorded directory that disappeared is recovered to the origin at the next
  write open, and read-only opens fold the same fallback without writing.
- `additionalDirectories` widens execution through session-scoped roots and
  the Windows sandbox grants them too (D-79).

Reason: one execution directory keeps the path policy and sandbox boundary
auditable; durable trust makes an outside move explicit instead of silently
widening the write scope.

## D-74 Auto permission mode is the V2 default

- CC and DSH require an explicit opt-in for automated approval. AOX ships
  `auto` as the default permission mode; manual approval is
  `mode = "default"`, and `[permissions.auto] enabled = false` or
  `AOX_AUTO_MODE=off` is the kill switch.
- Auto is not bypass: deny rules, protected paths, plan mode, self-checks,
  content rules, safety checks, open-world tools, and the gray-zone classifier
  all run first. Only the remaining workspace-bounded work is auto-approved.
- The classifier is deterministic rather than model-assisted, so malformed or
  unavailable classifier output cannot occur; if it ever were, the fallback
  remains ask.
- Repeated Auto denials (3 consecutive or 20 total) switch to human prompting
  for the session, matching CC's denial tracking.

Reason: the user asked for tools to stop defaulting to `ask`; keeping the
deny-first pipeline ahead of Auto preserves the security posture.

## D-75 Output recovery keeps the truncated partial

- CC reissues the request with the pre-attempt messages when it escalates the
  output budget. AOX has already committed and streamed the truncated partial,
  so the escalated request carries it as the last assistant message; the same
  request is reissued with a 64k budget rather than a hidden context rewrite.
- Recoverable attempts remain durable `AssistantAttempt` diagnostics and are
  visible to session-event subscribers; they never enter the model-visible
  surface. CC withholds them from the UI stream entirely.
- A pending steer ends the length recovery path immediately, so automatic
  resume cannot delay user input.

Reason: AOX records every accepted stream before deciding recovery, and the
session log is the source of truth; rewriting the request context would make
the logged request and the sent request diverge. The diagnostic attempt record
keeps recovery observable without polluting conversation history.

## D-76 MCP annotations never lower capabilities

- CC maps MCP `readOnlyHint`, `destructiveHint`, and `openWorldHint` into tool
  capabilities. AOX keeps MCP tools at `read_only = false`,
  `destructive = true`, `open_world = true` regardless of annotations; hints
  shape scheduling and presentation only.
- AOX does carry the tool's declared `max_result_size`, search hint, and
  interrupt behavior from MCP: they bound output and decide whether an
  in-flight call finishes, and cannot widen the permission surface.

Reason: annotations are peer-supplied and can be wrong or malicious; letting
them lower the destructive or read-only classification would widen Auto and
the scheduler based on untrusted metadata. The P8 MCP security review already
requires this fail-closed posture.

## D-77 Tool-result budgets mix byte retention with character thresholds

- The per-tool threshold and the aggregate budget count Unicode scalar values
  (characters), while retained head and tail sizes are UTF-8 byte budgets
  (2,000 + 512 bytes). The exact omitted-character and omitted-byte counts are
  both reported. DSH's tool-result pruner counts code points for every budget;
  CC uses character caps. None of them is a token budget.
- Under aggregate pressure, a replacement tries the default retention and then
  half, quarter, and a 256/64 floor until the model-visible text strictly
  shrinks. A result is never replaced by something larger, and the locator plus
  notice count against the shrink.
- The aggregate budget is enforced over the current surface before every
  provider request, not only after a batch is appended. A crash that lost a
  replacement is therefore repaired before the next dispatch, and the request
  as a whole stays bounded. Replacements are durable `ToolResultReplaced`
  events with a surface replacement of the original result. The pass counts
  `ToolResult`, `ToolResultPruned`, and `ToolResultReplaced` rows.
- When a replacement changes a surface row, the agent discards the
  usage-anchored token estimate and recomputes from the full surface; the
  estimator also tolerates the non-monotonic seq order a replacement creates,
  and a later turn does not reuse a usage measured before a replacement.
- A `ToolResultPruned` row is already an excerpt with no artifact, so the
  aggregate pass shrinks it in place with a plain omission notice and no
  locator; it never advertises a "full result" file that does not exist. Other
  replacements use the canonical artifact path in their size estimate.
- If no retention down to the 1/0 floor can bring the request under the
  budget, the pass still shrinks the largest results and records them; the
  remaining excess is best effort, not a silent no-op.
- An aggregate pass only touches results not already spilled by the per-tool
  threshold; the full text of a per-tool spill stays in the session artifact
  and is never overwritten.
- The token meter remains the authority for context pressure; these budgets
  only bound model-visible result size.

Reason: the token estimator is provider-dependent, while result governance must
be deterministic and replayable; byte-stable slices and character-counted
budgets make the replacement identical on resume and fork.

## D-78 Compaction summary reuses the main request prefix

- The summary request keeps the main request's provider, model, system prompt,
  tool schemas, and cache boundary, and appends exactly one instruction message.
  CC's forked compaction agent does the same; DSH's summarizer also derives from
  the routed request.
- AOX has no provider-level tool-choice field, so tools remain in the schema for
  cache reuse but are never executed by the summary path. A summary response that
  contains a tool call is rejected rather than treated as text.
- The checkpoint records the retained tail range (`preserved_range`) and the
  tools discovered in the summarized span (`discovered_tools`). The tail is
  preserved by the surface replacement, and discovered deferred tools are
  re-admitted at the next turn so a checkpoint does not lose them.
- A summary that does not shrink a substantial span (>=64 estimated tokens) is
  rejected. The session-memory fallback is subject to the same guard; for tiny
  spans the fixed summary overhead can dominate, so the guard does not apply.
- A fallback model that would exceed its context surfaces as
  `ContextWindowExceeded` before any request is sent to it; the step loop then
  compacts and retries. The retry is gated on the compaction durably changing
  the surface.

Reason: sharing the cached prefix avoids a cold-cache summary request, while the
shrink and pressure guards keep a checkpoint from growing the context or
switching to a destination that cannot hold the request.

## D-79 Additional directories are session-scoped roots

- CC's `additionalDirectories` widens file permissions and can persist the
  grant in settings. AOX records a session-scoped, durable full list
  (`AdditionalDirectoriesChanged`) instead; resume restores it, and project
  configuration is never rewritten.
- A root widens the path policy (read and write), the shell read check, the
  Auto classifier's in-workspace signal, and the Windows sandbox write SIDs.
  Protected paths (`.git`, `.aox`, editor settings, shell rc files) remain
  protected inside every root.
- A root outside the project origin needs durable trust, exactly like a move;
  the ACP host is trusted by definition and the TUI exposes `/add-dir` and a
  directory picker. A missing or non-directory root is a typed
  `WORKING_DIRECTORY_*` error, and the filesystem root is refused.
- Subagents start at the live directory but do not inherit the parent's
  additional roots; each child policy is built from its own workspace. DSH has
  no equivalent multi-root concept.

Reason: the user asked for freely selectable working directories; a durable
session list keeps the widened write scope explicit and auditable without
making it a project-wide setting.

## D-80 Streaming tool admission is a guarded hybrid of CC and DSH

- CC starts every tool as its content block stops, drains results during the
  stream, and lets completion order leak into the transcript. DSH explicitly
  starts no tool until the assistant message is durable. AOX admits only the
  leading run of read-only concurrency-safe calls while the stream is open; the
  first non-safe, non-read-only, or prompting call is a barrier; admission
  follows tool-use order even when provider deltas interleave, and results
  commit in tool_use order after the durable assistant message.
- Admission runs the same pre-hook, self-check, deny-first policy, and guard
  pipeline as the post-stream path. Only an unprompted allow of a read-only
  concurrency-safe call starts early; approvals are deferred until the stream
  ends, unlike CC, which can prompt mid-stream. Hook execution happens during
  collection and therefore pauses stream polling. Side-effecting
  concurrency-safe tools (for example subagent delegation) stay post-stream so
  a reissued call cannot duplicate their work.
- Early intent is durable before the body: `ToolCall`, policy/hook audit, and
  `ToolStarted` are flushed, but the assistant message is written at stream
  end. A crash between them leaves a started call with no assistant row;
  recovery closes it as `TOOL_OUTCOME_UNKNOWN`.
- A failed, interrupted, or truncated stream cancels started bodies and appends
  non-surface `TOOL_OUTCOME_UNKNOWN` or `ABORTED_BEFORE_DISPATCH` results; the
  retried or fallback response reissues its calls. Only pre-approved read-only
  concurrency-safe tools start early, so re-execution is bounded to idempotent
  reads. CC's streaming fallback can double execute arbitrary tools.
- A shell failure skips later shell calls in the same batch
  (`ABORTED_BEFORE_DISPATCH`) and leaves other tools running. CC cancels every
  unfinished sibling on a Bash failure; DSH does not cascade tool failures at
  all. Shell-only sibling cancellation is the V2-11 requirement.
- Progress is an ephemeral, redacted, capped `StreamDelta::ToolProgress` keyed
  by call id. It is never a session event and can be dropped under broadcast
  lag. CC has a ProgressMessage channel; DSH has no generic progress contract.

Reason: V2-11 requires overlap without giving up AOX's single-log ordering or
its deny/approval guarantees.

## D-81 Message repair is request-local and chain links are derived

- AOX persists at most one complete assistant message per successful model
  attempt; it never stores per-block fragments. CC's merge-by-id pass is
  therefore a request-time repair for imported or future fragment rows: same-id
  assistant blocks merge in stream order across interleaved tool results, and
  the first fragment keeps its identity and metadata. The log and the derived
  surface stay untouched, unlike a derive-time merge that would break
  replacement endpoints and generation-cached views (D-75, D-77).
- A reasoning-only assistant message is dropped only when no message with the
  same id carries non-reasoning content, mirroring CC's thinking-only rule with
  AOX's `ContentBlock::Reasoning`; trailing reasoning is stripped from the final
  assistant. AOX never injects CC's "No response requested." sentinel because a
  request is only assembled after a durable user prompt or tool result.
- Synthetic unknown-outcome results now flush in tool-use declaration order.
  CC's `ensureToolResultPairing` inserts in discovered order; the earlier
  lexicographic order was an AOX implementation artifact. A read-time orphan
  parallel tool-result pass has no analogue: the surface is linear, so every
  recorded result follows its call in the materialized list, and the request
  pass drops any result whose call has not been seen yet.
- Resume continuation is client-opt-in (`continueInterrupted` on ACP/SDK
  resume, `CoreHandle::continue_interrupted`), not CC's env-gated automatic SDK
  behavior. The continuation is a durable, plugin-sourced user message with
  CC's text, queued once per open. DSH has no automatic resume continuation and
  gates goal continuation on an explicit activation, so opt-in follows DSH.
- Parent and logical-parent links are not stored per row. AOX's log is linear
  and surface intents are explicit, so `aox_session::SessionChain` derives them:
  appends continue the previous row, tool results continue the declaring
  assistant (a DAG for parallel calls), replacements continue the replaced row,
  and a checkpoint starts a new chain whose logical parent is the last
  summarized row while the preserved head is relinked to the checkpoint. CC
  stores `parentUuid`/`logicalParentUuid` because its log is a tree that must be
  walked on load; a derived chain cannot drift from the surface and needs no
  stored fail-open pruning rules. A checkpoint whose preserved head is missing
  relinks nothing.

Reason: V2-12 needs the repair guarantees and chain provenance without a second
mutable message store or a stored copy of derivable links.

## D-82 Context snapshots are one durable meta message with a derived ledger

- AOX keeps one meta user message (`aox.context.snapshot`) carrying project
  instructions, runtime facts (date, cwd, model, git, todos), tool and skill
  announcements, and MCP server instructions. The first snapshot and every
  snapshot after compaction or a working-directory move are full; later turns
  emit only new, changed, or removed items as a delta. This fuses CC's single
  `messages[0]` user context and its delta attachments with DSH's retained
  runtime-context snapshot.
- The announced set is a typed `ContextSnapshot` session event whose `items`
  are name/kind/digest records. Dedup is derived from the latest snapshot still
  on the surface; a checkpoint that shadowed it forces a full re-announcement,
  and so does a changed `cwd` fact. There is no mutable hidden cache, matching
  the single-log rule.
- Tool names, skill entries, and MCP instruction blocks left the stable system
  prompt, so a tool admission or skill change no longer alters the cached
  system prefix. The request's tool schemas still change, which is inherent to
  the provider protocol. The environment tail remains after the cache boundary.
- CC never loads AGENTS.md; AOX loads AGENTS.md and `.aox/rules`. Conditional
  rules remain their own path-scoped messages rather than part of the snapshot.
  CC does not re-announce skills after compaction; AOX re-announces the full
  snapshot, including skills, because the checkpoint shadowed the previous one.
- The snapshot is appended, not prepended: the log is append-only and the
  surface fold is positional. Project instructions are supplied by a host
  `ContextSource`, so read-only sessions cannot persist a snapshot and remain
  without project context, as before.
- Budgets are per item (64 KiB) and per snapshot (96 KiB) with deterministic
  truncation and an omission line. MCP instructions are escaped and framed as
  untrusted data inside the snapshot instead of per-server startup messages.
- `RequestHeader.system_digest` now hashes only the cached system prefix, not
  the dynamic environment tail. A working-directory or other dynamic-tail
  change therefore no longer reports `SystemChanged`; a provider or model
  change still reports `ParamsChanged`. This makes the header a cache-break
  signal rather than a whole-request signal.

Reason: V2-16 requires one durable, deduplicated, budgeted context channel that
preserves the cache prefix without a second mutable message store.

## D-83 Confinement is a per-call policy with explicit fail-closed dimensions

- AOX adopts DSH's file-effect sandbox seam: a per-call
  `SandboxExecutionPolicy { mode, canonical workspace, additional roots,
  session id }`, a provider `confine(argv, policy)` that must return enforcing
  argv or fail closed, and structured runner-failure rules with a
  backend-specific denial dialect. Unlike DSH, the Windows runner accepts
  additional roots as write grants (V2-05b), and the policy also carries
  requested read and network dimensions.
- Read and network confinement are requests, not silent no-ops. CC enforces
  both through seatbelt and bubblewrap on macOS/Linux and has no native Windows
  backend. This Windows backend cannot, so a request for `NetworkPolicy::Deny`
  or `ReadPolicy::WorkspaceOnly` fails closed with `UnsupportedDimension`
  instead of running unconfined. The default is an explicit
  `Unconfined`/`Unrestricted` policy, and every confined result reports those
  dimensions as unenforced.
- Enforcement remains `Partial` on Windows: hard links alias granted files,
  reads and IPC stay open, and the workspace ACL grant stands. The session id
  names the private temp directory and attributes the grant; it is not a secret.
- Unconfined callers are an explicit allowlist: hooks, LSP, the git-status
  probe, MCP HTTP/WebSocket transports, and proxied MCP tool bodies.
  MCP/plugin stdio servers are confined at spawn when their configured mode is
  not off, use the session-aware policy, and stay pinned to their startup
  workspace when the session moves.
- Denial detection is a heuristic over backend stderr after structured
  runner-failure rules; it is not a typed kernel signal. A successful command is
  never reclassified as denied.

Reason: V2-18 requires a single per-call carrier, a missing backend that fails
closed, and read/network requests that are either enforced or refused.

## D-84 One runtime builder with typed capability providers

- AOX adopts DSH's service seams without adopting Cordis: one
  `RuntimeBuilder` in `aox-api` assembles the agent-side runtime (tool
  registry, policy, approval, MCP, LSP, skills, context sources) from a typed
  `RuntimeProviders` set. The TUI, ACP, SDK, and tests enter through it;
  `open_local_with_builder` lets a host supply providers, and the standard
  open/create/read-only paths use production defaults.
- Sandbox, compaction, memory, workspace, and prompt are definitions with
  default providers: `SandboxProvider` (aox-sandbox), `CompactionProvider`
  (aox-compact), `MemoryProvider` (aox-memory), `WorkspaceProvider` (aox-api),
  and `PromptProvider` (aox-prompt). The builder passes the same set to
  subagent children, so a child cannot silently fall back to a global.
- Unlike DSH's per-context service container, there is one slot per capability
  and no plugin runtime or second assembly language. Defaults preserve AOX V1
  behavior: threshold/planner arithmetic, AGENTS.md/memory/session-summary
  reads, and the standard system prompt and environment probes. A workspace
  provider resolves a new session's project root before the header is written;
  existing sessions are never re-rooted, so the log, policy, tools,
  MCP/LSP/skills, and memory all name the same workspace.
- `RuntimeBuilder::build` is the only assembly point. `local_agent` and
  `CoreHandle` no longer duplicate tool or provider wiring, and the core loop
  reads memory context, recall, session-memory writes, and post-compaction
  restoration through the memory provider. A host-built `Agent` keeps its
  memory provider when wrapped by `CoreHandle::new`/`open_jsonl`, and subagent
  children inherit the parent's compaction, memory, prompt (including its
  context registry), and sandbox providers.

Reason: V2-19 requires one composition root shared by the TUI, ACP, SDK, and
tests, with mocks replacing sandbox, compaction, memory, workspace, prompt, and
adapter without global defaults.

## D-85 Tool-set changes are durable developer messages with per-route history

- AOX adopts DSH's durable tool-update record: when a request header changes on
  a route and the set of tool names differs from that route's last header, the
  agent appends a developer message (role `developer`, source `system`) that
  names the additions and removals and cites the new header's sequence. Every
  header append, including a model-fallback retry header, uses the same path and
  keeps the in-memory history projection in step with the log. The message is
  appended after the header and the current user message, never inserted, so the
  earlier message prefix and the prefix-only system digest stay cacheable. The
  header still carries the full declarations; no recorded header or earlier
  message is rewritten.
- `DeveloperMessage` gains optional `header_seq` and `tool_changes` fields.
  They are additive within session format v3: logs written before this feature
  parse with both absent, and an older reader ignores the unknown fields. No
  migration is required.
- The per-route projection in `aox-prompt` folds headers and change messages
  into a route's baseline, ordered updates, and latest active set. A change
  record always cites its header: additions resolve their schemas from it, and
  a headerless record is ignored rather than guessed across routes (DSH folds
  headerless removal-only records because it has a single session route). A
  retained name whose schema changes restarts the series; a change message
  citing the header that opens a series is not replayed because the new
  baseline already declares that set. An update whose cited header does not
  match the set implied by the fold is inconsistent, and an unexplained later
  header falls back to the active declarations, keeping older sessions
  reconstructible.
- Unlike DSH, AOX has no adapter-level `toolHistory` mode: providers receive
  the full declaration array on every request. The record and the projection
  are the prerequisites for adding one; until then a tool-set change may still
  break the provider's tools cache.

Reason: V2-20 requires the change to be durable and attributable to a header
without rewriting history, and a projection that reconstructs the exact
per-route schema set from the log alone.

## D-86 User questions are tool-centric and fail closed

- DSH exposes `ctx.userQuestions.ask` as a service with a waterfall of
  answerers, timed waits, late replies, and a dedicated durable projection.
  AOX V2-21 makes the interaction a tool: `ask_user` carries one to four
  structured questions (id, header, text, two to four options, multi-select)
  and blocks on a host `QuestionGate` until an answer, cancellation, or
  unavailability. The question is the durable `ToolCall` arguments and the
  answer is the durable `ToolResult`; `QuestionProjection` derives the pending
  view from those events plus `ToolStarted`. No new session event or format
  bump is needed, and the log remains the only store.
- Answers are validated at three layers: the SDK/ACP response parser rejects
  malformed batches, `UserAnswerBatch::validate` enforces one answer per
  question with known options and select/multi-select rules, and the tool
  rejects a gate-returned batch that does not match its request. An unknown or
  unreachable answerer yields `QUESTION_UNAVAILABLE`; cancellation yields an
  aborted tool result. No layer synthesizes an empty answer.
- The core answerer accepts an answer only for the call the projection
  currently reports pending, and it resolves once under a single lock: an
  answer arriving between the durable tool-start event and the tool awaiting
  the gate is buffered for that question, a duplicate answer is rejected, and
  a late answer after settlement returns `NoPendingQuestion`. A reused
  tool-call id resets the gate and the projection at its new `ToolCall`.
- Frontends: the TUI renders a modal and answers with selected labels; the SDK
  exposes a `userQuestions` initialize capability and a
  `user-questions/request` reverse request; ACP has no standard question
  method, so AOX defines the `session/request_user_question` extension and
  treats an unsupported method as unavailable. Timed/pending questions and
  headerless late replies are deferred; a blocking question is closed by
  cancellation or crash recovery.
- `ask_user` is allowed by policy like any read-only tool instead of being
  forced through an approval: the question gate is the interaction, and a
  permission prompt before it would add a redundant step. The policy
  `requires_interaction` capability remains available for other tools.

Reason: V2-21 requires a structured, cancellable question round-trip that never
fabricates an answer and stays reconstructible from the session log.

## D-87 Plan mode is a durable tool review with fail-closed mutations

- CC's ExitPlanMode reads a plan file and offers permission-mode choices; DSH's
  `exit_plan_mode` takes a Markdown string, asks a `plan-review` user question,
  logs plan/mode state, and does not block mutations. AOX keeps one durable
  tool call whose `plan` argument is the plan and whose tool result is the
  review outcome, so the session log remains the only store and a resume shows
  the exact plan. The review reuses the question seam with intent
  `plan_review`, the plan as detail, the fixed question id `plan-review`, and
  the options Approve and Keep planning.
- AOX keeps CC-style plan-mode blocking (writes, memory writes, shell,
  destructive/open-world) while DSH has none. Tool calls are prepared before
  the batch executes, so a write in the same batch as `exit_plan_mode` is still
  denied even when the review is approved later in that batch; the model
  retries it in the next step. This fail-closed ordering is intentional.
- The pre-plan mode is durable as an optional `previous` field on
  `PermissionModeChanged`, additive within session format v3. Old logs load
  without it, and approval falls back to Auto. A resumed Plan session restores
  the recorded pre-plan mode through `PermissionProjection::restore_mode`.
- Approve appends the mode change and a model-visible developer notice, then
  rebuilds the step's prompt and tool set so the next request no longer carries
  plan guidance or `exit_plan_mode`. Keep planning (including a skipped review)
  returns a normal tool result with `plan_approved: false` and any custom
  feedback. Cancelling keeps plan mode and concludes the turn, matching DSH; a
  missing answerer returns `QUESTION_UNAVAILABLE`, never an approval.
- A live mode change during a running turn refreshes the turn's permission
  scope, tool set, and system prompt at the next step and again after the model
  response, before its tool calls are prepared; `ToolContext.permission_mode`
  always reads the live policy, so a stale admission in the streaming window
  still fails at execution. Tools already prepared keep the decision they were
  authorized under. A mode change requested mid-turn is applied and recorded
  when the turn ends, including on shutdown.
- The question seam surfaces one pending question, so at most one interactive
  tool (`ask_user` or `exit_plan_mode`) runs per step; a later interactive call
  in the same step gets an `INVALID_INPUT` result and can be retried in the next
  step. Read-only subagent registries include `exit_plan_mode`; the plan
  section names it only when the tool is active and a question answerer is
  attached (`PromptFacts.plan_tool`), so a child without a gate gets read-only
  plan guidance instead, and an attempted call fails closed with
  `QUESTION_UNAVAILABLE`.

Reason: V2-22 requires a resumable, reviewable plan gate that cannot approve
itself and keeps Plan's mutation denial.

## D-88 Goals are one durable log record with a question-confirmed blocker

- DSH owns goal state in a projection-backed service with `goal/change`
  events, compare-and-set revisions, four phases, a 256-round default, model
  tools, a `/goal` command, and a separate round driver. AOX keeps the same
  durable semantics in `aox-goal` and adds a typed `GoalChange` session event.
  The service is the live view; the strict projection and a resync at turn
  boundaries keep the log authoritative.
- Tool authority follows DSH: create/edit/pause/resume need a direct human
  turn; complete/blocked also accept the exact current goal round; a durable
  paused goal cannot be resumed by the model. AOX diverges by asking the user to
  confirm a model-reported blocker through the V2-21 question seam before the
  goal stops instead of recording the block immediately; the three-round
  minimum applies to goal rounds.
- The idle driver is a core-loop policy with a `goal_round_driver` switch. It
  reserves one attached round, removes stale reservations on goal mutations,
  blocks at the cap with `round-limit`, and disarms on an abnormal round
  outcome instead of DSH's per-outcome pause/block table. A restart or fork
  seeds the goal disarmed; the TUI hints `/goal resume`, and a direct human
  "continue" lets the model rearm it.
- Goal tools are in the default allowed set and active only when the service is
  attached; their interactive marker keeps at most one update tool per step.
  The objective is stored verbatim because it is model-visible through tool
  results and round prompts.

Reason: V2-23 requires one resumable goal per session with compare-and-set
revisions, bounded automatic continuation, and a user-owned blocker decision.

## D-89 Background jobs are one per-core registry with inbox notices

- DSH separates an abstract job registry from an in-process implementation and
  adds owner fencing, controller attachment, scope-relative event delivery, and
  durable `job/registered` and `job/settled` Session events. AOX has one
  composition per core, so `aox-jobs` is one concrete registry per core: the
  session boundary is the core boundary, and there are no controllers or scoped
  subscribers to layer.
- AOX keeps DSH's ring semantics: absolute byte offsets, a model cursor
  distinct from observer reads, live and settled retention caps, a UTF-8-safe
  tail for one oversized chunk, and a lossy read instead of an error. AOX adds
  per-stream spill files so every read can name where evicted bytes went.
- AOX does not append durable job lifecycle events. Jobs and their output
  cannot survive a process restart, so the registry is process state, not a
  second message store; the completion notice itself is logged as a user
  message when its turn starts. DSH's Session records are host metadata for
  archive admission, which AOX computes from the live registry instead.
- Completion delivery keeps DSH's rules: a settlement that released a live
  wait, a model kill, and service teardown never notify. AOX has no wake budget
  or quiet mode; an idle agent is always woken by an uncollected settlement
  through the existing inbox notice lane. Inline output is bounded by the ring
  total, not a producer-supplied `outputLimitBytes`.
- Any `job_kill` request suppresses the notice, not only a model-issued one, so
  a TUI-initiated stop is not reported back as an event the model did not
  request. On Windows a kill first runs `taskkill /T /F` on the child, so an
  unconfined command tree cannot keep inherited pipes open and stall
  settlement; a sandboxed job additionally closes the helper's
  kill-on-close job object.

Reason: V2-24 requires jobs that outlive a turn with bounded output, disk
spill, inbox completion notices, and kill-on-shutdown in one core-owned
registry.

## D-90 Schedules are a host-wide JSON store with durable inbox delivery

- DSH keeps Schedule tasks in a versioned storage domain, can activate any
  Session to run a reminder, and batches due recurring reminders per target.
  AOX keeps one versioned JSON file beside the session store, loaded and
  atomically replaced by the process that owns it. Delivery to the open session
  inserts into its live durable inbox and wakes it; delivery to another existing
  session or to a reserved/new session appends the same inbox splice to that
  session's log. Such a session runs the reminder when it is next opened, since
  the TUI has one open core at a time. This is the product's durable-delivery
  boundary, not a claim of background multi-session execution.
- Timing uses Jiff's bundled IANA database. `after`, `at`, `every`, `daily`,
  `weekly`, Vixie five-field `cron`, and an RRULE profile with
  HOURLY/DAILY/WEEKLY/MONTHLY/YEARLY, INTERVAL, COUNT, UNTIL, BYDAY, and
  BYMONTHDAY are supported. MINUTELY/SECONDLY RRULEs, ordinal BYDAY, and
  BYSETPOS are rejected because they cannot honor the 60-second delivery floor.
  One-shots may fire sooner than 60 seconds; recurring delivery never does, and
  a manual run also respects the floor.
- Opening the service catches up each overdue task once with its latest missed
  occurrence, then advances to the next future occurrence rather than replaying
  every missed slot. Delivery failure keeps the task, records the error, and
  retries after 60 seconds; it never advances the occurrence. A corrupt store
  fails closed and is never overwritten.
- Delivery history keeps the newest 200 receipts within 30 days and snapshots
  the prompt actually sent. Reminders are typed `Schedule` messages rather than
  plugin notices, so the model and TUI can identify their origin. The model
  tools default an omitted target to the acting session and are in the default
  allowed set; the TUI F7 roster can pause/resume, run now, and delete tasks.

- The inbox insert and the task-advance store write are separate commits, so a
  crash between them can repeat one reminder after restart; a receipt confirms
  durable inbox delivery, not model completion. One live core should own the
  store at a time; the TUI opens one core, and a second process sharing the
  directory would race the file even though each write is atomic.

Reason: V2-25 requires durable schedules with seven timing kinds, three
delivery targets, delivery history, a minimum interval, restart catch-up, and a
TUI roster.

## D-91 Attachments are content-addressed, and file refs project as text

- DSH separates an abstract attachment store from a local backend and adds
  streaming writes, directory fsync, hard-link publication, a per-route variant
  cache, and a provider Files API. AOX keeps the durable contract: SHA-256
  identity, normalized images, byte-for-byte files, verified reads, and
  deduplication. It publishes with an atomic rename, keeps files in memory up
  to 64 MiB, and recomputes route variants per request instead of caching them.
  Normalized images are PNG when they carry alpha and JPEG otherwise; WebP and
  GIF sources are decoded first, and an animated GIF is stored as its first
  frame.
- AOX has no provider file-upload path, so `FileRef` projects into the request
  as bounded UTF-8 text (up to 64 KiB) or a `[file: name (N bytes)]` placeholder.
  Local paths never enter the request. Images beyond the 20-image request cap,
  and references whose digest verification fails, become text placeholders so
  one damaged attachment cannot abort an otherwise recoverable turn.
- `ContentBlock` gains additive `ImageRef` and `FileRef` variants; legacy inline
  `Image` and path-based `File` blocks remain readable for old logs and for
  hosts without a store. TUI, ACP, SDK, and MCP admission use the store when it
  is attached. ACP and SDK file paths are restricted to the session workspace
  before the host reads them, because those callers are remote.
- The store lives beside the session root, so sessions share deduplicated
  objects. There is no garbage collection yet: content-addressed objects are
  retained, and unreferenced ones can be collected by a later maintenance pass.

Reason: V2-26 requires a content-addressed attachment store, verified reads,
deduplication, route-sized request images, and reference-only session logs.

## D-92 Deliverables and turn changes are durable client-only events

- DSH announces a successful `present` with `deliverables/presented
  {turn, callId, files}` and announces a turn's changed files with
  `workspace/changes {turn}` while keeping the summary and comparisons in
  memory on the host. AOX keeps the same event boundaries but stores the
  changed-file summary itself in the event, so a resumed session, ACP client,
  or SDK client renders both cards without a host-side summary service. Neither
  event carries a surface intent, and the session log remains the only store.
- The recorder opens on `TurnStart` for top-level sessions and is skipped for
  subagent children, matching DSH's eligibility rule. `write_file` and
  `edit_file` targets are captured once per turn after policy and approval,
  before the tool body; the final content is compared at turn end. Each side is
  read up to 2 MiB, a NUL in the first 8,000 bytes marks the file binary, and a
  line comparison with a 100 ms budget produces the added/deleted counts.
  Files outside the working directory under the host temporary root are
  excluded; up to 500 files are listed and the complete count and line totals
  remain in the summary.
- The two new event kinds bump the session format to v4 with an identity
  migration from v3, so an older binary refuses the generation instead of
  failing on an unknown event.
- AOX takes no git tree snapshots and serves no on-demand whole-file diff
  comparison. The task makes snapshots optional; the durable summary carries
  counts, binary/oversized markers, and paths, while full diffs remain in the
  file tools' own tool cards.
- `present` validates one to eight non-empty paths that resolve to existing
  regular files, requires an open turn, and stores absolute paths with optional
  descriptions. The event is appended only after a successful tool result.
  Descriptions are host-facing text and are secret-redacted; paths stay
  unredacted, with the Windows verbatim prefix removed, so clients can open
  them. The TUI shows the latest delivery and latest changed-file card after
  the turn ends.

Reason: V2-27 requires durable, client-only delivery and changed-file events,
whole-file captures, and rendered TUI cards without a second mutable store.

## D-93 MCP OAuth, elicitation, and a live manager are explicit host seams

- DSH delegates OAuth discovery, dynamic registration, PKCE, refresh, and
  step-up to the MCP SDK and a credential service, and keeps grants in that
  service. AOX implements the same wire behavior directly: RFC 9728 protected
  resource metadata, RFC 8414/OIDC authorization metadata, dynamic client
  registration, PKCE S256 with a loopback callback, code exchange, refresh, and
  `insufficient_scope` step-up. Grants live in `~/.config/aox/mcp-oauth.json`
  (Unix mode 0600; Windows inherits the user-profile ACL) until V2-36 replaces
  the file with the credential store. A passive connection never opens a
  browser: the TUI `/mcp` panel starts an attempt and shows the authorization
  URL, and a server without a usable grant reports `needs-auth` instead of
  failing the session.
- `${credential:NAME}` templates in HTTP headers and stdio environment values
  resolve from the process environment and fail closed when missing. Resolved
  values never enter diagnostics. V2-36 owns richer references and precedence.
- `elicitation/create` is advertised and answered through the host. Form
  properties become questions (enums and booleans as options, other scalars as
  free text), and URL mode asks whether to open the displayed URL. Elicitation
  hooks run first as the new `elicitation` event; a hook can deny or return a
  programmatic `output` result, and deny always wins. The TUI question dialog
  gained a free-text answer field for form values.
- The manager adds, edits, enables, disables, restarts, probes, and reports
  every server over a command channel; statuses expose connected,
  needs-auth, failed, and disabled states, and OAuth attempts report their
  phase and URL. Tool snapshots are republished after each change. The agent
  tool registry is assembled when a core opens, so a server added or edited in
  a live core appears in the manager snapshot and in a later assembly, not in
  the current request schema; on-demand tools from the initial assembly load
  through `load_tools`.
- MCP tool annotations may widen only safe capabilities: `readOnlyHint` marks a
  tool read-only, and `idempotentHint` makes that read-only tool
  concurrency-safe. `destructiveHint` and `openWorldHint` never lower the
  conservative defaults, because an untrusted server must not widen Auto
  approval. `on_demand` marks a server's tools deferred until `load_tools`
  admits them.

Reason: V2-28 requires PKCE, refresh, step-up, form and URL elicitation with
hook interception, needs-auth/reconnect state, on-demand loading, annotation
mapping, and a management surface.

## D-94 The plugin market is a local, digest-bound index with versioned installs

- DSH's market installs npm packages or git commits through pnpm, with a
  registry-backed index and repository cache. AOX plugins are data-only
  directories, so AOX defines a local market index format 1: plugins carry
  exact SemVer versions, a relative package path, declared manifest/tree/
  entrypoint SHA-256 digests, exact dependency versions, and optional
  user-config declarations. There is no npm/git fetch, semver solving, archive
  extraction, or remote registry protocol.
- Install copies a package into the registry-owned `packages/<id>/<version>`
  store, loads the copied manifest, verifies every declared digest, and only
  then replaces the active registry entry. The active entry keeps its enabled
  state, grant, and user configuration. Rollback activates the previous version
  from the recorded history after re-verifying its stored digests; a tampered
  copy leaves the current version authoritative. Updates replace one active
  version per plugin; there is no side-by-side runtime.
- Dependencies are exact-version edges resolved to a topological closure before
  installation; missing targets and cycles fail closed before any package is
  copied. An already-installed dependency is replaced at the exact version the
  closure names.
- Enterprise strict mode requires manifest and tree digests, confines every
  package source to the index directory, and is enabled by
  `[plugins] market_strict = true`. Non-strict mode may omit declared digests;
  the copied digests are still recorded and verified on rollback.
- `userConfig` fields are declared in the manifest. Required fields must be
  configured before an executable plugin starts. Secret and non-secret values
  are stored in the registry and passed to the child environment (or expanded
  through `${userConfig:NAME}` in manifest env/args); views, Debug output,
  prompts, and diagnostics expose only names and configured flags. V2-36 may
  move secret storage into the credential store.
- Orphan collection keeps the active version plus the newest configured number
  of versions and removes the remaining package directories. A live enabled
  plugin's tools change at the next core assembly, matching the MCP manager
  limitation.
- The TUI adds `/discover`: search the configured index, install the latest
  version of the selected plugin, roll back, and collect orphan versions.

Reason: V2-29 requires a versioned searchable index, digest-verified
install/update/rollback, dependency closure, secret-safe userConfig, orphan GC,
strict enterprise mode, and a Discover/install surface.

## D-95 Skills add conditional paths, policy-scoped tools, and forked execution

- CC loads skills from skill directories and legacy command directories, parses
  frontmatter for `paths`, `allowed-tools`, `model`, `effort`, `context: fork`,
  `agent`, and the two invoke toggles, activates path-filtered skills when file
  tools touch a match, and re-attaches invoked bodies after compaction. AOX
  keeps that model with its own file layout and tool names.
- `SkillRegistry` is shared by the prompt source, the `skill` tool, and the
  file-path activation hook. Frontmatter adds `allowed-tools`, `model`,
  `context: fork`, `agent`, `disable-model-invocation`, `user-invocable`, and
  `paths`. `paths` uses gitignore matching relative to the workspace; an
  activation survives a directory rescan for the session. Conditional skills
  are absent from the catalog until activated. `disable-model-invocation` hides
  a skill from the model catalog and rejects a direct tool call;
  `user-invocable: false` hides it from the TUI palette while leaving model
  invocation open.
- An inline invocation applies its `allowed-tools` as session allow rules only
  after the skill call itself passed policy. Deny rules still win and the
  active permission mode still applies; entries are AOX permission rule texts
  such as `shell(git:*)`. Inline bodies are recorded, and after a successful
  compaction the agent re-states the most recent bodies in one bounded
  `aox.context.skills` message (16 skills, 8k characters each, 32k total). The
  `model` field is parsed and retained on the skill, but an inline invocation
  does not switch the session model; typed-command model selection is V2-32,
  and a forked skill uses its agent preset's model.
- `context: fork` runs the body through the host subagent provider and returns
  the child report as the tool result. The `agent` field selects a subagent
  preset; without one the child keeps the default read-only preset, so a fork
  never widens the parent's privileges. A fork is not recorded for compaction
  recall because its context is gone.
- AOX checks skill-directory modification stamps before each context snapshot
  and skill call instead of running an OS file-notification watcher. Edits,
  additions, and removals are visible before the next request without a
  dedicated thread; the trade-off is a small stat cost per turn.
- The TUI adds built-in prompt commands `/init`, `/review`, `/security-review`,
  `/commit`, and `/simplify`, and lists user-invocable skills in its command
  palette. A user invocation submits the expanded body with its skill identity
  recorded so compaction can restore it. A user-invoked `context: fork` skill
  currently runs inline in the current session; the model-facing `skill` tool
  is the fork path.

Reason: V2-30 requires path activation, a watcher, invocation policy,
policy-scoped allowed tools, fork execution through the subagent registry,
post-compaction restoration, and built-in commands.

## D-96 The hook bus has three executors and turn-boundary delivery

- CC exposes 27 hook events with command, prompt, agent, and HTTP executors,
  `if` matchers, async/rewake, `updatedInput`, and `additionalContext`. AOX
  implements the V2-31 set: PreToolUse, PostToolUse, UserPromptSubmit,
  SessionStart, SessionEnd, Stop, SubagentStop, PreCompact, PostCompact,
  PermissionRequest, Notification, CwdChanged, FileChanged, and Elicitation,
  with command, HTTP, and prompt executors. There is no agent executor and no
  per-hook `if` matcher; `matcher` remains the tool-name prefix matcher.
- `additionalContext` is accumulated per turn and delivered as one meta
  `aox.context.hook` user message immediately before the next request, so tool
  results stay adjacent to their assistant calls. A per-hook context cap and a
  per-report cap bound the queue. `updatedInput` is honored only for
  PreToolUse: it is schema-validated and the tool's own pre-check is re-run
  before policy. PermissionRequest allow may also replace the input.
- SessionStart fires once per durable session (a `hook_session_start` marker
  prevents replay), SessionEnd fires once on a clean core shutdown, and
  CwdChanged/FileChanged are observed at the next turn boundary. Watch paths
  come from hook output, are capped, and are polled by modification stamp
  rather than a background filesystem watcher. Async command hooks emit
  `{"async":true}`, keep running, and deliver bounded context through a queue
  drained on a later hook call or turn; output that arrives after the session
  ends is dropped.
- Stop and SubagentStop fire and are recorded, but a Stop decision does not
  extend or block the turn (there is no Stop continuation loop). Notification
  fires when the agent asks the user to approve a call or when a turn ends
  blocked. Prompt hooks run through the agent's model adapter on a dedicated
  runtime; the MCP elicitation registry has no prompt runner, so a prompt hook
  on that path is an advisory warning.
- HTTP hooks are redirect-free POSTs with a bounded response; header values
  interpolate only environment variables listed in `allowed_env_vars`, and
  CR/LF/NUL are stripped. AOX has no hook URL allowlist yet; the workspace
  trust gate is the boundary. Hooks never become the report decision when they
  only allow, and a PreToolUse allow still cannot override a policy deny or
  ask.

Reason: V2-31 requires the event bus, command/HTTP/prompt executors,
additionalContext/updatedInput, bounded async injection, and unchanged deny
precedence.

## D-97 Commands are typed prompt/local/panel actions with priority input

- CC models commands as a tagged `prompt`/`local`/`local-jsx` union with seven
  aggregation sources, aliases, availability filters, argument hints, model and
  effort overrides, allowed-tools, and forked execution. AOX uses
  `Prompt | Local | Panel`: prompt commands carry body, allowed-tools, model,
  effort, `context: fork`, and an argument hint; local commands are built-ins
  or user-invocable skills; panel commands open read-only ratatui surfaces.
  There is no rendered-JSX command and no seven-source merge; markdown files
  under the user and trusted project command directories remain the extension
  source, and built-ins win name and alias collisions.
- Panel commands (`/context`, `/cost`, `/diff`, `/export`, `/theme`,
  `/keybindings`, `/doctor`) execute immediately even while a turn runs because
  they read client state only. `/keybindings` and `/doctor` reuse the existing
  help and diagnostics overlays; the others build a scrollable info panel.
  `/export` writes a Markdown transcript into the session directory.
- Input priority is user-selectable: Ctrl+Enter steers the current turn, Enter
  queues the next turn, and F8 holds the message in a client-side Later queue
  that drains once the core is idle with no queued input. The queue panel shows
  core next-step entries as `now`, next-turn entries as `next`, and the local
  count as `later`. CC assigns priorities internally instead of offering these
  keys.
- Command frontmatter adds `aliases`, `hidden`, `argument-hint`,
  `allowed-tools`, `model`, `effort`, and `context: fork`. Allowed tools become
  session allow rules under policy. A command model/effort override applies
  session-wide from its next request (the durable request header records the
  actual model). A user-invoked forked command still runs inline in the current
  session, matching the skill limitation; the model-facing `skill` tool is the
  only fork path. Idle-only builtins (new, cd, add-dir, sessions) are hidden
  from the palette while a turn runs but still parse.

Reason: V2-32 requires a typed command union, aliases and hints, availability
filtering, immediate panels, and now/next/later queueing.

## D-98 Subagents have capability-checked start options and an ACP provider

- DSH advertises `agentOptions`, `agentPreset`, `outputSchema`, and
  `depthLimit`; AOX advertises the latter three. The task tool drops its default
  preset for a provider that does not support presets and rejects an explicit
  preset, schema, or depth request before any child starts. There is no
  model-route selection (`agentOptions`) yet.
- `output_schema` is an object-rooted JSON Schema in a closed subset: type,
  properties, required, additionalProperties, items, enum, const, oneOf/anyOf/
  allOf, numeric/string/array bounds, and descriptions. `$ref`, pattern
  properties, and other unbounded keywords are rejected. The schema is validated
  before start; the child's final message must parse as JSON and validate, or the
  run ends as `SubagentFailed`. A valid value becomes the task tool's canonical
  result and appears under `meta.subagent.structured`.
- A start request may set its own absolute-or-relative `cwd` and an absolute
  depth cap. The in-process provider starts the child in that directory and
  applies `min(request cap, provider max)`.
- `[subagent.acp]` registers provider `acp`. Each activation starts a fresh
  process (no pooling), performs `initialize`, `session/new` or `session/load`,
  and one `session/prompt` over newline-delimited JSON-RPC on stdio. Only
  committed `agent_message_chunk` text is collected; reasoning and tool traffic
  stay in the child. Permission requests are auto-answered (`reject` by default,
  or the first allow option with `allow`); credential-shaped environment
  variables are removed before configured `env` is applied. Stop reasons map
  `end_turn`/`max_tokens`/`cancelled` and treat everything else as an error.
  The provider supports resume through `session/load`, does not support forking,
  and advertises no preset, schema, or depth capability.
- The task registry for ACP children is process-local and is not rebuilt from
  the parent log after a restart; in-process children keep their durable
  `aox.subagent` metadata.

Reason: V2-33 requires object-rooted output schemas, capability checks before
start, a per-child cwd and policy profile, and a registered ACP provider that
spawns and resumes an out-of-process child.

## D-99 The team board is a file-locked sidecar with a permission relay

- CC and DSH keep team coordination in their agent runtimes. AOX keeps the
  existing CAS task board and mailbox model but moves `TeamHandle` from
  in-memory-only to an optional durable `team.json` sidecar in the session
  directory (the `open` constructor). Every operation opens `team.lock`, takes
  an exclusive OS file lock, reloads the JSON board, mutates it, writes a
  temporary file, replaces the board, and releases the lock. Claims and
  dependency checks are therefore transactional across processes and survive
  resume. A corrupt store fails mutations with `Store`; read-only views degrade
  to empty rather than panicking.
- Messages carry a kind (`message`, `permission_request`, `permission_decision`)
  and an optional `in_reply_to`. `request_permission` addresses the lead
  (`parent`); `answer_permission` accepts one decision from the addressed lead
  and rejects a second answer. Children in a team context install
  `TeamApprovalGate`, which forwards a policy approval ask to the board and
  polls for the decision (100 ms) under the child's cancellation token; the
  lead lists the request through `team inbox` and answers with `team approve`
  or `team deny`. An unanswered request is rejected after 120 seconds. In-process
  children without a team keep their previous behavior (an ask without a gate is
  `ApprovalUnavailable`).
- The built-in `coordinator` preset adds a routing prompt: split the objective
  into dependent tasks, assign one owner, keep the board current, and never
  complete a task without the owner's verified result. It does not add tools.
- AOX uses a sidecar rather than a session-log projection because team children
  write their own session logs and two processes can share one session
  directory; one append-only board file with an OS lock keeps every mutation
  ordered without a second mutable message store.

Reason: V2-34 requires a durable board and mailbox across resume and two
processes, transactional claims, a coordinator preset, and permission relay.

## D-100 The TUI adds mouse, search, Vim, and configurable input

- CC's terminal UI supports mouse selection with OSC 52 copy, transcript
  search, a sticky prompt, configurable keybindings with contexts and chords,
  Vim editing, a kill ring, paste folding, `@file` completion, automatic
  light/dark, and bottom modal surfaces. AOX implements the same interactions
  over its ratatui transcript and composer.
- Mouse capture selects committed transcript rows and columns; releasing copies
  the selected text through an OSC 52 sequence (base64) and ignores terminals
  that do not support it. Selection highlighting is a row-level background
  overlay. Wheel-up/down reuses transcript scrolling. Search covers committed
  rendered lines only, not the in-flight stream; Enter accepts the query, n/N
  wrap through matches, `/` edits it, and Esc closes. The sticky prompt is the
  first user message and the unseen pill counts messages that arrived while
  the transcript was scrolled up; returning to the tail clears both.
- `~/.config/aox/keybindings.json` maps `context:keys` to action names.
  Contexts are global, composer, transcript, search, vim-normal, vim-insert,
  mention, palette, and queue. A space-separated `keys` value is a chord that
  waits for its second key. The file reloads when its modification stamp
  changes; unknown actions and malformed files are ignored, and unmatched keys
  fall through to the built-in map. Vim mode is enabled by the file's `vim`
  flag or `AOX_VIM=1`: Esc enters normal mode; h/l/0/$, i/a/A, x, dd/yy, and p
  operate on the composer; `u` pops the kill ring rather than undoing edits.
  Ctrl+U kills the current line, Ctrl+Y yanks, and Ctrl+R cycles matching
  history entries.
- Pastes over 500 characters or 6 lines fold to `[paste #N: L lines]` with the
  full text (bounded at 100k characters) expanded at submit. Image `@` tokens
  render up to three chips in the composer title; clipboard image import is not
  implemented. `@query` completion walks the workspace (depth 6, 2,000 files,
  skipping `.git`, `target`, `node_modules`, `.aox`, `dist`, `build`), ranks by
  a case-insensitive subsequence score, and replaces the token with
  `@path ` on Enter/Tab. Search, mention, and info panels render in a
  bottom-anchored modal layer, covered by snapshots.

Reason: V2-35 requires each listed interaction, hot-reloading keybindings,
tested Vim and kill-ring behavior, n/N search jumps, and golden coverage.

## D-101 The local credential store encrypts with DPAPI and resolves references at consumption

- DSH's local provider keeps a private YAML file readable only by the OS user,
  snapshots the launch environment once, and resolves a reference per operation
  through the store, the launch environment, the project `.env`, and the
  harness-home `.env`. Its records live in the same file and the only record
  write path is a serialized read-modify-write.
- AOX keeps the same reference grammar, precedence, description fields,
  empty-is-absent rule, masking rule, record address space, and serialized
  `modify_record` mutation. The document is JSON encrypted with Windows DPAPI at
  user scope (application entropy included) at
  `~/.config/aox/credentials.bin`; non-Windows hosts use an owner-only file mode
  instead. MCP OAuth grants are `mcp-oauth/<server>` records in this document,
  and the legacy plaintext store is imported once and removed.
- References are resolved when a consumer is constructed rather than on every
  model request: provider headers and keys at provider construction, MCP
  environment/header/auth values at connection start, and OAuth secrets at flow
  start. A rotation therefore reaches the next connection or provider rebuild,
  not the very next request within one running adapter. The environment layer
  is read live rather than from a launch snapshot, so a variable exported after
  startup is visible without restart; `.env` files are read when the store is
  created.
- `CredentialInfo` follows DSH's view: configured, source, writable, and an
  optional masked stored preview. Errors, record Debug, diagnostics, and the
  diagnostics export name references and sources only.

Reason: V2-36 requires a secure Windows backend, the four-layer precedence,
OAuth token persistence, and diagnostics redaction without introducing a
second credential format or leaking values into logs.

## D-102 ACP and SDK expose shared commands, host hooks, and live reloads

- DSH's ACP bridge advertises HTTP MCP and list/resume/close session
  capabilities, while its SDK server routes a native command set through
  `session/query` and carries richer command timing. AOX mounts ACP client HTTP
  MCP servers through the shared MCP config path, advertises `loadSession`, adds
  `session/load`, and paginates `session/list` with a canonical opaque cursor;
  `limit` is an AOX extension bounded at 100.
- AOX moves the typed slash-command registry into `aox-commands`, shared by the
  TUI and SDK. The SDK lists only commands it can execute without a host UI and
  dispatches plan/goal/compact/cancel natively; prompt and skill commands are
  submitted as ordinary user messages after applying their tool grants and
  model/effort metadata. TUI-only panels and session-management built-ins stay
  out of the SDK catalog.
- When the SDK client opts in with `hostHooks`, prompt hooks become
  `hook/prompt` reverse requests. The synchronous hook runner blocks one hook
  worker while the async transport loop answers the request; a timeout or a
  closed client fails the hook closed. Command reload re-discovers user and
  trusted project commands. Plugin reload re-reads the registry, refreshes
  commands, and upserts digest-verified plugin MCP servers without an approval
  prompt; there is still no in-process plugin runtime.
- Both adapters share `aox-adapter` config validation and `CoreSettings`, so
  policy, sandbox, trust, and MCP handling stay on one path.

Reason: V2-37 requires ACP HTTP MCP mounting, pagination, `loadSession`, SDK
command list/dispatch without a model turn, host hooks, and live reloads while
keeping the no-CLI, no-plugin-runtime surface.

## D-103 Observability stays local, session-sourced, and content-free

- CC exposes richer usage accounting and diagnostics surfaces; DSH keeps a
  host/remote observability composition. AOX keeps an in-process metrics view
  and an opt-in JSONL trace. There is no OpenTelemetry exporter, remote
  collector, log rotation, or upload.
- Per-session cost is derived from recorded token usage and a static advisory
  price table for catalog models; unknown models report no cost. It is not an
  invoice and does not model discounts, cache pricing changes, or provider
  credits.
- Metrics are replayed from the session log at open, so resumed sessions report
  session totals. Live counters include events observed in this process. Trace
  records cover recovery and working-directory changes with booleans and
  counts only; paths, prompts, arguments, and outputs never enter a trace.
- Cache-break attribution reuses the existing request-header reasons (tools,
  system prefix, parameters/model, retry, compaction) instead of inferring
  breaks from provider cache counters. A provider reporting zero cache reads
  without a header change therefore does not create a break.

Reason: V2-38 requires per-session cost, token histogram, cache read/write,
cache-break attribution, auto decision counts, and recovery/cwd traces without
adding a remote dependency or content to diagnostics.

## D-104 Request assembly is incremental; the session index is advisory

- AOX keeps one surface cache and one request assembler per agent across turns.
  Appends merge into a shared message vector; positional replacements rebuild
  it, and histories whose normalization would change (trailing reasoning,
  orphan reasoning, invalid tool pairs, empty messages) take a full
  normalization copy. The provider request shares the assembled `Arc<Vec>`
  instead of cloning messages per step.
- The JSONL store writes a best-effort `session-index.json` at the session root.
  Entries are keyed by file length and modification time and hold a header and
  summary. List and header reads use a matching entry; a miss recomputes and
  refreshes it. The index is never the source of truth, has no lock of its own,
  and a missing or corrupt file only costs a rescan.
- AOX stores no derived checkpoint of provider messages. Reconstructing a
  request after resume still replays the logged surface; the index accelerates
  listing and header lookup, not message derivation.
- The benchmark records a 10k-event open and a 1k-event append, plus a cached
  tail request assembly; the recorded runner is in `benchmarks/baseline.json`.

Reason: V2-39 requires no per-step full message clone or full log re-derivation
while keeping the session log as the only message store.

## D-105 Browser automation is an external MCP preset

- DSH's browser-use subsystem registers one in-process browser backend and
  owns each Session's browser resources through that provider. AOX has no
  in-process browser runtime; it launches Playwright's or Chrome DevTools' MCP
  server through `npx` as a normal stdio MCP client.
- The preset pins the reference package versions, passes `--isolated`, and keeps
  the browser headed unless the user appends a headless flag; DSH's experimental
  providers default to headless and resolve a local CLI through Node. AOX uses
  `npx`, so the first start may download the pinned package.
- The preset is per session because every core owns its MCP manager. Tools are
  namespaced by the manager (`mcp__<server>__<tool>`) and keep the MCP
  open-world capability and approval policy. The preset disables MCP sandboxing
  so the Windows batch launcher and browser process can run; this is an
  explicit opt-in, and the browser remains outside the workspace sandbox.
- The TUI `/mcp` panel adds the Playwright preset to the running session; the
  configuration form is `[mcp.servers.<name>] preset = "playwright"` or
  `"chrome-devtools"`, with optional extra args and env.

Reason: V2-40 requires an opt-in browser MCP preset, one client per session,
namespacing, shutdown on close, open-world policy, and a mock-server test
without adding an in-process browser stack.

## D-106 Profiles are config-selected Rust patches, not a composition runtime

- CC and DSH compose settings through host-specific profile or plugin layers.
  AOX keeps a closed registry of plain-Rust patch ids and applies them to
  `CoreSettings`; configuration selects a named profile and lists ids in order
  but cannot introduce code, a Cordis plugin, or an in-process runtime.
- Built-in ids cover provider, model, read-only tool policy, and manual/auto
  permission mode. Unknown names, duplicate or empty lists, and unknown ids
  fail closed before session creation. The selected name is written to the
  session header and wins over the current configuration on reopen; a header
  profile whose definition is missing fails the open rather than silently
  falling back.
- `AppliedProfile` keeps one snapshot per applied patch. Reverting restores
  snapshots newest-first, which makes each entry's lifetime reversible without
  re-deriving the base configuration.
- Profiles are applied before adapter resolution and runtime assembly, so the
  route, tools, and policy all see the same overlay.

Reason: V2-41 requires ordered id-addressed patch layers, named profiles,
durable selection, reversible entries, fail-closed unknown ids, and no plugin
runtime.

## D-107 Wave 1 capability isolation and replay fixes (2026-12-02)

- Project config capability isolation. `reject_project_widening` now rejects
  project-defined `[[hooks]]`, `[lsp]` servers, `[subagent.acp]`, and
  `[plugins].market_index`, in addition to providers, allow rules, relaxed
  modes, MCP servers, and profiles. These keys are code-execution or
  distribution surfaces and must stay user-level or `--config`-level. Trust
  remains an explicit grant; the guard removes the undocumented capability
  widening that trust used to carry.
- Hook-rewritten input is re-policed. A `PermissionRequest` hook may return
  `updatedInput`, but the updated input is now re-evaluated through the policy
  engine. A new deny refuses the call, a new ask requires the approval gate, and
  the hook's allow cannot bypass either. The re-evaluation records a
  `PolicyDecided` event when the engine produces an audit.
- Automatic compaction prefers session memory. Both automatic paths pass
  `prefer_session_memory = true`; a current session-memory digest is used
  directly, and an LLM summary is the fallback. The compaction marker's
  `fallback` field now reports whether memory was a fallback (`true`) or the
  preferred source (`false`), not the caller's preference flag.
- The summary prefix is no longer excerpted. `plan_compaction` keeps the full
  summarized messages, so `summary_request` reuses a byte-identical
  conversation prefix and only appends the instruction. Tool-result pruning
  remains a separate pre-request/compaction step.
- Approval decisions are flushed before an always-allow session rule is
  installed, so a later writer failure cannot leave an active unlogged rule.
- Plugin contribution consumers are wired. Enabled, granted plugin manifests
  now load command markdown, skill directories, agent markdown, hook JSON,
  LSP JSON, and prompt sections into the runtime. Commands/skills/agents are
  below user/project precedence; prompt sections are framed untrusted context;
  hooks and LSP servers execute at user trust; plugin LSP env values are literal
  and cannot resolve credential references. This supersedes D-54's deferred
  consumers.
- Tool-result replacements are frozen once sent. The aggregate budget builds a
  `ContentReplacementState` from results earlier than the latest
  `RequestHeader` and skips those call ids. Results that were already visible
  to a dispatched request keep their text; only fresh results are replaced.

Reason: close the audit's high-severity trust finding and the three context
fidelity gaps without changing the log-truth, deny-first, or fail-closed
architecture.

## D-108 Wave 2 observability, cache, and scheduling (2026-12-02)

- Anthropic requests now carry one message-level `cache_control` breakpoint on
  the last message (inside the last text/tool-result content block), in addition
  to the stable system/tools prefix. A long session reuses its conversation
  prefix instead of only the instruction prefix.
- Metrics gained LLM/tool/turn wall times, timed-turn counts, latest context
  tokens/window/occupancy, and an input/output/cache breakdown. F3 shows the
  latency and occupancy inline with the runtime and usage rows.
- `TelemetrySink`/`JsonlTelemetry` provide an optional, redacted copy-consumer
  for committed session events. The session log stays authoritative; there is
  still no OTLP/remote collector or durable outbox.
- The schedule store takes a lifetime owner lock (`<store>.lock`). A second
  process fails closed instead of firing and rewriting the same durable tasks;
  `shutdown` releases the lock so an in-process restart can reopen it.
- MCP instructions are read from the live manager on every context build, so
  connect/disconnect changes produce context-snapshot deltas instead of a
  construction-time snapshot.
- Bypass permission mode still honors managed-policy tool ask rules; user ask
  rules remain bypassable by the explicit bypass mode.

Reason: close the audit's observability, cache, and scheduling gaps without
adding a second store, a remote collector, or a new runtime.

## D-109 Nested delegation and file rewind (2026-12-02)

- Nested delegation. The CC reference exposes its task/agent tools to children
  subject to the delegation depth limit. AOX now registers the task tool, the
  durable agent catalog tools, and a session-scoped `task` allow rule in a
  child whose depth is below `[subagent] max-depth`; the child's prompt states
  whether it may delegate further. The rule is created only for that child
  policy, so a preset that disallows `task` never gains delegation by being
  spawned. Unlike CC's global tool pool, a child still assembles from the
  in-process provider registry, so an ACP provider remains unavailable below
  the root unless it is registered for that child.
- File rewind. The CC reference stores file-history backups under the user
  configuration directory and records a `file-history-snapshot` message in the
  transcript. AOX keeps snapshots in a per-session sidecar,
  `<session>.file-history/history.jsonl` plus content-addressed `blobs/`, so the
  session log remains the only message store and rewind state never enters the
  model surface. `write_file`/`edit_file` record prior bytes after policy and
  approval; `/rewind` restores the contiguous records of the latest turn
  newest-first and deletes files the turn created. Divergences: only one turn
  can be rewound (no checkpoint picker), shell mutations are not snapshotted,
  and a child session keeps its own history rather than sharing the parent's
  checkpoint.

Reason: add CC's rewind and nested-delegation capabilities without introducing
a second mutable message store or widening a preset's tool scope.

## D-110 Managed mode locks, observability, and live progress (2026-12-02)

- Managed policy `[modes]` locks. A policy file may set `allow_bypass = false`
  or `allow_auto = false`. The core clamps a configured, resumed, or reloaded
  mode to `default`, hides locked choices from settings, and rejects a locked
  transition through the settings, SDK, and ACP boundaries. Managed ask rules
  still apply in bypass. Diagnostics names the locking policy source.
- Approval arming and bypass confirmation. A new approval ignores approving
  keys (Enter, `y`, `a`) for `ui.approval_arming_ms` (default 750); deny keys
  stay immediate. Repeated key events never approve. Selecting bypass in
  settings or the permission row requires a second confirmation.
- OTLP telemetry. `OtlpTelemetry` maps redacted session events to OTLP/HTTP
  JSON logs with a bounded queue and batch/time flush. It is opt-in through
  `AOX_OTLP_ENDPOINT`; the session log remains authoritative and no durable
  outbox is added. Headers come from `AOX_OTLP_HEADERS` and reject line breaks.
- Session query. `JsonlSessionStore::query` filters summaries by cwd/model and
  scans message text with bounded snippets; the SDK exposes `sessions/query`.
  This is deliberately a streaming scan, not a second full-text index.
- Request prompt logging. Every system prompt is logged once per digest as an
  ignorable `request_system` custom event, so a request can be reconstructed
  from the log without logging credentials. Compaction summaries already log
  their envelope.
- Full policy ledger. `PolicyEngine::decision_with_audit` now returns an audit
  for every mode, not only Auto; `PolicyDecided` carries the mode, reason, and
  signals. Decision ordering is unchanged.
- Trace rotation. `AOX_DIAGNOSTICS_LEVEL` filters by severity, the JSONL trace
  rotates at 8 MiB to `<name>.1`, and request/compaction lifecycle events are
  recorded as metadata only.
- Live child progress. The task registry records the last tool/assistant
  activity and recent tools while a child runs; a durable child with an open
  turn is marked interrupted. The parent model still receives only the
  settlement notice, matching the CC sidechain boundary.

Reason: close the managed-policy, observability, and progress gaps without a
second message store, a full-text index, or exposing child transcripts to the
parent model.

## D-111 Prompt cache, web tools, hook SSRF, and budget continuation (2026-12-02)

- Prompt cache policy. `[cache]` selects enabled, TTL (`5m`/`1h`), the global
  scope, and the message breakpoint. The Anthropic adapter marks the whole
  system block when there is no cache boundary (previously such a request
  emitted no marker) and never emits a marker when caching is disabled.
- Web tools. `[web] enabled = true` registers `web_fetch`; a configured
  `search_endpoint` additionally registers `web_search`. Both are open-world
  tools. A hostname is resolved once, every resolved address must be public,
  and the resolved addresses are pinned for the connection; a trailing root
  dot is stripped, single-label hosts and URL credentials are refused, and
  IPv4-mapped/CGNAT/reserved literals are rejected. Redirects are followed only
  within the same scheme, port, and host (with or without `www.`); a cross-host
  redirect returns a `REDIRECT DETECTED` result so the model must make a new,
  separately approved call, matching the reference. HTML conversion removes
  active and hidden elements and decodes entities, and every fetched or
  searched result is prefixed with an untrusted-content notice and a truncation
  footer. AOX does not run a secondary summarization model; it returns bounded
  extracted text. They are absent by default.
- Hook SSRF. HTTP hooks reject loopback, private, link-local, CGNAT, reserved,
  multicast, and IPv4-mapped targets unless `allow_private = true`; hostnames
  are resolved and pinned after the check, and redirects are never followed.
  Tool failures fire the new `PostToolUseFailure` event in addition to
  `PostToolUse`; the hook protocol is unchanged.
- Crash notice requeue. A reopened core builds a stable settlement notice for
  every catalogued child that settled or was interrupted without a matching
  notice message id (`subagent-notice:<child>`), so the parent learns about a
  child once without a second store.
- Token-budget continuation. `[agent] token_budget` counts only generated
  output tokens, continues a finished no-tool-call response below 90% of the
  budget, records an `aox.budget` custom event and a plugin nudge, and relies
  on the reference's diminishing-returns rule instead of a fixed continuation
  cap. Stop/SubagentStop hooks run at each no-tool completion before the
  budget decision; `preventContinuation` or `continue: false` ends the turn.
  Subagents do not inherit the budget.

Reason: close CC's cache/web/hook-surface gaps and the long-task budget gap
without adding a second store, an in-process plugin runtime, or unvalidated
network access.

## D-112 MCP prompt commands and forked skills (2026-12-02)

- MCP prompts. `prompts/list` is captured at connect and refreshed on
  reconnect. Each prompt becomes a `server:prompt` slash command; its arguments
  are `key=value` pairs, or the prompt's single declared argument when the user
  supplies bare text. The TUI fetches the prompt off-thread and submits the
  rendered text as an `aox.mcp` notice; the SDK exposes the same action as
  `kind: "mcp_prompt"`. Prompt names are sanitized to lowercase command
  components. Unlike the reference's client-side prompt picker, AOX has one
  command registry shared by the TUI and SDK.
- Forked skills. `SKILL.md` now parses `effort`. An inline slash invocation
  grants the declared tools and applies `model`/`effort` before running;
  `context: fork` starts a child through the subagent provider and delivers the
  report as an `aox.skill` notice instead of inlining the body. A fork never
  mutates the parent session's grants or model route. An inline invocation
  still records the body for post-compaction restoration. The parent turn does
  not wait for the fork. Passing the skill's tools/model to the fork child is
  not yet wired; the child uses its agent preset.

Reason: expose the reference's MCP prompt and forked-skill surfaces without a
second command system or a blocking child call in the TUI.

## D-113 Foreground conversion and per-surface grants (2026-12-02)

- Foreground-to-background conversion. A foreground shell with an attached job
  service starts in the same registry as a background job; if it is still
  running when the tool timeout expires, the tool returns a successful "still
  running as job <id>" result and the job keeps its output ring. A terminal
  foreground wait consumes and removes the record, so `job_list` does not show
  commands whose result already returned. `wait_agent` detaches on timeout
  instead of returning `Timeout`, leaving the child running until its
  settlement notice.
- Per-surface plugin grants. The TUI plugin panel edits a grant surface by
  surface (including the sandbox mode) and applies it through
  `enable_plugin_with_surfaces`; the registry still rejects any surface the
  manifest did not declare, and an unsandboxed grant needs the explicit
  acknowledgement. This replaces the previous all-or-nothing enable path for
  hosts that can present the details.

Reason: close the long-task conversion and grant-visibility gaps without a
second job store or a broader plugin authority.

## D-114 MCP sampling, roots, and removal (2026-12-02)

- The MCP client advertises `sampling` and `roots`. `sampling/createMessage`
  is routed to a host handler backed by the current LLM adapter; text content
  is mapped to a `ModelRequest` and the result is returned as an assistant
  text block. `roots/list` returns one file root for the session workspace.
  Neither the request nor the response enters the session surface.
- `remove_server` closes the connection, removes the configuration from the
  live manager, drops its prompts, and republishes the tool snapshot; the TUI
  MCP panel binds `x`. The reference exposes the same removal surface.
- AOX remains an MCP client. MCP server mode and the legacy HTTP+SSE client
  transport are explicit non-goals in ADR-013; stdio, Streamable HTTP, and
  WebSocket remain supported.

Reason: complete the client-side MCP parity that does not require AOX to host
MCP servers or keep a superseded transport.

## D-115 Memory hierarchy and age (2026-12-02)

- `MemoryStore` merges managed (`%PROGRAMDATA%/AOX/memory`), user
  (`~/.config/aox/memory`), and project (`<workspace>/.aox/memory`) roots.
  Levels are ordered managed > user > project in the merged index and recall
  scoring; only the project level is writable. A multi-level index carries a
  per-level age heading. The default roots participate only when the directory
  exists, so an unprovisioned machine keeps the previous project-only behavior.
- This is a lexical, deterministic hierarchy rather than the reference's
  model-selected memory recall and background consolidation. The provider seam
  is unchanged, so an embedder can still replace recall and post-compaction
  restoration.

Reason: add the reference's memory levels and freshness without adding a
second index store or a background model call.

## D-116 Fidelity review corrections (2026-12-03)

- File rewind. The sidecar record distinguishes `Absent`, `Stored`, and
  `Unavailable` pre-write states. A failed read or blob write is recorded as
  unavailable and makes rewind refuse that path before mutating anything; a
  missing blob must never be read as "the file did not exist". The newest
  after-digest for a path is used for the external-change check, the earliest
  before-image is restored, all paths are validated before the first mutation,
  and the caller passes the session's latest completed turn so a turn that
  changed nothing cannot rewind an older one. This is the per-turn equivalent
  of the reference's one-backup-per-file snapshot.
- Managed mode gate. The agent holds a host-installed mode gate backed by the
  live managed-mode set. Plan approval, resume, and direct mode changes consult
  it, so a locked Auto/Bypass mode cannot return through plan approval after a
  policy reload; plan approval falls back to Default. Subagent factories share
  the parent's live mode instead of the mode captured at session open.
- Nested delegation. A child's `task` catalog is filtered to presets within the
  child's effective capabilities: a read-only child sees only read-only
  presets, and a child without shell cannot launch a shell preset. Built-in
  explore/review/plan presets explicitly disallow `task`, `write_file`,
  `edit_file`, and `shell`. This is the reference's tool-intersection rule.
- MCP prompts. A fetched prompt is delivered through the host notice path as
  `aox.mcp`; the previous user-message path was rejected by the queue's source
  check, so successful prompts were discarded.
- Plugin skills. `SkillRegistry` reads `SKILL.md` directly from a root as well
  as scanning child directories, so a granted plugin skill directory is
  discoverable while catalog roots keep working.
- Context pressure. Metrics keep provider prompt pressure and signed surface
  movement separately, sample the surface at each usage event, add assistant
  output tokens, reset on compaction summaries, and clamp the displayed
  percentage. A resumed session therefore does not show a frozen last-response
  total.
- OTLP. When the host opens a core without a Tokio runtime (the TUI main
  thread), the telemetry sink receives its own thread and current-thread
  runtime instead of being silently dropped.
- Schedules. A read-only core never opens the store, takes the owner lock, runs
  catch-up, or starts the timer. A failed delivery is not retried on every
  tick; the failed occurrence is remembered, recurring tasks advance, one-shot
  tasks end, and only `run_now` or the next natural occurrence retries.
  Deliveries reserve their message id before the attempt, so a retry reuses the
  same identity and the target inbox deduplicates it. `list` reports an
  unavailable store instead of showing an empty list.
- Budget continuation and Stop hooks. Stop/SubagentStop hooks run at every
  no-tool completion before the budget decision, and `preventContinuation` or
  `continue: false` ends the turn. Output-token accounting, the nudge wording,
  and the removal of a fixed continuation cap follow the reference.
- Frozen replacement ledger. One `ContentReplacementState` lives for the
  conversation; once a request containing a result is dispatched, that result
  is frozen and cannot be replaced retroactively. The previous header-only
  heuristic is used only to seed a resumed conversation.

Reason: align the reviewed subsystems with the reference implementations'
actual state models and failure behavior instead of effect-equivalent
approximations.

## D-117 Attachment taxonomy and at-mentions (2026-12-03)

- `AttachmentSource` distinguishes mentioned files, IDE selections,
  diagnostics, changed files, and task status. `render_context_attachments`
  renders whole entries under one 32 KiB budget and sixteen-entry cap; a
  per-request image cap remains `MAX_MEDIA_PER_REQUEST`.
- A user message's `@path` mentions are expanded into bounded, workspace-only
  text. Absolute paths outside the workspace, binary files, and missing files
  are ignored. `CoreHandle::submit_message_with_attachments` lets an IDE,
  diagnostics source, changed-file list, or task board supply the remaining
  sources through the same renderer.
- Unlike the reference, AOX does not parse IDE-specific protocols; it exposes
  one typed host seam, and the TUI only produces mentioned-file context today.

Reason: add the reference's attachment sources without coupling the core to a
specific editor protocol or a second message store.

## D-118 Profile capability composition (2026-12-03)

- A named profile keeps its ordered Rust patch ids and may add five optional
  ordered capability lists: plugins, MCP servers, hooks, skills, and agent
  presets. Absent means "leave as assembled"; present (including empty) is an
  exact allowlist. Existing patch semantics are unchanged.
- Capability references are identities already present in the assembled
  session: plugin manifest ids, MCP server names, skill names, preset names,
  config hook ids, and host-assigned plugin hook ids. Plugin contributions are
  attributed with their plugin id at load, so a profile can rebuild the
  plugin-derived set without re-reading the registry or duplicating hooks/LSP/
  MCP servers/roots/files/sections.
- Selection can only narrow. It cannot enable a disabled plugin, install or
  approve a market/MCP item, define a hook/skill/preset, or widen a plugin
  grant. Unknown, duplicate, disabled-plugin, unselected-plugin, and over-cap
  references fail the open before the session directory is created; reopening
  fails closed if a referenced item disappeared.
- Ordering: plugin list order is contribution flattening order; MCP list order
  is the configured vector order (the manager still keys by name); hook list
  order is hook execution order; skill and agent list order is catalog order.
  Config hooks without an explicit id are not addressable and are dropped when
  a hooks list is present.

Reason: DSH composes capabilities from bundle packages and executable
configuration; CC merges plugin contributions implicitly by source. AOX keeps
profiles data-only and the Rust patch registry closed, but exposes the same
selection/ordering freedom over the already-authorized set, with fail-closed
validation instead of warn-and-skip. There are no bundle packages, config
expressions, groups/includes, or live recomposition.

## D-119 Job, team, and schedule lifecycle log events (2026-12-04)

- Job, team, and schedule observers write custom lifecycle records (`aox.job`,
  `aox.team`, `aox.schedule`) directly to the session JSONL log instead of
  maintaining a separate timeline database. `LifecycleProjection` folds those
  records into a bounded 128-entry timeline exposed via
  `CoreHandle::lifecycle_timeline()` and rendered in the TUI Activity modal's
  `Timeline` tab.
- Unlike DSH's multi-stream UI trajectory timeline, AOX keeps a single session
  log as the only mutable store and derives a uniform read-only projection from
  `SessionEventData::Custom` entries.

Reason: preserve single-store session replay across restarts while giving both
programmatic callers and the ratatui TUI unified operational visibility.

## D-120 Durable team journal, write scopes, and mailbox wake (2026-12-04)

- Shared team boards under `team.json` now write append-only
  `BoardJournalRecord` deltas to a sibling `team.journal.jsonl` file and
  catch up or reconstruct the board on open when `team.json` is absent or behind
  the journal sequence. `TeamHandle::replay_journal` projects any journal path
  directly without mutating live handles.
- Tasks support workspace-relative `write_scopes`, active-task overlap warnings
  in `BoardProjection`, lead `reassign`, and owner/lead `edit` and `reopen`
  actions. `MailboxWake` notifies matching parent (`Command::Notice`) or
  child (`Weak<Mutex<Inbox>>`) recipients when `team.send` delivers a message.
- Divergences from `claude-code` teammate mailboxes and `deepseek-harness`
  `@deepseek-ai/dsh-agent-team`: AOX retains a single file-locked JSON snapshot
  paired with its append-only delta journal rather than splitting per-agent JSON
  inboxes under `~/.claude/teams`, and wakes in-process parent/subagent inboxes
  synchronously rather than spawning tmux/iTerm2 teammate processes.

Reason: allow multi-handle crash recovery, conflict visibility, and idle
parent/worker wakeups without adding OS-specific terminal backends.

## D-121 Notebook edit/read and PDF document block path (2026-12-04)

- `ContentBlock::Document` carries base64-encoded PDF payloads (up to 4 MiB)
  for native Anthropic `{"type": "document", "source": ...}` requests, falls
  back to `[document: ...]` text summaries on OpenAI-compatible adapters,
  participates in media slot estimation and `MediaTooLarge` stripping, and lets
  `PdfReadTool` inspect image-only `%PDF-` files that lack extractable text.
- `NotebookReadTool` tracks reads via `crate::record_read`, resolves cells by
  explicit `cell_id`, and extracts `image/png`/`image/jpeg` cell outputs;
  `NotebookEditTool` adds structured `replace`/`insert`/`delete` operations by
  `cell_id` or `cell_index` (instead of whole-notebook string replacement) while
  preserving `nbformat >= 4` / `nbformat_minor` metadata and tracking read/write
  staleness.
- Divergence from `claude-code`: AOX relies on native Anthropic document blocks
  and extracted text rather than shelling out to external PDF rasterizers for
  page-by-page PNG rendering.

Reason: support visual PDFs and structured Jupyter notebook workflows cleanly
inside AOX's single-binary Rust tool runtime without new host binary deps.

## D-122 Managed job journal, purge, and kill semantics (2026-12-04)

- Background shell/monitor jobs persist lifecycle records (`aox.job`) into the
  session JSONL log and maintain a bounded on-disk job journal for crash-safe
  reload and `purge`/`kill` transitions (`crates/aox-jobs`).
- Unlike `claude-code`'s in-memory `TaskState` map and `deepseek-harness` SQLite
  job rows, AOX keeps job state single-owner per workspace directory without an
  embedded database.

Reason: keep job state recoverable across restarts without introducing SQLite.

## D-123 Durable delegation policy, nested recovery, and preset intersection (2026-12-04)

- Parent sessions persist delegation-policy and active preset constraints in the
  session log so resume enforces `allowed_agent_presets` and depth bounds rather
  than falling back to launch defaults (`crates/aox-subagent`, `crates/aox-api`).
- Nested child agents emit live progress notices, recover incomplete runs, and
  derive effective skills/hooks/prompt sections as strict intersections with
  their parent capability envelope (`crates/aox-api/src/subagents.rs`).

Reason: prevent privilege amplification at depth >= 2 on resume or nested spawn.

## D-124 Schedule passive inspection, lock takeover, and fault harnesses (2026-12-04)

- `aox-schedule` exposes passive read inspection when read-only or locked by an
  active owner and records explicit takeover metadata when reclaiming a stale
  owner lock.
- Deterministic chaos/fault-injection tests (`crates/aox-api/tests/fault_matrix.rs`)
  exercise torn schedules, unwritable team journals, and crash-mid-tool recovery.

Reason: match CC/DSH schedule durability without background daemon coordination.

## D-125 Turn-scoped skill overrides and fork child isolation (2026-12-04)

- Active skill `allowed-tools` and `model`/`effort` overrides are tracked per
  turn and expire at `TurnEnd` rather than leaking into subsequent turns, while
  `context: fork` skills pass their declared tools/model strictly to the forked
  child (`crates/aox-skills`, `crates/aox-agent`, `crates/aox-api`).

Reason: avoid mutating parent turn state during forked or single-turn skills.

## D-126 Managed HTTP-hook allowlists and Stop decision enforcement (2026-12-04)

- `aox-hooks` enforces managed policy allowlists for HTTP hook URLs/hosts and
  forwarded environment keys, preserving SSRF address-pinning guards.
- Recorded `Stop`/`SubagentStop` hook verdicts (`block`, `preventContinuation`)
  take precedence at no-tool completion boundaries, matching CC hook semantics.

Reason: allow strict enterprise HTTP-hook governance alongside pinned DNS checks.

## D-127 MCP sampling consent, accounting, and live roots (2026-12-04)

- `aox-mcp` implements `sampling/createMessage` gated behind an explicit human
  consent prompt, model/token bounds, and turn token accounting instead of auto-
  answering server sampling requests, and emits `notifications/roots/list_changed`
  when workspace roots update (`crates/aox-api/src/mcp.rs`).

Reason: allow interactive sampling workflows safely without giving MCP servers
unbounded model spend or silent workspace discovery.

## D-128 Ed25519 plugin signatures and remote marketplace index (2026-12-04)

- `aox-plugin` and `aox-config` verify detached Ed25519 manifest signatures
  (`publisher_key`, `signature`) against `trusted_keys`/`allowed_publishers` and
  `require_signature`, and support SSRF-/size-bounded `http://`/`https://`
  marketplace indexes alongside local/file catalogs (`crates/aox-plugin/src/market.rs`).
- Divergence from `claude-code` / `deepseek-harness`: AOX verifies detached
  hex/base64 Ed25519 signatures over canonical manifest JSON and rejects private/
  non-HTTPS remote market URLs unless explicitly opted in.

Reason: support verifiable third-party marketplace distribution without running
external package managers or unsigned install scripts.

## D-129 RuntimeProviders and TelemetryProvider composition seams (2026-12-04)

- `RuntimeProviders` exposes typed trait slots (`SandboxProvider`,
  `CompactionProvider`, `MemoryProvider`, `PromptProvider`, `WorkspaceProvider`,
  `TelemetryProvider`, plus optional `adapter`, `policy`, `tools`, `approval`,
  `session`, `subagent`, `presenter`) via `RuntimeBuilder` (`crates/aox-api/src/runtime.rs`).
- Unlike `deepseek-harness`'s runtime Cordis plugin graph, AOX keeps assembly
  static, typed, and `#![forbid(unsafe_code)]`.

Reason: preserve embeddability for host integrations and tests with a single
immutable assembly boundary.

## D-130 Explicit bypass-permission acknowledgement across all entry points (2026-12-04)

- Entering `BypassPermissions` via config, `CoreHandle::try_set_permission_mode`,
  SDK (`initialize`/`session/resume`), ACP (`session/new`/`load`/`set_mode`),
  TUI double confirmation, or session resume requires explicit acknowledgement
  (`permissions.bypass.acknowledged`, `AOX_ALLOW_BYPASS`, or RPC
  `bypassAcknowledged`/`allowDangerouslySkipPermissions`), downgrading
  unacknowledged sessions safely to `Default` (`crates/aox-api`, `crates/aox-sdk`,
  `crates/aox-acp`, `crates/aox-config`).

Reason: prevent config poisoning or stale session logs from silently bypassing
approval prompts.

## D-131 OAuth refresh, AWS Bedrock SigV4, and Google Vertex AI (2026-12-04)

- `aox-llm-anthropic` supports `AnthropicAuth::Bearer` backed by single-flight
  `OAuthTokenManager` token refresh and 401 refresh-retry, `AnthropicAuth::Bedrock`
  using AWS SigV4 HMAC-SHA256 signing (`aws-lc-rs`) and binary AWS EventStream
  decoding, and `AnthropicAuth::Vertex` using `:streamRawPredict` endpoints with
  literal `@` model preservation (`crates/aox-llm-anthropic/src/{oauth.rs,cloud.rs}`).
- Divergences from `claude-code`: AOX implements SigV4 signing and progressive
  EventStream decoding directly in pure Rust (`#![forbid(unsafe_code)]`) without
  pulling in the heavyweight AWS SDK crate tree, and reads credentials from
  `aox-credentials` / env profiles rather than an OS browser flow alone.

Reason: keep the single binary compact and zero-unsafe while supporting all
three Anthropic deployment transports.

## D-132 Compaction prefix/budget fidelity, memory recall, and observability depth (2026-12-04)

- Compaction groups rows by assistant `MessageId` API rounds, captures
  `pre_prune_rows` via `aox_session::assemble_rows` before `ToolResultPruned`
  runs so summarization shares a byte-identical prefix with the prior turn, and
  invalidates `read_file` unchanged-window markers on compaction (`aox-compact`,
  `aox-agent`, `aox-tools-builtin`).
- `enforce_result_budget` budgets each `(turn, step)` tool-result group
  independently and skips `read_file` outputs via `plan_batch_filtered`.
- `CacheBreakTracker` attributes fine-grained tool additions/removals/schema
  diffs, stable system-prefix digests/boundaries, model/provider/effort/param
  changes, and `cache_read_input_tokens` drops (`ttl_or_prefix_eviction`).
- `MemoryStore` applies trust-gated project roots (keeping managed/user roots
  when untrusted), symlink containment, TF-IDF/IDF term/metadata/freshness
  ranking, and excludes already-surfaced paths per conversation (`aox-memory`).
- `Metrics` / `TraceSink` / `OtlpTelemetry` / `SessionQuery` / `PolicyAuditProjection`
  complete D1/D3/D4/D5/D6/D8: `llm_timing` (`ttft_ms`, `decode_ms`) + per-tool/
  turn-outcome counters; off-runtime `OtlpConfig` worker + retry + redaction;
  time/provider/title/tool/origin/error `SessionQuery` filters + SDK wiring;
  opt-in `AOX_LOG_REQUESTS` request/compaction envelopes alongside
  content-addressed `request_system`; `(call_id, turn, step, source)` identity
  on `PolicyDecided` and a 128-entry `PolicyAuditProjection` ledger; and
  metadata-only `llm.step`, `tool.call`, and `compaction` trace spans.

Reason: achieve full semantic parity with `claude-code` / `deepseek-harness`
prompt caching, context budgets, memory ranking, and observability while keeping
the session JSONL log as the single source of truth.

## D-133 Runtime healing for provider content limits, Windows paths, and host questions (2026-12-05)

- A provider route that rejects a content block type (`document`, `image`,
  `thinking`) with an `invalid_request_error` is retried once with that block
  degraded to text; the learned limit is recorded as a durable `content_limit`
  event and restored on session reopen so a poisoned history never replays the
  same 400 (`crates/aox-agent`). This covers Anthropic-compatible gateways that
  route to providers without document support; first-party Anthropic keeps
  sending documents.
- Windows verbatim paths from `canonicalize` (`\?\C:\...`) are accepted by the
  path policy and stripped at the model-visible boundary (turn cwd, prompt,
  working-directory notice, context snapshot). Durable session headers and
  ACP/SDK `cwd` responses keep their canonical spelling.
- Question-dependent tools (`ask_user`, `exit_plan_mode`) are advertised only
  when the host supplied an answerer. The SDK passes `userQuestions` through a
  `RuntimeBuilder::with_questions` seam; an SDK session without question
  handling no longer offers plan review or asks into a void.
- Read-only builtins (`read_pdf`, `read_notebook`, `present`, `memory_recall`)
  join the default allowlist and the read-only classifier category. An
  env-only `Remove-Item Env:...` is not classified as a destructive filesystem
  command.
- The Windows sandbox helper is discovered next to the executable, in its
  parent, and in sibling cargo `target/{debug,release}` directories so a GUI
  built into its own target directory still finds `aox-sandbox-win.exe`.
- Subagent result notifications report tokens processed as uncached input,
  cache read, cache write, and output instead of a single total that makes
  cache re-reads look like new consumption.

Reason: a provider-level content rejection and a missing helper must not turn
into a permanently failing session or silently unusable shell, and hosts must
not advertise interaction tools they cannot answer.

## D-134 Adversarial-audit hardening (2026-12-05)

- OpenAI-compatible history replays `reasoning_content` only when the producing
  message came from the same provider and model and that model is a DeepSeek
  reasoning model; cross-route or non-DeepSeek history drops the field. This
  mirrors pi-ai's same-model signature gate while keeping DeepSeek thinking
  tool turns valid (`crates/aox-llm-openai`).
- Anthropic thinking follows the model: Claude 4.6+/5.x/Fable routes send
  `thinking: {type: adaptive}`, known pre-4.6 Claude routes keep
  `enabled + budget_tokens`, and non-Claude gateway routes send no thinking
  block (`crates/aox-llm-anthropic`).
- Provider document failures (page limit, invalid/password-protected PDF,
  document size) degrade the document like an unsupported block; media-size
  classification includes PDF/document so the existing media-offload path can
  strip them.
- `plain_path` strips `\?\` only for drive-letter paths; verbatim volume,
  GLOBALROOT, PIPE, and device prefixes are rejected by the path policy instead
  of being resolved as relative paths. `read_pdf` and `read_notebook` now run
  through the same `PathPolicy` read check as `read_file`.
- CR is treated as a compound-command separator everywhere a command is split
  (policy, rule matching, command base, classifier), closing a PowerShell
  statement-smuggling path.
- A sandbox helper inside a workspace-write root is refused: the helper runs
  with the parent token, so a model-writable helper is a privilege boundary.
  Developers must point `AOX_SANDBOX_WIN` at an install outside the workspace
  or use `danger_full_access` deliberately.
- A foreground shell call falls back to direct execution when the background
  job budget refuses registration, instead of failing every foreground command
  once ten jobs are live.
- Child-agent, MCP elicitation, and MCP sampling questions share a projected
  question gate: it inserts into `QuestionProjection`, publishes `Projections`
  and a `CoreEvent::Question`, and therefore becomes answerable through
  `CoreHandle::respond_question` and every frontend (TUI, SDK, ACP, GUI).
- Images rejected by the route's capability model are degraded before
  dispatch and recorded as a durable content limit, matching the provider-400
  recovery path.

Reason: close the remaining persistent-400, path-escape, command-smuggling,
and unreachable-consent paths found by the independent adversarial audit.

## D-135 Fusion deep audit and parity hardening (2026-12-06)

- **Session data plane, compaction, and attachments (`aox-session`, `aox-session-jsonl`, `aox-compact`, `aox-prompt`, `aox-agent`, `aox-api`)**: `SurfaceCache::sync` tracks `last_seq` watermarks and `rebuild_generation` so out-of-order or replaced events rebuild cleanly (`Assembler` validates row boundaries). Synthetic missing-tool-result repairs carry `.with_error(true)`. Compaction slices rows by sequence boundary, clamps `max_output_tokens` to route limits, passes provider kind into media accounting (`excess_media` FIFO order, accurate `File`/`Document`/`ToolCall` estimates), excludes budget-omitted items from `RenderedContextSnapshot`, and enforces `SUMMARY_SYSTEM` with empty tool schemas and zero-tool-use rules. `SessionView` inserts out-of-order events monotonically, and `SessionQuery` defaults `limit == 0` to `20`.
- **Windows sandbox, PowerShell 5.1 semantics, file/search tools, and jobs (`aox-types`, `aox-sandbox`, `aox-jobs`, `aox-tools`, `aox-tools-builtin`)**: Separated typed `ErrorCode::SandboxDenied` and `ErrorCode::SandboxRunnerFailure` with Low-IL `S-1-15-2-*` diagnostics and `ensure_install_outside_roots` checks over additional roots and canonical helper paths. Windows shell wrapping uses a three-branch `$LASTEXITCODE`-first wrapper preserving external executable exit codes (plus `findstr`/`robocopy` nuances), supports partial output recovery on timeout/cancel via `JobControl::start_foreground`, caps file edits at 16 MiB, tracks merged paginated `read_file` ranges, and runs `ListDir`/`Grep` via cancellable `spawn_blocking`.
- **Policy, hooks, and skills (`aox-policy`, `aox-hooks`, `aox-skills`, `aox-agent`, `aox-api`)**: Shell wildcard `Allow` rules fail closed across compound separators, while `Deny`/`Ask` strip redirections to match `restricted_shell_rules`. `Policy::shared_rules()` serves as the single live rule authority across `Agent` and `CoreHandle`; `PendingTool.hook_ask_reason` preserves `PreToolUse` `ask` decisions across sibling rule refreshes; conditional rules trigger on both `file_path` and `path` under atomic `project_trusted`; and `HookRegistry` supports `hookSpecificOutput.permissionDecision` and object-form `decision`.
- **Subagents and team control plane (`aox-team`, `aox-subagent`, `aox-api`, `aox-sdk`)**: `TeamHandle::edit` restricts `write_scopes` modifications to the team lead (`parent`), `TeamWriteScopeGuard` guards `edit_notebook` too, all delegated child approvals route through `"parent"` with synchronous `CoreApprovalGate` registration, per-child `ProviderSkillForker` preserves preset/depth caps, inactivity-resettable child timeouts apply a 6x hard cap, and early `Command::Shutdown` / panic exits invoke `shutdown_provider`.
- **Runtime, schedule, MCP, LSP, and Anthropic (`aox-api`, `aox-schedule`, `aox-mcp`, `aox-lsp`, `aox-llm-anthropic`)**: `CatalogAdapter` rebuilds live on `reload_catalog` and credential mutations; `revoke_workspace_trust` clears session project trust/rules immediately; resumed sessions reload workspace-scoped `.aox/config.toml`; and non-read-only file-backed sessions share a reference-counted in-process `ScheduleService` lease (`SharedScheduleDelivery`) instead of tripping single-process store locks. `CronSpec` parses steps in `i32`, `ScheduleService` honors `retry_ms` single delivery retries, `RRuleSpec` expands `MONTHLY`/`YEARLY` ordinal `BYDAY` + `BYMONTH`, MCP `HttpTransport` surfaces empty POST-SSE EOFs as `Closed`, `McpClient` cleans up failed handshakes, `McpManager` supervises dynamically added servers and auto-reconnects disconnects with backoff, LSP subprocesses filter secret-shaped env vars, and `AnthropicAdapter` emits `output_config.effort` on adaptive thinking plus SHA-256 `thinking_digest` `replay_state` and typed Bedrock `:exception-type` mapping.
- **ACP, SDK, and agent loop (`aox-acp`, `aox-sdk`, `aox-agent`, `aox-api`)**: `session/load` replays prior messages/cards as `session/update`s before returning; `configOptions` includes `type: "select"` alongside backward-compatible `set_config_option` fields; `prompt_blocks` supports embedded `"resource"` blocks; `PlanReview`/`Approval` questions fall back to `session/request_permission` when `session/request_user_question` fails; `session/list` filters by explicit `cwd`; `usage_update` tracks latest step occupancy; and both ACP and SDK reconcile/replay on broadcast lag. SDK `session/query` reads strictly after the submitted `message.id` and accepts `allowed_always`/`allow_always`; `Agent` gates `Stop`/`SubagentStop` on `Completed`, clears skill turn rules via RAII drop guard, resets `compaction_failures` per turn, passes active route metadata to `prompt_facts`, and supports cancellable manual compaction.

Reason: close audit gaps across all core subsystems while keeping Windows PowerShell 5.1 ergonomics, single-log JSONL truth, and backward-compatible ACP/SDK wire contracts.
