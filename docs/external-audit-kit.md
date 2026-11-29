# External Audit Kit

Status: prepared 2026-11-29. F6-07 requires an independent external human
auditor; this kit is the handoff package, not an audit report.

## Scope

In scope:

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

Out of scope for V1: read/network confinement of the Windows sandbox, Unix
sandbox backends, remote session transport, and the skipped GUI.

## Evidence to review

- `docs/security-review-2026-11-26.md` (application-level review)
- `docs/security-review-2026-11-28.md` (MCP/ACP transport review)
- `docs/security-review-2026-11-29-sandbox.md` (sandbox delete/Low-IL review)
- `docs/p8-mcp-security.md`, `docs/cross-platform.md`, D-20/D-57/D-63/D-71/D-72
- `docs/quality.md`, `docs/real-world-verification.md`
- GitHub CI runs `46147575926`, `46166615153`, `46207781132`
- Release `v0.1.1` (once tagged): ZIP, SBOM, notices, SHA-256, provenance

## Reproduce

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
cargo deny check
cargo llvm-cov --workspace --lcov --output-path lcov.info --fail-under-lines 60
```

Windows sandbox tests require the helper and a non-elevated account:

```powershell
cargo build --workspace --locked
$env:AOX_SANDBOX_WIN = "$PWD\target\debug\aox-sandbox-win.exe"
cargo test -p aox-sandbox-win
cargo test -p aox-mcp --test sandbox
```

## Deliverable

A dated report with: finding, severity, affected component, reproduction,
impact, disposition (fixed/accepted), and evidence. The auditor must not have
written the code. Send findings through the repository security policy; do not
open a public issue for an unpatched vulnerability.

## Booking

No auditor is engaged as of 2026-11-29. The repository owner must select an
independent reviewer and record the report under `docs/`.
