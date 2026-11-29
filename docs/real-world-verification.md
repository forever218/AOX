# Real-World Verification

Date: 2026-11-29. Status: live provider, third-party MCP, CI, and release
evidence collected; external-author plugin and external human security audit
remain open.

F6-07 requires evidence that cannot be produced by unit, wiremock, fixture, or
packaging tests. This document is the checklist to close it. None of these
checks are replaced by the local gates in [quality.md](quality.md).

## 1. Live provider

Required environment:

```powershell
$env:ANTHROPIC_API_KEY = "<key>"   # or OPENAI_API_KEY for openai/openai-compatible
```

Status 2026-11-29: passed against a local Anthropic-compatible endpoint
`http://127.0.0.1:3425`, model `mistral/deepseek-v4-1-flash-1017`, key supplied
only through an environment variable. `live.rs` completed one turn with no
classified error. The harness remains opt-in:

```powershell
$env:AOX_LIVE_PROVIDER = "anthropic"   # or openai / openai-compatible
$env:AOX_LIVE_MODEL = "<model>"
$env:AOX_LIVE_KEY_ENV = "ANTHROPIC_API_KEY"
cargo test -p aox-api --test live -- --ignored --nocapture
```

It sends one minimal prompt and asserts a completed turn with no classified
error. It is ignored by default so normal CI spends no tokens.

Procedure:

1. Use a disposable workspace and config with `provider.name`/`model` set to
   the real service.
2. Start `aox` in an interactive terminal and send one prompt that requires a
   tool call, one approval, and one resumed session.
3. Record the date, provider, model, request IDs if the provider exposes them,
   tool names, token usage, and the final diagnostics export (`x`).
4. Repeat once with the provider endpoint unreachable to verify the classified
   `LLM_ERROR`, retry behavior, and redaction.

Pass: the prompt completes, the session reopens with the same history, and the
export/trace contains no key material. Do not commit keys or raw provider
requests.

## 2. Real third-party MCP and plugin

Status 2026-11-29: the `third-party-mcp` CI job passed in
[run 46147230566](https://github.com/forever218/AOX/actions/runs/46147230566). It ran
`npx -y @modelcontextprotocol/server-filesystem@2.4.1` in an isolated
temporary root, connected through `McpManager`, listed the external read/list
tools, and shut down. Local execution remains blocked by the permission
classifier, so CI is the evidence. A real plugin from an
external author has not been installed.

1. Install a third-party stdio MCP server and a Streamable HTTP MCP server
   built outside this repository. Record name, version, source, and digest.
2. Verify discovery, approval binding, one tool call, one prompt, one resource,
   a reconnection, and an intentionally invalid server (must fail closed).
3. Install a plugin from an external author with manifest v2 contributions;
   verify grants, digest binding, disable/uninstall, and that undeclared
   environment values never appear in diagnostics or the UI.

Pass: each surface is usable without special cases, and every untrusted input
fails closed. Record server/plugin versions because they change independently.

## 3. Independent security review

Status 2026-11-29: internal reviews found and fixed transport/redaction and
sandbox delete/Low-integrity issues; see
[security-review-2026-11-28.md](security-review-2026-11-28.md) and
[security-review-2026-11-29-sandbox.md](security-review-2026-11-29-sandbox.md).
The audit handoff package is [external-audit-kit.md](external-audit-kit.md).
None of this is an independent external audit, so this section remains open.

Commission a reviewer who has not written this code. Scope:

- policy deny/ask precedence and managed policy reload;
- sandbox token/Job Object helper and process-tree termination;
- MCP transport, approval digests, SSE/HTTP bounds and redirects;
- plugin manifest parsing/digest/grants and LSP framing;
- session JSONL recovery, redaction, and fork/prune races;
- secret handling in diagnostics, traces, ACP/SDK, and errors.

Deliverable: findings list with severity, reproduction, disposition
(fixed/accepted), and a dated report. No audit report exists yet.

## 4. CI execution

Status 2026-11-29: the repository is connected to
`https://github.com/forever218/AOX`. The full CI matrix passed in
[run 46147575926](https://github.com/forever218/AOX/actions/runs/46147575926) at commit `602b5c7` and again in
[run 46207293040](https://github.com/forever218/AOX/actions/runs/46207293040) at commit `f8dcc6b`: gates, coverage, fuzz,
third-party MCP, and every Windows job. Tag `v0.1.0` at commit `2eae1e2` then
passed [release run 46163626890](https://github.com/forever218/AOX/actions/runs/46163626890):
locked build/package, artifact verification, build-provenance attestation, and
publication of [the GitHub release](https://github.com/forever218/AOX/releases/tag/v0.1.0).
The ZIP is 19,814,505 B with SHA-256
`cedebea05aa4bb466e0a12109dc9a8d130d3cfd4094f4384b9c1d1ba309ed74f`.

## Current blockers

- No external-author plugin package is available, and the local permission
  classifier still denies `npx`; the third-party MCP evidence therefore comes
  from the CI job.
- No independent external human security auditor has reviewed the code; the
  internal review in
  [security-review-2026-11-28.md](security-review-2026-11-28.md) does not
  satisfy F6-07.
- The live provider smoke used a local Anthropic-compatible endpoint, not a
  hosted public provider. The path is the same, but a hosted-provider run is
  still worth recording.
