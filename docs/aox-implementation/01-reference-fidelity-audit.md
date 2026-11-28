# AOX P1/P2 Reference-Fidelity Audit

Date: 2026-11-26
Scope: P1 engine/front-end shell and P2 tools/safety, compared with the
read-only `claude-code/` and `deepseek-harness/` references.

> Historical snapshot. This document records the audit of the pre-rebuild code.
> Its line references point at files that were deleted when the implementation
> restarted under the reference-first rule. The findings remain useful as a
> checklist; the post-rebuild status is at the end of the document.

## Rule

The two reference trees are treated as assembled toys. AOX may choose a new
composition, but each block inside the new assembly must keep the behavior of
its source block. Only interfaces, composition, and the Rust implementation may
differ; block behavior must not be reinvented. This rule is now R13 in
`00-implementation-checklist.md`, in `AGENTS.md`, and in persistent project
memory.

## Block map

| Block | Source references | AOX implementation | Result |
|---|---|---|---|
| Session log / JSONL recovery | DSH `core/session`, CC transcript handling | `aox-session`, `aox-session-jsonl` | aligned |
| LLM stream / assembler | DSH `llm/llm/src/assembler.ts`; CC `services/api/claude.ts` | `aox-llm` | divergent on edge paths |
| Agent turn/step loop | DSH `core/agent-loop`; CC `query.ts` | `aox-agent` | structure aligned, cancellation/inbox/resume incomplete |
| File read | CC `FileReadTool`; DSH `tool-fs` / `str_replace_editor` | `ReadFileTool` | divergent |
| File write/edit | CC `FileWriteTool`, `FileEditTool`; DSH `str_replace_editor` | `WriteFileTool`, `EditFileTool` | divergent |
| Search | CC `GlobTool`, `GrepTool`; DSH `tool-fs-search` | `GlobTool`, `GrepTool` | divergent |
| Shell | CC `BashTool`/`PowerShellTool`; DSH `shell/*` | `ShellTool` | divergent |
| Todo | CC `TodoWriteTool`; DSH `todo/tool-todo` | `TodoWriteTool` | divergent (state ownership) |
| Ask-user | CC/DSH interaction tools | `AskUserTool` | stub |
| Tool pipeline / batch / spill | DSH `core/tools`, `spill-policy`; CC `Tool.ts`, result storage | `aox-tools` | partial |
| Policy / approval / sandbox | CC permissions; DSH approval/sandbox | `aox-policy`, `aox-sandbox` | policy shape aligned; sandbox not enforcing |
| Core API / TUI | CC/DSH frontend boundaries | `aox-api`, `aox-tui` | structurally sound; resume/errors/queue incomplete |

## Verdict

P1/P2 are a working skeleton, not yet a faithful recomposition of the reference
blocks. The session log, JSONL recovery, deny-first policy shape, approval
audit, ordered scheduler, spill traversal defense, redaction, and TUI terminal
handling are aligned or close. The file tools, search tools, shell tool, todo
state, LLM edge paths, cancellation, sandbox, and product wiring are not.

P3 should not start until the P2R remediation below is done. The current TUI
runs `CoreHandle::mock()` with an empty `ToolRegistry` and `AllowAllPolicy`, so
none of the P2 tools or policy behavior is reachable from the product.

## Critical findings

### RF-01 LocalSandbox is an unconfined passthrough
`crates/aox-sandbox/src/lib.rs:94-123` returns the caller argv unchanged with
`Enforcement::Partial`; `ShellTool` executes it with `std::process::Command`.
A `WorkspaceWrite` command therefore has full host access. DSH explicitly
forbids silent unconfined passthrough; CC only treats a sandbox as enabled when
it actually confines. This contradicts P2's own exit criterion and the
`aox-tools-builtin` README. Fix: fail closed until a real backend exists, or
implement the selected platform backend; never advertise Partial for a no-op.

### RF-02 Read-only shell classification bypasses approval
`crates/aox-policy/src/shell.rs:5-18,45-47,121-129` classifies by command
prefix only. `rg --pre '<cmd>' file` executes an arbitrary program, `git diff
--output=<path>` writes an arbitrary file, and `cat ~/.ssh/id_rsa` or
`head /etc/shadow` read any host file as "read-only". CC validates flags and
path arguments; DSH only executes shell under a resolved sandbox policy. Fix:
port CC's per-command flag allowlist and path validation, or require approval
for all shell commands until the parser lands.

### RF-03 Interrupted/truncated streams leave unpaired tool calls
`crates/aox-llm/src/lib.rs:161-167` keeps tool calls in `finish_interrupted`,
`assistant_message` copies them into the durable assistant message, and the
interrupted branch ends the turn before any tool result is written. A real
Anthropic-style request then contains `tool_use` without `tool_result`. The same
happens for a cancel between prepared calls and for a `Length` finish whose
truncated tool calls are still dispatched. DSH drops tool calls from interrupted
blocks and from max-token output; CC repairs missing results at request time.
Fix: drop or pair interrupted tool calls, synthesize aborted results for calls
already recorded, and never dispatch `Length` tool calls.

## High findings

### RF-04 P2 is not wired into the product
`aox-api/src/lib.rs:64-71` uses an empty registry and `AllowAllPolicy`;
`aox-tools-builtin` has no dependent crate. `read_file`, `write_file`,
`edit_file`, `glob`, `grep`, `shell`, and `todo_write` are unreachable from the
TUI. Register the policy engine, sandbox provider, built-ins, and approval
service in the core used by both frontends, with an end-to-end tool-call test.

### RF-05 read_file does not reproduce either read block
It returns raw whole-file text with no line numbers, no `offset`/`limit` or
`view_range`, and no returned/total line metadata. `max_bytes` is advertised but
ignored; files over 200 KB are hard-failed; empty, binary, and non-regular files
are unguarded. CC returns `cat -n` line numbers with offset/limit and guided
errors; DSH renders numbered windows and total lines. Fix the contract before
calling file tools reference-aligned.

### RF-06 write_file/edit_file lose CC's integrity guards
There is no read-before-write, no stale-file check, no atomic write, and no
create-vs-update report. `edit_file` silently replaces the first occurrence of a
non-unique string and has no `replace_all`; `old == new` succeeds. CC requires a
prior read and rejects stale or ambiguous edits; DSH uses a version-CAS and
rejects ambiguous replacements. Fix read state, uniqueness, atomic publication,
and CRLF/EOL behavior.

### RF-07 Search semantics and policy do not match
`grep` is a literal substring walk, not the regex/ripgrep search both references
expose. `glob` joins `base` and pattern as a filesystem path, so common `*.rs`
patterns do not match at depth and reference `path` calls are ignored.
`PolicyEngine` denies glob/grep calls with an omitted root (their schemas make
the root optional), yet authorizes glob against `path` while the tool executes
`base`. Absolute/`..` glob patterns and directory symlinks can escape the
workspace. Fix with one canonical root used by both policy and execution,
ripgrep-compatible matching, and per-result containment checks.

### RF-08 Shell lifecycle is not reference behavior
`ShellTool` uses blocking `std::process::Command` with no timeout, no
cancellation, no background/persistent handling, and no process-tree kill. A
hung command blocks the turn and ignores Cancel. Output is collected in full,
then byte-truncated; a UTF-8 boundary panics. Non-zero exits are always marked
`is_error`, unlike the references' command semantics. The child environment is
reduced to six variables, dropping proxies, toolchains, and non-interactive
overrides that both references preserve through an explicit scrub policy. Fix
with async process handling, a signal, timeout, output caps, exit metadata, and
reference environment semantics.

### RF-09 todo_write violates the session source of truth; ask_user is a stub
`todo_write` stores a `Mutex<Vec<Value>>` inside the tool, with no schema,
validation, counts, or session event. It is lost on resume and shared across
sessions, contradicting AGENTS.md and both references. `ask_user` always returns
an error, so a model-visible tool promises a capability it does not have.
Persist a validated todo event/projection; either implement the blocking answer
seam or remove `ask_user` from the advertised set until P4.

### RF-10 Cancellation and the P1 inbox are incomplete
`ToolContext` has no signal; `ToolScheduler` awaits every started call; skipped
calls get no aborted-before-dispatch result; typed `AbortReason` values collapse
to `UserCancel`. There is no inbox/steer/follow-up implementation, no
JSONL-backed `AgentSession`, and `--session` is parsed but ignored, so P1's
claimed resume and mid-tool cancellation are missing. Thread the signal through
tools, drain/abort the batch, synthesize results, preserve the abort cause, and
implement the inbox/resume contract.

### RF-11 Turn failures and queued input are invisible in the TUI
`CoreEvent::Error` is discarded in `aox-tui/src/app.rs`, and
`ConversationView` has no turn-end/interruption marker, so an LLM error, denied
tool, or cancellation looks like a silent turn. Queued submissions live in a
hidden in-memory `VecDeque`, with no view, steer, edit, remove, or crash
durability. The references surface both; add a notice/error view model, a
turn-end reason, and a durable visible inbox.

### RF-12 LLM edge paths diverge
`Length` is treated as success; an unterminated or empty stream silently
completes; failed attempts are not logged before retry; retries have no backoff
or retry-after handling; reasoning deltas never enter the assembled message or
derived history. DSH has explicit max-token/interrupted/empty-response rules and
a replayable block assembler; CC has request-time repair and retry settlement.
Fix the assembler, retry boundaries, and reasoning blocks before P3 adapters.

### RF-13 Tool pipeline and result governance are simplified
Argument validation is only "is a JSON object"; output schemas are empty;
post-execute cannot replace content; inactive tools remain dispatchable; tool
error codes and `is_error` are erased in derived messages. Spill I/O failures
replace successful results with errors, spill metadata overwrites existing meta,
and the spill locator lives under protected `.aox`, so the model cannot read the
full result through `read_file`. Port the reference stages and make retention
best-effort with a usable retrieval path.

## Medium findings

- `list_dir` is single-level and includes hidden/VCS/build entries; DSH renders
  a filtered two-level path listing.
- Search results are silently capped, lexically sorted, absolute, and have no
  no-match sentence or spill notice; glob can return directories.
- `restrict()` treats an empty allow list as "allow all" and ignores unknown
  names, a fail-open configuration path.
- `ToolRegistry` resolves activation once per turn and only filters advertised
  schemas; inactive tools still execute by name.
- `write_file`/`edit_file` are in-place, not atomic; CRLF matching is byte
  exact.
- `PolicyEngine` applies safety asks before allow rules and bypass, so explicit
  allow rules and `BypassPermissions` still prompt for ordinary shell/path
  actions; this is stricter than both references and must be either matched or
  documented as a deliberate AOX divergence.
- Protected-path comparison is case-sensitive on Windows; `.GIT`/`AOX-POLICY.TOML`
  aliases can evade the protected-write check when the canonical path retains
  the input case.
- `ContentReplacementState` exists but is not wired; replacement decisions are
  not frozen across turn/resume.
- P1 request headers are logged as `ParamsChanged` on every step, failed
  attempts are not durable, and `CoreEvent::Error` is ignored by the TUI.
- `--session` is parsed but ignored; every launch creates an empty session, so
  the JSONL log cannot be resumed and crash recovery is unreachable from the TUI.
- `CoreHandle::cancel` discards the caller's `AbortReason`; shutdown is recorded
  as `UserCancel`, erasing Disposed/SiblingError/Interrupt/StreamingFallback.

## Aligned behavior to preserve

- Durable `turn/start`..`turn/end` and step brackets; request rebuilt from the
  session log each step; deterministic derivation.
- JSONL writer lock, torn-tail recovery, unknown non-ignorable event refusal,
  and secret redaction before persistence.
- Deny > ask > allow rule shape, modes, protected paths, canonicalization, and
  closed approval outcomes with `ApprovalAsked`/`ApprovalDecided` audit events.
- Scoped tool shadowing, adjacent concurrency-safe parallel scheduling with
  exclusive barriers, model-ordered results, and spill call-id traversal
  rejection.
- TUI terminal guard, key-release filtering, and the mock conversation path.

## Remediation order (P2R)

1. **P2R-01** Wire the core: register built-ins, `PolicyEngine`, sandbox, and
   approval; add a JSONL-backed `AgentSession`; make a tool call reachable
   end-to-end.
2. **P2R-02** Restore block safety: fail-closed sandbox, shell flag/path
   validation, glob/grep containment, case-insensitive protected paths.
3. **P2R-03** Rebuild file blocks from CC: numbered/windowed read, read state and
   staleness, unique/replace-all edit, atomic writes, UTF-8-safe truncation.
4. **P2R-04** Rebuild search and shell blocks: ripgrep semantics, ignore rules,
   timeout/cancel, output/exit semantics, environment policy.
5. **P2R-05** Restore state/interaction blocks: session-backed todo, real
   `ask_user` or remove it, tool error identity.
6. **P2R-06** Fix the engine: max-token/interrupted/empty stream handling,
   reasoning blocks, durable retry attempts, inbox, resume, typed abort.
7. **P2R-07** Complete the pipeline: schema validation, cancellation/drain,
   post-execute content replacement, activation at dispatch, spill notice and
   replacement state.
8. **P2R-08** Expand the security corpus with the escapes above, then run all
   gates and re-audit before P3.

## Completion-claim corrections

- `P1-03` claimed the inbox; only the turn/step loop and stream cancellation
  exist.
- `P1-08` claimed resume and mid-tool cancellation tests; neither was present
  at audit time (both are covered after the rebuild:
  `jsonl_handle_resumes_initial_messages`, `cancellation_reaches_a_running_tool`,
  and `cancellation_closes_pending_tool_calls`).
- `P2-05` marked built-ins complete; `ask_user` is a stub and no built-in is
  registered in the product.
- `P2-07` claimed a first local sandbox backend; the provider is a passthrough.
- `P2-08`'s corpus passes as written but does not cover search/shell escapes or
  case-insensitive protected paths.
- `TOOL-01`/`TOOL-29` were marked complete without an output schema or a
  functional `ask_user`.

## Post-rebuild status

The implementation was deleted and rebuilt from the references. At this point
`cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D
warnings`, `cargo test --workspace` (363 tests), `RUSTDOCFLAGS="-D warnings"
cargo doc --workspace --no-deps`, and `cargo build --workspace --release` pass.

| Finding | Post-rebuild status |
|---|---|
| RF-01 | Resolved. `LocalSandbox` fails closed for `ReadOnly` and `WorkspaceWrite`; only explicit `DangerFullAccess` returns an argv. |
| RF-02 | Resolved in the policy block. The shell tokenizer validates the read-only allowlist, unsafe flags, git subcommands, environment prefixes, compound commands, and path arguments. |
| RF-03 | Resolved. Interrupted output drops partial tool calls; `Length` closes the turn before dispatch; every step close synthesizes `ABORTED` results for calls left unresolved by cancellation, and recovery closes unpaired calls after a crash. |
| RF-04 | Resolved. `aox-api` assembles built-ins, `PolicyEngine`, approval service, and the sandbox; `open_local` uses a JSONL session; `product_core_executes_read_file_end_to_end` exercises the path. |
| RF-05 | Resolved. `read_file` uses line-numbered, windowed reads with offset/limit, line metadata, UTF-8 and empty-file guards, and read-state recording. |
| RF-06 | Resolved. Read-before-write, staleness checks, unique-match edits, `replace_all`, `old == new` rejection, and temp-file publication are implemented. |
| RF-07 | Resolved. `grep` uses regex through the ignore walker; `glob` matches basenames at depth; both filter VCS paths and check per-result containment without following symlinks. |
| RF-08 | Partial. Async process execution, timeout, cancellation, `kill_on_drop`, environment scrubbing, and exit metadata are present. Process-tree termination and persistent/background shells remain open. |
| RF-09 | Resolved. `todo_write` validates and emits a session `TodoWrite` event; `ask_user` is no longer advertised until its interaction seam exists. |
| RF-10 | Partial. The inbox, steering, abort-before-dispatch results, typed abort reasons, JSONL `AgentSession`, and TUI `--session` resume are implemented. Queued input is still an in-memory count rather than a durable, editable queue. |
| RF-11 | Partial. `ConversationView` carries `last_error`, `last_turn_end`, and queue count; the TUI renders errors and turn state. The queue and approval interactions are not yet first-class TUI surfaces. |
| RF-12 | Resolved. The block assembler handles empty/unterminated streams, max-token output, interrupted prefixes, reasoning blocks, durable failed attempts, retry backoff, and cancellation. |
| RF-13 | Partial. Schema validation, post-execute replacement, activation at dispatch, ordered concurrency, best-effort spill, and spill metadata merging are implemented. Freezing `ContentReplacementState` across resume remains open. |

Remaining work is phase work, not a reopened P2 gate:

- P3: baseline OpenAI-compatible/Anthropic adapters, retry/idle/fallback,
  usage projection, and automatic/reactive compaction are implemented. Advanced
  compaction surfaces (manual `/compact`, partial/session-memory compaction,
  image offload) remain deferred.
- P4: implemented as the TUI product baseline (approval modal, tool/diff cards,
  virtual transcript, composer, session picker/fork/prune, recovery banner,
  palette/settings/diagnostics, locale switch, snapshots and latency budgets).
  Durable queue editing and the full protocol v2 remain deferred.
- P5: implemented as trusted project instructions/rules, `.aox/memory` index and
  deterministic recall, deterministic session memory with an audit marker, and
  one-shot read-only in-process subagents with task notifications, origin
  isolation, a dedicated child runtime, and bounded shutdown. The task registry,
  output view, and stop action are implemented. Fork/continuable children,
  session-memory compaction, and notification crash recovery remain deferred.
- TUI baseline: the startup trust prompt persists a workspace grant, the header
  shows provider/model, workspace, session, and usage, settings expose trust and
  config guidance, and F5 shows the subagent task registry with output and stop.
  P6 is skipped by user decision.
- P7: the Windows restricted-token shell sandbox is implemented with partial
  enforcement (workspace/temp writes and process tree; reads and network are
  not confined), and a Windows ZIP package is produced by `scripts/package.ps1`.
  Benchmarks, RSS, and binary-size snapshots are recorded; a stable fixed-budget
  fuzz runner ran 100,000 iterations per target with no crashes; English and
  Chinese architecture/ADR docs are present; and the internal security review
  fixed project-config trust gating, session-rule replay, PowerShell resolution,
  quote-aware shell rules, git auto-approval, sandbox outcome ordering, and
  shell environment leakage. P8 has started with a local stdio MCP client
  (`aox-mcp`), ADR-011 selecting out-of-process JSON-RPC plugins, and the ACP
  v1 automation server (`aox-acp`), the SDK JSON-RPC adapter, the P8-05b
  data-only plugin host, and the P8-06 offline classifier evaluation.
  libFuzzer on a host with LLVM/ASan, an external audit, Linux/macOS sandbox
  backends, HTTP/OAuth MCP, remote sessions, a TUI plugin installer/marketplace,
  and live classifier/auto mode remain.
- Post-v1 or a separate decision: `ask_user` and other interaction tools.

### P4 implementation baseline

The TUI now owns the product loop: an async approval gate with a deny-first
modal and session-scoped always-allow rules, tool/diff cards, a width-cached
virtual transcript, a cursor-aware multiline composer, runtime session
switching with resume/fork/dry-run prune, crash recovery reports and a banner,
a command palette, settings/diagnostics, live locale switching, and a
panic-safe terminal lifecycle. Snapshots cover the primary screens, and a
500-message latency test holds first-frame, keystroke, and streaming budgets.
The pragmatic client protocol (full `ConversationView` snapshots and per-delta
events) is recorded in D-14.

### P3 review remediation

An adversarial review of the P3 surface produced these fixes: cancelled or
interrupted steps now append `ABORTED` results for every pending tool call so
provider histories stay paired; Anthropic accepts usage-only `message_delta`
events, maps additional context-overflow wording to fallback, and ignores empty
`input_json_delta` input when choosing the `{}` fallback; OpenAI treats
`insufficient_quota` as terminal and emits heartbeats for contentless chunks;
Anthropic pings and OpenAI contentless chunks reset the idle watchdog; the TUI
renders multi-line content with tab expansion, follows the transcript tail, and
seeds usage and last-turn state from the resumed session; `--config` is a
highest-precedence flag layer while user and project configuration still load;
API keys are trimmed; malformed rules are rejected before a session directory is
created; a failed alternate-screen switch restores raw mode; and model-visible
conversation content is no longer redacted in the session log (see D-13).

A second review pass fixed repeated compaction over a checkpoint: replacement
spans are validated by surface position rather than event sequence order, so a
second compaction can span a checkpoint followed by older retained rows.
Tool-call-only interrupted responses now record only their visible text (or
nothing), so no empty assistant row or orphan `ABORTED` result reaches the
history. Overflow-triggered compaction respects `compaction.enabled`; summary
requests start from the model that produced the latest answer and follow the
same fallback policy as foreground requests; a truncated summary prefix is
rebuilt user-first; and a failed compaction no longer discards a still-valid
usage anchor.
