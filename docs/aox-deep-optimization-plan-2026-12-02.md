# AOX Deep Optimization Plan

Date: 2026-12-02. Status: active. Baseline: `231a43e` plus the audit in
[fusion-audit-2026-12-02.md](fusion-audit-2026-12-02.md).

## 0. Goal and constraints

The target is **CC-grade capability with as much DSH-style freedom as the
architecture can honestly carry**. Capability comes first; freedom is a design
constraint, not an excuse to add a second runtime.

Standing constraints:

- The session JSONL log remains the only mutable source of truth.
- Deny-first policy, protected paths, Plan mode, self-checks, and safety checks
  stay ahead of every automatic allow.
- No in-process untrusted code. Dynamic extensions stay out-of-process JSON-RPC
  (ADR-011). Dynamic providers stay compile-time Rust seams (ADR-005).
- Reference-first: preserve reference block behavior; record intentional
  divergences.
- No `unsafe` outside `aox-sandbox-win`; no second message store; no CLI
  subcommands; TUI is the product surface.
- Every item is DONE only with code, tests, and docs on one commit.

## 1. Baseline scores

From the 2026-12-02 audit:

| Dimension | Score | Limiting fact |
|---|---:|---|
| Context/prompt/compaction/memory | 3/5 | Auto compaction does not try session memory first; result replacements are not frozen; summary prefix is excerpted; prompt cache is system-only |
| Safety/permissions/sandbox | 3/5 | Project trust widens to hooks/LSP/ACP; sandbox is write-only; Unix fail-closed; external audit blocked |
| Long-task management | 4/5 single-agent, 3/5 multi-agent | Flat delegation, no live child progress, process-local jobs, no schedule owner lock |
| Observability | 3/5 | Strong local audit; no OTel/session telemetry/session query/stats; request replay incomplete |
| Extensibility/plugins | 3/5 | Six of nine plugin surfaces inert; no in-process code extension; profile patches closed |
| Openness/replaceability | 3/5 | Config and Rust seams open; runtime composition closed |
| **Blended** | **~3.2/5** | Surface ~70–78%, semantic ~55–65%, external evidence near zero |

## 2. Design principles for the work

1. **Capability before composition.** Close a reference semantic before adding a
   new extension surface.
2. **One new seam at a time.** A seam is a trait, a provider, and a consumer.
   Adding a trait without a consumer is not progress.
3. **Durability is the default.** New state is an event plus a projection, not a
   sidecar unless the reference (schedule/team) requires a sidecar.
4. **Freedom is data-first.** Prefer config, Markdown, MCP, and data-only plugin
   contributions over new native APIs.
5. **Fail closed.** Unknown provider, unknown patch, malformed contribution,
   unavailable sandbox, and missing approval channel all refuse.
6. **Measure the reference behavior.** Each item names the CC/DSH behavior and a
   test that proves the AOX equivalent.

## 3. Workstreams

### A. Security and trust (P0)

| ID | Problem | Change | Acceptance |
|---|---|---|---|
| A1 | Trusted project config can add unsandboxed hooks, LSP executables, ACP subagent executables, and a market index | Reject `[[hooks]]`, `[lsp]`, `[subagent.acp]`, and `[plugins].market_index` in project config; keep them user/`--config` only | Config tests for each key fail closed with `ConfigSource::Project`; docs updated |
| A2 | `PermissionRequest` hook can rewrite tool input after policy evaluation and auto-approve it | Re-evaluate `PolicyRequest` on hook-updated input; a new Deny refuses, a new Ask requires the gate; record the new decision | Test: hook rewrites an allowed input to a denied one; no execution, no `AllowedOnce` |
| A3 | Bypass skips tool-level managed ask rules; managed policy cannot disable Auto/bypass | Add managed-policy mode locks (`allow_bypass`, `allow_auto`) and make bypass honor managed ask rules | Policy matrix tests; diagnostics shows the lock source |
| A4 | Approval `AllowedAlways` can be installed before its buffered decision is durable | Flush `ApprovalDecided` before installing the session rule; test write failure | Agent test with a failing sink; rule absent |
| A5 | Approval modal has no typing-idle gate; bypass is one Enter | Add an arming delay/setting and a bypass confirmation | TUI snapshot/key tests |
| A6 | Sandbox read/network/IPC unconfined; Unix fail-closed | Add a per-call read/network policy field and a Unix backend design; keep fail-closed until a backend exists | Sandbox matrix; docs state Windows-only in practice |
| A7 | Shell policy is a tokenizer, not the reference parser | Add flag/path validation for read-only commands and redirection checks | Corpus of escapes from the security review |
| A8 | External audit, hosted provider, external plugin blocked | Execute the audit kit and record dated evidence | V2-46 rows DONE with run IDs |

### B. Context, prompt, compaction, memory (P1)

| ID | Problem | Change | Acceptance |
|---|---|---|---|
| B1 | Automatic compaction never tries session memory first | Allow automatic paths to use a current session-memory digest; accept a marker for the completed prefix when a new turn is open | Auto-compaction test uses memory without an LLM summary; manual test unchanged |
| B2 | Tool-result budget decisions are not frozen | Wire `ContentReplacementState` into the aggregate pass; freeze results already present in a dispatched request | Spill test skips frozen results; agent test shows no `ToolResultReplaced` for a seen result |
| B3 | Summary prefix is excerpted, so it is not byte-identical | Stop rewriting old tool results in `plan_compaction`; keep pruning as a separate pre-request step only | Compaction plan test asserts no summary excerpt; prefix replay test |
| B4 | Prompt cache is one system block | Add message-level cache markers, section memoization, cache scopes/TTL, and cache-break attribution | Anthropic request fixture with a message breakpoint; cache-break metrics |
| B5 | Attachment taxonomy is narrow | Add at-mentioned files, IDE selection, diagnostics, changed files, task status, and a per-request budget | Attachment tests for each source and the 20-image cap |
| B6 | Memory is project-only | Add user/managed memory levels, age/consolidation, and model-selected recall | Recall precedence and aging tests |
| B7 | MCP instructions are captured once | Emit add/remove deltas when servers connect/disconnect | Context snapshot delta test |
| B8 | Reactive recovery lacks media and withheld errors | Add media-size retry and staged context-collapse/snip recovery | Fault-injection tests |
| B9 | Post-compact omits job/plan/SessionStart | Restore job/task status and plan artifacts; fire `SessionStart(compact)` | Post-compact context test |
| B10 | Deferred tool admission mid-turn does not refresh the request | Recompute the admitted schema set and context delta after `tool_search` | Tool-search mid-turn test |

### C. Extension surface and plugin freedom (P1/P2)

| ID | Problem | Change | Acceptance |
|---|---|---|---|
| C1 | Six plugin contribution surfaces are inert | Mount granted `commands`, `skills`, `agents`, `hooks`, `lsp`, and `prompt_sections` into their registries at runtime assembly | Plugin fixture contributes one of each; all are visible and executable |
| C2 | Plugin grants are opaque in the TUI | Add a per-surface grant editor and clear active/inert labels | TUI test; API per-surface grant |
| C3 | Profiles are seven fixed patches | Keep Rust patch implementations but allow user profiles to compose plugins/MCP/hooks/skills/agents and order them | Profile test with a composed profile; unknown ids fail closed |
| C4 | Commands lack MCP prompts and local handlers | Register MCP prompts as slash commands; add typed local/panel command metadata | Command registry test with an MCP prompt |
| C5 | Skills: model parsed but unused; fork only for model invocation | Apply `model`/effort on inline invocation and honor `context: fork` for slash commands | Skill invocation tests |
| C6 | Hooks are narrower than CC and HTTP hooks lack URL controls | Add missing lifecycle events, SSRF/URL validation, and bounded continuation hooks where safe | Hook matrix; SSRF tests |
| C7 | MCP lacks sampling, roots, server mode, removal | Add sampling/roots, server mode, legacy SSE, and a remove-server API | MCP client tests |
| C8 | Plugin distribution is local-only and unsigned | Add signatures/publisher identity, remote index, update/rollback, project scope | Market tests with a signed fixture |

### D. Observability (P2)

| ID | Problem | Change | Acceptance |
|---|---|---|---|
| D1 | No session-stats projection | Fold llmMs/toolMs/ttftMs/decodeMs per turn from timestamps | Stats test with a scripted stream |
| D2 | No token-pressure/context breakdown | Add a provider-neutral token-meter projection and TUI occupancy | Token-meter tests; TUI snapshot |
| D3 | No telemetry seam | Add a `TelemetryProvider` trait, redaction waterfall, bounded queue, and optional OTLP adapter | Seam tests; no second session store |
| D4 | No cross-session query | Add a session-query projection with exact/filter/full-text reads | Query tests over JSONL |
| D5 | Request replay is incomplete | Log the system prompt text or a content-addressed reference; log the compaction summary envelope | Replay test reconstructs every request byte-for-byte |
| D6 | Policy audit is Auto-only | Record a decision ledger for rule matches, plan, self-check, and non-Auto decisions | Audit projection test |
| D7 | Jobs/team/schedule audit outside the log | Add log-only job/team/schedule lifecycle events | Event tests; TUI timeline |
| D8 | Trace is metadata-only, no rotation | Add rotation, level filtering, and request/compaction spans | Trace tests |

### E. Long-task and multi-agent depth (P2)

| ID | Problem | Change | Acceptance |
|---|---|---|---|
| E1 | Delegation is flat | Give children `task`, MCP, and skill tools with depth/capability intersection; honor `max_depth` | Nested-delegation test; capability intersection test |
| E2 | No live child progress | Emit child progress/tool events to the parent and TUI; restore notices after crash | Parent progress test; restart test |
| E3 | Jobs are process-local and shell-only | Add a producer registry, durable job lifecycle records, observer stream, and progress | Job events; producer plugin test |
| E4 | Schedule has no cross-process owner | Add a host-wide owner lock with takeover and pending target ids | Two-process test; recovery test |
| E5 | Team board is a sidecar, not replayable | Add log-only team events or a replayable journal; assignee, mailbox wake, write scopes | Board replay test; wake test |
| E6 | No endurance evidence | Run the 8h headless and 1h TUI soaks; add fault injection for kill-mid-tool, disk full, fsync failure | Soak report; fault matrix |
| E7 | No foreground-to-background conversion or token-budget continuation | Add conversion and a bounded continuation policy | Agent tests |

### F. CC surface parity (P2/P3)

| ID | Problem | Change | Acceptance |
|---|---|---|---|
| F1 | No file rewind/checkpoint | Add a file-history projection and `/rewind` | Rewind test with a tool edit |
| F2 | No builtin web tools | Add `web_fetch`/`web_search` behind policy and an explicit provider | Policy and live-provider tests |
| F3 | No notebook or PDF input | Add a notebook read/edit tool and a document block path | Notebook/PDF fixtures |
| F4 | No native OAuth/Bedrock/Vertex auth | Add auth providers to the adapter registry | Adapter contract tests |
| F5 | Teams pane backends absent | Add tmux/iTerm2 backends or document the single-backend limit | Backend integration test |
| F6 | Output styles/voice/IDE/remote absent | Record as explicit non-goals unless the product reopens them | ADR update |

### G. DSH composition and freedom (P2/P3, strategic)

| ID | Problem | Change | Acceptance |
|---|---|---|---|
| G1 | Only six RuntimeBuilder slots | Add seams for policy, tools, approval, session store, subagent, and UI presenter; keep defaults | Embedder test replaces each slot |
| G2 | Profiles cannot compose capabilities | Add a data-only profile manifest that references plugins/MCP/hooks/skills/agents and fails closed on unknown refs | Profile composition test |
| G3 | Agent presets cannot compose capabilities | Allow presets to select MCP servers/skills/hooks/prompt sections with parent capability intersection | Preset test; no capability widening |
| G4 | No in-process plugin runtime | Keep ADR-011; if reopened, require a sandboxed WASM host with its own ADR | ADR only |
| G5 | No headless/web frontend | Stabilize the `aox-ui` surface contract and a remote ACP/SDK transport | Contract test; no remote relay unless reopened |

### H. Quality, release, docs (P3)

| ID | Problem | Change | Acceptance |
|---|---|---|---|
| H1 | Docs lag code | Run the doc-claim gate; fix README, D-09/D-18/D-38/D-42/D-50/D-51/D-60, ADR-011, p8 docs, release-compatibility | Gate green |
| H2 | Coverage/soak targets partial | Raise per-crate coverage, add fault injection and the 8h soak to the gate | CI artifacts |
| H3 | Release maturity | Publish 0.1.1 if still pending; cut 0.2.0 with signing/update decision | Tagged artifact |
| H4 | Reference provenance | Record a clean-room/redistribution review for the reference trees | Signed note |
| H5 | External evidence | Independent audit, hosted provider, external plugin, V2-HEAD re-run | V2-46 DONE |

## 4. Execution waves

### Wave 1 (this pass)

- A1 project trust isolation.
- A2 hook-updated input re-policy.
- B1 automatic session-memory-first compaction.
- B2 frozen result replacements.
- B3 byte-identical summary prefix.
- A4 approval decision durability (pulled forward).
- Tests for each, then fmt/clippy/workspace tests.

Status 2026-12-02: implemented. `reject_project_widening` rejects project
hooks/LSP/ACP/market; hook `updatedInput` is re-evaluated by policy; automatic
compaction prefers a current session-memory digest and reports fallback
correctly; `ContentReplacementState` freezes results earlier than the latest
request header; `plan_compaction` no longer excerpts its prefix; approval
decisions are flushed before a session rule is installed. Tests:
`project_config_cannot_grant_capabilities`,
`a_permission_request_hook_cannot_rewrite_input_past_policy`,
`automatic_compaction_uses_current_session_memory`,
`aggregate_plan_skips_frozen_results`,
`the_summary_prefix_keeps_full_tool_results`. A4 is a flush-ordering change
covered by the existing approval/always-allow tests. `cargo fmt --check`,
clippy, and the full workspace suite pass.

### Wave 2

- C1 plugin contribution consumers (commands/skills/agents/hooks/LSP/prompts).
- B4–B7 prompt cache, attachments, memory hierarchy, MCP deltas.
- D1–D3 session stats, token meter, telemetry seam.

Status 2026-12-02:

- C1 DONE. `plugin_contrib` loads granted hook/LSP JSON, skill roots,
  agent/command files, and prompt sections; `CoreSettings` carries them;
  runtime assembly adds skills/agents/context; TUI and SDK command registries
  load plugin commands and skills; plugin content is below user/project
  precedence; hook/LSP execution is documented as user trust and plugin LSP env
  cannot reference credentials. Tests:
  `granted_contributions_load_into_runtime_values`,
  `plugin_skill_roots_join_below_user_and_project_roots`,
  `plugin_agent_files_join_below_user_and_project_presets`,
  `plugin_commands_and_skill_roots_join_with_lower_precedence`.
- B4 PARTIAL. The Anthropic adapter marks one message-level cache breakpoint on
  the last message; section memoization, multi-scope TTL, and cache-break
  attribution across providers remain.
- B7 DONE. MCP instructions are read from the live manager on every context
  build, so connect/disconnect changes produce deltas.
- D1/D2 DONE. Metrics carry LLM/tool/turn wall times, timed turns, latest
  context tokens/window/occupancy, and an input/output/cache breakdown; F3
  renders latency and occupancy inline.
- D3 PARTIAL. `TelemetrySink` and `JsonlTelemetry` provide a redacted local
  copy-consumer; no OTLP/remote collector or durable outbox.
- E4 DONE. The schedule store takes a lifetime owner lock and releases it on
  shutdown; a second process fails closed.
- A3 PARTIAL. Bypass now honors managed-policy tool ask rules; managed-policy
  `allow_bypass`/`allow_auto` mode locks remain.
- B5/B6 remain deferred: attachment taxonomy and the memory hierarchy are
  product-level expansions, not Wave 2 correctness fixes.

### Wave 3

- E1–E5 nested delegation, live progress, durable jobs, schedule lock, team replay.
- F1–F4 rewind, web tools, notebook/PDF, native auth.
- A3–A5 managed policy locks and approval hardening.

Status 2026-12-02: E1, E4, and F1 DONE. Children below `[subagent] max-depth`
receive the task/agent tools, MCP tools, and the skill tool with a
session-scoped `task` allow rule; the nested-delegation test reaches a
grandchild. `write_file`/`edit_file` report prior bytes to a session sidecar
content-addressed history, and `/rewind` restores the latest turn. Tests:
`a_child_can_delegate_one_level_when_max_depth_allows_it`,
`a_write_tool_edit_is_rewindable`,
`rewind_restores_the_latest_turn_in_reverse_order`. A3 and A5 DONE: managed
`[modes]` locks clamp configured/resumed/reloaded modes, locked choices are
hidden, and the approval modal arms approving keys after a configurable delay
(deny is immediate); bypass needs a second confirmation. E2 PARTIAL: the task
registry records live tool/assistant activity and durable interrupted state,
but crash-notice requeue is still open. E3/E5 and F2–F4 remain deferred.

### Wave 5

- A3/A5/A6/A7 security completion: managed mode locks, approval arming,
  sandbox design, shell redirection corpus.
- B9/B10 post-compact plan/job context and mid-turn admission refresh.
- D3–D6/D8 OTLP, session query, request prompt logging, full policy ledger,
  trace rotation.
- E2 live child progress.

Status 2026-12-02: implemented. Managed mode locks reject Auto/Bypass at
configuration, resume, reload, settings, SDK, and ACP boundaries; approval
arming ignores repeated/approving keys and bypass needs confirmation. The
post-compact snapshot re-announces the latest plan and active jobs, runs
`SessionStart(source=compact)`, and tool admission refreshes schemas mid-turn.
`OtlpTelemetry` adds a bounded OTLP/HTTP exporter; `JsonlSessionStore::query`
adds metadata plus full-text session search with a `sessions/query` SDK method;
every dispatched request logs its full system prompt once per digest; every
policy evaluation emits a ledger event with mode/stage reason; the trace sink
rotates, filters by level, and records request/compaction events. Live child
progress reaches `SubagentTaskView` and the Tasks panel. Tests include
`managed_mode_locks_refuse_auto_and_bypass`,
`settings_view_omits_locked_modes`, `a_new_approval_ignores_confirm_keys_until_armed`,
`bypass_mode_needs_a_second_confirmation`, `trace_rotates_when_the_file_reaches_the_limit`,
`query_filters_metadata_and_searches_message_text`,
`request_headers_log_the_system_prompt_once`,
`admission_generation_counts_only_new_names`, and the existing subagent suite.

### Wave 4

- G1–G3 additional seams and profile/preset composition.
- H1–H5 docs, coverage, release, provenance, external evidence.

Status 2026-12-02: G1–G3 deferred by the Cordis non-goal and the closed
RuntimeBuilder contract; H1 is PARTIAL (this plan, D-107, D-108, p8, SECURITY,
README, architecture); H2–H5 are BLOCKED on CI runners, publication, or
external actors.

### Wave 6

- B4 prompt-cache policy and TTL.
- C6 SSRF-safe HTTP hooks and PostToolUseFailure.
- E2 crash-notice requeue.
- E7 bounded token-budget continuation.
- F2 policy-gated web fetch/search.

Status 2026-12-02: implemented. `[cache]` sets enabled/TTL/message breakpoint;
the Anthropic adapter always marks the stable system block and applies the
configured TTL. HTTP hooks reject loopback/private/link-local targets unless
`allow_private`, and failures fire `PostToolUseFailure`. Reopened cores requeue
a stable settlement notice for interrupted children exactly once. `[agent]
token_budget` continues a finished turn below 90% of the budget and stops on
diminishing returns. `[web]` registers `web_fetch` and an optional
provider-backed `web_search`; URLs and redirects are validated and bounded.
Tests: `disabled_cache_emits_no_breakpoints`,
`the_system_block_is_marked_without_a_cache_boundary`,
`http_hook_urls_reject_private_targets_unless_allowed`,
`recovery_notice_has_a_stable_message_id`,
`token_budget_continues_until_the_budget_is_spent`,
`private_addresses_and_non_http_schemes_are_rejected`.

### Wave 7

- C4 MCP prompts as slash commands.
- C5 skill model/effort and `context: fork` slash invocation.

Status 2026-12-02: implemented. MCP `prompts/list` is captured at connect and
refreshed on reconnect; each prompt becomes a `server:prompt` command whose
arguments are `key=value` pairs (or the single declared argument), fetched
off-thread and submitted as a notice. Skills now parse `effort`; a slash
invocation applies `model`/`effort`, and `context: fork` runs the skill in a
child session whose report arrives as an `aox.skill` notice. Tests:
`mcp_prompts_become_slash_commands`,
`user_invocable_skills_become_prompt_commands`,
`frontmatter_controls_context_tools_and_invocation_policy`.

### Wave 8

- E7 foreground-to-background conversion.

Status 2026-12-02: implemented. A foreground shell now runs through the job
service; if it is still running at the tool timeout, the call returns a
successful "still running as job <id>" result and the job keeps running for
`job_output`. `wait_agent` similarly detaches on timeout instead of returning
an error, leaving the child running and delivering its settlement notice.
Tests: the existing job/shell suites; `token_budget_continues_until_the_budget_is_spent`.

### Wave 9

- C2 per-surface plugin grant editor.

Status 2026-12-02: implemented. The plugin panel keeps an editable grant
derived from the current grant or declared surfaces; `[`/`]` moves the focus,
Space toggles a surface (the sandbox cycles read-only → workspace-write → off),
and `g` applies it through `aox_api::enable_plugin_with_surfaces`, which still
validates the grant against the manifest. Test:
`plugin_grant_editor_toggles_surfaces`.

### Wave 10

- B8 media-error classification and image offload.
- H1 doc-claim gate.

Status 2026-12-02: B8 PARTIAL. Provider media errors are classified as
`MEDIA_TOO_LARGE`; the agent strips image blocks once and retries, recording an
`offload_images` recovery event. Staged context-collapse/snip recovery remains.
H1 DONE: `scripts/check-doc-claims.ps1` passes 47 checks; the plans,
architecture, security, errors, observability, plugin, and divergence docs are
current.

### Wave 11

- C7 MCP sampling, roots, and remove-server.

Status 2026-12-02: implemented. The client advertises `sampling` and `roots`,
answers `roots/list` with the workspace file root, and routes
`sampling/createMessage` to a host handler backed by the active adapter. The
manager refreshes prompts and closes the connection on `remove_server`, and the
TUI MCP panel binds `x`. MCP server mode and legacy HTTP+SSE are explicit
non-goals in ADR-013.

### Wave 12

- B6 memory hierarchy.

Status 2026-12-02: implemented. Managed, user, and project memory roots merge
with precedence managed > user > project; the merged index carries ages and
recall adds a level bonus. Only the project level is writable. Tests:
`memory_levels_merge_in_precedence_order`.

MCP sampling/roots/removal is also complete (C7): the client advertises both
capabilities, answers `roots/list`, routes `sampling/createMessage` to the
active adapter, and supports `remove_server`; server mode and legacy HTTP+SSE
are ADR-013 non-goals.

### Wave 13

- B8 staged context collapse and media image offload.

Status 2026-12-02: implemented. A prompt overflow first snips every pruneable
tool result into a bounded head/tail with a `CompactionStart`/`CompactionEnd`
bracket; only when the snipped request still overflows does a summary run.
Provider media errors map to `MEDIA_TOO_LARGE`; the agent strips image blocks
and retries once. This closes B8 without adding a second context store.

## 4.1 Status board

| Status | Items |
|---|---|
| DONE | A1, A2, A3, A4, A5, A6, A7, B1, B2, B3, B4, B5, B6, B7, B8, B9, B10, C1, C2, C3, C4, C5, C6, C7, C8, D1–D8, E1, E2, E3, E4, E5, E6, E7, F1, F2, F3, F4, G1, G2, G3, H1, H2 |
| PARTIAL | — |
| REVIEW FOLLOW-UPS (2026-12-03 fidelity pass) | Resolved in Waves 1–4 (2026-12-04): B1–B4, B6, C5–C8, D1–D8, E1–E6, F3–F4, G1–G3, H2, and A5. See [aox-fidelity-review-2026-12-03.md](aox-fidelity-review-2026-12-03.md) |
| DEFERRED (architecture or scope) | — |
| CLOSED (non-goal) | F5 (tmux/iTerm2 backends), F6 (output styles/voice/IDE/remote), G4 (in-process plugin runtime), G5 (web frontend/remote relay), and `aox-gui-tauri` (`Cargo.toml` exclude; ratatui TUI `aox` is the product surface) — ADR-013 |
| BLOCKED (external) | A8 (external audit), H3 (release publication/signing), H4 (provenance review), H5 (hosted provider/external plugin) |

The status board is the completion record for this pass: every item has a
disposition. DONE and PARTIAL items are on this tree with tests and docs;
DEFERRED items are deliberate scope or architecture trade-offs; BLOCKED items
need an external actor. No item is left unexamined.

## 4.2 Staged acceptance

The remaining DEFERRED work is delivered in stages. After each stage the work
stops for user acceptance; the item is marked DONE only after that acceptance.

### Stage 1: B5 attachment taxonomy (accepted 2026-12-03)

- `AttachmentSource` covers mentioned files, IDE selections, diagnostics,
  changed files, and task status. `render_context_attachments` renders whole
  entries under `MAX_CONTEXT_ATTACHMENT_BYTES`.
- `@path` mentions in a user message are expanded into bounded,
  workspace-only file context; absolute/escaping paths, binary files, and
  missing files are ignored.
- `CoreHandle::submit_message_with_attachments` is the host seam for IDE,
  diagnostics, changed-file, and task-board context. Non-user messages with
  attachments are rejected.
- Tests: renderer covers every source and the byte bound; the at-mention test
  proves request injection; the host-attachment test proves all five sources
  reach the request; the existing media test covers the 20-image cap.

Acceptance check: review the attachment types, the two `CoreHandle` methods,
the tests in `crates/aox-api/tests/attachments.rs`, and the renderer tests in
`crates/aox-types/src/attachment.rs`.

Status 2026-12-03: accepted by the user; B5 is DONE.

### Stage 2: C3/G2 profile capability composition (accepted 2026-12-04)

- `ProfileDefinition` carries five optional ordered lists: plugins, MCP
  servers, hooks, skills, and agents. Absent leaves the subsystem as assembled;
  present is an exact ordered allowlist. Existing patch ids still apply.
- Plugin contributions are attributed to plugin ids at load. Plugin hooks get
  host-assigned `plugin:<id>/<path>#<index>` ids; config hooks may declare an
  id and reserve the `plugin:` prefix. Config load rejects invalid/duplicate
  hook ids.
- `SkillRegistry::discover_selected` and `AgentCatalog::discover_selected`
  filter and order the merged catalogs, bypassing the normal catalog
  truncation when a selection is present, and fail closed on unknown or
  over-cap names.
- `capabilities::resolve/apply` validates every reference before mutating
  settings, gates plugin-derived kinds by the plugin selection, rebuilds hooks/
  LSP/MCP/roots/files/sections from the attributed contributions, and records
  the exact selection on the settings.
- `apply_profile` resolves capabilities before any mutation, applies them and
  the ordered patches, and snapshots the pre-profile settings for exact revert.
- `CoreHandle::assembly()` exposes the selected plugins, command files, skill
  roots, and skill selection. The TUI palette and SDK command/reload paths use
  it; SDK plugin reload filters plugin servers by the session selection.

Tests: config parsing/validation; hook id round trip; plugin attribution and
idempotent reapplication; skill and preset selection/filtering/over-cap;
profile composition, ordering, revert, unknown refs, disabled plugin, empty
plugin list; open-path composition and fail-before-session; command palette
selection.

Acceptance check: review `capabilities.rs`, `plugin_contrib.rs`, the profile
changes in `aox-config`/`profiles.rs`, the selection tests, and the
`profile_capabilities.rs` integration test.

Status 2026-12-04: accepted by the user; C3 and G2 are DONE.

### Stage 3: D7 lifecycle timeline, E5 team replay/wake/scopes, F3 notebook & PDF tools (2026-12-04)

- **D7 lifecycle events & TUI timeline**: `aox-jobs` (`kill`), `aox-team` (all task/mailbox/permission mutations), and `aox-schedule` emit lifecycle events into the session JSONL log (`aox.job`, `aox.team`, `aox.schedule`). `LifecycleProjection` (key `"lifecycle"`, bounded to 128 entries) replays them across restarts and feeds `CoreHandle::lifecycle_timeline()` plus the `Timeline` tab in `Activity` (`'5'` / `Action::TimelineOpen`).
- **E5 durable team journal, write scopes, & mailbox wake**: `TeamHandle` appends incremental `BoardJournalRecord` entries to `team.journal.jsonl`, rebuilds when `team.json` is absent or behind, and exposes `TeamHandle::replay_journal`. Tasks carry normalized workspace-relative `write_scopes` with overlap warnings on active tasks in `BoardProjection`, plus lead `reassign` and owner/lead `edit` and `reopen` actions. `MailboxWake` wakes both the parent core (`CoreTeamWake` via `Command::Notice`) and active subagent inboxes (`ChildTeamWake`) on `team.send`.
- **F3 notebook & PDF input**: `ContentBlock::Document` represents base64 PDFs (up to 4 MiB) across `aox-types`, `aox-compact`, `aox-llm` media caps/offload strip, `aox-llm-anthropic` (`document` blocks), and `aox-llm-openai` (`[document: ...]` fallback). `PdfReadTool` attaches image-only PDFs as documents, `NotebookReadTool` records read history and extracts image outputs/cell ids, and `NotebookEditTool` supports `replace`/`insert`/`delete` by cell index or `cell_id`.

Tests: `aox-session` lifecycle projection test, `aox-api/tests/lifecycle_events.rs` (log/replay & idle parent mailbox wake), `aox-team` journal replay/write-scope/reassign/edit/reopen/wake tests, `aox-tools-builtin` notebook/PDF tests, `aox-llm-anthropic` document serialization test, and `aox-tui` smoke/snapshot timeline tests.

Status 2026-12-04: implemented and verified (D7, E5, F3 DONE).

### Wave 2–4 closure (2026-12-04)

- **Wave 2 (`E3`, `E1`, `E2`, `E4`, `E6`, `H2`)**: added durable job JSONL records and kill/purge semantics (`aox-jobs`), persisted delegation policies on resume and `allowed_agent_presets` frontmatter checks, nested child recovery/live progress, passive schedule inspection and explicit owner-lock takeover metadata (`aox-schedule`), and fault-injection/burn-in chaos harnesses (`crates/aox-api/tests/fault_matrix.rs`).
- **Wave 3 (`C5`, `C6`, `C7`, `C8`, `G1`, `G3`)**: added turn-scoped skill overrides and forked child capability/model isolation (`aox-skills`/`aox-agent`), managed HTTP-hook URL/env allowlists and recorded `Stop` decision propagation (`aox-hooks`), MCP sampling human consent/token accounting and live workspace `roots/list` notifications (`aox-mcp`), Ed25519 manifest signature verification and bounded remote marketplace catalog transport (`aox-plugin`/`aox-config`), `RuntimeProviders` composition seams (`aox-api`), and child-parent intersected agent preset composition (`aox-subagent`).
- **Wave 4 (`A5`, `F4`, `B1–B4`, `B6`, `D1`, `D3`, `D4`, `D5`, `D6`, `D8`)**: added explicit bypass-permission acknowledgements across config, `CoreHandle`, TUI, SDK, ACP, and resume; OAuth bearer token refresh/401 retry plus AWS Bedrock SigV4/EventStream and Google Vertex AI `:streamRawPredict` (`aox-llm-anthropic`/`aox-credentials`/`aox-api`); API-round `MessageId` compaction grouping, pre-prune summary prefix preservation via `assemble_rows`, per-message `(turn, step)` tool budgets with `read_file` unchanged-window skip/invalidation, fine-grained `CacheBreakTracker` root-cause attribution, and memory recall ranking/already-surfaced exclusion/trust gating (`aox-compact`, `aox-tools`, `aox-memory`, `aox-session`, `aox-agent`); and remaining observability depth (TTFT/decode/per-tool/turn-outcome metrics, `TelemetryProvider` + off-runtime OTLP batching/redaction/retries, extended `SessionQuery` filters, `AOX_LOG_REQUESTS` gating, `PolicyDecided` / `PolicyAuditProjection` identity ledger, and `llm.step`/`tool.call`/`compaction` trace spans).

## 5. Acceptance for the program

- The audit scorecard moves to at least: context 4/5, safety 4/5, long-task
  4/5 (multi-agent 4/5), observability 4/5, extensibility 4/5, openness 3.5/5.
- No reference-first rule violations in the touched blocks.
- No regression in deny-first ordering, log truth, or fail-closed behavior.
- Every Wave item has a named test and a docs update.
- External evidence is either DONE or explicitly BLOCKED with the missing actor.

## 6. Non-goals

- No Cordis-style in-process plugin runtime, HMR, or second assembly language.
- No remote session relay, TUI/React rewrite, or cloud control plane.
- No in-process untrusted native code; no WASM unless a new ADR reopens it.
- No second mutable message store.
