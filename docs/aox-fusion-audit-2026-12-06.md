# AOX Deep Fusion Audit — 2026-12-06

- **Scope:** Rust backend core: 36 workspace crates (all workspace members except
  `aox-tui`, `aox-ui`, `aox-gui`, and the excluded `aox-gui-tauri`). Front-end
  rendering is out of scope; automation surfaces (`aox-acp`, `aox-sdk`) are in
  scope because they are the production integration path.
- **Audit object:** working tree at `HEAD 02089c6` with 272 uncommitted
  modifications. The tree is not frozen; this report describes the working tree
  as built on 2026-12-05/06, not a tagged commit.
- **References:** `claude-code/` (CC) and `deepseek-harness/` (DSH), read
  read-only. Every static finding was checked against the reference
  implementation of the same subsystem; the critical/high findings were then
  independently re-verified by adversarial agents (medium/low findings are
  auditor-reported with source citations).
- **Runtime:** the working tree was built and driven through `aox-acp` over
  stdio JSON-RPC with a real Anthropic-compatible provider
  (`http://127.0.0.1:3425`, `mistral/deepseek-v4-1-flash-1017`, key supplied
  only through `ANTHROPIC_API_KEY` from the machine environment). No AOX source
  was modified.

---

## 0. Executive summary

AOX is not a superficial port. The data plane — append-only session log,
resume/replay, compaction, tool-result spill, cancellation, approvals, MCP,
subagents, image attachments — works end-to-end against a real model. A single
autonomous 41-tool-call turn built a green 10-test Rust project in 147 seconds
with no retries, and close/resume preserved the conversation exactly.

Production readiness is nevertheless blocked by control-plane and Windows
defects. Items 1–6 were reproduced at runtime; item 7 is a verified static
finding on the same product path.

1. **The product-default sandbox (WorkspaceWrite) cannot execute the host's
   Rust toolchain.** `cargo` is invisible because the restricted Low-integrity
   token cannot read `%USERPROFILE%\.cargo\bin`; the agent reports "cargo is
   not installed". Documentation claims reads are unconfined; they are not.
2. **The Windows shell wrapper reports success for failed commands.**
   `cargo test` with 101, `cmd /c exit 7`, and a command-not-found all produce
   `is_error: false`, `exit_code: 0` when the command ends with a successful
   statement (for example the model's own `; "EXIT=$LASTEXITCODE"` echo).
3. **Delegated writes bypass manual approval, and delegated shell approvals
   cannot succeed.** In `permissions.mode = "default"`, a general-purpose
   subagent wrote a file with no prompt (and also wrote outside the policy
   workspace), while its shell call waited 120 s, timed out as `Rejected`, and
   only then produced a prompt to the client (whose `allow_once` answered a
   dead request).
4. **Automation clients lose outcome data.** ACP collapses blocked/error turns
   to an empty `refusal`, truncates tool output at 4 000 characters without a
   marker, and exposes a delegated shell permission with no command input.
5. **Auto-mode policy is opaque and sometimes wrong.** A normal scratch-file
   cleanup script was denied with "the classifier rated this call critical";
   a second command was denied by a substring rule that treats any command
   containing `C:\Users` plus `Remove-Item` as profile deletion.
6. **The release gate is not reliable.** `cargo test --workspace` failed 15
   hook-related tests under load in one run; both affected suites pass in
   isolation. `cargo fmt` passes.
7. **The cross-turn session-surface cache desynchronises on concurrent log
   writes.** `SurfaceCache` counts events instead of watermarking `EventSeq`;
   an `InboxSpliced` written by a steer during a turn shifts the next turn's
   replay window. A steer is delivered twice; a `Replace` in the window wedges
   every later turn with `SESSION_DERIVE` until restart (verified static
   critical; see `cross-cutting-1`).

The fusion thesis is real where it matters most (session model, context,
execution loop). It is shallow where the product still needs it most: tool
contracts, Windows confinement, the permission/identity plane for subagents,
the session-surface watermark, session-scoped configuration authority, and the
lossy automation boundary.

## 1. Method

### 1.1 Static audit

The backend was divided into 19 subsystem blocks (session/store, types, agent
loop, prompt/compaction/memory, LLM adapters, tools core, tools runtime, policy,
sandbox/config/credentials, MCP, plugin/skills/hooks, subagent/team,
schedule/jobs/commands, `aox-api` runtime, `aox-api` loop, observability,
adapters, support crates, cross-cutting seams). Each block was assigned to an
independent auditor with explicit AOX scope and reference locations. Auditors
were required to:

- read the actual call chains, not just symbol names;
- establish the exact CC/DSH semantics for the same behavior;
- cite `path:line` plus a short exact quote on the AOX side and, for parity
  findings, on the reference side;
- check `docs/aox-implementation/02-reference-divergences.md` so documented,
  intentional divergences were not reported as defects;
- state a concrete failure scenario and a production-impact severity.

Every critical/high finding was then handed to a separate adversarial verifier
instructed to refute it by reading the cited files, trace counter-evidence, and
check whether the divergence was documented. Verdicts are `confirmed`,
`partial`, or `refuted`; severity is the verifier's corrected severity. Medium
and low findings are auditor-reported with source citations and are marked
`auditor-only`; they were not all re-verified. Static findings below carry that
verification state.

### 1.2 Runtime audit

The working tree was built with the project's Windows toolchain and exercised
through a purpose-written ACP v1 client (`E:/AOXaudit/runtime-2026-12-05/driver.mjs`,
`probe.mjs`). The client played the user: it answered permission requests, sent
prompts, cancelled turns, closed/resumed sessions, and recorded every
notification, tool call, tool result, permission request, and error to NDJSON.
Scenarios:

| Scenario | Purpose |
|---|---|
| `smoke` | provider + streaming + ACP prompt |
| `longtask` | 41-tool-call autonomous Rust project, QA self-report, close/resume |
| `sandbox` | echo, write, read under default `workspace-write` |
| `sandbox2` | `cargo init` + `cargo run` under default `workspace-write` |
| `approval` | manual mode: reject once, then allow-always |
| `plan` | plan mode block + `exit_plan_mode` review |
| `cancel` | cancel mid-turn, then a new turn |
| `image` | 8×8 PNG attachment |
| `mcp` | stdio MCP fixture (`aox-mcp-fixture.exe`) |
| `subagent` | in-process child creates and verifies a file |
| `subagent_approval` | manual mode + delegated write + delegated shell approval |
| `subagent_outside` | manual mode + delegated write outside the workspace |
| `largeoutput` | 3 000-line shell result |
| `largeread` | 57 KB file read with the output cap |
| `largewrite` | 71 KB file read + full rewrite |
| `spill` | 12 000-line shell result above the 50 000-char spill threshold |
| `compact2` | 16 k window, six 400-word turns, repeated compaction |
| `compact` | pathological 3 k window (system prompt exceeds window) |
| `retry` | dead endpoint, `max_retries = 2` |

Additional direct probes ran `aox-sandbox-win.exe` outside AOX to inspect the
restricted token, ACL access, and exit-code wrapper. All runtime artifacts are
preserved under `E:/AOXaudit/runtime-2026-12-05/`; the built project and the
model's own QA report are under `longtask/workspace/`.

### 1.3 Limits

Windows 11 only, one Anthropic-compatible provider (no hosted public provider),
one model family, no TUI automation, and no long-duration soak. The audit is
source-grounded, but line numbers are for the dirty working tree. The runtime
run is not a certification; it is evidence of behavior.

---

## 2. Runtime findings

### 2.1 Long autonomous task

Prompt: build a dependency-free Rust CLI (`ledger add/list/sum`, hand-written
JSON with escaping, at least six unit tests, README), use the todo tool, run
`cargo test`/`cargo build`, fix failures, then report.

| Metric | Value |
|---|---|
| Turn wall clock | 146.6 s (main), +60 s QA self-report, +6 s resume probe |
| Tool calls | 41 (shell 16, edit_file 6, read_file 5, write_file 4, todo_write 4, grep 3, present 2, list_dir 1) |
| Tool errors | 2 (both policy denials) |
| LLM retries | 0 |
| Assistant attempts | 34; input 41 432 tokens, output 19 015, cache-read 519 040 |
| Project result | `cargo test`: 10/10 passed; `cargo build`: exit 0 |
| Resume | `session/close` + `session/resume`; the next turn correctly recalled the project and `ledger.json` |
| Self-report | `longtask/workspace/QA-REPORT.md` (12 284 bytes) |

The task completed without intervention; tool selection and repair behavior were
competent. It ran with `sandbox_mode = "danger-full-access"` because the
default `workspace-write` sandbox cannot reach the Rust toolchain on this host
(R1); that workaround is itself part of the finding. The failures it surfaced
are analyzed below and in §2.3.

### 2.2 Feature matrix

| Scenario | Result | Notes |
|---|---|---|
| `smoke` | PASS | exact `AOX-SMOKE-OK`, `end_turn` |
| `sandbox` | PASS | echo/write/read under `workspace-write`, 0 prompts |
| `sandbox2` | **FAIL** | `cargo` inaccessible under default sandbox (see R1) |
| `approval` | PASS | reject → `approval not granted: Rejected`; allow-always → write+read |
| `plan` | PARTIAL | write denied with `plan mode blocks mutations`; `exit_plan_mode` invoked; approval needs the AOX question extension (R6) |
| `cancel` | PASS | `stopReason: cancelled`; next turn returned `AFTER-CANCEL-OK` |
| `image` | PASS | 8×8 red PNG answered correctly |
| `mcp` | PASS | tool `mcp__fixture__echo`, result `echo: HELLO-MCP` |
| `subagent` | PASS | child creates `subagent-probe.txt`; parent independently reads it |
| `subagent_approval` | **FAIL** | delegated write performed with no prompt; delegated shell approval timed out (R2) |
| `largeoutput` | PASS for model | all 3 000 lines delivered to the model; ACP client saw only 4 000 chars with no marker (R5) |
| `largeread` | PASS with cap | 57 KB file capped at 776 lines with `(Output capped. Use offset...)` |
| `largewrite` | **FAIL** | a 71 KB file cannot be rewritten: `read_file` caps output, `write_file` demands one full read (R8) |
| `spill` | PASS | explicit omission marker, tail, and spill path |
| `compact2` | PASS | 3 compaction starts, 2 summaries, all six turns completed |
| `compact` | FAIL edge | repeated empty `refusal`; session log says `prompt is too long; compact the session before continuing` (R5) |
| `retry` | PASS | 3 attempts, 2 `llm_retry` events (964 ms, 1 344 ms), `TRANSPORT` in 8.4 s |

### 2.3 Confirmed runtime defects

#### R1 (critical) — Default WorkspaceWrite sandbox cannot read the host toolchain

`permissions.mode` defaults to `auto`; `agent.sandbox_mode` defaults to
`workspace-write` (`crates/aox-api/src/lib.rs:1051-1052`). In that default,
`cargo init`/`cargo run` fail with `CommandNotFoundException`; the agent
concluded Rust was not installed. Direct probes:

- `aox-sandbox-win.exe --mode workspace-write --read unrestricted`:
  `Test-Path C:\Users\33167\.cargo\bin\cargo.exe` → **Access denied**;
  `C:\Windows\System32\cmd.exe` → True; `node --version` and `git --version`
  work (they live outside the blocked directory).
- Token inspection: user `ran\33167`, `Low Mandatory Level`, groups include
  Everyone/Users/Authenticated Users; the token is a `WRITE_RESTRICTED`
  restricted token whose restricting list is the logon SID, Everyone, and the
  workspace/temp write SIDs (`crates/aox-sandbox-win/src/token.rs:64-140`).
- The helper rejects `--read workspace` as unsupported
  (`crates/aox-sandbox-win/src/main.rs:188-197`), while `CoreSettings` claims
  `ReadPolicy::Unrestricted`; D-20 claims reads remain unconfined. The runtime
  contradicts both claims.

Impact: on this host, the default product configuration cannot build Rust
projects; the model must be told to switch to `danger-full-access`, which
removes the confinement the product advertises. The failure is not surfaced as
a sandbox error; it looks like a missing toolchain. This is the single largest
gap between AOX's Windows-first positioning and its actual Windows behavior.

#### R2 (critical) — Delegated writes bypass manual approval and the policy workspace boundary; delegated shell approvals cannot succeed

Manual mode (`permissions.mode = "default"`), general-purpose subagent:

- `task` is a `Default`-source allow
  (`DEFAULT_ALLOWED_TOOLS`, `crates/aox-api/src/lib.rs:1615-1643`), so the
  delegation itself never prompts.
- The child's `write_file` policy event: `outcome: allow`, `rule: write_file`,
  `source: rule:session` — the preset adds Session-source allow rules for
  `write_file`/`edit_file` (`crates/aox-api/src/subagents.rs:865-887`). The file
  was created with no `approval_asked` event and no client prompt.
- The same preset also created `E:\AOXaudit\outside-subagent-probe.txt`,
  **outside the workspace**, with no permission request; the child's
  `write_file` decision is `allow`, `rule: write_file`, `source: rule:session`.
  The Session allow rule is evaluated before the outside-workspace ask, so the
  child's policy workspace boundary does not constrain delegated writes. (This
  probe ran with `danger-full-access`; under `workspace-write` the OS sandbox
  blocks the path, but the policy still skips the approval, and R1 shows users
  are pushed to `danger-full-access` for the Rust toolchain.)
- The child's shell was classified `ask`; `TeamApprovalGate` waited 120 s
  (`crates/aox-api/src/team_gate.rs:21-35, 63-113`). The ACP client received the
  permission request only **after** the child had already timed out
  (child asked at 6.11 s, rejected at 126.11 s; parent prompt at 135.75 s), with
  `rawInput: null`. The client's `allow_once` could not affect the child.
- In the outside-write probe the client received and answered `allow_once` to
  three further child permission requests (`glob`, `shell`, `shell`); the child
  still recorded `Rejected` for all of them. The approval round-trip does not
  reach the child.

This contradicts D-60's statement that "the parent `task` call is itself
approval-gated, so approving it covers the preset's declared scope." The
parent call is not gated. The practical security result: writes can be hidden
inside a delegated agent in the one mode where the user asked to review writes,
and shell approvals are guaranteed to fail after a two-minute hang.

#### R3 (critical) — Shell exit status is wrong on Windows

The wrapper executes the whole user command as one scriptblock, then records
`$?` (`crates/aox-tools-builtin/src/lib.rs:1962-1976`). A successful trailing
statement masks any earlier failure, including a native exit code:

- `nosuchcommand; "EXIT=$LASTEXITCODE"` → wrapper exit **0**.
- `cmd /c exit 7; "EXIT=$LASTEXITCODE"` → wrapper exit **0**.
- `Get-Item <missing> -ErrorAction Continue; "AFTER"` → wrapper exit **0**.
- Real session: `cargo test` failed with `test result: FAILED` / `error: test
  failed`, yet the stored `ToolResult` had `is_error: false`,
  `meta.exit_code: 0`, `meta.outcome: Allowed`.

`shell_result` (`crates/aox-tools-builtin/src/lib.rs:1863-1906`) trusts that
code. The model can still read the text, but ACP/SDK clients, metrics, and the
UI are told the command succeeded. For a coding agent, this is a correctness
failure in its most important primitive.

#### R4 (high) — Auto-mode denial is opaque and a dangerous-pattern rule is path-blind

- Command A (temp-dir setup + `Remove-Item $d -Recurse -Force` + run binary +
  `Set-Content`/`Remove-Item ledger.json`) → `denied: auto mode: the classifier
  rated this call critical`. Signals: process 40 + requires-approval 35 +
  destructive 50 = 125 ≥ deny threshold 80 (`crates/aox-policy/src/engine.rs:650-673`,
  `crates/aox-policy/src/classifier.rs:9-11, 249-255`). The message names no
  signal, rule, or token; the model could only guess.
- Command B (`Set-Location C:\Users\...\Temp\ledger_smoke; Remove-Item
  ledger.json -Force ...`) → `denied: command matches a dangerous pattern`.
  `windows_destructive_removal` matches any command containing a removal word
  and `c:\users` anywhere (`crates/aox-policy/src/shell.rs:385-411`). This is a
  false positive: it flags deleting a relative scratch file after setting the
  cwd under the profile. The agent abandoned cleanup and left temp directories
  behind.

Both denials are final in Auto mode (no approval request), and the AutoAudit
signals are not included in the tool error or the ACP representation.

#### R5 (high) — ACP loses blocked-turn reasons and truncates tool output silently

- A blocked turn returns `stopReason: "refusal"` and nothing else
  (`crates/aox-acp/src/server.rs:1111-1119`). In the pathological-window probe
  every prompt was an empty refusal; only the session log contained
  `prompt is too long; compact the session before continuing`. A client cannot
  distinguish context overflow from a model refusal.
- `ToolCardView.output` is capped at 4 000 chars with `output_truncated = true`
  (`crates/aox-api/src/cards.rs:13, 394-396`); ACP re-truncates at 8 000 without
  looking at the flag (`crates/aox-acp/src/server.rs:32, 1095-1109`). The
  3 000-line shell result (31 893 chars) was delivered to the model but the
  ACP client saw only the first 4 000 chars and no indicator. The TUI consumes
  the flag; ACP clients do not.

#### R6 (medium) — Plan approval requires a non-standard ACP extension

`exit_plan_mode` review is bridged through `session/request_user_question`
(`crates/aox-acp/src/server.rs:1024-1043`,
`crates/aox-tools-builtin/src/lib.rs:2414-2494`). A standard ACP client that
implements only `session/request_permission` cannot approve a plan; the request
fails as `Unavailable` and the tool reports "The user cancelled the plan
review. Plan mode is still on." This is an interoperability gap in the
automation surface.

#### R7 (medium) — PowerShell 5.1 friction is unmitigated

The host has PowerShell 5.1 and no `pwsh.exe`; AOX falls back correctly
(`crates/aox-tools-builtin/src/lib.rs:1945-1960`) but gives the model a
one-line tool description, "Run a shell command with a timeout."
(`crates/aox-tools-builtin/src/lib.rs:1586`). CC explicitly warns that
redirecting native stderr with `2>&1` wraps every line in `NativeCommandError`
and flips `$?` even on exit 0 (`claude-code/src/tools/PowerShellTool/prompt.ts:56`).
The runtime model rediscovered this the hard way: 8/8 `cargo` calls with
`2>&1` printed red `NativeCommandError` records and localized Chinese errors,
and it burned reasoning deciding whether builds had failed.

#### R8 (high) — Medium-sized files become unwritable

For a 71 000-byte file, `read_file` caps formatted output at 640 lines / ~50 KB and returns
`(Output capped. Use offset to continue.)`; `write_file` then rejects the rewrite with
`only a partial window of the file was read; read the full file before overwriting`.
Reading the remaining window and retrying still fails: the file-state record holds one
window, not a union, and `full_read` is forced false whenever the output was capped
(`crates/aox-tools-builtin/src/lib.rs:682-708`). A file above the read-output cap and below
the 256 KB read window can therefore never be fully read, so `write_file` can never
overwrite it; `edit_file` is the only path, and it refuses files over 256 KB. The live
probe tried three times and the file remained unchanged.

#### R9 (high, quality gate) — `cargo test --workspace` is not reliably green

Two full runs produced different results. The captured run exited 101 with
13/81 `aox-agent --test loop` hook tests failing and 2/19 `aox-hooks --lib`
tests failing (`an_async_hook_queues_its_late_output`,
`sequential_updated_input_patches_merge_instead_of_overwriting`). The same
suites pass in isolation (81/81 and 19/19). Failures include "mock script
exhausted" and missing hook events, i.e. timing/order sensitivity under load.
`cargo fmt --all --check` passes; there are zero `todo!()`/`unimplemented!()`
macros in the backend.

### 2.4 The model's self-report, verified

`QA-REPORT.md` is candid and mostly useful, but a verification pass is required:
several claims are the model's own mistakes, not tool defects.

| Claim | Verdict | Evidence |
|---|---|---|
| Auto denial opaque | **CONFIRMED** (UX); "single scratch file" framing incomplete | first script had `Remove-Item -Recurse -Force`; still opaque |
| Dangerous-pattern false positive | **CONFIRMED** | `shell.rs:385-411` |
| PowerShell red stderr noise | **CONFIRMED** (environment); AOX lacks CC's warning | CC `prompt.ts:56`; AOX `lib.rs:1586` |
| No structured exit code | **PARTIAL — worse than reported** | `exit_code` exists in `ToolResult.meta`, but the wrapper reports 0 for failures (R3); CC appends the exit code only on error, so the model text issue is minor compared with the wrong status |
| `edit_file` reported a whitespace-only no-op | **REFUTED** as tool defect | old ≠ new was a real edit; read-before-write + SHA-256 staleness guards exist (`crates/aox-tools/src/file_state.rs:157-184`) |
| Stale line numbers / no change detection | **REFUTED** | `FileState::check_edit` returns `Stale`/`NotRead`; line drift is inherent |
| Test output context | LOW | inherent |
| Parallel build/run stale binary | **REFUTED** as tool defect | non-concurrency-safe tools are serialized; model scheduling error |
| README/quote inaccuracies | model error | confirmed by reading its own transcript |
| Capability wishes | MIXED | structured shell result, denial explanation, diff output are legitimate; byte-exact read is not core |

The important lesson: the model's self-audit cannot be used as a defect list
without source verification.

### 2.5 What genuinely works

- Append-only v5 session log, replay, and resume; the close/resume probe
  recalled the project and data file exactly.
- Streaming SSE, tool-call assembly, todo, file read/write/edit, grep/glob/list,
  present, image attachments, MCP stdio tools, and in-process subagents all
  work against a real provider.
- Read-before-write, partial-read, and SHA-256 staleness guards are real and
  enforced.
- Tool-result spill is transparent: an explicit omission marker, a tail, and a
  spill path (`crates/aox-tools/src/spill.rs:8-27`).
- Compaction works in a realistic window (three compactions in six turns) and
  does not wedge the session.
- Approval reject/allow-always semantics work; cancellation returns
  `cancelled` and the session remains usable.
- Provider retry/backoff honors `retry_after` and records typed `llm_retry`
  events.

---

## 3. Static audit findings

### 3.1 Coverage and verification state

19 subsystem blocks produced 109 findings; a final completeness pass added 5 seam findings (1 high, 1 medium, 3 low after correction; 3 confirmed, 1 partial, 1 refuted). In total there are 114 findings (2 critical, 33 high, 63 medium, 16 low after verifier severity correction), of which 45 were independently re-verified: 35 confirmed, 9 partial, 1 refuted. The remaining medium/low findings are auditor-reported with source citations and are marked `auditor-only`; they were not all re-verified, and should be treated as leads rather than settled defects.

### 3.2 Summary by subsystem

| Subsystem | Parity | Critical | High | Medium | Low |
|---|---|---|---|---|---|
| `subagent-team` | partial | 0 | 2 | 4 | 0 |
| `tools-core` | partial | 0 | 2 | 4 | 0 |
| `llm-adapters` | partial | 0 | 1 | 3 | 1 |
| `prompt-compact-memory` | partial | 0 | 1 | 5 | 0 |
| `mcp` | partial | 0 | 2 | 4 | 0 |
| `schedule-jobs-commands` | partial | 0 | 3 | 3 | 0 |
| `tools-runtime` | partial | 0 | 2 | 4 | 0 |
| `policy-engine` | partial | 0 | 3 | 3 | 0 |
| `session-store` | strong | 0 | 1 | 1 | 3 |
| `types` | partial | 0 | 1 | 3 | 2 |
| `plugin-skills-hooks` | partial | 0 | 0 | 4 | 1 |
| `agent-loop` | partial | 0 | 1 | 3 | 2 |
| `api-loop` | partial | 0 | 1 | 2 | 1 |
| `api-observability` | partial | 1 | 3 | 2 | 0 |
| `sandbox-config-cred` | partial | 0 | 1 | 4 | 1 |
| `api-runtime` | partial | 0 | 2 | 4 | 0 |
| `adapters` | partial | 0 | 3 | 3 | 0 |
| `support-crates` | partial | 0 | 1 | 3 | 2 |
| `cross-cutting` | partial | 1 | 2 | 3 | 0 |
| `gaps` (completeness) | partial | 0 | 1 | 1 | 3 |

### 3.3 Critical and high findings

#### api-observability-1 — Preset-generated tool-level Session allow rules let subagent write_file/edit_file bypass the outside-workspace boundary and Auto denial

- **CRITICAL** · `api-observability` · security · verification: **confirmed** · production-blocking: True
- What: When a preset has workspace_write, LocalChildFactory::build_child adds a tool-level Session Allow rule for write_file/edit_file (subagents.rs:865-882). PolicyEngine evaluates explicit non-Default Allow rules at step 11 before the only outside-workspace verdict, SafetyVerdict::Ask (path.rs:136); Deny applies only to protected names such as .git/.aox/.bashrc. `task` itself is in DEFAULT_ALLOWED_TOOLS (lib.rs:1615-1644) and Auto classifies it as read-only orchestration, so neither spawning the child nor its write is approval-gated. D-60 (lines 1737-1742) claims 'Policy deny, protected paths, compound-command rejection, and the workspace path bou…
- Impact: Any repository text or tool output that induces the model to delegate can write arbitrary non-protected files as the user with no approval prompt: PowerShell profiles, Startup-folder scripts, ~/.ssh/authorized_keys, another repository's sources, or AOX's user config. The parent model receives only the child's settlement notice, and the write is never shown as an approval because the child session is separate.
- Evidence: `crates/aox-api/src/subagents.rs:868`; `crates/aox-policy/src/engine.rs:512`; `crates/aox-policy/src/path.rs:136`; `crates/aox-api/src/lib.rs:1638`
- Verifier: The claim is real and accurately describes runtime behavior. 1) Preset rules are tool-level and unscoped. In crates/aox-api/src/subagents.rs, build_child registers write tools when `let wants_write = preset.is_some_and(|preset| preset.workspace_write);` (line 729; WriteFileTool/EditFileTool registered at 788-792), then at 865-882 adds: PermissionRule::parse of a bare tool name yields `content: None` (rules.rs:53-61), and `None` content matches every invocation of that tool (rules.rs:91-95, 101-1…

#### cross-cutting-1 — Cross-turn SurfaceCache event-count watermark desyncs when InboxWriter appends during a turn (duplicate user messages; permanent SESSION_DERIVE)

- **CRITICAL** · `cross-cutting` · correctness · verification: **confirmed** · production-blocking: True
- What: The Agent keeps one `SurfaceCache` and one `RequestAssembler` across turns. `SurfaceCache` tracks progress by a plain event count (`seen`) and never checks sequence continuity. A steer or queue write appends `InboxSpliced` events to the durable log through `InboxWriter` while the turn is running; the agent's private event vector does not include them. At the next turn the core passes the full log, so `sync` starts K events before the true tail and re-applies events the agent already applied.
- Impact: With one steer the replayed window is the claim `InboxSpliced` plus the steer `UserMessage`; the user message is applied twice, `RequestAssembler` emits it twice, and the provider sees it twice, permanently for the process. If a `Replace` event (`ToolResultPruned`/`ToolResultReplaced`/`CompactionSummary`) falls in the window, `apply_untracked` returns `MissingStart`, the failed cache is stored back, and every later turn fails with `SESSION_DERIVE` until restart. The on-disk log stays valid; the live session is wedged. Tests use memory sessions with no appender, so they miss the path.
- Evidence: `crates/aox-session/src/derive.rs:72-81`; `crates/aox-agent/src/lib.rs:2535-2540, 2588-2594, 2065-2074`; `crates/aox-api/src/lib.rs:7413-7425, 3582-3601, 9539-9541`
- Reference: deepseek-harness `packages/core/session/src/index.ts:778-799` (derives over `surface.nodes`, rebuilds on `contentGeneration`); `packages/core/agent-loop/src/agent.ts:718` is only the call site.
- Verifier: Confirmed as a real product-path defect. The verifier corrected the original claim's replay pair (claim + user message, not `StepStart` + user message) and identified the permanent-failure trigger as any `Replace` in the window, most directly the aggregate-result-budget `ToolResultReplaced` batch.

#### adapters-1 — SDK session/query can return an empty or previous-turn answer as success after broadcast lag or a blocked/errored turn

- **HIGH** · `adapters` · correctness · verification: **confirmed** · production-blocking: True
- What: session/query subscribes a CoreEvent broadcast receiver, submits the prompt, blocks in session.wait(), and only then drains whatever is still buffered with `while let Ok(event) = events.try_recv()`. The receiver is never read during the wait, and CoreEventBus capacity is 4096 while every provider stream chunk is a CoreEvent::Stream. Once a turn emits more than 4096 events, try_recv returns Lagged, the while-let loop exits immediately, `text` stays empty, and the RPC returns {"content":[{"type":"text","text":""}]} as a success. Independently, the code returns the last assistant message in whatever buffer it read with no correlation to the subm…
- Impact: Automation that uses session/query as the synchronous 'ask and get the answer' entry point can silently receive an empty or unrelated answer while the server reports success. The session log still holds the real answer, but the caller has no error, no turn identity, and no way to detect the loss except by inspecting the text.
- Evidence: `crates/aox-sdk/src/server.rs:1355`; `crates/aox-api/src/lib.rs:5518`; `crates/aox-sdk/src/server.rs:1360`
- Verifier: The claimed code exists verbatim and is on the live dispatch path: `crates/aox-sdk/src/server.rs:945` maps "session/query" to `session_query`, which at 1355-1372 does: `let mut events = session.core.subscribe();` `session.prompt(message).await?;` `session.wait().await?;` `while let Ok(event) = events.try_recv() { if let CoreEvent::Conversation(view) = event { ... text = last.text(); } }` `Ok(json!({"content": [{"type": "text", "text": text}]}))` The receiver is never polled during `wait()`, and…

#### adapters-2 — ACP advertises loadSession and sessionCapabilities.load, but session/load never replays persisted history

- **HIGH** · `adapters` · parity · verification: **confirmed** · production-blocking: False
- What: initialize returns loadSession: true and sessionCapabilities.load, and session/load is mapped directly to session_resume. The pump pre-seeds sent_messages from core.initial_messages(), so every persisted message from the reopened session is marked already emitted and is never sent as a session/update. A client that calls session/load receives a session id, modes and configOptions but no transcript. This also contradicts the still-present D-63 claim that ACP loadSession stays false and initial history is not replayed while the server exposes list/resume rather than session/load.
- Impact: Any standard ACP client that uses loadSession after a restart gets an empty conversation even though the model retains full context. The editor/automation UI cannot render prior turns, and users may believe history was lost or start duplicate work. The ACP integration test only checks the returned sessionId and a follow-up prompt, so it does not catch the missing replay.
- Evidence: `crates/aox-acp/src/server.rs:1193`; `crates/aox-acp/src/server.rs:458`; `crates/aox-acp/src/server.rs:1602`
- Reference: deepseek-harness `deepseek-harness/.agents/notes/archived/feature/2026-06-14-acp-agent-client-protocol.md:24`; deepseek-harness `deepseek-harness/packages/acp/acp/src/index.ts:189`; deepseek-harness `deepseek-harness/.agents/notes/archived/feature/2026-08-22-standard-acp-automation-controls.md:20`
- Verifier: Confirmed against the working tree. AOX evidence verified exactly: - crates/aox-acp/src/server.rs:1190-1209: `initialize` returns `"agentCapabilities": { "loadSession": true, ... "sessionCapabilities": { "close": {}, "list": {}, "resume": {}, "load": {} } }`. Both flags are advertised. - server.rs:1168: `"session/load" => session_load(shared, params).await`. - server.rs:1598-1608: `session_load` only checks sessionId, inserts `continueInterrupted = false` when absent, and calls `session_resume(s…

#### adapters-3 — ACP config option payloads omit the required `type` discriminator and session/set_config_option returns a non-standard {configId, selection} result

- **HIGH** · `adapters` · parity · verification: **confirmed** · production-blocking: False
- What: session/new, session/resume and session/load return configOptions entries that contain only id/name/currentValue/options, without the discriminated `type: "select"` (and category) required by the ACP SDK 1.4 SessionConfigOption model. session/set_config_option returns a custom object {configId, selection} whose selection is the internal SelectionView, not the standard {configOptions: SessionConfigOption[]} result. The end-to-end test asserts this custom shape (selected["selection"]["selected"]["provider_id"]) instead of the protocol shape, which hides the defect.
- Impact: Strict ACP clients (typed serde/zod decoders) either reject session/new's configOptions or fail to decode set_config_option's result; looser clients receive no configOptions field, so a model or reasoning-effort switch appears not to take effect or cannot be rendered. Model/effort selection is an advertised ACP surface, so this breaks a primary automation control.
- Evidence: `crates/aox-acp/src/server.rs:1306`; `crates/aox-acp/src/server.rs:1407`; `crates/aox-acp/src/server.rs:1444`
- Reference: deepseek-harness `deepseek-harness/packages/acp/acp/src/index.ts:340`; deepseek-harness `deepseek-harness/packages/acp/acp/src/model-control.ts:146`; deepseek-harness `deepseek-harness/.agents/notes/archived/feature/2026-08-22-standard-acp-automation-controls.md:40`
- Verifier: The defect is real and on the execution path. crates/aox-acp/src/server.rs:1254-1320 `config_options()` emits `json!([{ "id": "model", "name": "Model", "currentValue": ..., "options": ... }, { "id": "reasoning_effort", ... }])` — no `type` discriminator. That function is used by session/new (line 1241/1250), session/resume (1669/1678), session/load (1598-1607 delegates to resume), and config_option_update notifications (656-657, 1401-1402, 1438-1439). Responses are passed through `result(&id, va…

#### agent-loop-2 — The 20-image request cap drops the newest attachment instead of the oldest

- **HIGH** · `agent-loop` · correctness · verification: **confirmed** · production-blocking: False
- What: attachments::resolve walks the assembled messages oldest-to-newest and increments one counter for every inline Image and every ImageRef. Any ImageRef whose position is >= MAX_MEDIA_PER_REQUEST is replaced with '[image omitted: request media limit reached]'. Because pre-resolution neutralizes the excess refs, the adapters' own excess_media pass then sees exactly 20 images and never drops the oldest.
- Impact: In ACP/SDK sessions (which persist prompts as ImageRef blocks) once 20 images exist in history, every newly attached screenshot is invisible to the model while 20 stale images remain. The model answers about an image it never received and the request succeeds, so nothing surfaces the loss except a placeholder inside the prompt.
- Evidence: `crates/aox-agent/src/attachments.rs:57`; `crates/aox-llm/src/lib.rs:40`
- Reference: claude-code `src/services/api/claude.ts:953`
- Verifier: Confirmed by tracing the real execution path. 1) The pre-resolution pass is on every provider request and sees the full assembled history. `crates/aox-agent/src/lib.rs:2990-2998`: after `let mut messages = assembler.messages();` the loop runs `if attachments::needs_resolution(&messages) { ... attachments::resolve(self.attachments.as_deref(), unique.as_mut_slice(), &active_route.provider_kind); }` immediately before `ModelRequest { ... messages, ... }`. `RequestAssembler::messages()` (`crates/aox…

#### api-loop-1 — Team approval bridge publishes only CoreEvent::Projections, so TUI/SDK/ACP do not prompt during the wait; the child's ask is rejected after 120 s and a stale approval surfaces later

- **HIGH** · `api-loop` · correctness · verification: **partial** · production-blocking: True
- What: TeamApprovalGate (used by every LocalChildFactory child because subagent_enabled defaults true and open_local_spec always supplies team_path) posts a PermissionRequest to the team board. CoreTeamWake forwards it over permission_tx to spawn_team_permission_bridge, which inserts it into the shared ApprovalProjection and sends only CoreEvent::Projections, then awaits the CoreApprovalGate oneshot. CoreEvent::Conversation is emitted from exactly two places: make_observer on a parent session event and send_conversation. While the parent turn is blocked inside the task tool awaiting the child, the parent appends no session event, so no Conversation…
- Impact: Every subagent tool call needing approval in a default session stalls the delegated task for two minutes and is then denied, and the human is never shown a prompt. Coordinator/team workflows cannot perform approved writes or shell commands. This also falsifies D-18's claim that child asks escalate non-blockingly to the parent ApprovalProjection, and the covering test hides the defect because it polls CoreSnapshot rather than exercising the event…
- Evidence: `crates/aox-api/src/lib.rs:9892`; `crates/aox-api/src/lib.rs:10152`; `crates/aox-sdk/src/server.rs:609`; `crates/aox-api/src/team_gate.rs:88`; `crates/aox-api/tests/lifecycle_events.rs:276`; `docs/aox-implementation/02-reference-divergences.md:280`
- Reference: deepseek-harness `packages/subagent/subagent/src/child-agent.ts:257`; deepseek-harness `packages/interaction/user-approval/src/index.ts:307`
- Verifier: The core mechanism is real, but the claim overstates its scope and misstates the observed behavior. CONFIRMED, on the execution path: 1. crates/aox-api/src/lib.rs:9894-9918 (spawn_team_permission_bridge): the bridge does `proj.insert_pending(request.clone());` (9900), then `let _ = events.send(CoreEvent::Projections(snapshot));` (9904), then `let outcome = gate.request(&request, &cancel).await;` (9906). It emits no CoreEvent other than Projections on insert/remove. 2. `CoreEvent` (crates/aox-api…

#### api-observability-2 — Task tool's model-facing cwd re-roots a child's policy workspace and OS sandbox to any absolute path, bypassing the working-directory trust gate

- **HIGH** · `api-observability` · security · verification: **confirmed** · production-blocking: True
- What: TaskTool reads an optional absolute `cwd` from model input and forwards it in SubagentStartRequest (lib.rs:1671-1676). InProcessSubagentProvider replaces the parent header cwd with any absolute path (617-624). LocalChildFactory then uses the new header cwd as the child policy workspace (subagents.rs:913), and the agent builds ToolContext with .with_workspace(cwd), so ShellTool's SandboxPolicy root is that same directory. The Auto classifier treats task as read-only 'tool.orchestration' and never inspects cwd; task is also in DEFAULT_ALLOWED_TOOLS, so no approval occurs. D-98 documents that a start request may set a cwd, but not that it re-roo…
- Impact: With the built-in general-purpose preset (workspace_write: true, shell_prefixes ['*']), a model-chosen cwd makes that directory the child's workspace: WriteFileTool treats it as in-workspace, ShellTool receives OS-level WorkspaceWrite confinement rooted there, and isolation:'worktree' runs git in that directory. The project workspace sandbox no longer contains the child.
- Evidence: `crates/aox-subagent/src/lib.rs:1671`; `crates/aox-subagent/src/lib.rs:617`; `crates/aox-api/src/subagents.rs:908`; `crates/aox-api/src/subagents.rs:691`
- Reference: claude-code `src/tools/AgentTool/AgentTool.tsx:240`
- Verifier: The full chain is present, unconditional, and on the normal execution path. 1) Model-facing schema exposes cwd: crates/aox-subagent/src/lib.rs:1555-1558: `"cwd": { "type": "string", "description": "Optional working directory override for this subagent. Mutually exclusive with isolation: \"worktree\"." }` The only validation is rejecting cwd together with isolation (1689-1693). 2) TaskTool reads it (1671-1676), resolves relative paths against context.cwd (1695-1703), and always forwards `cwd: Som…

#### api-observability-3 — Child approval relay publishes only CoreEvent::Projections, so TUI/SDK/ACP see the synthesized parent approval only after the child's 120 s gate has already timed out

- **HIGH** · `api-observability` · correctness · verification: **partial** · production-blocking: True
- What: Every normal session gets a team handle from the session dir (lib.rs:4862-4868, 4917-4920), so a child's TeamApprovalGate posts a PermissionRequest to the board and the parent's CoreTeamWake forwards it to spawn_team_permission_bridge. The bridge synthesizes an ApprovalRequest, inserts it into ApprovalProjection, and emits only CoreEvent::Projections (lib.rs:9888-9897). Approval prompts are consumed from ConversationView.pending_approval by both the TUI and the SDK approval/request task (server.rs:609-616); ConversationView is published only by the turn observer and send_conversation on committed session events. While the parent turn is block…
- Impact: Delegated approvals do not function in manual (default) or plan mode: the child's permission request is invisible, its 120 s gate expires and returns Rejected without answering the board, and the bridge keeps waiting. After the turn ends, a stale approval modal appears for a request the child already abandoned; approving it answers the board too late. The synthetic request is not logged, so it disappears on resume while the team board keeps the u…
- Evidence: `crates/aox-api/src/lib.rs:9891`; `crates/aox-api/src/lib.rs:341`; `crates/aox-sdk/src/server.rs:609`
- Verifier: All quoted code exists and is on the execution path, and the claim's central mechanism is real. A normal writable session creates a team handle by default (subagent_enabled defaults true; lib.rs:4917-4920), the parent's CoreTeamWake forwards a child's PermissionRequest to the bridge (lib.rs:4084-4091), and children install TeamApprovalGate (subagents.rs:1063-1080) which waits up to 120 s and returns Rejected on timeout without answering the board (team_gate.rs:76-90). The bridge inserts a synthe…

#### api-observability-4 — Exited ACP child leaves the default task call waiting for the 600 s prompt timeout

- **HIGH** · `api-observability` · correctness · verification: **confirmed** · production-blocking: True
- What: AcpProcess::request inserts a oneshot sender in the pending map and then waits with tokio::time::timeout(PROMPT_TIMEOUT). The stdout reader task exits when the child closes stdout (process exit) but never drains or fails the pending map, and the parent run task selects only on cancellation and on the prompt response (650-663). There is no select on child.wait() and no EOF notification, so a child that exits after initialize/session/new leaves the prompt request unresolved until the 600 s timeout.
- Impact: A crashed or misconfigured ACP agent (auth failure exit, OOM kill, panic) makes the parent TaskTool with wait=true block for ten minutes with the UI reporting the child as running. The user sees a frozen turn with no error and must cancel; the failure is only surfaced after the timeout.
- Evidence: `crates/aox-api/src/acp_subagent.rs:37`; `crates/aox-api/src/acp_subagent.rs:650`; `crates/aox-api/src/acp_subagent.rs:211`
- Verifier: The claim is accurate on the current working tree. `crates/aox-api/src/acp_subagent.rs:38` defines `const PROMPT_TIMEOUT: Duration = Duration::from_secs(600);`, and the session/prompt caller (lines 655-662) passes `PROMPT_TIMEOUT` into `AcpProcess::request`. Request path: `request` (lines 359-387) creates a oneshot, inserts the sender into `self.pending` (line 367-370), writes the JSON-RPC line via `send_line` (which ignores write errors, lines 442-448), then waits in `tokio::time::timeout(timeo…

#### api-runtime-1 — Revoking workspace trust does not affect an already-open session; the TUI reports success without a reopen requirement

- **HIGH** · `api-runtime` · security · verification: **confirmed** · production-blocking: True
- What: Trust is sampled once in open_local_spec (settings.trust_project) and frozen into the agent assembly: ProjectContextSource exists only if the workspace was trusted at open, the memory tools are registered only then, agent_config.memory points at <workspace>/.aox/memory, and the core loop passes the captured project_trusted bool to memory.recall_for on every user message. The TrustStore is re-read only by working-directory/additional-directory methods (is_working_directory_trusted, change_working_directory). There is no CoreHandle API to update project trust, so a store revocation while a session is open changes nothing in that session, while…
- Impact: The product exposes a trust revoke action (TUI settings 'r', GUI trust_project) that writes the trust store and shows success, but the running agent continues to obey repository-controlled AGENTS.md/.aox/rules changes and to inject project .aox/memory recall, and memory_write remains registered and auto-allowed. A user revoking trust because a repository became untrusted is not actually protected until the session is reopened.
- Evidence: `crates/aox-api/src/runtime.rs:429`; `crates/aox-api/src/lib.rs:5151`; `crates/aox-api/src/lib.rs:9493`; `crates/aox-api/src/runtime.rs:343`
- Verifier: The quoted code exists at the cited sites and is on the live execution path. In build_with_adapter, memory tools are registered only `if settings.trust_project` (runtime.rs:343-346) and `ProjectContextSource` is created only when trusted (runtime.rs:429-432). open_local_spec recomputes trust from the store only at open (lib.rs:4894-4903, `settings.trust_project = trusted_by_store || trusted_by_launch;`), seeds the memory index with it (lib.rs:4947), and freezes it into `let project_trusted = set…

#### api-runtime-3 — reload_catalog and provider credentials never reach the live adapter

- **HIGH** · `api-runtime` · correctness · verification: **confirmed** · production-blocking: True
- What: At open, CatalogAdapter builds one adapter per provider and resolves static API keys into each adapter config (api_key_value -> AnthropicConfig::new(key)); the agent owns that adapter. reload_catalog re-reads config only when config_sources was retained (production loaders all use CoreSettings::from_config, which stores None) or when this handle mutated the config; it then updates selection.plan and the ProviderCatalogView, but never rebuilds the adapter or the configured route. set_provider_credential/clear_provider_credential likewise only refresh the view and degraded flag. Selecting a newly added provider succeeds because selection_route…
- Impact: Credential rotation is a false success: the catalog shows the provider Ready but the session keeps using the stale or missing key captured at open. A provider/model/base_url edit is silently ignored until the session is reopened; a provider added through the API is selectable but every request fails with a fatal 'no adapter route for provider' or the stale 'credential ... is not set' error. The test named 'without a restart' only asserts the cata…
- Evidence: `crates/aox-api/src/lib.rs:6418`; `crates/aox-api/src/lib.rs:6427`; `crates/aox-api/src/lib.rs:2423`; `crates/aox-api/src/lib.rs:2552`; `crates/aox-api/src/lib.rs:881`; `crates/aox-api/tests/provider_catalog.rs:205`
- Reference: deepseek-harness `packages/api/session-controller/src/catalog.ts:24`; deepseek-harness `packages/api/session-controller/src/catalog.ts:82`
- Verifier: The claim is real and reproducible from the code. `CoreHandle::reload_catalog` (E:/AOX/crates/aox-api/src/lib.rs:6421-6472) re-reads the user config only when `config_sources` is retained or this handle set `config_mutated`, then updates only `guard.plan`, `guard.configured_effort`, and the cached view: `guard.plan = Some(plan.clone()); guard.configured_effort = reloaded.agent.reasoning_effort.clone();` and `let view = crate::catalog::build_catalog(&plan, credentials.as_ref()); *self.provider_ca…

#### cross-cutting-2 — TUI workspace-trust revocation never reaches the running core, so project instructions, rules, and memory keep being injected

- **HIGH** · `cross-cutting` · security · verification: **confirmed** · production-blocking: True
- What: Trust is resolved once in open_local_spec and then frozen into the assembly: SessionContextSource holds project: Some(...) when the workspace was trusted at open, and CoreRuntime stores project_trusted as a bool used by ensure_context and memory recall. The TUI's revoke path only deletes the trust-store entry and flips diagnostics.workspace_trusted; no command reaches the running core. Project instructions are re-read from disk by ProjectContextSource on every snapshot, and ensure_context re-adds .aox/memory index/conditional rules and recall injects project memories on later turns.
- Impact: After a user revokes trust because the repository turned hostile, the same running session keeps receiving repository-controlled AGENTS.md/.aox/rules and project memory. Compaction shadows the context snapshot and triggers a rebuild that re-announces the instructions; new file touches can activate conditional rules; new user turns can recall project memory. The documented claim that the grant is applied at injection time is false.
- Evidence: `crates/aox-api/src/runtime.rs:429`; `crates/aox-api/src/lib.rs:8347`; `crates/aox-api/src/lib.rs:5152`; `crates/aox-api/src/lib.rs:9493`; `crates/aox-tui/src/app.rs:4048`; `docs/aox-implementation/02-reference-divergences.md:223`
- Verifier: All substantive assertions check out against the code. 1) Trust is resolved only when the session is assembled, then frozen. `crates/aox-api/src/runtime.rs:429-438` builds `let project_source = settings.trust_project.then(|| ProjectContextSource { workspace: workspace.clone(), memory: self.providers.memory.clone() });` and installs it as `SessionContextSource { project: project_source, ... }` via `.with_context_source(...)`. `open_local_spec` is the only place the store is re-consulted: `crates/…

#### cross-cutting-3 — Core panic skips subagent teardown, leaving children running (and the provider runtime alive for the process lifetime)

- **HIGH** · `cross-cutting` · concurrency · verification: **confirmed** · production-blocking: False
- What: Subagent shutdown is performed inside the core loop: the turn's Shutdown branch cancels the running turn, runs SessionEnd, and awaits shutdown_provider(5s); the activity loop's trailing code does the same on clean exit. A panic is caught at the thread boundary by a separate catch_unwind path that only disposes status/projections and closes the inbox. CoreHandle.shutdown() sends Command::Shutdown and stops schedules/jobs/telemetry/MCP but never calls the subagent provider itself, and when the panic has killed the loop the command is never processed. InProcessSubagentProvider::drop only calls runtime.shutdown_background() and never cancel_all()…
- Impact: After a caught core panic, child agents (spawned on the provider's dedicated multi-thread runtime) can keep executing shell and write tools with the scopes the parent approved. Their completion notices go to a closed inbox, their status is still Running, and the UI only shows CORE_PANIC. The documented invariant that all children are cancelled and joined at shutdown does not hold on the panic path, and even an explicit CoreHandle::shutdown() afte…
- Evidence: `crates/aox-api/src/lib.rs:5864`; `crates/aox-api/src/lib.rs:8024`; `crates/aox-api/src/lib.rs:9724`; `crates/aox-subagent/src/lib.rs:992`; `docs/architecture.md:778`
- Reference: deepseek-harness `packages/core/agent-loop/src/index.ts:95`
- Verifier: The defect is real and on the production path (workspace release profile sets `panic = "unwind"`, Cargo.toml:104). (1) Panic boundary: lib.rs:5829-5873 catches the unwind from `core_loop`; on Err it builds CORE_PANIC, sends `CoreEvent::Error`, then only calls `dispose(&after_status, &after_projections, &after_events, failure)`, `after_activity.end()`, `after_inbox.close()` (5864-5875). `dispose` (10703-10711) only marks the status projection Disposed. The turn-level teardown `loop_cancel.cancel(…

#### llm-adapters-1 — Unknown/custom provider models resolve to image_input=false, so attached images are silently replaced with a text placeholder before the provider request is ever made

- **HIGH** · `llm-adapters` · correctness · verification: **confirmed** · production-blocking: False
- What: CoreSettings::from_config -> resolve_catalog synthesizes a CatalogPlan for both named and legacy configs -> catalog::route_for resolves image_input from the optional ModelDefinition and a six-entry MODEL_CATALOG, defaulting to false for every other upstream id -> settings.route -> agent collect_with_retry -> apply_preflight_modalities sees route.image_input=false, replaces ContentBlock::Image/ImageRef with a text placeholder, and appends durable recovery + content_limit events keyed by provider -> AnthropicAdapter/OpenAiAdapter request bodies never contain the image. The agent's own legacy_route_for uses the opposite default (true when model_…
- Impact: Any configured model outside the six fictional catalog entries (all real-world ids such as claude-sonnet-4-5, gpt-4o, qwen-vl) is treated as text-only. Screenshots and image attachments are silently deleted from the request, the model answers about content it never saw, and the durable content_limit event keeps the image degraded for that provider for the rest of the session and after resume. This affects the headline use case of a coding agent r…
- Evidence: `crates/aox-api/src/catalog.rs:383`; `crates/aox-agent/src/lib.rs:5075`; `crates/aox-agent/src/lib.rs:1371`
- Reference: deepseek-harness `packages/llm/llm-pi-ai/src/adapter.ts:446`
- Verifier: The defect is real and the cited code is on the runtime path. Verified chain: 1) `crates/aox-api/src/catalog.rs:383-386` (route_for): `model_info` is an exact case-insensitive id match (`crates/aox-types/src/model.rs:171-175`) against `MODEL_CATALOG` (`model.rs:32-81`), six entries: claude-fable-5-2, claude-opus-5-5, claude-sonnet-5-5, claude-haiku-5-5, deepseek-flash, deepseek-v4-pro. Any other upstream id (claude-sonnet-4-5-20250929, gpt-4o, qwen-vl, and even the alias strings "sonnet"/"opus"…

#### mcp-1 — A single POST-SSE stream error (timeout, oversize, malformed event) tears down the whole HTTP MCP connection and permanently disables that server until restart

- **HIGH** · `mcp` · correctness · verification: **confirmed** · production-blocking: True
- What: Each POST whose response is text/event-stream is consumed by stream_post_sse, which shares the same bounded mpsc channel as the GET SSE stream. Any per-request stream failure (chunk timeout equal to tool_timeout, >16 MiB total body, or a data event that is not JSON) is sent as Err(TransportError) into that channel. Transport::recv returns it, and run_connection treats every recv error as terminal: it drains all pending requests with -32002 and breaks out of the connection loop. There is no per-request attribution of the stream and no reconnect, so the failure of one tool call kills the client for every later call.
- Impact: One legitimate long-running tool on a Streamable HTTP server permanently disables that whole server for the rest of the session. The first call reports a timeout; every subsequent call returns MCP_CLOSED ("connection task is not running") even though the panel still shows connected, and only a manual /mcp restart recovers it. Oversized or slightly malformed streaming results have the same effect.
- Evidence: `crates/aox-mcp/src/http.rs:573`; `crates/aox-mcp/src/http.rs:589`; `crates/aox-mcp/src/client.rs:925`
- Verifier: Confirmed by reading the working tree. The claim's three cited snippets are exact and on the execution path. 1) Shared channel: `crates/aox-mcp/src/http.rs:76` creates one `let (stream_tx, stream_rx) = mpsc::channel(MAX_SSE_QUEUE);` for the whole transport. Every SSE POST response spawns `stream_post_sse(response, timeout, tx, shutdown, idle)` with a clone of that same sender (`http.rs:343-349`), while the GET SSE loop (`spawn_sse`, `http.rs:419`) uses the same sender. Incoming success values ar…

#### mcp-2 — Dropped MCP connection is never detected: no recovery, and the status keeps reporting connected

- **HIGH** · `mcp` · parity · verification: **confirmed** · production-blocking: False
- What: run_connection is the only component that observes transport death. On any recv error it drains pending replies and exits, but nothing notifies the manager: McpClient keeps its command sender and the manager (and every McpTool) keeps an Arc to it. The only per-client watcher subscribes to notifications/tools/list_changed, and that broadcast sender lives inside the same Arc, so its Closed branch can never fire while the server is registered. Statuses are recomputed only by publish() on manager commands, so a dead server remains state=connected with its tool count. Later calls fail at channel-send time with McpError::Closed (MCP_CLOSED).
- Impact: Any mid-session crash, pipe close, WebSocket close, or terminal transport error silently and permanently disables that server's tools while diagnostics claim it is connected. The model keeps selecting tools that can only fail; the user must discover /mcp restart on their own. This diverges from both references, which recover automatically or at least unregister the tools.
- Evidence: `crates/aox-mcp/src/manager.rs:1180`; `crates/aox-mcp/src/client.rs:383`; `crates/aox-mcp/src/tool.rs:105`
- Reference: claude-code `src/services/mcp/client.ts:1671`; claude-code `src/services/mcp/client.ts:1378`; claude-code `src/services/mcp/useManageMCPConnections.ts:353`; deepseek-harness `packages/mcp/mcp-client/src/connection.ts:3`
- Verifier: The defect is real and accurately described. 1. Transport death is observed only inside `run_connection`. On a recv error it drains pending replies and exits: `client.rs:912-929` (`Err(error) => { ... for (_, reply) in pending.drain() { ... } break; }`), with a final drain at `client.rs:934-936`. It sends no manager command and no close signal; it only drops its own clone of the `list_changed` sender. 2. The command/notification senders are owned by the long-lived `ClientInner` (`client.rs:40-48…

#### policy-engine-1 — Default Auto mode downgrades ShellPolicy's Ask to a non-review baseline signal, so destructive PowerShell aliases (ri/rd/rmdir/erase) and non-workspace-bounded shell (ssh, interpreters, git reset) run without approval

- **HIGH** · `policy-engine` · security · verification: **partial** · production-blocking: True
- What: ShellPolicy returns Ask("command requires approval") for every program outside the eight-command read-only list, and Ask for every compound/expansion/env command. RiskClassifier maps those Ask reasons to shell.requires_approval (weight 35). auto_needs_review's REVIEW list omits that code, and the engine comment names it a baseline signal, so with tool.process (40) the score never reaches the deny threshold and auto_decision falls to `state.allow(); PermissionDecision::allow()`. The only destructive escalations are literal substring needles (remove-item, "rm ", "del ", curl/wget, git push, sudo, -EncodedCommand, ...). PowerShell aliases that S…
- Impact: The V2 default permission mode executes nearly every shell command without approval: interpreters (python -c, node -e), ssh/scp, git reset, package managers not named npm/pip/cargo, and recursive deletion via `ri -Recurse -Force`. D-74 states that deny rules, protected paths, self-checks, content rules and safety checks 'all run first' and that 'only the remaining workspace-bounded work is auto-approved', and architecture.md:645-647 says path/she…
- Evidence: `crates/aox-policy/src/engine.rs:630`; `crates/aox-policy/src/engine.rs:706`; `crates/aox-policy/src/classifier.rs:162`; `crates/aox-policy/src/shell.rs:85`; `crates/aox-policy/src/engine.rs:670`; `crates/aox-config/src/lib.rs:1379`; `crates/aox-policy/src/shell.rs:385`; `crates/aox-policy/src/classifier.rs:248`
- Reference: claude-code `src/utils/permissions/permissions.ts:572`; claude-code `src/utils/permissions/permissions.ts:586`
- Verifier: Every cited AOX line exists and is on the runtime path. ShellPolicy::check_with_roots returns SafetyVerdict::Ask("command requires approval") for any program outside READ_ONLY_COMMANDS (shell.rs:6 has ["ls","pwd","cat","head","tail","wc","rg","grep"]; shell.rs:85-89 returns Ask for everything else). RiskClassifier maps that Ask to shell.requires_approval weight 35 (classifier.rs:161-166). auto_needs_review's REVIEW list (engine.rs:706-729) omits that code — line 714 instead has "shell.outside_wo…

#### policy-engine-2 — GUI session permission-rule edits only mutate an unused live_rules copy, never the running parent PolicyEngine, and are lost on restart

- **HIGH** · `policy-engine` · security · verification: **confirmed** · production-blocking: True
- What: add_permission_rule parses a Session rule and pushes it into CoreHandle::live_rules. live_rules is a separate RuleSet created at startup from a local_rules copy for child assembly (subagents clone it). The agent's PolicyEngine is constructed by a second local_rules call in runtime.rs and owns its own RuleSet; the command channel has no add-rule variant (only ReloadPolicy and GrantTools), so nothing ever copies the edited rule into the engine. permission_rules() reads live_rules, so the GUI Settings > Permissions page lists the new rule as active and removable. The edit appends no session event, so it is also lost on restart. remove_permission…
- Impact: A user who adds a deny rule through the shipped GUI gets no enforcement in the current session while the UI claims the rule is active; an allow rule added there does not stop prompts, and removing a rule does not stop enforcement in agents that never had it. Enforcement is inconsistent between the parent (never) and newly spawned subagents (they inherit live_rules), and the rule vanishes on app restart. Security configuration the user believes ex…
- Evidence: `crates/aox-api/src/lib.rs:7786`; `crates/aox-api/src/lib.rs:7762`; `crates/aox-api/src/lib.rs:4991`; `crates/aox-api/src/runtime.rs:370`; `crates/aox-api/src/lib.rs:9064`
- Reference: claude-code `src/hooks/toolPermission/PermissionContext.ts:141`
- Verifier: The defect is real in the working tree, though the claim's line numbers are stale by about seven lines (the quoted text is exact; it now sits at 7769-7785, 7793-7801, 4992, 5196, 9071-9076). Verified chain: 1) `CoreHandle::add_permission_rule` (crates/aox-api/src/lib.rs:7788-7803) parses a Session rule and does only `live.write()...add(rule)`. It sends no `Command`, appends no session event, writes no config; `remove_permission_rule` (7805-7815) is the mirror image on the same lock. `permission_…

#### policy-engine-3 — Wildcard allow rules match whole compound shell commands, bypassing the compound-command safety ask

- **HIGH** · `policy-engine` · security · verification: **confirmed** · production-blocking: True
- What: content_matches applies contains_compound_separator only to `:*` prefix rules. Any pattern containing `*` goes straight to wildcard_match, which matches across `;`, `&&`, `||`, newlines, pipes, etc. For shell requests the engine matches rules against the whole trimmed command string (matching_rules -> shell_content_matches -> content_matches), and step 11 returns Allow for the highest-priority explicit allow rule before the generic SafetyVerdict::Ask branch. So a wildcard allow such as `git *` or `ls *` matches `git status; Remove-Item -Recurse -Force .`, and the compound-command Ask that ShellPolicy raised at step 4 is overridden.
- Impact: A convenience allow rule that looks scoped to one program becomes an allow for any chained command, including destructive ones. Users in Default/AcceptEdits/DontAsk rely on allow rules as their boundary; this turns them into a broad shell escape. CC explicitly refuses wildcard and prefix rules on compound candidates and splits commands into subcommands before matching, so the second half would be prompted there.
- Evidence: `crates/aox-policy/src/rules.rs:255`; `crates/aox-policy/src/rules.rs:265`; `crates/aox-policy/src/engine.rs:512`; `crates/aox-policy/src/engine.rs:520`; `crates/aox-policy/src/engine.rs:187`
- Reference: claude-code `src/tools/BashTool/bashPermissions.ts:923`
- Verifier: The defect is real and the quoted code matches exactly. 1) Rule matching ignores compound separators for wildcards. crates/aox-policy/src/rules.rs:251-262: Only the `:*` branch calls `contains_compound_separator`; any pattern containing `*` goes straight to `wildcard_match` with no separator check. `wildcard_match` (rules.rs:271-297) matches `"git *"` against `"git status; Remove-Item -Recurse -Force ."`: parts `["git ", ""]`, no leading wildcard, trailing wildcard, so it strips `"git "` from th…

#### prompt-compact-memory-1 — Compaction summary request ignores the model's output-token cap

- **HIGH** · `prompt-compact-memory` · correctness · verification: **confirmed** · production-blocking: False
- What: run_turn_body -> compact_context builds the summary request with summary_request() and then overwrites max_output_tokens with compaction.max_summary_tokens, whose default is 20,000 (aox-config default_summary_tokens, aox-compact SUMMARY_MAX_OUTPUT_TOKENS). The route's max_output_tokens is read at line 4194 but used only for trigger/blocking arithmetic; it never caps the summary call, and nothing validates max_summary_tokens against the model.
- Impact: On any model whose output cap is below 20,000 (catalog claude-haiku-5-5 and deepseek-flash are 8,192, and every unknown model defaults to 8,192) the summary request exceeds the provider's max_tokens limit. Anthropic and OpenAI-compatible APIs reject that with 400 invalid_request_error, which AOX maps to Fatal/InvalidRequest: no retry, no truncation, no fallback-model path. Automatic compaction then silently substitutes the deterministic extractiv…
- Evidence: `crates/aox-agent/src/lib.rs:4368`; `crates/aox-compact/src/policy.rs:26`; `crates/aox-types/src/model.rs:65`
- Reference: claude-code `src/services/compact/compact.ts:1317`
- Verifier: I traced the whole compaction path. The automatic trigger calls compact_context at E:/AOX/crates/aox-agent/src/lib.rs:2850-2860 and manual compact_session at 4154-4164. At 4193-4195 the active route is resolved and its cap is read: "let route = self.route_for_request(&base.provider, &base.model); let (context_window, max_output_tokens) = (route.context_window, route.max_output_tokens.max(1));" That cap then appears only in trigger_tokens/retain_tokens calls (4240-4245, 4276-4280). The summary re…

#### sandbox-config-cred-1 — Sandbox helper trust check covers only the workspace in workspace-write mode; additional roots (and read-only) are unchecked

- **HIGH** · `sandbox-config-cred` · security · verification: **confirmed** · production-blocking: False
- What: WindowsSandbox::confine checks ensure_install_outside_workspace only for the workspace directory and only when mode == WorkspaceWrite. Each additional root is canonicalized and forwarded as --root with no location check, and aox-sandbox-win grants that root's write SID modify rights over the whole tree. Read-only confinement skips the check entirely. Helper discovery also walks up to six ancestors and accepts <dir>/target/{debug,release}/aox-sandbox-win.exe, so a helper under the workspace can be discovered. The helper runs with the parent's unrestricted token.
- Impact: If the AOX install or helper lives inside any user-added additional directory (e.g. the user adds D:\dev or their home while AOX is installed at D:\dev\aox), the sandboxed model can rename/replace aox-sandbox-win.exe; the next shell command then executes the replacement with the user's full token, a complete sandbox escape. In read-only mode a repository-planted helper discovered under the workspace is executed with the parent token without any c…
- Evidence: `crates/aox-sandbox/src/lib.rs:407`; `crates/aox-sandbox/src/lib.rs:420`; `crates/aox-sandbox-win/src/main.rs:137`; `crates/aox-sandbox/src/lib.rs:88`
- Reference: deepseek-harness `packages/sandbox/sandbox-policy/src/index.ts:111`
- Verifier: All cited AOX code exists exactly as quoted and is on the execution path, and I found no counter-guard elsewhere. 1) The trust check is workspace-only and workspace-write-only. crates/aox-sandbox/src/lib.rs:407-409 is exactly: if policy.mode == SandboxMode::WorkspaceWrite { ensure_install_outside_workspace(&workspace, self.helper.as_deref())?; } The same pattern repeats for confine_stdio at lib.rs:471-473. ensure_install_outside_workspace (lib.rs:640-658) canonicalizes helper.parent() and return…

#### schedule-jobs-commands-1 — Cron step fields truncate through i8 and can hang or panic the core

- **HIGH** · `schedule-jobs-commands` · correctness · verification: **confirmed** · production-blocking: True
- What: parse_field parses a cron step as i16, checks only that it is positive, then casts it with `step as i8`. Any step >= 128 wraps negative (200 becomes -56, 128 becomes -128). The collection loop then walks with a negative step: in a debug build the i8 addition overflows and panics; in release, 128 cycles 0,-128,0,-128 forever, and 200 produces out-of-range values such as -76 that are passed to `date.at(...)`, which calls jiff's panicking Time::constant. The whole path runs synchronously inside ScheduleService::create/edit before any error can be returned.
- Impact: One model- or user-supplied cron expression can permanently hang the core thread (infinite loop, shutdown cannot join the stuck work) or panic the session into CORE_PANIC/Disposed. schedule_create is in DEFAULT_ALLOWED_TOOLS and its timing schema accepts an arbitrary expression, so no approval or validation step stands in front of it.
- Evidence: `crates/aox-schedule/src/cron.rs:147`; `crates/aox-schedule/src/cron.rs:170`; `crates/aox-schedule/src/cron.rs:112`
- Reference: deepseek-harness `packages/util/time/src/cron.ts:95`
- Verifier: CONFIRMED by direct code trace, with two minor wording corrections noted below. 1. The cited code exists and is on the execution path. crates/aox-schedule/src/cron.rs:145-153 parses the step as i16, rejects only `step <= 0`, then does `(base, step as i8)`; cron.rs:170-174 then runs `let mut value = start; while value <= end { values.push(value); value += step; }`. Cast truncation is real: 180i16 -> -76, 200i16 -> -56, 128i16 -> -128, and 256i16 -> 0 (which I verified by simulating two's-compleme…

#### schedule-jobs-commands-2 — Failed scheduled deliveries advance/end the occurrence and never use retry_ms, contradicting D-90

- **HIGH** · `schedule-jobs-commands` · correctness · verification: **confirmed** · production-blocking: False
- What: When ScheduleDelivery::deliver returns Err, fire_internal clears pending_delivery, records last_error, sets retry_at_ms=None and failed_occurrence_at_ms=Some(occurrence), then (for timed fires) advances a recurring task with advance_occurrence or marks a one-shot Ended. ScheduleConfig.retry_ms exists and defaults to 60_000 but is never read anywhere; tick additionally filters out any task whose scheduled_at_ms equals failed_occurrence_at_ms, so automatic ticks never retry a failed occurrence. The documented behavior in D-90 ('keeps the task ... retries after 60 seconds; it never advances') is not implemented.
- Impact: A transient delivery failure silently loses a reminder forever: one-shots end (run_now also refuses Ended tasks) and recurring tasks skip the occurrence. This breaks the durable-schedule contract and diverges from the reference, which keeps the same committed occurrence due and retries it on the next drive/restart.
- Evidence: `crates/aox-schedule/src/service.rs:848`; `crates/aox-schedule/src/service.rs:103`; `docs/aox-implementation/02-reference-divergences.md:2659`
- Reference: deepseek-harness `packages/schedule/schedule/src/runtime.ts:278`; deepseek-harness `packages/schedule/AGENTS.md:11`
- Verifier: VERIFIED CODE (working tree E:/AOX, the audited tree). crates/aox-schedule/src/service.rs:848-866, delivery-error branch of fire_internal: if !concurrently_edited { task.pending_delivery = None; task.last_error = Some(error.message.clone()); task.retry_at_ms = None; task.failed_occurrence_at_ms = Some(occurrence); if advance { let advance_at = occurrence.max(now); if task.timing.is_recurring() { match advance_occurrence(task, advance_at, now) { Ok(Some(next)) => task.scheduled_at_ms = next, Ok(N…

#### schedule-jobs-commands-3 — A second live core cannot own the host-wide schedule store

- **HIGH** · `schedule-jobs-commands` · architecture · verification: **confirmed** · production-blocking: True
- What: The store path is `<session-root>/schedules.json`, shared by all sessions, and each non-read-only core opens it with ScheduleOpenMode::Exclusive, which calls try_lock_exclusive and fails closed if any other handle holds it. The TUI does not open one core at a time: on a session switch or /new it parks the old App (with its live CoreHandle and ScheduleService holding the lock) in SessionHost and then opens a new CoreHandle for the next session. The second ScheduleService::open therefore fails, aox-api emits a ScheduleStore error and installs ScheduleService::failed, and no product path ever uses TakeoverIfStale or release_ownership (both appea…
- Impact: After any session switch or /new, and for every ACP session after the first, scheduling is broken in the new session: schedule_create/list/edit return SCHEDULE_STORE/'another process owns the schedule store' (naming the TUI's own pid), the F7 roster reports an error, and that core's timer never starts. Only the parked first core can manage the store, so users cannot create reminders in the session they are actually using.
- Evidence: `crates/aox-schedule/src/store.rs:223`; `crates/aox-tui/src/lib.rs:230`; `crates/aox-tui/src/host.rs:13`; `crates/aox-api/src/lib.rs:5743`; `docs/aox-implementation/02-reference-divergences.md:2672`
- Verifier: Confirmed by tracing the actual execution path. 1) Host-wide store path. In `CoreHandle::start_with_providers`, `let schedule_root = session.session_dir().and_then(|dir| dir.parent().map(Path::to_path_buf));` and `let schedule_path = schedule_root.as_ref().map(|root| root.join("schedules.json"));` (crates/aox-api/src/lib.rs:5715-5720). `JsonlAgentSession::session_dir` is `self.lock().path().parent()` (crates/aox-api/src/lib.rs:8272-8273); the events file is `<session-root>/<id>/events.jsonl` (cr…

#### session-store-1 — Compaction summary prefix is cut with post-prune seqs against pre-prune rows, sending the retained tail to the summarizer when the span boundary was pruned

- **HIGH** · `session-store` · correctness · verification: **confirmed** · production-blocking: False
- What: compact_context captures pre_prune_rows, then writes ToolResultPruned replacements (each a new event with a higher seq), re-syncs, and only then plans on the pruned surface. plan.end may therefore be a prune-event seq, which is greater than every seq in pre_prune_rows. When the last row of the summarized span was one of the pruned tool results, rposition(|row| row.seq <= plan.end) matches every pre-prune row and returns the final one, so the summarization request receives the entire pre-prune conversation (summarized span plus the retained tail, and the unpruned large outputs) instead of the summarized span alone.
- Impact: On long sessions the summarizer is sent the whole pre-prune history, not the span it is about to replace. That can make the summary request exceed the context window (compaction failure, repeated overflow) and, when it does fit, produces a summary that also condenses the retained tail, duplicating that content in the post-compaction context while CompactionSummary.tokens/shadowed claim a smaller span. It breaks DSH's summarization-input contract.
- Evidence: `crates/aox-agent/src/lib.rs:4181`; `crates/aox-agent/src/lib.rs:4280`; `crates/aox-agent/src/lib.rs:4328`
- Reference: deepseek-harness `packages/compaction/compaction-basic/src/region.ts:559`
- Verifier: The defect is real and on the executed compaction path. Trace: 1) `compact_context` snapshots the surface before any mutation: `let pre_prune_rows = surface.rows().to_vec();` (crates/aox-agent/src/lib.rs:4184), then computes prune candidates from that same surface (4197-4199). 2) Pruning appends replacement events: `NewSessionEvent::replace(SessionEventData::ToolResultPruned {...}, candidate.seq, candidate.seq)` (4214-4222). The event is materialized at `self.next_seq` (crates/aox-session-jsonl/…

#### subagent-team-1 — context: fork skills resolve agent presets at root scope, letting a read-only subagent obtain a general-purpose write+shell child

- **HIGH** · `subagent-team` · security · verification: **confirmed** · production-blocking: True
- What: ProviderSkillForker resolves the skill frontmatter's agent name against the global AgentCatalog and calls start() on the root InProcessSubagentProvider (the slot is wired once at assembly); the calling agent's preset, effective tool set, allowed_agent_presets and remaining depth are never passed or intersected. Every child's SkillTool uses that same shared slot, so a read-only explore child can invoke a skill with context: fork and agent: general-purpose and get a depth-1 root child with WriteFileTool, EditFileTool, ShellTool and SandboxMode::WorkspaceWrite. Separately, when the skill names no agent/model/tools, has_override is false and the…
- Impact: Read-only delegation is not a security boundary. A trusted project/user skill reachable by a read-only child can spawn a write+shell agent that edits the real workspace and runs shell under the root's policy, bypassing the parent's approved preset, allowed_agent_presets and max_depth. The docs' claim that a fork never widens the parent's privileges is false.
- Evidence: `crates/aox-api/src/subagents.rs:526`; `crates/aox-api/src/subagents.rs:571`; `crates/aox-api/src/subagents.rs:575`; `crates/aox-api/src/lib.rs:5101`; `crates/aox-api/src/subagents.rs:773`; `crates/aox-api/src/subagents.rs:1140`; `docs/aox-implementation/02-reference-divergences.md:2850`
- Reference: claude-code `src/tools/SkillTool/SkillTool.ts:226`; claude-code `src/tools/SkillTool/SkillTool.ts:230`
- Verifier: The core mechanism is real and on the execution path. The in-process fork forker is constructed once against the root InProcessSubagentProvider and the root AgentCatalog (lib.rs:5091-5104); the same SkillForkSlot Arc is cloned into LocalChildFactory (5083) and into every child's SkillTool (subagents.rs:773-778). SkillForkRequest contains no caller identity (aox-skills/src/lib.rs:331-340), so ProviderSkillForker cannot and does not intersect the named preset with the caller's effective preset/too…

#### subagent-team-2 — Nested background subagents are killed when their parent child's turn ends (child's own provider runtime is shut down, settlement is lost)

- **HIGH** · `subagent-team` · correctness · verification: **confirmed** · production-blocking: True
- What: A delegating child gets its own InProcessSubagentProvider backed by a provider-owned multi-thread Tokio runtime. When that child's turn ends, run_child drops the ChildSession; that drops the TaskTool/SendMessageTool/ListAgentsTool/InterruptAgentTool Arcs, hence the provider, and InProcessSubagentProvider::drop takes its runtime and calls shutdown_background(), dropping every task spawned there. A nested task wait=false grandchild is one of those tasks: it is aborted mid-turn with no TurnEnd, and its Delivery::Parent settlement notice targets an inbox that is being dropped. The root's per-provider task map never learns about the grandchild eit…
- Impact: The wait=false contract is false for nested children. Work can be silently killed mid-edit/mid-command, results never reach the root, session logs can be left without a TurnEnd, and a runaway grandchild is invisible and unstoppable from the root. This is exactly the nested-depth/background path D-18 and D-123 describe.
- Evidence: `crates/aox-subagent/src/lib.rs:993`; `crates/aox-subagent/src/lib.rs:1212`; `crates/aox-subagent/src/lib.rs:1725`; `crates/aox-api/src/subagents.rs:1125`; `crates/aox-subagent/src/lib.rs:551`
- Reference: claude-code `src/tools/AgentTool/runAgent.ts:523`; deepseek-harness `packages/subagent/subagent/src/manager.ts:289`
- Verifier: The claim holds on every load-bearing point. (1) `LocalChildFactory::build_child` really does create a fresh `InProcessSubagentProvider` per delegating child (`crates/aox-api/src/subagents.rs:1121-1131`), scoped by `can_delegate = task_allowed && child_depth < effective_max_depth` (line 787), and installs it only inside that child's own tools: `TaskTool::with_registry(...)`, `ListAgentsTool`, `WaitAgentTool`, `InterruptAgentTool`, `SendMessageTool`. No Core-level or tree-level map retains it. (2…

#### support-crates-1 — Request image cap keeps the oldest 20 images and replaces every newer image, inverting CC/DSH and AOX's documented semantics

- **HIGH** · `support-crates` · correctness · verification: **confirmed** · production-blocking: False
- What: Before each provider request the agent calls attachments::resolve, which walks messages oldest-to-newest, increments a single `images` counter for every ImageRef (and every legacy inline Image), keeps the first 20 ImageRefs, and rewrites every later reference to the text placeholder. Because history is in log order, those later references are the newest images in the session. The adapters' own excess_media helper, called by both the Anthropic and OpenAI request builders, implements the opposite rule: it selects the leading (oldest) positions with take(excess) and replaces those. That helper therefore never runs once resolve has already reduce…
- Impact: After 20 images have accumulated anywhere in a session, every newly attached screenshot is replaced by a text placeholder while stale old images stay in the request. The model silently loses the newest visual context, and the documented behavior ('both providers replace older images', D-46 lines 1239-1243) is false. Legacy inline Image blocks are counted but never omitted, so they can also push refs past the cap early and exceed the 20-image boun…
- Evidence: `crates/aox-agent/src/attachments.rs:57`; `crates/aox-llm/src/lib.rs:38`
- Reference: claude-code `src/services/api/claude.ts:953`; deepseek-harness `packages/llm/llm/src/request-images.ts:35`
- Verifier: The quoted AOX code exists and is on the production request path, and both reference implementations do the opposite. AOX path: crates/aox-agent/src/lib.rs:2991-2998 calls `attachments::resolve` on `assembler.messages()` for every request when refs exist. `RequestAssembler::sync` (crates/aox-session/src/assembler.rs:40-49) and `SurfaceCache` (crates/aox-session/src/derive.rs:91-94 push in event order) produce messages oldest-first, and the TUI/ACP/SDK all log images as `ImageRef` (crates/aox-tui…

#### tools-core-2 — write_file requires a full read that read_file can never produce for files over 2,000 lines or ~50 KB of rendered output, and edit_file refuses files over 256 KB

- **HIGH** · `tools-core` · correctness · verification: **confirmed** · production-blocking: False
- What: check_write requires FileReadRecord.full_read. read_file sets full_read only when a single call starts at offset 1, covers every line, is not selected_only (file <= 256 KB), and is not output-truncated. A read limit above 2,000 is rejected by the schema, and output over 51,200 bytes is always marked truncated; windowed reads starting at offset > 1 never set full_read, and selected_only reads always record false. Therefore no sequence of allowed read_file calls can make full_read true for a pre-existing file with more than 2,000 lines or more than ~50 KB of rendered text, and write_file permanently fails with 'only a partial window of the file…
- Impact: Common repository maintenance tasks on large generated files, fixtures, lockfiles or vendored sources fail through write_file and edit_file, forcing shell escalation (which has a different policy/sandbox surface) or leaving the file unmodified. The error text actively misleads the model into retrying an impossible read.
- Evidence: `crates/aox-tools-builtin/src/lib.rs:687`; `crates/aox-tools/src/file_state.rs:180`; `crates/aox-tools-builtin/src/lib.rs:745`; `crates/aox-tools-builtin/src/lib.rs:1127`
- Reference: claude-code `src/tools/FileWriteTool/FileWriteTool.ts:198`; claude-code `src/tools/FileEditTool/FileEditTool.ts:84`
- Verifier: All four cited AOX lines exist verbatim and are on the live path, and the mechanism is exactly as described. READ SIDE (crates/aox-tools-builtin/src/lib.rs) - 52-56: `const MAX_READ_BYTES: u64 = 256 * 1024;`, `const MAX_READ_LINES: usize = 2_000;`, `const MAX_READ_OUTPUT_BYTES: usize = 50 * 1024;`. - 473: the limit schema has `"maximum": MAX_READ_LINES`; 496-498 additionally `.clamp(1, MAX_READ_LINES as u64)`, so no input path can raise the per-call line cap (schema rejection vs. clamp is immate…

#### tools-core-3 — grep walks and regex-scans the working tree inline on the current-thread aox-core runtime with no cancellation check or timeout, freezing the core loop during large searches

- **HIGH** · `tools-core` · concurrency · verification: **confirmed** · production-blocking: True
- What: GrepTool::execute is an async fn with no .await and no spawn_blocking: the WalkBuilder loop, per-file fs::read_to_string and regex matching all run inline on the executor thread. ToolScheduler spawns tool futures onto the caller's runtime and awaits them, and the product core (aox-api open) runs on a new_current_thread Tokio runtime named aox-core. One grep therefore monopolizes the core thread until the walk finishes: streaming events, queued input, approval handling, sibling concurrency-safe tools and turn cancellation all stop. context.cancel is never checked inside the walk, and grep has no timeout. Glob uses spawn_blocking (but also igno…
- Impact: On any large repository (or a tree with large non-ignored directories), a grep with few or no matches makes the agent appear hung for seconds to minutes; Ctrl+C and new user input do not take effect until the walk completes. The scheduler's concurrency-safe batching cannot actually overlap because the first grep never yields.
- Evidence: `crates/aox-tools-builtin/src/lib.rs:1402`; `crates/aox-tools-builtin/src/lib.rs:1426`; `crates/aox-tools-builtin/src/lib.rs:1292`; `crates/aox-tools/src/scheduler.rs:180`; `crates/aox-api/src/lib.rs:5795`; `crates/aox-tools-builtin/src/lib.rs:1213`
- Reference: claude-code `src/tools/GrepTool/GrepTool.ts:441`; deepseek-harness `packages/fs/tool-fs-search/src/search-core.ts:203`; deepseek-harness `packages/fs/tool-fs-search/src/search-core.ts:44`
- Verifier: The defect is real and accurately described at its core, with a few minor line/nuance corrections. 1) GrepTool is inline blocking. crates/aox-tools-builtin/src/lib.rs:1346 `pub struct GrepTool;`; impl at 1348. execute returns `Box::pin(async move { ... })` whose body contains no `.await` at all: :1399-1402 `let mut matches = Vec::new(); let mut walker = WalkBuilder::new(&root); walker.follow_links(false).hidden(true); for entry in walker.build().flatten() {`, then :1426-1429 `let Ok(text) = fs::…

#### tools-runtime-1 — PowerShell wrapper consults $LASTEXITCODE only when the last statement fails, so a native failure followed by any successful statement reports exit 0 (and PS 5.1 native exit-0 with redirected stderr reports exit 1)

- **HIGH** · `tools-runtime` · parity · verification: **confirmed** · production-blocking: True
- What: Every Windows shell call runs pwsh/powershell with the wrapper in wrap_windows_command. The wrapper records `$global:__aox_ok = $?` of the user's scriptblock and consults `$LASTEXITCODE` only inside the `$? == false` branch. When a native program fails but is followed by any succeeding cmdlet the scriptblock's $? is true, so AOX exits 0 and reports success. When a native program returns 0 but writes redirected stderr on Windows PowerShell 5.1 ($? false), AOX sees LASTEXITCODE 0 and exits 1. CC explicitly replaced this exact logic with LASTEXITCODE-first capture (powershellProvider.ts:55-65).
- Impact: Failing native commands are reported as successes and successful ones as failures. The agent continues on broken state (e.g. after a failed merge or deployment) or repeats side-effecting commands (e.g. re-pushing a successful push), which is the worst class of error for an agent trusted with repositories.
- Evidence: `crates/aox-tools-builtin/src/lib.rs:1967`; `crates/aox-tools-builtin/src/lib.rs:1624`
- Reference: claude-code `src/utils/shell/powershellProvider.ts:55`; claude-code `src/utils/shell/powershellProvider.ts:65`
- Verifier: The cited code exists exactly as claimed and is on the only Windows execution path. `wrap_windows_command` (crates/aox-tools-builtin/src/lib.rs:1962-1974) builds: `$global:LASTEXITCODE = $null; \ $global:__aox_ok = $true; \ . ([scriptblock]::Create('{escaped}' + [char]10 + [char]10 + '; $global:__aox_ok = $?')); \ if (-not $? -or -not $global:__aox_ok) {{ if ($null -ne $LASTEXITCODE -and $LASTEXITCODE -ne 0) {{ exit $LASTEXITCODE }} else {{ exit 1 }} }} else {{ exit 0 }}` Its output is the sole…

#### tools-runtime-3 — Shell timeout returns no captured output and kills the job instead of promoting it (job-path bytes survive only in job_list/job_output)

- **HIGH** · `tools-runtime` · parity · verification: **confirmed** · production-blocking: False
- What: Both shell execution paths return only `command timed out after Nms` on timeout. The job path kills the job and never calls control.read, even though the ring and per-stream spill already hold everything the command produced; the direct fallback drops the process.output() future and its buffered stdout/stderr. The command is killed rather than converted to a background job.
- Impact: Every timed-out command loses the diagnostics needed to debug it, and long-running work (test suites, builds) is destroyed. In a coding agent this forces blind reruns and can leave the user without the failure output that was already produced. CC returns the accumulated stdout with a 'Command timed out after ...' marker; DSH returns both captured streams with a [timed out] marker and by default keeps the process running as a background job.
- Evidence: `crates/aox-tools-builtin/src/lib.rs:1742`; `crates/aox-tools-builtin/src/lib.rs:1820`
- Reference: claude-code `src/utils/ShellCommand.ts:318`; deepseek-harness `packages/shell/bash-local/src/index.ts:375`
- Verifier: Both quoted AOX lines exist verbatim in the current working tree (E:/AOX/crates/aox-tools-builtin/src/lib.rs). Job path, lines 1742-1749: `if !waited.status.is_terminal() { let _ = control.kill(job_id, Some("timeout")); return Ok(shell_error(&context, &confined, ErrorCode::Timeout, format!("command timed out after {}ms", timeout.as_millis()))); }`. `shell_error` (lines 2056-2068) delegates to `tool_error`, and `ToolResult::error` (E:/AOX/crates/aox-types/src/content.rs:150-159) makes content fro…

#### types-1 — FileRef and Document payloads are priced at 2,000 tokens but sent at up to 64 KiB of text / 4 MiB of base64, so large attachments bypass compaction triggers and defeat overflow recovery

- **HIGH** · `types` · correctness · verification: **partial** · production-blocking: False
- What: The estimator, compaction planner, prune pass, and Metrics all price each FileRef/Document block at 2,000 tokens on the durable surface. Only afterwards does attachments::resolve replace each FileRef with up to 64 KiB of verbatim text (rounded down to a placeholder only above 64 KiB) and each PDF-derived Document with up to 4 MiB of base64, with no aggregate byte cap across the history. Images and documents are counted as one media slot each regardless of payload size, and the materialized text is re-injected on every request. D-10 explicitly accepts a heuristic estimate but claims it is 'sufficient for compaction decisions'; that claim is fa…
- Impact: Compaction thresholds, the TUI/ACP context meter, last_usage_anchor trailing estimates, and overflow recovery all see a request far smaller than the one sent. A large or scanned PDF, or a handful of attached files accumulated over a session, can exceed the model context window while the agent believes it is far below the trigger. On overflow, collapse_context finds no text to prune and compact_context re-measures the same 2,000 per attachment, so…
- Evidence: `crates/aox-agent/src/attachments.rs:76`; `crates/aox-agent/src/attachments.rs:101`; `crates/aox-compact/src/estimate.rs:31`; `crates/aox-tools-builtin/src/pdf.rs:147`; `docs/aox-implementation/02-reference-divergences.md:123`
- Reference: deepseek-harness `packages/llm/llm/src/content.ts:154`
- Verifier: CORE IS REAL. The proactive compaction trigger and pre-send blocking check run on durable surface rows before request-time resolution: aox-agent/src/lib.rs:2827-2833 `estimator.estimate(surface.rows(), last_usage, usage_anchor, ...)`, lib.rs:2910-2916 `estimator.estimate(...)` then `compaction_provider.is_blocking(...)`, and only later lib.rs:2990-2998 `let mut messages = assembler.messages(); if attachments::needs_resolution(&messages) { ... attachments::resolve(...) }`. aox-compact/src/estimat…

### 3.4 Medium and low findings

| ID | Severity | Subsystem | Finding | Verification |
|---|---|---|---|---|
| adapters-4 | medium | `adapters` | ACP advertises embeddedContext: true but rejects embedded resource prompt blocks | auditor-only |
| adapters-5 | medium | `adapters` | ACP session/list ignores the requested cwd and returns sessions from other workspaces | auditor-only |
| adapters-6 | medium | `adapters` | ACP stopReason mapping reports policy/context blocks as refusal and non-client aborts as cancelled | auditor-only |
| agent-loop-1 | medium | `agent-loop` | Uncommitted scheduler change removes shell-only sibling cancellation while D-80, architecture.md, README, and V2-11 still claim it exists | confirmed |
| agent-loop-3 | medium | `agent-loop` | Stop/SubagentStop hooks run on aborted, max-steps, max-tokens, and blocked endings | auditor-only |
| agent-loop-4 | medium | `agent-loop` | The auto-compaction circuit breaker latches for the whole agent instead of resetting per turn | auditor-only |
| api-loop-2 | medium | `api-loop` | Manual /compact's LLM-summary path awaits inline with a never-cancelled token, so Cancel/Shutdown stall until it returns; the common session-memory path is model-free | partial |
| api-loop-3 | medium | `api-loop` | Permission mode or allow-rule changes during a turn do not re-evaluate a pending approval | auditor-only |
| api-observability-5 | medium | `api-observability` | Metrics under-report tokens/cost: AssistantAttempt and MCP sampling usage are not folded | auditor-only |
| api-observability-6 | medium | `api-observability` | OTLP exporter drops records silently and its export health is not surfaced anywhere | auditor-only |
| api-runtime-2 | medium | `api-runtime` | SDK session/resume permissionMode loses to the recorded session mode (intentional core log-wins; D-24 wording overpromises) | partial |
| api-runtime-4 | medium | `api-runtime` | Profile provider/model patches are dead when a catalog route exists | auditor-only |
| api-runtime-5 | medium | `api-runtime` | A new session is durably created before MCP/LSP assembly can fail | auditor-only |
| api-runtime-6 | medium | `api-runtime` | Shutdown joins the core thread without a bound and cannot interrupt manual compaction | auditor-only |
| cross-cutting-4 | medium | `cross-cutting` | A second concurrent session cannot use schedules because the host-wide store stays locked | auditor-only |
| cross-cutting-5 | medium | `cross-cutting` | Permission-mode changes are enforced before the durable event and mutate the projection directly | auditor-only |
| cross-cutting-6 | medium | `cross-cutting` | SDK/ACP drop committed session events on broadcast lag while docs promise every event | auditor-only |
| llm-adapters-2 | medium | `llm-adapters` | Adaptive-thinking Claude routes discard reasoning_effort, including 'off', and never send output_config.effort | auditor-only |
| llm-adapters-3 | medium | `llm-adapters` | Bedrock EventStream exceptions are always classified retryable/server, ignoring :exception-type | auditor-only |
| llm-adapters-4 | medium | `llm-adapters` | Signed Anthropic thinking is replayed unconditionally with no prefix binding or replay state, then permanently dropped after the first 400 | auditor-only |
| mcp-3 | medium | `mcp` | Startup prompt discovery can abort the entire session open, contradicting per-server failure isolation | auditor-only |
| mcp-4 | medium | `mcp` | Manager runs every lifecycle operation inline: list_changed is not coalesced, a slow server stalls commands, probes, and shutdown | auditor-only |
| mcp-5 | medium | `mcp` | Live MCP add/restart/probe is unavailable unless the session started with at least one configured server; an empty manager is created with a dead command channel | auditor-only |
| mcp-6 | medium | `mcp` | Every failed McpClient::connect leaks its connection task and server process until session shutdown | auditor-only |
| plugin-skills-hooks-1 | medium | `plugin-skills-hooks` | Hook parser ignores Claude Code's permissionDecision/permissionDecisionReason, silently dropping CC-shaped PreToolUse deny/ask JSON | partial |
| plugin-skills-hooks-2 | medium | `plugin-skills-hooks` | Path-conditional skills never activate: the agent reads input.path while every file tool passes file_path, and the test substitutes a path-shaped fake | auditor-only |
| plugin-skills-hooks-3 | medium | `plugin-skills-hooks` | Forked skills pass allowed-tools permission-rule texts as a tool-name allowlist, producing a child with no tools | auditor-only |
| plugin-skills-hooks-4 | medium | `plugin-skills-hooks` | HttpHook.allow_private and plaintext HTTP opt-ins are unreachable in the product path despite being documented | auditor-only |
| policy-engine-4 | medium | `policy-engine` | Shell deny/ask rules, including managed-policy deny, do not match commands with output redirections | auditor-only |
| policy-engine-5 | medium | `policy-engine` | Approval card displays pre-hook input and a rule preview that differs from the rule AllowedAlways installs | auditor-only |
| policy-engine-6 | medium | `policy-engine` | Read-only shell commands are hard-denied in every mode for common flags (-c/-o), including wc/grep/head | auditor-only |
| prompt-compact-memory-2 | medium | `prompt-compact-memory` | Summary prefix is cut by row seq, not surface position, after a replacement | auditor-only |
| prompt-compact-memory-3 | medium | `prompt-compact-memory` | Path-scoped .aox rules reach the model a turn late | auditor-only |
| prompt-compact-memory-4 | medium | `prompt-compact-memory` | Summary request keeps a tools-encouraging system prompt and never forbids tools; SUMMARY_SYSTEM is dead | auditor-only |
| prompt-compact-memory-5 | medium | `prompt-compact-memory` | Prompt environment reports the configured model, not the active route | auditor-only |
| prompt-compact-memory-6 | medium | `prompt-compact-memory` | Snapshot budget omissions are recorded as delivered, so delta mode never retries them | auditor-only |
| sandbox-config-cred-2 | medium | `sandbox-config-cred` | Shell environment scrub lets credential-shaped names such as *_API_KEY_2 through to the sandboxed shell | auditor-only |
| sandbox-config-cred-3 | medium | `sandbox-config-cred` | AOX_PROVIDER/AOX_MODEL are silently ignored when [provider.default] exists | auditor-only |
| sandbox-config-cred-4 | medium | `sandbox-config-cred` | Credential changes never rebuild the live CatalogAdapter, so new/rotated keys don't take effect as documented | auditor-only |
| sandbox-config-cred-5 | medium | `sandbox-config-cred` | Workspace-write control-path protection is best-effort and never pre-creates .aox, contrary to D-22 | auditor-only |
| schedule-jobs-commands-4 | medium | `schedule-jobs-commands` | RRULE MONTHLY/YEARLY BYDAY intersects DTSTART's day instead of expanding weekdays | auditor-only |
| schedule-jobs-commands-5 | medium | `schedule-jobs-commands` | Schedule targets are not validated and subagents can schedule into hidden child sessions | auditor-only |
| schedule-jobs-commands-6 | medium | `schedule-jobs-commands` | Background job output corrupts non-ASCII UTF-8 at pipe-read boundaries | auditor-only |
| session-store-2 | medium | `session-store` | fork_at closes the source's open tail instead of the copied prefix, appending closers for events the child does not have | auditor-only |
| subagent-team-3 | medium | `subagent-team` | ACP children silently ignore isolation: worktree and can edit the real workspace | auditor-only |
| subagent-team-4 | medium | `subagent-team` | Team ownership, lead checks, and mailbox wakes use free-form names rather than child SessionIds | auditor-only |
| subagent-team-5 | medium | `subagent-team` | Subagents keep the launch-time model and provider instead of the parent's current selection | auditor-only |
| subagent-team-6 | medium | `subagent-team` | Every child turn has an undocumented, unconfigurable 600 s wall-clock cap | auditor-only |
| support-crates-2 | medium | `support-crates` | Language servers inherit the full parent environment, exposing provider credentials to plugin-contributed LSP binaries | auditor-only |
| support-crates-3 | medium | `support-crates` | Attachment admission reads whole workspace files before the 64 MiB / text budget is applied | auditor-only |
| support-crates-4 | medium | `support-crates` | The lsp tool is absent from the read-only allowlist and path policy, so it always prompts and its file_path bypasses read rules | auditor-only |
| tools-core-1 | medium | `tools-core` | read_file renders exceeding 50,000 chars (long-line windows) are spilled by the per-result budget, and the pre-spill read window is never invalidated | partial |
| tools-core-4 | medium | `tools-core` | grep silently skips files over 2 MiB and truncates at 100 matches without a true total or pagination | auditor-only |
| tools-core-5 | medium | `tools-core` | read_pdf's `pages` argument selects content-stream ordinals, not PDF pages, and still attaches the whole document | auditor-only |
| tools-core-6 | medium | `tools-core` | edit_file treats Jupyter notebooks as plain JSON and can corrupt them; CC's notebook guard is absent | auditor-only |
| tools-runtime-2 | medium | `tools-runtime` | Foreground shell wait registration races job settlement, allowing the completion notifier to consume the result into a phantom job notice | confirmed |
| tools-runtime-4 | medium | `tools-runtime` | PowerShell shell uses the Bash semantic table, missing findstr/robocopy and misclassifying Windows-native exit codes | auditor-only |
| tools-runtime-5 | medium | `tools-runtime` | Large foreground shell output silently loses its head and deletes the only full-output spill | auditor-only |
| tools-runtime-6 | medium | `tools-runtime` | Tool-result spill artifacts are written into the user's repository instead of the session directory | auditor-only |
| types-2 | medium | `types` | ACP usage_update reports cumulative session tokens as current context occupancy; the ACP-side parser ignores the same fields | auditor-only |
| types-3 | medium | `types` | Request-time repair of missing tool results creates successful (non-error) results | auditor-only |
| types-4 | medium | `types` | Failed provider attempts are counted in the usage projection but omitted from metrics and cost | auditor-only |
| agent-loop-5 | low | `agent-loop` | Core and agent race to consume the same process-local notice queue | auditor-only |
| agent-loop-6 | low | `agent-loop` | A blocking Stop hook's additionalContext is delivered to the model twice | auditor-only |
| api-loop-4 | low | `api-loop` | Read-only open of a session with queued input claims and attempts a turn | auditor-only |
| llm-adapters-5 | low | `llm-adapters` | Usage capture is gated on a hardcoded host allowlist that configuration cannot override | auditor-only |
| plugin-skills-hooks-5 | low | `plugin-skills-hooks` | The skill tool is registered only for a non-empty catalog at runtime build while the prompt refreshes and advertises skills added later | auditor-only |
| sandbox-config-cred-6 | low | `sandbox-config-cred` | Workspace .env is not wired into MCP/LSP/ACP credential resolution despite the documented layer | auditor-only |
| session-store-3 | low | `session-store` | SessionChain is documented as the provenance mechanism but no production path constructs it | auditor-only |
| session-store-4 | low | `session-store` | Durable request_system snapshot is redacted on write, so its text can disagree with the recorded system_digest | auditor-only |
| session-store-5 | low | `session-store` | SessionQuery.limit == 0 returns one hit although the field documents a default of 20 | auditor-only |
| support-crates-5 | low | `support-crates` | Image normalization never converts ICC colour profiles to sRGB despite claiming sRGB output | auditor-only |
| support-crates-6 | low | `support-crates` | D-56 documents the pre-hardening LSP behaviour, which the code and tests now contradict | auditor-only |
| types-5 | low | `types` | PermissionDecision::Allow.updated_input is never applied, so an allow decision cannot rewrite tool input | auditor-only |
| types-6 | low | `types` | Divergence register contains stale claims contradicted by the code and by later entries | auditor-only |

### 3.5 First-pass findings retained as leads

The first audit pass over `subagent-team` produced a different set of top findings than the resumed pass. The findings below are source-cited but were not part of the independent verifier batch (the write bypass is separately confirmed by the critical `api-observability-1` finding and by the live probe). Treat them as leads.

| ID | Severity | Finding | Evidence | Status |
|---|---|---|---|---|
| FP-1 | high | Subagents write files without the approval manual and dont-ask modes require | `crates/aox-api/src/lib.rs:1638`; `crates/aox-api/src/subagents.rs:865`; `crates/aox-subagent/src/presets.rs:344` | runtime-confirmed + statically re-audited |
| FP-2 | high | User session forks are catalogued as subagents and replayed into the parent context | `crates/aox-session-jsonl/src/lib.rs:330`; `crates/aox-api/src/subagents.rs:1243`; `crates/aox-subagent/src/lib.rs:401`; `crates/aox-api/src/lib.rs:5135` | auditor-only (first pass) |
| FP-3 | high | Team owner identity is split between session UUIDs and display names, so the coordinator preset cannot route | `crates/aox-subagent/src/presets.rs:316`; `crates/aox-api/src/subagents.rs:796`; `crates/aox-team/src/lib.rs:282`; `crates/aox-team/src/lib.rs:614`; `crates/aox-team/src/lib.rs:2444` | auditor-only (first pass) |
| FP-4 | medium | Forking a subagent resets its delegation depth to zero and bypasses max_depth | `crates/aox-session-jsonl/src/lib.rs:330`; `crates/aox-api/src/subagents.rs:780`; `crates/aox-api/src/subagents.rs:1189`; `crates/aox-subagent/src/lib.rs:919` | auditor-only (first pass) |
| FP-5 | medium | Write-scope guard matches a non-existent tool name and is released by `team release` | `crates/aox-api/src/subagents.rs:242`; `crates/aox-tools-builtin/src/notebook.rs:101`; `crates/aox-team/src/lib.rs:998`; `crates/aox-team/src/lib.rs:1005`; `crates/aox-team/src/lib.rs:584` | auditor-only (first pass) |
| FP-6 | medium | The general-purpose preset's shell allow rule can never match any real command | `crates/aox-subagent/src/presets.rs:349`; `crates/aox-api/src/subagents.rs:884`; `crates/aox-policy/src/rules.rs:251` | auditor-only (first pass) |

### 3.6 Completeness pass (five additional seams)

A final pass over seams the 19 blocks did not own — frontend-to-core
composition, read-only attach, MCP notification delivery, Windows workspace
validation, and upgrade-time session listing — added five findings
(`gap-1`…`gap-5`). Three were confirmed, one partial, one refuted as a
documented intentional divergence.

| ID | Severity | Finding | Verification |
|---|---|---|---|
| gap-1 | high | TUI loads project config from the launch directory, not the session's recorded workspace | confirmed |
| gap-2 | medium | Read-only TUI cannot attach to a live session because the pre-flight check takes the writer lock | confirmed |
| gap-3 | low | MCP resource subscriptions advertise update notifications that are never delivered | refuted (documented divergence) |
| gap-4 | low | Working-directory validation accepts UNC/network roots that the path policy then denies | partial |
| gap-5 | low | Session-index fast path bypasses future-format refusal, listing sessions a downgraded build cannot open | confirmed |

**gap-1 (high, confirmed).** The TUI calls `startup::load_config` once, before
a session is chosen, against the process current directory
(`crates/aox-tui/src/startup.rs:23`, `crates/aox-tui/src/lib.rs:85`), and reuses
the resulting `CoreSettings` for every session. When an existing session is
opened, `aox-api` replaces the workspace and trust decision with the header cwd
(`crates/aox-api/src/lib.rs:4891`) but never reloads that workspace's
`.aox/config.toml`; ACP/SDK do reload per session cwd
(`crates/aox-adapter/src/config.rs:23-28`). A session opened from a different
launch directory can therefore run without its own project deny/ask rules
(including `deny = ["read_file .env", "shell"]` in the scenario) while the
launch directory's rules apply instead. The verifier traced the path end to end
and found no reload or guard.

**gap-2 (medium, confirmed).** `aox --read-only --session <id>` and the picker
call `aox_api::check_session` before opening; that check takes the exclusive
`writer.lock` and rewrites it with the current pid, even though the subsequent
open is read-only (`crates/aox-tui/src/lib.rs:123`,
`crates/aox-session-jsonl/src/lib.rs:207,1210`). A second window cannot attach
to a live session, which is exactly the case read-only mode exists for.

**gap-3 (refuted, documented).** The resource-subscription tool promises update
notifications that are not delivered, but the omission is an explicitly
documented intentional divergence; the auditor's `documented_divergence: false`
was wrong. Not counted as a defect.

**gap-4 (partial, low).** `set_working_directory` accepts a UNC/network root
that `PathPolicy` later rejects, leaving a session that appears healthy but
cannot use file tools. The acceptance half is real; the verifier found the
impact narrower than claimed.

**gap-5 (low, confirmed).** `session-index.json` is consulted before the
future-format check, so a downgraded build lists sessions it cannot open and
fails only on selection (`crates/aox-session-jsonl/src/index.rs:135`,
`header.rs:66`).

The completeness pass also produced the strongest systemic note of the audit:
**there is no single authority for session-scoped context.** The TUI snapshots
configuration, trust, and session root at process launch; `aox-api` re-derives
workspace and trust from the session header; ACP/SDK reload project config per
session cwd. Any state that must follow the session rather than the process can
diverge between what the frontend validated and what the core enforces. This
is the same failure shape as the permission-identity split in §4.4.


## 4. Architecture assessment

### 4.1 The data plane is genuinely fused

The session/projection core is the strongest part of the project. One
append-only JSONL log is the only message store; `derive_messages` rebuilds the
model-visible surface deterministically; the surface cache, replacement events,
recovery closers, and format migrations are implemented rather than promised.
The runtime probe proved the practical value: a session closed and resumed with
history and `ledger.json` recall intact; two compactions in a 16 k window left a
usable conversation; a 133 KB shell result was replaced by a transparent
preview/tail/locator; cancellation returned `cancelled` and the session
continued. Subagent children are real sessions in the same store with durable
policy, worktree isolation, and parent notifications. This is DSH's architecture
translated into Rust, not a thin imitation.

One cross-cutting crack remains in this otherwise strong data plane. The agent's
`SurfaceCache` tracks applied events by a count (`seen`), not by `EventSeq`
(`crates/aox-session/src/derive.rs:72-81`), while `InboxWriter` durably appends
`InboxSpliced` events during a turn (steer, queue writes, claim). At the next
turn the full log is replayed from `seen`, which is now offset by the intervening
writes: the steer message is applied twice, and if a `Replace` event falls in
the replay window `apply_untracked` returns `MissingStart`, wedging every later
turn with `SESSION_DERIVE` until restart (`cross-cutting-1`, verified critical).
The on-disk log remains valid; the in-process cache is the broken part. The fix
is a sequence watermark plus rebuild on a gap, with a durable-JSONL steer/replace
test; this is exactly the ownership invariant the single-log design is meant to
enforce.

This core should be treated as load-bearing and protected from the control-plane
mistakes described below.

### 4.2 Tool contracts are thinner than the references

CC and DSH spend much of their tool code on the *contract*: what the model is
told, what the result shape means, how failure is classified, what happens on
timeout, and how the output is bounded. AOX frequently has the mechanism but not
the contract:

- `shell`'s entire description is "Run a shell command with a timeout."
  (`crates/aox-tools-builtin/src/lib.rs:1586`). CC's PowerShell tool explicitly
  warns about `2>&1`, native stderr error records, quoting, and exit codes
  (`claude-code/src/tools/PowerShellTool/prompt.ts:56`). The runtime model paid
  for this gap repeatedly.
- The Windows wrapper's exit status is wrong in both directions: a failed
  native command followed by a successful statement reports success, and a
  successful native command whose PS 5.1 stderr is redirected can report
  failure (`crates/aox-tools-builtin/src/lib.rs:1962-1976`). CC replaced this
  exact logic with `LASTEXITCODE`-first capture
  (`claude-code/src/utils/shell/powershellProvider.ts:55-65`).
- `read_file`, `write_file`, and the spill policy use budgets that were designed
  independently: a 71 KB file can never satisfy `write_file`'s full-read guard
  (R8), while large reads are capped and large shell results are spilled at a
  different threshold. The model experiences this as arbitrary refusal.
- Tool descriptions omit notebook hazards, PDF page semantics, grep's scan
  limits, and the difference between `write_file` (full rewrite) and
  `edit_file` (unique replacement). The tools work; the model is under-informed.

This is a fusion-depth problem, not a missing-feature problem.

### 4.3 The Windows confinement layer is the weakest production surface

AOX correctly ports DSH's restricted-token/ACL design: per-workspace capability
SIDs, a Low mandatory label, a default-DACL grant, and a kill-on-close job
object. But the operational contract is not closed:

- The default `workspace-write` token cannot read `%USERPROFILE%\.cargo\bin`
  on this host, so `cargo` disappears from the agent's world (R1). Node and
  Git, installed outside the blocked directory, work. The docs claim reads are
  unconfined and the read policy is "unrestricted"; the runtime says otherwise.
- The helper-location trust check covers only the workspace in
  workspace-write mode, not additional roots or read-only mode
  (`crates/aox-sandbox/src/lib.rs:407`), so a user-added root can contain a
  replaceable helper.
- Shell environment scrubbing is name-based and lets credential-shaped names
  through; the sandbox's read boundary is not a policy input.
- The product is Windows-first, yet Windows is where the runtime failures
  concentrate. CC treats sandboxing as an opt-in/platform-gated feature with a
  documented tool matrix; DSH's ACL sandbox is explicit about what it does and
  does not enforce. AOX is more ambitious than either without yet being as
  operationally honest.

### 4.4 Permission identity is split across four planes

AOX has a PolicyEngine, a `live_rules` set used by child factories, a profile
patch layer, a session-recorded permission projection, a team board with
free-form owners, and an approval projection consumed differently by TUI, SDK,
ACP, and subagents. These are not one authority:

- A deny rule added through the product can be written to `live_rules` without
  reaching the running `PolicyEngine` (`crates/aox-api/src/lib.rs:7762-7786`).
- A `*` allow rule matches the whole compound command string, so a scoped
  convenience rule can authorize a chained destructive command
  (`crates/aox-policy/src/rules.rs:255-265`, `engine.rs:512-520`).
- Auto mode treats `shell.requires_approval` as a baseline signal, so ordinary
  interpreters and local destructive commands run without a prompt unless a
  narrow signal list fires (`crates/aox-policy/src/engine.rs:630-673`).
- A delegated child's preset write rules are Session-source allows, evaluated
  before the outside-workspace ask (`crates/aox-api/src/subagents.rs:865-887`,
  `crates/aox-policy/src/engine.rs:512`). Manual mode is bypassed, and the
  policy workspace boundary does not bind (R2).
- Delegated approval requests are inserted into a projection that TUI/SDK do
  not prompt from; in ACP they surface late, after the 120 s child gate expires
  (`crates/aox-api/src/lib.rs:9847-9915`, `team_gate.rs:88`; runtime R2).
- The team board keys ownership, lead checks, and mailbox wakes by free-form
  names while children use session UUIDs (re-audited as medium); the first pass
  rated the coordinator consequence high. Either way, the identity plane is not
  one authority.

Session-scoped context has the same shape: the TUI snapshots project config,
trust, and session root at launch (`crates/aox-tui/src/startup.rs:23`,
`crates/aox-tui/src/lib.rs:85`); `aox-api` re-roots a resumed session to the
header cwd and re-derives trust (`crates/aox-api/src/lib.rs:4891`) but does not
reload that workspace's `.aox/config.toml`; ACP/SDK reload per session cwd
(`crates/aox-adapter/src/config.rs:23-28`). A resumed session can therefore miss
its own project deny/ask rules while another directory's apply (gap-1). No
component owns the composite session-scoped context.

The net effect is a permission system that is hard to reason about, easy to
bypass through delegation, and opaque when it denies.

### 4.5 The subagent/team control plane is not production-safe

The child data plane is solid; the control plane is not:

- Unscoped `write_file`/`edit_file` allow rules let a child write outside the
  policy workspace in manual mode (runtime-confirmed; verified critical
  `api-observability-1`). The OS sandbox blocks the path under
  `workspace-write`, but not under `danger-full-access`.
- A model-supplied `task.cwd` can re-root the child's policy workspace and
  sandbox to any absolute path (verified high `api-observability-2`).
- Fork skills resolve presets against the root catalog: a read-only child can
  invoke a trusted `context: fork` skill with `agent: general-purpose` and
  obtain a write+shell child, contradicting the documented "a fork never widens
  the parent's privileges" (verified high `subagent-team-1`).
- Nested background subagents are killed when the parent child's turn ends,
  losing their settlement (verified high `subagent-team-2`).
- A caught core panic skips subagent teardown; children keep running with the
  parent's authority (verified high `cross-cutting-3`).
- Team ownership, lead checks, and mailbox wakes use free-form names rather than
  child session IDs (medium).
- ACP children silently ignore `isolation: worktree` and can edit the real
  workspace; every child turn also has an undocumented 600 s cap, and children
  keep the launch-time model (medium).

These are not polish items; they change the security and correctness model of
multi-agent work. The first audit pass additionally reported, with source
citations but without independent re-verification: user forks appearing in the
subagent catalog and injecting their last assistant text on reopen; forked
children resetting `delegation_depth`; a write-scope guard that checks the wrong
notebook tool name and can be released by the task owner; and an inert
`shell(*:*)` preset rule. These are retained as leads, not as settled findings.

### 4.6 Runtime composition advertises dynamic behavior it does not implement

The static `RuntimeBuilder` is a documented divergence from DSH's Cordis, and a
reasonable one. The problem is the gap between the static composition and the
dynamic surfaces the product exposes:

- Revoking workspace trust writes the trust store but does not affect an open
  session: project rules, memory, and memory tools stay active.
- Rotating a provider credential or reloading the catalog updates the view but
  not the live adapter; the session keeps the key captured at open.
- A provider/model added through the API is selectable but has no adapter route.
- `tools/list_changed` rebuilds the manager's snapshot and admission, but the
  agent's registry is fixed at build; a new session is required (documented in
  F4-08, but the manager's live add/restart APIs still look live).
- The schedule store is opened exclusively per core; a second session fails to
  schedule (schedule-jobs high finding).
- The LLM-summary path of manual `/compact` runs outside the command loop with
  a token nobody can cancel, so Cancel/Shutdown stall until it returns (the
  common session-memory path is not affected; verifier: partial/medium).

The fix is either to implement reconciliation (the DSH approach) or to make
these operations fail explicitly with a restart requirement. Silent success is
the worst option.

### 4.7 The automation boundary is lossy

For a backend whose product surface includes ACP and SDK, protocol fidelity is
product correctness:

- ACP advertises `loadSession` but `session/load` replays no history.
- `session/set_config_option` returns an AOX-invented shape; config options omit
  the standard `type` discriminator; `embeddedContext` is advertised but
  embedded resource blocks are rejected.
- `stopReason` collapses policy/context blocks to `refusal`, losing the reason.
- Tool output is truncated at 4 000 chars with the `output_truncated` flag not
  transmitted.
- Plan approval uses the non-standard `session/request_user_question`.
- SDK `session/query` joins a lossy broadcast snapshot and can return an empty
  or stale answer as success.
- A crashed ACP child leaves the parent prompt waiting for the 600 s timeout.

The TUI may paper over some of these; an editor, CI job, or SDK client cannot.

### 4.8 Observability and quality gates

The session log, trace sink, OTLP exporter, and usage projection exist, but
they are separate folds: `Metrics` understands only `AssistantMessage` and
`CompactionEnd`, so it already diverges from `UsageProjection`; failed provider
attempts are counted in one and omitted from the other; OTLP errors are recorded
but not surfaced. The runtime showed that token usage is recorded per attempt
(41 432 input / 19 015 output on the long task), so the raw data is there; the
aggregation is the weak point.

The test suite is not a reliable gate: 15 hook-related tests failed under a
full-workspace run and pass in isolation. Several audits also found tests that
fake the production path (team approval with a literal `"coordinator"` caller,
ACP process tests that do not check replay, scheduler tests that assert the
opposite of the documented cascade). A release gate that varies with machine
load cannot be used as evidence.

### 4.9 Windows-specific fragility

The Windows path carries most of the runtime risk: PowerShell 5.1 error records,
localized error text, user-profile ACLs, restricted-token read behavior, UTF-8
splitting at job pipe boundaries, and drive/UNC/ADS path handling. A Windows-first
product needs a first-class Windows test matrix that includes a user-profile
toolchain, PS 5.1 without pwsh, CJK output, and a real restricted-token shell —
not only unit tests around the helper.

## 5. Production readiness

**Verdict: not production-ready as a general-purpose Windows coding agent in
its default configuration, but the core is worth hardening rather than
rewriting.** The single-session coding loop, session durability, compaction,
spill, MCP, subagents, and approvals have real substance. The blockers are
concentrated in permission identity, Windows confinement/shell semantics, the
subagent control plane, and the automation contract.

### 5.1 Blocking issues (must fix before a production claim)

| # | Issue | Why it blocks |
|---|---|---|
| 1 | Delegated writes bypass manual approval and the workspace boundary | A repository/tool output can induce a write to `~/.ssh`, Startup, or another repo with no prompt |
| 2 | Cross-turn SurfaceCache count watermark desync | A steer is delivered twice; a `Replace` in the replay window wedges every later turn with `SESSION_DERIVE` until restart |
| 3 | Default sandbox cannot read the Rust toolchain | The default product path cannot build a Rust project; the error looks like "cargo is not installed" |
| 4 | Windows shell exit status is wrong | Failed builds/tests/commands report success; successful commands can report failure |
| 5 | Delegated approvals time out or never reach the client | Coordinator/team workflows cannot perform approved shell/read work |
| 6 | ACP contract gaps (load replay, config options, stop reasons, truncation) | Editor/SDK automation cannot rely on the protocol |
| 7 | Policy wildcard allow matches compound commands | A scoped allow rule becomes a shell escape |
| 8 | Large files cannot be rewritten | Medium-sized source files dead-end in `write_file` |
| 9 | Cron step overflow can hang/panic the core | One model-generated schedule can wedge the process |
| 10 | Trust revocation/credential rotation are false successes | Users believe a security action took effect when it did not |
| 11 | TUI project config follows the launch directory, not the session workspace | A resumed session can lose its own project deny/ask rules (gap-1) |
| 12 | Workspace tests are load-dependent | The project's own release gate is not trustworthy |

### 5.2 Exit criteria for a production claim

- Every permission-sensitive path (write, shell, plan, delegate, schedule,
  trust, credential) is exercised end-to-end through the real binary and the
  real sandbox/approval transport, with no fakes, on a clean frozen commit.
- A Windows host without `pwsh`, with the Rust toolchain under the user
  profile, can build and test a project under the default configuration.
- Shell success/failure is correct for: native fail + trailing echo, native
  success + redirected stderr, command-not-found, cmdlet error, timeout, cancel.
- A delegated child cannot write outside the authorised scope in manual mode;
  its asks reach the client before the gate expires and the client's answer is
  honored.
- A mid-turn steer is delivered exactly once on the following turn, and a
  `Replace` in the replay window does not wedge the session.
- ACP/SDK clients can load history, switch model/effort with standard payloads,
  see why a turn was blocked, and detect truncated tool output.
- `cargo test --workspace` passes repeatedly under load on the frozen commit.

## 6. Recommended remediation order

1. **Subagent permission model (P0).** Remove the preset Session allow rules
   for write tools or route them through the child approval gate; gate `task`
   itself in manual mode; validate/ignore `task.cwd`; register the coordinator
   identity as lead; make child approvals publish a real conversation prompt
   immediately and deliver the client's answer before the 120 s gate.
2. **Windows shell correctness (P0).** Replace the wrapper with
   `LASTEXITCODE`-first capture (the CC provider is the reference), preserve
   stdout/stderr on timeout, promote timed-out foreground commands to a job
   instead of killing and discarding output, and add a table-driven test with
   the five cases above.
3. **Sandbox operational contract (P0).** Make the default mode usable with
   user-profile toolchains (grant read roots or stop lowering integrity for
   read paths), enforce helper-location trust for roots and read-only mode,
   surface `SandboxDenied` as a typed tool error, and either implement
   `ReadPolicy::Workspace` or stop advertising "unrestricted" as if it were a
   guarantee.
4. **Policy authority (P0).** One mutable rule authority; live edits must reach
   the running engine; wildcard rules must not cross compound separators;
   denial messages must name the rule/signal; path-aware dangerous-pattern
   matching; Auto must not treat arbitrary interpreters/local destructive
   commands as baseline.
5. **Session surface cache (P0).** Replace the event-count watermark with the
   last applied `EventSeq` and rebuild on a gap or non-continuing sequence; add
   a durable-JSONL multi-turn test with a mid-turn steer and a `Replace` event.
6. **Automation contract (P1).** Implement ACP load replay, standard config
   option payloads, `embeddedContext` or withdraw the capability, stop-reason
   detail, truncation markers; make SDK `session/query` turn-scoped and
   lossless; handle ACP child exit.
7. **Context/tool budgets (P1).** Unify read caps, spill thresholds, and the
   write full-read guard; allow multi-window reads to satisfy a full read, or
   relax the guard; make attachment token accounting reflect the request.
8. **Scheduling/jobs (P1).** Clamp cron steps, honor `retry_ms`, make the
   schedule store multi-core safe or per-session, validate targets, and decode
   job pipes with a UTF-8 carry buffer.
9. **Lifecycle truth (P1).** Trust revocation, credential rotation, catalog
   reload, profile patches, and MCP registry changes must either take effect or
   fail loudly with a restart requirement.
10. **Session-scoped context authority (P1).** Reload project config from the
    session header cwd inside the core (gated on the header-cwd trust decision),
    make read-only attach avoid the exclusive writer lock, and apply the
    future-format check on the session-index fast path.
11. **Quality gates (P2).** Deflake hook tests (serialize global state or use
    per-test hooks), replace production-path fakes with integration tests, and
    freeze a clean commit for evidence.
12. **Documentation truth (P2).** D-18/D-20/D-60/D-74/D-106 and the architecture
    claims that the code does not honor should be corrected or the code changed
    to match; the report shows several "documented divergence" claims that are
    themselves false.

---

## Appendix A — Evidence and reproducibility

- Runtime root: `E:/AOXaudit/runtime-2026-12-05/` (logs, workspaces, sessions).
- Long task: `logs/longtask-2026-12-05T15-25-50-201Z.ndjson`,
  `longtask/workspace/QA-REPORT.md`, session
  `longtask/sessions/01a246cf-c595-75d0-8954-d8e56e67d132/events.v5.jsonl`.
- Delegated-write probes: `probe/subagent_approval/`, `probe/subagent_outside/`
  (child sessions under `workspace/sessions/`).
- Large-file probes: `probe/largeread/`, `probe/largewrite/`.
- Sandbox probes: `E:/AOXaudit/sbx-test*.log`, `sbx-groups.log`, `sbx-tools.log`;
  helper command `aox-sandbox-win.exe --workspace ... --temp ... --mode
  workspace-write -- powershell.exe ...`.
- Test logs: `workspace-tests.log` (exit 101), isolated reruns.
- Build: `cargo build -p aox-acp -p aox-tui -p aox-sandbox-win`, rustc 1.90.0,
  Windows 11 10.0.26300.
- Static workflow: 19 subsystem audits + adversarial verifiers; full run
  artifacts under the session workflow directory.

## Appendix B — Finding index

| ID | Severity | Subsystem | Finding | Verification |
|---|---|---|---|---|
| api-observability-1 | critical | `api-observability` | Preset-generated tool-level Session allow rules let subagent write_file/edit_file bypass the outside-workspace boundary and Auto denial | confirmed |
| cross-cutting-1 | critical | `cross-cutting` | Cross-turn SurfaceCache event-count watermark desyncs when InboxWriter appends during a turn (duplicate user messages; permanent SESSION_DERIVE) | confirmed |
| adapters-1 | high | `adapters` | SDK session/query can return an empty or previous-turn answer as success after broadcast lag or a blocked/errored turn | confirmed |
| adapters-2 | high | `adapters` | ACP advertises loadSession and sessionCapabilities.load, but session/load never replays persisted history | confirmed |
| adapters-3 | high | `adapters` | ACP config option payloads omit the required `type` discriminator and session/set_config_option returns a non-standard {configId, selection} result | confirmed |
| agent-loop-2 | high | `agent-loop` | The 20-image request cap drops the newest attachment instead of the oldest | confirmed |
| api-loop-1 | high | `api-loop` | Team approval bridge publishes only CoreEvent::Projections, so TUI/SDK/ACP do not prompt during the wait; the child's ask is rejected after 120 s and a stale approval surfaces later | partial |
| api-observability-2 | high | `api-observability` | Task tool's model-facing cwd re-roots a child's policy workspace and OS sandbox to any absolute path, bypassing the working-directory trust gate | confirmed |
| api-observability-3 | high | `api-observability` | Child approval relay publishes only CoreEvent::Projections, so TUI/SDK/ACP see the synthesized parent approval only after the child's 120 s gate has already timed out | partial |
| api-observability-4 | high | `api-observability` | Exited ACP child leaves the default task call waiting for the 600 s prompt timeout | confirmed |
| api-runtime-1 | high | `api-runtime` | Revoking workspace trust does not affect an already-open session; the TUI reports success without a reopen requirement | confirmed |
| api-runtime-3 | high | `api-runtime` | reload_catalog and provider credentials never reach the live adapter | confirmed |
| cross-cutting-2 | high | `cross-cutting` | TUI workspace-trust revocation never reaches the running core, so project instructions, rules, and memory keep being injected | confirmed |
| cross-cutting-3 | high | `cross-cutting` | Core panic skips subagent teardown, leaving children running (and the provider runtime alive for the process lifetime) | confirmed |
| llm-adapters-1 | high | `llm-adapters` | Unknown/custom provider models resolve to image_input=false, so attached images are silently replaced with a text placeholder before the provider request is ever made | confirmed |
| mcp-1 | high | `mcp` | A single POST-SSE stream error (timeout, oversize, malformed event) tears down the whole HTTP MCP connection and permanently disables that server until restart | confirmed |
| mcp-2 | high | `mcp` | Dropped MCP connection is never detected: no recovery, and the status keeps reporting connected | confirmed |
| policy-engine-1 | high | `policy-engine` | Default Auto mode downgrades ShellPolicy's Ask to a non-review baseline signal, so destructive PowerShell aliases (ri/rd/rmdir/erase) and non-workspace-bounded shell (ssh, interpreters, git reset) run without approval | partial |
| policy-engine-2 | high | `policy-engine` | GUI session permission-rule edits only mutate an unused live_rules copy, never the running parent PolicyEngine, and are lost on restart | confirmed |
| policy-engine-3 | high | `policy-engine` | Wildcard allow rules match whole compound shell commands, bypassing the compound-command safety ask | confirmed |
| prompt-compact-memory-1 | high | `prompt-compact-memory` | Compaction summary request ignores the model's output-token cap | confirmed |
| sandbox-config-cred-1 | high | `sandbox-config-cred` | Sandbox helper trust check covers only the workspace in workspace-write mode; additional roots (and read-only) are unchecked | confirmed |
| schedule-jobs-commands-1 | high | `schedule-jobs-commands` | Cron step fields truncate through i8 and can hang or panic the core | confirmed |
| schedule-jobs-commands-2 | high | `schedule-jobs-commands` | Failed scheduled deliveries advance/end the occurrence and never use retry_ms, contradicting D-90 | confirmed |
| schedule-jobs-commands-3 | high | `schedule-jobs-commands` | A second live core cannot own the host-wide schedule store | confirmed |
| session-store-1 | high | `session-store` | Compaction summary prefix is cut with post-prune seqs against pre-prune rows, sending the retained tail to the summarizer when the span boundary was pruned | confirmed |
| subagent-team-1 | high | `subagent-team` | context: fork skills resolve agent presets at root scope, letting a read-only subagent obtain a general-purpose write+shell child | confirmed |
| subagent-team-2 | high | `subagent-team` | Nested background subagents are killed when their parent child's turn ends (child's own provider runtime is shut down, settlement is lost) | confirmed |
| support-crates-1 | high | `support-crates` | Request image cap keeps the oldest 20 images and replaces every newer image, inverting CC/DSH and AOX's documented semantics | confirmed |
| tools-core-2 | high | `tools-core` | write_file requires a full read that read_file can never produce for files over 2,000 lines or ~50 KB of rendered output, and edit_file refuses files over 256 KB | confirmed |
| tools-core-3 | high | `tools-core` | grep walks and regex-scans the working tree inline on the current-thread aox-core runtime with no cancellation check or timeout, freezing the core loop during large searches | confirmed |
| tools-runtime-1 | high | `tools-runtime` | PowerShell wrapper consults $LASTEXITCODE only when the last statement fails, so a native failure followed by any successful statement reports exit 0 (and PS 5.1 native exit-0 with redirected stderr reports exit 1) | confirmed |
| tools-runtime-3 | high | `tools-runtime` | Shell timeout returns no captured output and kills the job instead of promoting it (job-path bytes survive only in job_list/job_output) | confirmed |
| types-1 | high | `types` | FileRef and Document payloads are priced at 2,000 tokens but sent at up to 64 KiB of text / 4 MiB of base64, so large attachments bypass compaction triggers and defeat overflow recovery | partial |
| adapters-4 | medium | `adapters` | ACP advertises embeddedContext: true but rejects embedded resource prompt blocks | auditor-only |
| adapters-5 | medium | `adapters` | ACP session/list ignores the requested cwd and returns sessions from other workspaces | auditor-only |
| adapters-6 | medium | `adapters` | ACP stopReason mapping reports policy/context blocks as refusal and non-client aborts as cancelled | auditor-only |
| agent-loop-1 | medium | `agent-loop` | Uncommitted scheduler change removes shell-only sibling cancellation while D-80, architecture.md, README, and V2-11 still claim it exists | confirmed |
| agent-loop-3 | medium | `agent-loop` | Stop/SubagentStop hooks run on aborted, max-steps, max-tokens, and blocked endings | auditor-only |
| agent-loop-4 | medium | `agent-loop` | The auto-compaction circuit breaker latches for the whole agent instead of resetting per turn | auditor-only |
| api-loop-2 | medium | `api-loop` | Manual /compact's LLM-summary path awaits inline with a never-cancelled token, so Cancel/Shutdown stall until it returns; the common session-memory path is model-free | partial |
| api-loop-3 | medium | `api-loop` | Permission mode or allow-rule changes during a turn do not re-evaluate a pending approval | auditor-only |
| api-observability-5 | medium | `api-observability` | Metrics under-report tokens/cost: AssistantAttempt and MCP sampling usage are not folded | auditor-only |
| api-observability-6 | medium | `api-observability` | OTLP exporter drops records silently and its export health is not surfaced anywhere | auditor-only |
| api-runtime-2 | medium | `api-runtime` | SDK session/resume permissionMode loses to the recorded session mode (intentional core log-wins; D-24 wording overpromises) | partial |
| api-runtime-4 | medium | `api-runtime` | Profile provider/model patches are dead when a catalog route exists | auditor-only |
| api-runtime-5 | medium | `api-runtime` | A new session is durably created before MCP/LSP assembly can fail | auditor-only |
| api-runtime-6 | medium | `api-runtime` | Shutdown joins the core thread without a bound and cannot interrupt manual compaction | auditor-only |
| cross-cutting-4 | medium | `cross-cutting` | A second concurrent session cannot use schedules because the host-wide store stays locked | auditor-only |
| cross-cutting-5 | medium | `cross-cutting` | Permission-mode changes are enforced before the durable event and mutate the projection directly | auditor-only |
| cross-cutting-6 | medium | `cross-cutting` | SDK/ACP drop committed session events on broadcast lag while docs promise every event | auditor-only |
| llm-adapters-2 | medium | `llm-adapters` | Adaptive-thinking Claude routes discard reasoning_effort, including 'off', and never send output_config.effort | auditor-only |
| llm-adapters-3 | medium | `llm-adapters` | Bedrock EventStream exceptions are always classified retryable/server, ignoring :exception-type | auditor-only |
| llm-adapters-4 | medium | `llm-adapters` | Signed Anthropic thinking is replayed unconditionally with no prefix binding or replay state, then permanently dropped after the first 400 | auditor-only |
| mcp-3 | medium | `mcp` | Startup prompt discovery can abort the entire session open, contradicting per-server failure isolation | auditor-only |
| mcp-4 | medium | `mcp` | Manager runs every lifecycle operation inline: list_changed is not coalesced, a slow server stalls commands, probes, and shutdown | auditor-only |
| mcp-5 | medium | `mcp` | Live MCP add/restart/probe is unavailable unless the session started with at least one configured server; an empty manager is created with a dead command channel | auditor-only |
| mcp-6 | medium | `mcp` | Every failed McpClient::connect leaks its connection task and server process until session shutdown | auditor-only |
| plugin-skills-hooks-1 | medium | `plugin-skills-hooks` | Hook parser ignores Claude Code's permissionDecision/permissionDecisionReason, silently dropping CC-shaped PreToolUse deny/ask JSON | partial |
| plugin-skills-hooks-2 | medium | `plugin-skills-hooks` | Path-conditional skills never activate: the agent reads input.path while every file tool passes file_path, and the test substitutes a path-shaped fake | auditor-only |
| plugin-skills-hooks-3 | medium | `plugin-skills-hooks` | Forked skills pass allowed-tools permission-rule texts as a tool-name allowlist, producing a child with no tools | auditor-only |
| plugin-skills-hooks-4 | medium | `plugin-skills-hooks` | HttpHook.allow_private and plaintext HTTP opt-ins are unreachable in the product path despite being documented | auditor-only |
| policy-engine-4 | medium | `policy-engine` | Shell deny/ask rules, including managed-policy deny, do not match commands with output redirections | auditor-only |
| policy-engine-5 | medium | `policy-engine` | Approval card displays pre-hook input and a rule preview that differs from the rule AllowedAlways installs | auditor-only |
| policy-engine-6 | medium | `policy-engine` | Read-only shell commands are hard-denied in every mode for common flags (-c/-o), including wc/grep/head | auditor-only |
| prompt-compact-memory-2 | medium | `prompt-compact-memory` | Summary prefix is cut by row seq, not surface position, after a replacement | auditor-only |
| prompt-compact-memory-3 | medium | `prompt-compact-memory` | Path-scoped .aox rules reach the model a turn late | auditor-only |
| prompt-compact-memory-4 | medium | `prompt-compact-memory` | Summary request keeps a tools-encouraging system prompt and never forbids tools; SUMMARY_SYSTEM is dead | auditor-only |
| prompt-compact-memory-5 | medium | `prompt-compact-memory` | Prompt environment reports the configured model, not the active route | auditor-only |
| prompt-compact-memory-6 | medium | `prompt-compact-memory` | Snapshot budget omissions are recorded as delivered, so delta mode never retries them | auditor-only |
| sandbox-config-cred-2 | medium | `sandbox-config-cred` | Shell environment scrub lets credential-shaped names such as *_API_KEY_2 through to the sandboxed shell | auditor-only |
| sandbox-config-cred-3 | medium | `sandbox-config-cred` | AOX_PROVIDER/AOX_MODEL are silently ignored when [provider.default] exists | auditor-only |
| sandbox-config-cred-4 | medium | `sandbox-config-cred` | Credential changes never rebuild the live CatalogAdapter, so new/rotated keys don't take effect as documented | auditor-only |
| sandbox-config-cred-5 | medium | `sandbox-config-cred` | Workspace-write control-path protection is best-effort and never pre-creates .aox, contrary to D-22 | auditor-only |
| schedule-jobs-commands-4 | medium | `schedule-jobs-commands` | RRULE MONTHLY/YEARLY BYDAY intersects DTSTART's day instead of expanding weekdays | auditor-only |
| schedule-jobs-commands-5 | medium | `schedule-jobs-commands` | Schedule targets are not validated and subagents can schedule into hidden child sessions | auditor-only |
| schedule-jobs-commands-6 | medium | `schedule-jobs-commands` | Background job output corrupts non-ASCII UTF-8 at pipe-read boundaries | auditor-only |
| session-store-2 | medium | `session-store` | fork_at closes the source's open tail instead of the copied prefix, appending closers for events the child does not have | auditor-only |
| subagent-team-3 | medium | `subagent-team` | ACP children silently ignore isolation: worktree and can edit the real workspace | auditor-only |
| subagent-team-4 | medium | `subagent-team` | Team ownership, lead checks, and mailbox wakes use free-form names rather than child SessionIds | auditor-only |
| subagent-team-5 | medium | `subagent-team` | Subagents keep the launch-time model and provider instead of the parent's current selection | auditor-only |
| subagent-team-6 | medium | `subagent-team` | Every child turn has an undocumented, unconfigurable 600 s wall-clock cap | auditor-only |
| support-crates-2 | medium | `support-crates` | Language servers inherit the full parent environment, exposing provider credentials to plugin-contributed LSP binaries | auditor-only |
| support-crates-3 | medium | `support-crates` | Attachment admission reads whole workspace files before the 64 MiB / text budget is applied | auditor-only |
| support-crates-4 | medium | `support-crates` | The lsp tool is absent from the read-only allowlist and path policy, so it always prompts and its file_path bypasses read rules | auditor-only |
| tools-core-1 | medium | `tools-core` | read_file renders exceeding 50,000 chars (long-line windows) are spilled by the per-result budget, and the pre-spill read window is never invalidated | partial |
| tools-core-4 | medium | `tools-core` | grep silently skips files over 2 MiB and truncates at 100 matches without a true total or pagination | auditor-only |
| tools-core-5 | medium | `tools-core` | read_pdf's `pages` argument selects content-stream ordinals, not PDF pages, and still attaches the whole document | auditor-only |
| tools-core-6 | medium | `tools-core` | edit_file treats Jupyter notebooks as plain JSON and can corrupt them; CC's notebook guard is absent | auditor-only |
| tools-runtime-2 | medium | `tools-runtime` | Foreground shell wait registration races job settlement, allowing the completion notifier to consume the result into a phantom job notice | confirmed |
| tools-runtime-4 | medium | `tools-runtime` | PowerShell shell uses the Bash semantic table, missing findstr/robocopy and misclassifying Windows-native exit codes | auditor-only |
| tools-runtime-5 | medium | `tools-runtime` | Large foreground shell output silently loses its head and deletes the only full-output spill | auditor-only |
| tools-runtime-6 | medium | `tools-runtime` | Tool-result spill artifacts are written into the user's repository instead of the session directory | auditor-only |
| types-2 | medium | `types` | ACP usage_update reports cumulative session tokens as current context occupancy; the ACP-side parser ignores the same fields | auditor-only |
| types-3 | medium | `types` | Request-time repair of missing tool results creates successful (non-error) results | auditor-only |
| types-4 | medium | `types` | Failed provider attempts are counted in the usage projection but omitted from metrics and cost | auditor-only |
| agent-loop-5 | low | `agent-loop` | Core and agent race to consume the same process-local notice queue | auditor-only |
| agent-loop-6 | low | `agent-loop` | A blocking Stop hook's additionalContext is delivered to the model twice | auditor-only |
| api-loop-4 | low | `api-loop` | Read-only open of a session with queued input claims and attempts a turn | auditor-only |
| llm-adapters-5 | low | `llm-adapters` | Usage capture is gated on a hardcoded host allowlist that configuration cannot override | auditor-only |
| plugin-skills-hooks-5 | low | `plugin-skills-hooks` | The skill tool is registered only for a non-empty catalog at runtime build while the prompt refreshes and advertises skills added later | auditor-only |
| sandbox-config-cred-6 | low | `sandbox-config-cred` | Workspace .env is not wired into MCP/LSP/ACP credential resolution despite the documented layer | auditor-only |
| session-store-3 | low | `session-store` | SessionChain is documented as the provenance mechanism but no production path constructs it | auditor-only |
| session-store-4 | low | `session-store` | Durable request_system snapshot is redacted on write, so its text can disagree with the recorded system_digest | auditor-only |
| session-store-5 | low | `session-store` | SessionQuery.limit == 0 returns one hit although the field documents a default of 20 | auditor-only |
| support-crates-5 | low | `support-crates` | Image normalization never converts ICC colour profiles to sRGB despite claiming sRGB output | auditor-only |
| support-crates-6 | low | `support-crates` | D-56 documents the pre-hardening LSP behaviour, which the code and tests now contradict | auditor-only |
| types-5 | low | `types` | PermissionDecision::Allow.updated_input is never applied, so an allow decision cannot rewrite tool input | auditor-only |
| types-6 | low | `types` | Divergence register contains stale claims contradicted by the code and by later entries | auditor-only |
| gap-1 | high | `gaps` | TUI loads project config from the launch directory, not the session's recorded workspace | confirmed |
| gap-2 | medium | `gaps` | Read-only TUI cannot attach to a live session because the pre-flight check takes the writer lock | confirmed |
| gap-3 | low | `gaps` | MCP resource subscriptions advertise update notifications that are never delivered | refuted (documented divergence) |
| gap-4 | low | `gaps` | Working-directory validation accepts UNC/network roots that the path policy then denies | partial |
| gap-5 | low | `gaps` | Session-index fast path bypasses future-format refusal, listing sessions a downgraded build cannot open | confirmed |

## Appendix C — Audit limitations

- The tree was dirty (272 modified files) and not frozen; line numbers are for
  that tree.
- One provider/router and one model family; no hosted public provider.
- No GUI/TUI automation; ACP is the automation surface exercised.
- The runtime host is a single Windows 11 machine with a user-profile Rust
  toolchain and PowerShell 5.1; some findings are host-dependent and are marked
  as such.
- The static audit is source-grounded but a verifier cannot prove the absence of
  a defect; findings marked `partial` or `refuted` by the verifier are retained
  in the workflow data, not all repeated here.

---
