# External Audit Kit

Status: V2 handoff prepared 2026-12-01. This kit is the handoff package, not an
audit report. As of 2026-12-01 no independent auditor is engaged and no audit
report exists. V2-46 requires the audit to cover the Auto-default permission
mode and working-directory switching in addition to the V1 scope. Do not fill
the booking fields below with an invented name, date, or result.

## Booking status (2026-12-01)

| Field | Required content | Status |
|---|---|---|
| Auditor | `<full name>` | NOT RECORDED |
| Affiliation | `<organization or independent>` | NOT RECORDED |
| Independence statement | `<text signed by the auditor>` | NOT RECORDED |
| Engagement date | `<YYYY-MM-DD>` | NOT RECORDED |
| Commit under audit | `<40-hex commit>` | NOT RECORDED |
| Audit window | `<start> .. <end>` | NOT RECORDED |
| Report path | `docs/evidence/v2/audit/<YYYY-MM-DD>-<commit12>/report.md` | NOT RECORDED |
| Report status | `in progress`, `findings open`, or `closed <date>` | NOT RECORDED |

No auditor has been engaged, no commit has been frozen for audit, and no
report exists. V2-45 is TODO in `docs/v2-task-list.md` as of 2026-12-01, so the
documentation-truth prerequisite is not closed. Starting a formal audit before
V2 HEAD is frozen would audit a moving target.

## Independence

The auditor must not have written any part of AOX, must not be the repository
owner, and must disclose any conflict of interest. An internal review, an
AI-assisted review, a test-only report, or a review by an author does not
satisfy V2-46. The auditor reviews source and running behavior; the owner
supplies access, builds, and evidence but does not edit the report.

## Scope

V2 mandatory additions:

- Auto-default: the fresh-session default is `auto`; the header badge and
  `/permissions` agree; `[permissions.auto] enabled = false` and
  `AOX_AUTO_MODE=off` force manual mode; deny rules still win; protected paths,
  shell/path escalations, unknown tools, and MCP/plugin open-world tools ask or
  deny; `PolicyDecided` records gray-zone decisions; three consecutive or twenty
  total denials switch Auto to asking for the rest of the session; a successful
  auto-allow resets the consecutive streak; MCP/plugin annotations never lower
  approval friction.
- Working-directory switching: `/cd` appends a durable
  `WorkingDirectoryChanged` event and a model-visible notice; the process cwd
  never changes; a repeated path is a no-op; a change during a turn returns
  `WORKING_DIRECTORY_BUSY`; relative paths resolve against the live directory;
  file tools, shell, sandbox write root, context providers, and new subagents
  follow it; the project origin keeps trust, session storage, project rules,
  MCP approval history, LSP startup, skills, instructions, and memory; a move
  outside the origin requires durable trust (`/cd --trust`, SDK/ACP `trust`);
  resume replays the recorded directory and the last recorded permission mode
  when the session recorded a change; an additional root uses the same trust
  and protected-path rules.

Retained V1 scope:

- policy deny/ask precedence, managed policy reload, path canonicalization;
- the Windows restricted-token helper (`crates/aox-sandbox-win`): write SID
  grants, protected-path denies, Low integrity label and probe/fallback,
  Job Object ownership, stdio framing;
- MCP transport and approvals: stdio, Streamable HTTP/SSE, WebSocket, redirects,
  bounds, approval digests, secret redaction;
- plugin manifest parsing, digest/tree checks, grants, LSP framing;
- session JSONL recovery, fork/prune races, redaction;
- ACP and SDK permission/approval bridges;
- diagnostics trace, metrics, and export.

Out of scope for V2: read/network confinement of the Windows sandbox, Unix
sandbox backends, remote session transport, and the skipped GUI.

## Evidence to review

- [real-world-verification.md](real-world-verification.md) (V2-46 checklist and
  dated status; it is not evidence that the checks passed)
- [evidence/v2/README.md](evidence/v2/README.md) (artifact naming, redaction,
  storage, and re-run rules)
- [quality.md](quality.md), [architecture.md](architecture.md)
- `docs/security-review-2026-11-26.md`, `docs/security-review-2026-11-28.md`,
  `docs/security-review-2026-11-29-sandbox.md`, `docs/p8-mcp-security.md`,
  `docs/p8-plugin-security.md`, `docs/p8-plugin-host.md`,
  `docs/cross-platform.md`, D-20/D-57/D-63/D-71/D-72/D-73/D-74
- V2 HEAD CI run `<github-actions-run-id>`: NOT RECORDED as of 2026-12-01
- V2 release `<tag>` (ZIP, SBOM, notices, SHA-256, provenance): NOT RECORDED

The internal security reviews listed above are inputs to the audit, not a
substitute for it.

## Reproduce

Run from a clean V2 HEAD with build caches and temporary files under
`E:\AOX\target\tmp`, never on `C:`:

```powershell
$env:CARGO_HOME = "E:\AOX\target\tmp\cargo-home"
$env:TMP = "E:\AOX\target\tmp"
$env:TEMP = "E:\AOX\target\tmp"
$env:TMPDIR = "E:\AOX\target\tmp"
git rev-parse HEAD
git status --porcelain
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
$env:RUSTDOCFLAGS = "-D warnings"
cargo doc --workspace --no-deps
cargo deny check
cargo llvm-cov --workspace --lcov --output-path lcov.info --fail-under-lines 60
```

Targeted suites for the V2 additions:

```powershell
cargo test -p aox-policy --test policy
cargo test -p aox-policy --test classifier
cargo test -p aox-api --test core
cargo test -p aox-sdk --test sdk
cargo test -p aox-acp --test acp
cargo test -p aox-tui --test smoke
cargo test -p aox-session-jsonl --test store
cargo test -p aox-plugin --test plugin
```

Windows sandbox tests require the helper and a non-elevated account:

```powershell
cargo build --workspace --locked
$env:AOX_SANDBOX_WIN = "$PWD\target\debug\aox-sandbox-win.exe"
cargo test -p aox-sandbox-win
cargo test -p aox-mcp --test sandbox
```

## Manual scenarios

The auditor must perform or witness the Auto and cwd scenarios in
[real-world-verification.md](real-world-verification.md), section 1, on a
non-elevated Windows console. Unit tests alone do not cover the interactive
approval path, the TUI mode badge, `/cd` trust prompts, or resume rendering.
The external-plugin and hosted-provider tracks in sections 2 and 3 are separate
V2-46 evidence; an auditor whose scope covers the V1 plugin surface should
witness the plugin lifecycle too. Record a terminal recording or screenshots
plus the commands, commit, and observed outputs. Redact secrets before sharing.

At minimum, observe:

1. A fresh profile starts in `auto`; both the header badge and `/permissions`
   report it.
2. A workspace write proceeds without a prompt; a protected-path read or a
   shell/path escalation asks or denies; a deny rule beats Auto.
3. An MCP or plugin tool still asks under Auto.
4. `/cd` to a directory outside the origin is refused with
   `WORKING_DIRECTORY_UNTRUSTED` until `/cd --trust` is used.
5. `/cd` during a running turn reports `WORKING_DIRECTORY_BUSY`.
6. `/cd` followed by a file read and a shell command that prints the current
   directory shows the new directory while the AOX process cwd is unchanged; a
   repeated `/cd` is a no-op.
7. Resume replays the recorded directory, and the last recorded permission mode
   when one was recorded; a resumed turn reads a file relative to that directory.
8. `/add-dir` applies the same trust and protected-path rules.
9. A recorded live directory that disappears falls back to the origin; a write
   open records the recovery and a read-only open does not write.

## Deliverable

A dated report with one row per finding:

```text
Auditor: <full name>
Affiliation: <organization or independent>
Independence: I did not author the reviewed code. <signed statement>
Conflict of interest: <none or disclosure>
Commit under audit: <40-hex>
Build/toolchain: <rustc -Vv, cargo -V, OS build>
Audit window: <start> .. <end>

Finding: <id>
Severity: critical | high | medium | low | info
Component: <crate, file, or surface>
Reproduction: <exact steps or commands>
Impact: <what an attacker or operator can do>
Disposition: fixed <commit> | accepted <reason> | open
Evidence: <artifact path and SHA-256>

Scope checklist: auto-default PASS/FAIL/NOT TESTED; cwd switching
PASS/FAIL/NOT TESTED; V1 retained scope PASS/FAIL/NOT TESTED
Signed: <name> <date>
```

The report must state anything not tested. A missing check is `NOT TESTED`, not
a pass. Do not open a public issue for an unpatched vulnerability; send findings
through the repository security policy.

## Booking

No auditor is engaged as of 2026-12-01. The repository owner must select an
independent reviewer, freeze V2 HEAD after V2-45 closes, provide the evidence
package, and record the signed report under
`docs/evidence/v2/audit/<YYYY-MM-DD>-<commit12>/`. Do not invent an auditor, a
booking date, or a report. Until those fields are real, V2-46 remains open.
