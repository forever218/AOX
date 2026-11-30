# aox-mcp

Model Context Protocol client for AOX. It connects local stdio and remote
Streamable HTTP servers, registers their tools in the normal tool registry, and
exposes prompt, resource, resource-template, and subscription tools.

## Public API

- `ServerConfig` — stdio command or HTTP URL, headers, auth-token environment
  name, optional `OAuthConfig`, on-demand tool loading, retry policy, args,
  explicit environment, cwd, timeouts, fail-on-startup, instruction limit,
  approval requirement, and an optional `read-only`/`workspace-write`
  restricted-token mode. `${credential:NAME}` templates in headers and stdio
  environment values resolve from the environment and fail closed.
- `OAuthStore` / `OAuthConfig` — PKCE authorization, dynamic registration,
  refresh, step-up scopes, and a loopback callback; grants live beside the
  approval store until V2-36 moves them into the credential store.
- `ElicitationHandler` — host callback for `elicitation/create`; form and URL
  results are returned to the server without entering the tool pipeline.
- `McpApprovalStore` / `server_digest` — workspace-scoped digest approval for
  configured servers; the store never contains environment or header values.
- `PendingMcpView` (API) — servers excluded at startup until approved.
- `McpManager` — starts servers on a dedicated runtime thread, discovers tools,
  records per-server status and startup errors, and shuts the process tree down.
  It also adds, edits, enables, disables, restarts, probes, and reports servers,
  and starts or cancels OAuth attempts (`McpProbeView`, `OAuthAttemptView`).
- `McpTool` — a `aox_tools::Tool` per discovered server tool. Public names are
  `mcp__<server>__<tool>`, sanitized to `[A-Za-z0-9_-]` and capped at 64
  characters; collisions and truncation append a 12-hex SHA-256 suffix.
- `McpResourceTool` — per-server `list_resources` and `read_resource` tools when
  the server advertises the resources capability.
- `McpClient` — protocol methods for tools, resources, and prompts, including
  pagination, cancellation, and per-request timeouts.

## Protocol

stdio uses newline-delimited JSON-RPC over the child's stdin/stdout; stderr is
piped, bounded, and kept out of the protocol stream. Streamable HTTP POSTs
JSON-RPC with JSON, SSE, or 202 responses, replays `Mcp-Session-Id`, and keeps a
GET SSE notification stream with reconnect/backoff. Both transports send
`initialize` (protocol 2025-06-18, with 2025-03-26 and 2024-11-05 also
accepted), `notifications/initialized`, `tools/list`, `tools/call`,
`resources/list`, `resources/templates/list`, `resources/read`,
`resources/subscribe`, `resources/unsubscribe`, `prompts/list`, and
`prompts/get`. `elicitation/create` is advertised and forwarded to the host;
other server-initiated requests are rejected with `-32601`. `tools/list_changed`
rebuilds the manager snapshot atomically; resource updates are exposed through
`McpClient::subscribe_resource_updated`.

## Security invariants

- Each child receives an allowlisted environment plus the explicit `env` table;
  secrets from the parent environment are not inherited.
- Tool calls enter the normal permission pipeline. The default is fail-closed
  (`read_only = false`, `open_world = true`); `readOnlyHint` may mark a tool
  read-only and `idempotentHint` may make that read-only tool concurrency-safe,
  while destructive/open-world hints never lower the defaults. Policy rules can
  target `mcp__<server>` or `mcp__<server>__*`.
- The process tree is terminated on close on Windows (`taskkill /T /F`), in
  addition to `kill_on_drop` for the direct child. Sandboxed servers use a
  kill-on-close Job Object in the helper instead.
- Responses are capped at 16 MiB per frame enforced incrementally; stderr keeps
  at most 200 lines and 64 KiB, and explicit environment values are redacted.
- `on_demand` tools stay deferred until `load_tools` admits them.
- Configured servers require a workspace-scoped digest approval before start;
  a changed definition is pending again. Plugin servers are bound by the plugin
  install digest and grant. The approval file stores only digests.
- Stdio servers are trusted executables. Per-server restricted-token sandboxing
  defaults to `read-only`; `workspace-write` grants the workspace and
  deny-writes existing `.aox`/`.git` directories, while `off` is an explicit
  opt-out. Missing helpers, batch launchers, and cwd escapes fail closed with no
  fallback. The sandbox is write confinement, not read/network isolation.

## Tests

`tests/client.rs` starts the test-only `aox-mcp-fixture` binary and covers tool
discovery/calls, errors, timeouts, cancellation, environment scrubbing,
resources/prompts, startup failure isolation, and `.cmd` launchers.
`tests/security.rs` runs the versioned `tests/corpus/p8-05-v1.json` adversarial
cases plus annotation, duplicate-tool, schema, null-capability, server-request,
crash, and stderr-bound checks. `tests/oauth.rs` covers discovery, dynamic
registration, PKCE, callback, persistence, and reconnect; `tests/elicitation.rs`
covers form and URL elicitation, a declining host, manager lifecycle, and
annotation/on-demand mapping. `tests/policy.rs` proves deny/rejected/unavailable
never execute while allowed-once does. `tests/sandbox.rs` covers the
restricted-token modes, fail-closed helper/batch cases, status labels, and
boundaries. Fixtures are not part of the product package. MCP image results are stored
through the tool attachment sink as content-addressed references when a store
is attached; legacy inline blocks remain the no-store fallback.
