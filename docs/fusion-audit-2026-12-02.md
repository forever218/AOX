# AOX Fusion Audit — 2026-12-02

> **Status & Supersession Note (2026-12-04):** This document records the point-in-time read-only snapshot at commit `84c71f4` / `231a43e`. Many findings below were subsequently **superseded** by Waves 2–4 (2026-12-02–2026-12-04) and the comprehensive post-audit remediation following [`docs/aox-full-audit-2026-12-04.md`](aox-full-audit-2026-12-04.md):
> - **Context & Compaction:** Automatic compaction now sets `prefer_session_memory = true`, `ContentReplacementState` freezes dispatched tool-result replacements, `plan_compaction` preserves pre-prune byte-identical summary prefixes (`assemble_rows`), reactive media recovery (`MediaTooLarge` stripping) is wired, and Stop/SubagentStop hooks + `token_budget` continuations run at no-tool completions.
> - **Plugins & MCP:** All 9 plugin manifest surfaces (tools, resources, instructions, commands, skills, agents, hooks, LSP, prompt sections) are wired in `crates/aox-api/src/plugin_contrib.rs` (user-level activation only); MCP supports Streamable HTTP/WebSocket, OAuth, `sampling`, `roots`, `elicitation`, and live tool refresh.
> - **Trust, Policy & Observability:** `reject_project_widening` rejects `hooks`, `lsp`, `subagent.acp`, `permissions.bypass`/`auto`, `mcp.default_sandbox`/`sampling`, `plugins.*` security keys, `web.*`, `session.root`, `agent.system_prompt`, and `${credential:...}`; `PermissionRequest` hooks re-run policy and cannot override `AskProtected` or managed `Policy` ask rules; `OtlpTelemetry`, `SessionQuery`, `PolicyAuditProjection`, and `LlmTelemetryObserver` are implemented.
> - **Remaining Historical/Intentional Divergences:** Cordis-style runtime composition (`SKIP-06`/`ADR-011`) and deterministic lexical `aox-memory` recall remain intentional architectural choices; see [`docs/aox-implementation/02-reference-divergences.md`](aox-implementation/02-reference-divergences.md).

**Scope.** Read-only audit of AOX at `84c71f4` plus the V3/provider-management changes that
were uncommitted during the audit (since committed as `231a43e`), against the
`claude-code/` and `deepseek-harness/` checkouts. No source was
changed, no test suite or live provider was run. The audit used six parallel code-reading
passes, an independent verification pass per dimension, and a completeness critique;
conclusions are based on source, tests, and the repository's dated
acceptance/quality/verification records. Confidence is high on what the code wires,
medium on reference-semantic judgments; the acceptance/quality records were not re-run.

**Question.** Has AOX finished most of the Claude Code + DeepSeek Harness fusion? Does it
have CC's context capability, safety, and long-task management, and DSH's observability
and free composition? What can users replace, how free are plugins, and how open is AOX?

## Bottom line

AOX is a broad, coherent Rust-native recomposition, not a port. Most of the *surface* of
both references is present; reference-semantic depth is uneven. On the CC side, the loop,
safety ordering, tools, session log, memory, subagents, goals, jobs, schedules, and teams
are real and in places stricter than the references. On the DSH side, local observability
is good but the telemetry/query system and the Cordis composition model are not fused.
Plugin contributions are declared but six of nine surfaces are inert; practical plugins
are out-of-process MCP tools/resources/instructions. *(Superseded: Waves 2–4 and the
2026-12-04 remediation wired all 9 plugin manifest surfaces, OTLP/adapter telemetry,
`SessionQuery`, and strict project-trust widening guards; Cordis runtime composition
remains intentionally omitted.)*

The most serious concrete defect is the project-trust boundary: a trusted project config
can add unsandboxed command hooks, LSP executables, and ACP subagent executables, grant
ACP child permissions, and expose credential references; a `PermissionRequest` hook can
auto-approve and rewrite tool input without a fresh policy check. That contradicts the
documented "project config is non-capability" model.

**Verdict:** not a completed fusion. Surface parity is ~70–78% overall (CC-facing ~75–80%,
DSH-facing ~55–60%); semantic depth is ~55–65% overall (CC-facing ~65–70%, DSH-facing
~35–45%). Blended fusion completeness is ~60–68%. In-repo engineering evidence is strong;
external validation is near zero. Surface parity counts presence and wiring; semantic
fidelity counts reference behavior; they are different measures. These percentages are
judgment calls, not test-derived metrics. It is a strong beta for local Windows use; it is
Windows-only in practice (non-Windows shell fails closed), not GA, and not a DSH-style
composition runtime.

## Scorecard

| Dimension | Score | Verdict |
|---|---:|---|
| Context, prompt, compaction, memory | 3/5 | Durable stack; three high-impact CC semantics missing |
| Safety, permissions, sandbox | 3/5 | Deny-first and audit are strong; project trust widening and partial sandbox |
| Long-task management | 4/5 (3/5 multi-agent) | Single-agent recovery/goals/schedules are strong; delegation and endurance are shallower |
| Observability | 3/5 | Strong local audit; no DSH telemetry/query/stats seam |
| Extensibility and plugins | 3/5 | Rich config hooks/skills/MCP; plugin content surfaces inert |
| Openness and replaceability | 3/5 | Open at config and Rust layers; closed at runtime composition |

Overall ≈ 3.2/5. Semantic split: CC-facing ≈ 65–70%, DSH-facing ≈ 35–45%.

The shape that emerges is a policy-first local agent runtime with a strong audit spine,
not a general composition platform. Its CC-facing strengths are real but not complete; its
DSH-facing strengths are partial by design and by depth.

## 1. Claude Code: context

**What is present.** Cache-bounded sectioned system prompt with a byte boundary and stable
digest; one durable delta-materialized context snapshot for instructions, tools, skills,
facts, and MCP instructions; tool-set change developer messages citing the request header;
per-result spill (200k aggregate budget), durable `ToolResultPruned`/`ToolResultReplaced`
events, and resume repair; CC-arithmetic compaction thresholds, prune-first relief,
tool-pair-safe ranges, a three-failure circuit breaker, overflow compaction gated on a
durable surface change; post-compact restoration of instructions, rules, recent files,
invoked skills, and discovered tools; project memory plus a deterministic session-memory
digest. (`crates/aox-prompt/src/{lib,context}.rs`, `crates/aox-compact/src/*`,
`crates/aox-tools/src/spill.rs`, `crates/aox-session/src/event.rs:104-132`,
`crates/aox-agent/src/lib.rs:1513-1570,3234-3560`.)

**High-impact gaps.** *(Superseded by Waves 2–4: all three gaps below are resolved.)*
- Automatic compaction never tries session memory first: `prefer_session_memory` is `true`
  only for manual `/compact`; automatic paths pass `false`
  (`crates/aox-agent/src/lib.rs:2324-2332,2520-2528,3210-3219`). CC tries session memory
  before the LLM summary. *(Resolved: automatic compaction passes `prefer_session_memory = true`.)*
- Tool-result budget decisions are not frozen for content already sent: the
  `ContentReplacementState`/`is_frozen` type exists but has no callers
  (`crates/aox-tools/src/spill.rs:269-297`). *(Resolved: `ContentReplacementState` freezes dispatched results.)*
- The summary prefix is not byte-identical to the conversation: `plan_compaction` prunes
  all but the newest tool results before the summary request
  (`crates/aox-compact/src/plan.rs:42,204-232`; `prompt.rs:26-41`), so only part of the
  history is cache-compatible. *(Resolved: `pre_prune_rows` via `aox_session::assemble_rows` preserves byte-identical summary prefixes.)*

**Medium gaps.** *(Partially superseded: message-level Anthropic `cache_control` breakpoints and `CachePolicy` `ttl_1h`/`global_scope` betas, live MCP instructions, media-size reactive recovery, post-compact job/plan/file restoration + `SessionStart(compact)` hooks, and mid-turn deferred-tool `ToolsChanged` refresh are now implemented; `aox-memory` remains intentionally lexical/deterministic.)* Attachment taxonomy is much narrower than CC's; prompt caching marks only
the stable system/tools prefix, with no message-level breakpoint, section memoization, or
multi-scope TTL, so long Anthropic sessions get much less cache benefit than CC's
message-level marking; memory is
project-only and lexical, with no user/managed level or background extraction; MCP
instructions are captured once at runtime construction; reactive recovery covers only
`ContextWindowExceeded` (no media-size recovery or withheld-error protocol); post-compact
restoration omits job/task status, plan artifacts, and a `SessionStart(compact)` hook;
mid-turn deferred-tool admission does not refresh the request tool set.

**Answer:** AOX has a real context stack and much of CC's mechanism, but not CC-grade
semantics yet. Score 3/5.

## 2. Claude Code: safety

**What is present.** Deny-first ordering: deny rules, protected paths, Plan mode,
self-checks, content asks, and safety checks all precede allow, Auto, accept-edits, and
bypass (`crates/aox-policy/src/engine.rs:200-400`). Auto is the default and is not bypass:
open-world tools ask, destructive non-write/shell tools ask, and a deterministic gray-zone
classifier runs after the deny-first checks; 3 consecutive or 20 total denials fall back to
prompting (`engine.rs:315-390`). `PolicyDecided` records Auto gray-zone classifier
decisions; approvals have a durable asked/decided pair; permission mode and working
directory are durable
session events (`crates/aox-session/src/event.rs:160-200`). Project config is
trust-gated and cannot add allow rules, enable MCP/plugins, or widen the mode; managed
policy is a higher-priority deny/ask layer; MCP/plugin servers are digest-approved and
sandboxed read-only by default; credentials are referenced, DPAPI-encrypted on Windows,
and redacted from diagnostics; tool hooks can deny or ask but never override a policy
deny, while the separate `PermissionRequest` hook can answer an ask (see below).
(`SECURITY.md`, `docs/managed-policy.md`, `docs/p8-*-security.md`.)

**High-impact gap: project trust is not capability-scoped.** *(Superseded by Wave 1 + 2026-12-04 remediation: `reject_project_widening` now blocks `hooks`, `lsp`, `subagent.acp`, `plugins.market_index`, `permissions.bypass`, `permissions.auto`, `ui.approval_arming_ms`, `mcp.default_sandbox`/`sampling`, `plugins.*` security keys, `web.*`, `session.root`, `agent.system_prompt`/`sandbox_mode`, and `${credential:...}`; `apply_scoped` ignores `<workspace>/.aox/plugins/installed.json`; `PermissionRequest` hooks re-run policy and cannot override `AskProtected` or managed `Policy` ask rules.)* A trusted
`.aox/config.toml` is rejected for providers, allow rules, relaxed modes, MCP servers,
and profiles, but not for `[[hooks]]`, `[lsp]`, or `[subagent.acp]`. A trusted project can
therefore add unsandboxed command hooks, LSP server executables, and ACP subagent
executables; it can set `[subagent.acp] permission = "allow"` and embed
`${credential:...}` references in project-defined LSP/ACP environment values. A
`PermissionRequest` hook that returns `allow` bypasses the approval gate, and one that
also returns `updated_input` has its rewritten input executed without a fresh policy
evaluation while the durable `ToolCall` keeps the model's original arguments
(`crates/aox-config/src/lib.rs:1687-1836` does not check those keys;
`crates/aox-api/src/lib.rs:877,1232-1272,3686-3692`;
`crates/aox-agent/src/lib.rs:4592-4665`). This contradicts the documented model that
project config is non-capability. Either reject these keys in project config or state in
the trust prompt that trust grants code execution and credential access.

**Residual risks.**
- The Windows sandbox confines writes only: reads, network, and same-user IPC are
  unconfined; enforcement is reported `Partial`; requested read/network denial fails
  closed rather than being enforced (`SECURITY.md:75-85`; `crates/aox-sandbox/src/lib.rs:601-613`).
- Unix/macOS have no confinement backend; the shipped product cannot run shell commands
  there and the credential store loses DPAPI protection.
- Shell analysis is a tokenizer, not a PowerShell grammar; backticks, aliases, and encoded
  commands can evade deny/ask rules (`docs/security-review-2026-11-26.md`).
- The approval modal accepts single-keystroke decisions with no typing-idle gate, and the
  TUI settings panel can enter `bypass_permissions` with one Enter and no warning.
- `AllowedAlways` is installed before its buffered `ApprovalDecided` event is flushed, so
  a later write failure can leave an active rule unlogged on disk.
- Managed policy only injects deny/ask rules; it cannot disable hooks, restrict plugin/MCP
  sources, or force a mode (the `AOX_AUTO_MODE=off` env kill switch is separate), and
  bypass mode skips tool-level managed ask rules.
- Auto is the shipped default (a deliberate product divergence, D-74), more permissive
  than CC/DSH opt-in Auto; the deny-first guards and audit make it defensible, but it
  raises the cost of classifier mistakes.
- No independent external security audit; V2-46 remains BLOCKED.

**Answer:** the policy engine and audit are CC-grade or stricter; containment and the
project-trust boundary are not. Score 3/5.

## 3. Claude Code: long-task management

**What is present.** Durable turn/step lifecycle with a recovery protocol
(compact, output escalation to 64k, up to three output resumes, truncate retry, typed
surface; compact/truncate paths are inline rather than a single dispatcher); retries
confined to one request in the open step; ordered streaming tool
admission with durable `ToolCall`/`ToolStarted` before dispatch; durable next-turn and
next-step inbox with steer/edit/remove; JSONL format v5 with older-generation migration
on open/fork, crash closing with `TOOL_NOT_STARTED` vs `TOOL_OUTCOME_UNKNOWN`, and one-shot
interrupted-turn continuation; enforced Plan mode with
durable pre-plan state and an `exit_plan_mode` review; durable goals with CAS revisions, a
256-round cap, idle continuation, and disarmed-on-restart; background jobs with a bounded
output ring, spill, wait/kill, and completion notices; durable schedules with catch-up,
delivery floor, history, and session/new targets; a file-locked team board with CAS,
dependencies, mailbox, and permission relay; in-process subagents with cold resume, fork,
presets, output schemas, and an out-of-process ACP provider.
(`crates/aox-agent/src/lib.rs:153-167,649-878,2211-3161`; `crates/aox-goal`,
`aox-jobs`, `aox-schedule`, `aox-team`, `aox-subagent`.)

**Gaps.**
- Delegation is flat: children receive only built-in read/write/shell/team tools, never
  `task`, MCP, or skill tools, so configured `max_depth` is unreachable and nested
  delegation is impossible (`crates/aox-api/src/subagents.rs:201-216`;
  `crates/aox-subagent/src/lib.rs:507-518`).
- No live subagent progress or transcript stream; task records are `Running` with empty
  output until settlement; notices are process-local and not crash-restored.
- Jobs are process-local, shell-only, and not session-log records; no producer/plugin
  registry, observer stream, or progress.
- The host-wide schedule store has no cross-process lock or owner election; two AOX
  processes can fire the same due task and overwrite each other.
- The team board is a durable sidecar, not an event-sourced replayable board; it has no
  assign-to-owner, mailbox wake, corruption recovery, or worktree/write-scope isolation,
  and a running child cannot be steered.
- Stop hooks cannot extend/block a turn; there is no token-budget continuation. *(Superseded: Stop/SubagentStop hooks and `[agent] token_budget` continuations are implemented.)*
- No foreground-to-background conversion, no media reactive recovery, no staged context
  collapse drain. *(Superseded: media reactive recovery and context collapse are implemented; foreground `ShellTool` timeout kills and returns `ErrorCode::Timeout`.)*
- Endurance is unproven: no completed 8h soak, benchmarks stop at 10k-event sessions, and
  jobs/schedule/team audit lives outside the session log.

**Answer:** the strongest CC-facing dimension for single-agent work (4/5); multi-agent
depth is closer to 3/5.

## 4. DeepSeek Harness: observability

**What is present.** The JSONL log is the single truth; request headers are flushed before
dispatch with provider/model/route, full tool schemas and digests, parameters, context
window, and a stable system digest (`crates/aox-session/src/event.rs:352-371`;
`crates/aox-agent/src/lib.rs:5096-5150`). Approval asked/decided, Auto `PolicyDecided`,
cwd/additional-dir/mode/model changes, goals, compaction, retry, fallback, recovery, and
hook runs are durable events. Metrics replay from the log at open and cover turns, steps,
tools, approvals, tokens, cost, cache read/write, cache-break reasons, token histogram,
errors, and observed provider health (`crates/aox-api/src/metrics.rs`). A redacted JSONL
trace is opt-in via `AOX_DIAGNOSTICS_FILE`; F3 diagnostics and a redacted export cover
credentials presence, sandbox, disk, locale, policy origin/rules, MCP/plugin errors, and
runtime health. The error taxonomy is a closed 139-code table. SDK `session.event` is an
official live event feed, `UiSnapshot` is a headless renderer contract, and crash recovery
closes dangling approvals, compactions, turns, and tools with synthetic closers.

**Gaps against DSH.** No OTel or pluggable session-telemetry seam; no cross-session
query/full-text search; no session-stats projection (llm/tool/TTFT/decode wall times) and
no token-pressure/context-breakdown projection. Request reconstruction is incomplete: the
system prompt is stored only as a digest (`SystemMessage` is never emitted), and the
compaction summary request envelope is not logged. `PolicyDecided` covers only Auto
gray-zone classifier decisions; regular Auto allows, rule matches, plan/self-check early
returns, and non-Auto decisions are not individually audited. Metrics miss retry and
compaction usage, and cost is session-total only, not per-model/per-turn. Jobs and the team board live outside
the session log. Trace is metadata-only with no rotation, level filtering, or remote sink.

**Answer:** strong local auditability, not DSH-grade as an observability system. Score 3/5.

## 5. DeepSeek Harness: free composition and openness

DSH composes the whole product from Cordis plugins; every row, including the loop, tool
registry, session log, and model adapter, is replaceable from a profile/patch
(`deepseek-harness/docs/architecture.md:9-27,144-178`). AOX deliberately does not adopt
that runtime (SKIP-06, ADR-011). Its replacement surface is layered:

- **Configuration/data layer (open):** named providers/models with base_url/headers/
  fallback/context window/max output/image input/reasoning efforts/prices, MCP servers,
  LSP servers, hooks (14 event variants; command/HTTP/prompt), skills, prompt commands,
  agent presets, permission/managed-policy rules, themes/locales/keybindings. The working
  tree adds provider/model CRUD and fallback-route writes to the user config. Project
  config cannot define providers, MCP servers, or allow rules; team-shared definitions
  need user config or `--config`.
- **Rust embedding layer (good):** `RuntimeBuilder` exposes six slots — sandbox,
  compaction, memory, prompt, workspace, LLM adapter (`crates/aox-api/src/runtime.rs:48-69`);
  `LlmAdapter`, `SandboxProvider`, `Tool`, `SessionStore`, `SubagentProvider`,
  `CompactionProvider`, `MemoryProvider`, `PromptProvider`, `ContextProvider` are traits;
  ACP v1 and SDK JSON-RPC allow external automation frontends, SDK host hooks/commands/
  plugin-reload form a non-Rust control plane, and ACP clients can inject per-session MCP
  servers; `aox-ui` has a headless surface view and single-interactive-frontend policy.
- **Runtime composition layer (closed):** no in-process plugin tree, no HMR, no arbitrary
  service replacement; profiles accept only seven built-in patch ids
  (`crates/aox-api/src/profiles.rs:60-94`); the product hardcodes the JSONL session store
  (`crates/aox-api/src/lib.rs:3408-3415`) and the TUI; `aox-api` is the composition root
  with 30+ provider dependencies and no published library-compatibility contract.
- **Plugin content layer (declared but inert):** *(Superseded: all 9 manifest surfaces — tools, resources, instructions, commands, skills, agents, hooks, LSP, and prompt sections — are now consumed in `crates/aox-api/src/plugin_contrib.rs`.)* manifest v2 validates and grants
  commands, skills, agents, hooks, LSP, and prompt sections, but only MCP
  tools/resources/instructions are mounted. Six of nine plugin surfaces have no consumer.
  (`crates/aox-plugin/src/manifest.rs:113-160`; `docs/p8-plugin-host.md:157-161`.)

**Answer:** AOX fused DSH's *seams and log discipline*, not its *composition runtime*.
Openness is high for configuration and Rust embedders, low for end-user runtime
recomposition. Score 3/5. Separately, AOX is MIT, while the reference trees are recovered
source under a reference-license notice, kept read-only and gitignored; no clean-room or
redistribution review is recorded, which is a distribution risk independent of the
technical fusion.

## 6. Replaceability matrix

| Area | User-replaceable now | Mechanism / limit |
|---|---|---|
| Provider, model, endpoint, headers, fallback | Yes | TOML/UI/API; mock, OpenAI, OpenAI-compatible, Anthropic; context window, output cap, image input, effort, prices; new wire protocol needs Rust |
| Tools | Partly | MCP servers/plugins (any language); no builtin web/notebook; native tools need Rust |
| Policy rules, modes, managed policy | Yes | TOML + `AOX_POLICY_FILE`; allow/deny in user config, ask rules only managed/embedded; engine/classifier fixed |
| Hooks | Yes | Command/HTTP/prompt at 14 lifecycle events; new event/executor needs Rust |
| Skills | Yes | `SKILL.md` user/project roots; paths, allowed-tools, fork, model parsed (model unused) |
| Commands | Yes (data) | Markdown prompt files; built-in/panel commands and UI fixed |
| Agent presets | Yes | Markdown presets select model/mode/tools/steps/write/shell scope |
| MCP servers | Yes | stdio/Streamable HTTP/WebSocket, OAuth, elicitation, resources/prompts; no sampling/roots/server mode/remove API |
| Plugins | Partly | Data-only manifest, digest/grant, local market; only MCP surfaces run |
| Profiles | Partly | Named config over seven built-in patch ids; custom patches need Rust |
| LSP | Yes | Config-only stdio servers; four read-only operations |
| Sandbox backend and mode | No (product) | `SandboxProvider` trait for Rust hosts; product hardcodes WorkspaceWrite/unrestricted/unconfined, no TOML mode; Unix fail-closed |
| Compaction/memory/prompt/workspace | No (product) | `RuntimeBuilder` slots for Rust hosts; config knobs only |
| Session storage | No (product) | JSONL v5 with older-generation migration; `SessionStore` trait exists but `CoreHandle` hardcodes JSONL |
| UI/frontend | No (product) | TUI fixed; Rust frontends via `aox-ui`/`CoreHandle`; automation via ACP/SDK |

## 7. Plugin freedom

**Works today.** A plugin is an out-of-process MCP server with a data-only `plugin.json`,
digest binding of manifest/entrypoint/tree, an explicit grant no broader than the manifest,
read-only sandbox by default, install/enable/disable/uninstall, a local market index with
exact-version install/rollback/orphan collection, TUI `/plugin` and `/discover`, and the
normal deny-first approval pipeline. Any language can be a plugin. MCP is the strongest
extension surface but not complete: no sampling, roots, server mode, legacy SSE, or
server-removal API, and prompts are model tools rather than slash commands.

**Does not work today.** *(Partially superseded: all 9 plugin manifest surfaces, Ed25519 signature verification, bounded HTTPS/local marketplace index, per-surface TUI grant editor, and MCP `sampling`/`roots`/`elicitation`/HTTP/WebSocket/OAuth are now implemented; project-scoped enablement remains intentionally disallowed.)* Contributed commands, skills, agents, hooks, LSP servers, and
prompt sections are validated, granted, counted, and displayed but never loaded; a plugin
package cannot deliver those content surfaces. There is no in-process code loading, hot
reload, UI panel, project-scoped enablement, signature/publisher identity, remote registry,
or automatic update. The API accepts a per-surface `PluginGrant`, but the TUI enable action
grants every declared surface. Install is user-level by reference, so a same-user process
can race the digest check.

**Verdict:** the lifecycle and digest/grant security are strong, but this is not a strong
plugin system: it is safe and practical for MCP-style tools. It is not "free" in the DSH
sense and not yet a full CC-style component plugin system. Plugin freedom 2.5–3/5.

## 8. What AOX does better

- One event-sourced log plus projections, with durable cwd/mode/goals and durable
  schedule/team side stores; crash repair with synthetic closers.
- Deny-first policy with an Auto default and a gray-zone policy audit; managed policy; a
  strict project-config widening guard for providers/MCP/allow/modes (but not
  hooks/LSP/ACP).
- Windows restricted-token/Job-Object shell sandbox with protected `.aox`/`.git` paths and
  process-tree ownership (partial, internally reviewed, not externally audited).
- A compaction summary request that reuses the system/tool/cache boundary (with partial
  prefix reuse) and durable aggregate tool-result replacement.
- ACP v1 + SDK JSON-RPC parity across images, cwd, modes, model selection, questions, and
  commands.
- Provider/model management and fallback routes in the product surface.

### Evidence status

In-repo engineering evidence is strong: ~1,289 test annotations across 81 integration
test files, Linux+Windows CI gates, coverage floors (79.59% workspace; high-risk crates
85–96%), fuzz/ASAN, Windows performance budgets, and scheduled soaks. External evidence
is near zero: the independent audit, hosted-provider tool-call/approval/resume run,
external-author plugin install, and V2-HEAD re-run are all BLOCKED.

## 9. Gap ranking

1. **Project trust widening (high, security):** project config can add unsandboxed
   hooks/LSP/ACP, grant ACP child permissions, expose credential references, and a
   `PermissionRequest` hook can auto-approve and rewrite tool input without re-checking
   policy; reject those keys or document trust as code/credential execution.
2. **Context semantics (high):** auto session-memory-first compaction; frozen
   `ContentReplacementState`; byte-identical summary prefix.
3. **Plugin content consumption (high):** wire commands/skills/agents/hooks/LSP/prompt
   sections or stop advertising them.
4. **Sandbox completeness (high):** read/network confinement, a Unix backend, and the
   external audit; otherwise the safety claim stays "partial".
5. **DSH observability seam (high for DSH parity):** OTel/session telemetry, session query,
   wall-time/token-pressure projections, full system-prompt/request replay.
6. **Runtime composition (high for DSH parity, deliberate):** no Cordis-style plugin tree,
   closed profile patches, hardcoded store/UI.
7. **Long-task depth (medium):** nested delegation, live subagent progress, durable/generic
   jobs, schedule cross-process lock, stop-hook/token-budget continuation.
8. **Context breadth (medium):** attachment taxonomy, cache layering, memory hierarchy,
   MCP instruction deltas, post-compact job/plan status.
9. **Plugin governance (medium):** per-surface grant UI, signatures/remote registry,
   project scope, install-by-copy.
10. **CC product surfaces (low/deliberate):** builtin web fetch/search and notebook tools,
    file rewind/checkpoint, PDF document input, output styles, native OAuth/Bedrock/Vertex
    auth, remote bridge/IDE/voice/web GUI, teams pane backends.
11. **Evidence, release, and docs (low):** coverage/soak targets are PARTIAL; 0.1.1 is
    prepared but unpublished, 0.2.0 is untagged, binaries are unsigned, and there is no
    update channel; README, D-18/D-50/D-51, ADR-011, p8 docs, release-compatibility, and
    some SECURITY/architecture claims lag the code.
12. **Provenance/licensing (low, distribution):** AOX is MIT, but the reference trees are
    recovered source under a reference-license notice, kept read-only and gitignored; no
    clean-room or redistribution review is recorded.

## 10. Required to call the fusion "done"

- Reject `hooks`, `lsp`, and `subagent.acp` in project config (or change the trust
  contract), re-run policy on hook-rewritten input, and add a regression test for a
  project `PermissionRequest` hook.
- Close the three context high gaps and prove byte-identical resume/fork on the summary
  path.
- Wire or remove the six inert plugin contribution surfaces.
- Complete or explicitly bound the sandbox claim (read/network/Unix), state that the
  product is Windows-only in practice, and pass an independent audit, a hosted-provider
  run, and an external-plugin run.
- Complete the 8h soak and the remaining performance/coverage targets on a frozen commit.
- Add a DSH-grade telemetry/query seam if "DSH observability" is a requirement.
- If "DSH free composition" is a requirement, add a composition ADR; the current design
  cannot express it without a new runtime.
- Bring the V2-42/43/44 quality targets to DONE and re-run the acceptance matrix on a
  frozen commit with a clean working tree.

**One-line answer.** AOX has fused most of the *mechanisms* of CC and a meaningful part of
DSH's *ideas*; it has not yet fused the *semantics* of CC's context layer, the *system* of
DSH's observability, or the *runtime* of DSH's composition. It is a credible third
architecture, not a finished fusion.
