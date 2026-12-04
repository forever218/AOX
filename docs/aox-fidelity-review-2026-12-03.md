# AOX fidelity review against the reference implementations

Date: 2026-12-03

## Method

Seven independent review agents compared every checklist item already marked
DONE against the actual `claude-code/` and `deepseek-harness/` implementations,
not only their documented behavior. Each agent read the AOX code, the reference
code, and the relevant divergence records, then reported a concrete
discrepancy, the reference lines that justify the expected behavior, and a
fix. The combined review produced 104 findings: 18 high, 55 medium, and 31 low
severity. Findings were deduplicated and the high-severity ones were re-checked
against the current tree before a fix was applied.

The review standard was: same semantics and state transitions as the
reference; AOX interfaces and Rust implementation may differ. Findings that
only reflected an already-recorded, intentional divergence were rejected.

## High-severity findings and disposition

| Finding | Disposition |
| --- | --- |
| A3: plan approval restored a pre-plan Bypass/Auto mode even after a managed-policy reload locked it | Fixed. The agent has a host-installed mode gate backed by the live managed-mode set. Plan approval, resume, and direct changes consult it; a rejected restore falls back to Default. |
| A3/E1: subagent children used the mode captured at session open, not the parent's live mode | Fixed. `LocalChildFactory` shares an `Arc<Mutex<PermissionMode>>` with the core; every mode change updates it before spawning. |
| C6: HTTP hook SSRF guard checked only literal host text; DNS names, trailing-dot hosts, IPv4-mapped IPv6, and CGNAT addresses bypassed it | Fixed. Hosts are resolved once, every resolved address is classified, and the validated addresses are pinned for the request. The shared classifier covers loopback, private, link-local, CGNAT, reserved, multicast, broadcast, unspecified, and IPv4-mapped IPv6. |
| B2: aggregate result replacement was retroactive; results already sent to the provider could be rewritten on a later step | Fixed. One replacement ledger per conversation freezes every result included in a dispatched request. The header heuristic only seeds a resumed conversation. |
| E1: a read-only child could launch a write/shell preset and widen capabilities at depth 2 | Fixed. A child's preset catalog is restricted to presets within its effective capabilities; built-in explore/review/plan presets also disallow `task`, `write_file`, `edit_file`, and `shell`. |
| C1: plugin-contributed skill directories were scanned as catalogs, so `<plugin>/skills/example/SKILL.md` was never found | Fixed. `SkillRegistry` reads a root's own `SKILL.md` before scanning children. |
| C4: successful MCP prompts were submitted as user messages, rejected by the queue's source check, and discarded | Fixed. Prompts and failures now use the host notice path with `aox.mcp` as the source. |
| C5: a skill's model/effort override was ignored whenever a `/model` route override existed | Fixed for the precedence defect. Overrides now apply on top of the route override, and a model that matches a configured route keeps that route's window, price, and image flags. Turn scoping and catalog-alias resolution remain deferred. |
| C5: a forked skill granted tools and changed the parent's model before starting the child | Fixed for parent isolation. Fork no longer mutates the parent. Passing the skill's tools/model into the child remains deferred because the fork request has no such fields. |
| D3: the OTLP sink was silently never started in the TUI because the main thread has no Tokio runtime | Fixed. Without a runtime, the sink gets a dedicated thread with a current-thread runtime. |
| D2: context occupancy was the last response's total tokens and never moved after compaction, user input, or tool growth | Fixed. Metrics now keep provider prompt pressure and surface growth separately, sample the surface at usage events, add assistant output, reset on compaction summaries, and clamp the percentage. |
| E7: token-budget continuation counted prompt/cache tokens instead of generated output | Fixed earlier. Only `output_tokens` accumulate into the turn budget. |
| E7: a foreground shell blocked the single-threaded core runtime and could not be cancelled | Fixed earlier. The wait runs on `spawn_blocking` inside a cancellation select and kills the job on abort. |
| F2: `web_fetch` checked only literal host text; DNS names, trailing-dot hosts, single-label names, and IPv4-mapped IPv6 bypassed SSRF protection | Fixed. Resolution, address classification, pinning, single-label and user-info-bearing URL rejection, and same-origin redirect policy follow the reference. |
| F1: the external-change check compared a path against the oldest after-digest in the latest turn, so a second write in the same turn made rewind refuse | Fixed. The newest after-digest is used, checks happen before any mutation, and the earliest before-image is restored. |
| F1: a failed before-image read/blob write was recorded as "absent", so rewind could delete a file that existed | Fixed. The record has an explicit unavailable state; rewind refuses without touching the file. |
| E4: a read-only core opened the schedule store, took the owner lock, ran catch-up, and could deliver reminders | Fixed. A read-only core never opens the store or starts the timer. |
| E7: Stop hooks ran only when the turn actually ended, so they could not veto a budget continuation | Fixed. Stop/SubagentStop run at every no-tool completion before the budget decision; `preventContinuation`/`continue: false` ends the turn. |

## Medium and low findings acted on

- Schedules: a failed delivery is no longer retried on every tick; the failed
  occurrence is remembered, recurring tasks advance, one-shots end, and only
  `run_now` or the next natural occurrence retries. Deliveries reserve their
  message id before the attempt so a retry reuses the same inbox identity.
  `schedule_list` reports an unavailable store instead of an empty list.
- Rewind uses the session's latest completed turn, so a no-op latest turn
  cannot silently rewind an older turn.
- Web content is labelled as external and untrusted, HTML conversion removes
  active/hidden elements and decodes entities, and output truncation carries a
  footer.
- `web_fetch`/`web_search` pin resolved addresses, which closes the DNS
  rebinding window; cross-host redirects are returned to the model so a new
  call re-enters policy and approval.
- Plugin skill discovery has a direct-directory test.
- Metrics, budget, hook, schedule, skills, and rewind changes have targeted
  tests; the full workspace gates are recorded below.

## Deferred findings

These are real gaps but were not changed in this pass. They are grouped by the
checklist area they belong to and remain candidates for the next pass:

- B1/B3/B4: compaction ordering, byte-identical summary prefix, and cache-break
  attribution still use AOX's existing approximations rather than the
  reference's message-level state.
- B2: per-message (rather than surface-wide) aggregate budgets and the
  `read_file` skip set are not ported.
- B6: memory recall ranking, already-surfaced filtering, and the managed/user
  trust gate.
- C8: plugin signing/remote market.
- C5: turn-scoped skill overrides and catalog alias resolution; fork-child
  model/tools.
- C6: managed HTTP-hook URL/env allowlists and applying recorded Stop decisions.
- C7: MCP sampling consent/model bounds/accounting and live roots updates.
- D1/D3/D4/D5/D6/D8: remaining metrics, OTLP batching/redaction, session-query
  filters, request-log gating, policy ledger identity, and trace spans.
- E1: durable delegation-policy records on resume and `allowed_agent_presets`
  frontmatter.
- E2: nested-child recovery/catalog/lifecycle and live child progress.
- E3/E5/E6: durable jobs, team replay, soak/fault injection.
- E4: owner-lock takeover/passive reader and pending target-session identity.
- F3/F4: notebook/PDF support and native OAuth/Bedrock/Vertex.
- G1-G3, H2: composition seams, profile/preset composition, coverage.
- A5: a bypass-permission acknowledgement when the mode arrives from config,
  SDK/ACP, or resume rather than the settings editor.
- A8, H3-H5: remain blocked on external audit/release evidence.

## Gates

The changes in this pass were checked with:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
