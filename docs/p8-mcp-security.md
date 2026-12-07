# P8 MCP Security Model

Scope: the MCP client in `crates/aox-mcp` (stdio, Streamable HTTP/SSE, and
WebSocket transports, plus OAuth, `sampling`, `roots`, and `elicitation`) and its
integration with `aox-config`, `aox-api`, and the policy pipeline. The general
P8-05 model is in [p8-plugin-security.md](p8-plugin-security.md).

## Trust boundary

- MCP server definitions come from user config, an explicit `--config`, or the
  ACP/SDK controller. Project `.aox/config.toml` cannot define or enable MCP
  servers, even after workspace trust; trust only allows non-capability project
  settings, instructions, rules, and memory.
- A configured server is trusted code once started. Installation and
  configuration are the trust decision; AOX does not verify signatures.
  Per-server restricted-token sandboxing defaults to `read-only`; a server that
  cannot run under the helper must explicitly opt out with `off`.
- A project config cannot grant allow rules, switch to bypass or accept-edits
  mode, or interpolate arbitrary parent environment variables. These rules are
  part of the P8-05 plugin security model in
  [`p8-plugin-security.md`](p8-plugin-security.md).
- Server output is data. Tool descriptions, annotations, resources, and
  instructions are not trusted to grant permissions or to act as user messages.
- The session log remains the source of truth. MCP calls and results are normal
  `ToolCall`/`ToolResult` events.

## Policy invariants

- Every discovered tool is registered as `mcp__<server>__<tool>` with
  fail-closed capabilities: not read-only, not concurrency-safe, destructive,
  and open-world. It enters the normal deny-first pipeline and asks by default,
  including in `auto` mode, because Auto never auto-approves open-world tools.
- Rules may target `mcp__<server>` for a whole server or `mcp__<server>__*` for
  all tools from that server. A prefix such as `mcp__git` does not match a
  different server named `github`.
- Server annotations cannot auto-approve a call. A previously approved
  server-scoped rule is the only way to suppress the per-call approval.
- Invalid tool arguments are rejected by the existing schema validator before
  policy evaluation. MCP input schemas that use unsupported JSON Schema keywords
  fall back to permissive validation by the client, but the server validates
  its own input.

## Process and protocol invariants

- stdio only: one JSON-RPC object per line; stdout is protocol-only; stderr is
  piped into a bounded tail and never enters the protocol stream.
- Children get an allowlisted environment plus explicit `env` values. API keys,
  tokens, database URLs, Docker auth, SSH agents, and similar parent variables
  are not inherited. `NoDefaultCurrentDirectoryInExePath=1` is set.
- A sandboxed server runs under `aox-sandbox-win --stdio` with a private temp,
  a restricted token, a kill-on-close Job Object with memory/process limits, and
  direct pipe forwarding. `read-only` allows only the private temp;
  `workspace-write` also allows the workspace, pre-creates `.aox`, and adds
  deny-write ACEs to `.aox` and an existing `.git` directory or worktree file.
  Missing helpers, batch launchers, non-`.exe` commands, and cwd escapes fail
  closed with `MCP_SANDBOX_UNAVAILABLE`; there is no fallback.
- A 16 MiB frame limit, a per-call default timeout of 60 seconds, request
  cancellation, pagination limits, and tool-result spill bound resource use.
- Server-initiated requests support capability-advertised `sampling/createMessage`
  (explicit human consent via `CoreSamplingHandler`, model routing, and token
  budgets), `roots/list` + `notifications/roots/list_changed` (workspace file
  roots), and `elicitation/create` (`ApiElicitationHandler`). Unknown or
  unsupported server-initiated methods are rejected with `-32601`.
- The supervisor stops all servers on shutdown. On Windows it invokes
  `taskkill /T /F` for the child tree in addition to `kill_on_drop`.
- Startup failure is isolated per server unless `fail_on_startup` is set; a
  failed server does not remove another server's tools.

## Tests

`crates/aox-mcp/tests/client.rs` covers discovery and calls, visible tool
errors, timeout, cancellation, parent-environment scrubbing and explicit env,
startup failure isolation, resource list/read, prompt list/get, tool-name
sanitization, `.cmd` launchers, and manager shutdown. `tests/security.rs` covers
the versioned offline corpus, fail-closed annotations, duplicate/oversized
tools, null capabilities, server requests, crash-mid-call, and
bounded/redacted stderr; an `aox-api` unit test covers instruction framing. `tests/policy.rs` proves deny, rejected
approval, and unavailable approval never execute the fixture marker while
allowed-once does. `tests/sandbox.rs` and
`crates/aox-sandbox-win/tests/stdio.rs` cover restricted-token roundtrip,
stdout purity, cwd containment, read-only/workspace-write boundaries, private
temp, grandchild kill, `.aox` pre-creation, `.git` file protection,
helper-missing, and batch rejection. `aox-policy` covers
server-scoped/wildcard rules and content-scope rejection. `aox-config` covers
source trust, strict fields, deny union, interpolation limits, and sandbox
parsing. `aox-tui` covers config-to-core mapping and enabled-plugin loading.

## Residual risks and gaps

- Sandbox defaults to `read-only`; an explicitly unsandboxed server can read and
  write outside the workspace and use the network. The restricted-token mode is
  write confinement only: reads, network, same-user IPC, and a determined
  same-user child remain outside the boundary.
- Tool output and server instructions can carry prompt injection. Framing and
  policy approval reduce impact but do not remove it.
- Streamable HTTP/SSE and WebSocket transports, OAuth (with step-up scopes,
  callback read timeouts, and token refresh), reconnect / 404 `SessionExpired`
  recovery, `notifications/tools/list_changed` live refresh, `sampling`,
  `roots`, `elicitation`, prompt commands, and deferred tool loading are
  implemented; MCP server mode and legacy HTTP+SSE remain non-goals.
- No real third-party MCP package smoke test is run by default in offline CI;
  the fixture is a local process with deterministic responses (`third_party`
  integration tests remain `#[ignore]` / Unix-gated).
- Signed plugin distribution, marketplace index verification, and per-surface
  plugin grant editing are implemented in `aox-plugin` and the TUI `/plugin` and
  `/discover` panels; project-scoped plugin/MCP grants remain disallowed.
- The general plugin host and the offline classifier evaluation are implemented
  in P8-05b and P8-06 respectively. Remote transport remains skipped (P8-04);
  the SDK/ACP adapters are implemented separately.
