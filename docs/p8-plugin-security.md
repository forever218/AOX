# P8 Plugin Security Model

Date: 2026-12-04. Scope: the P8 third-party execution surface in the current
Windows-only build. P8-04 remote sessions are deliberately skipped. MCP
stdio, Streamable HTTP, and WebSocket servers (including `sampling`, `roots`,
and `elicitation` handlers) plus the data-only plugin host
(`crates/aox-plugin`) form the third-party boundary. Details are in
[p8-plugin-host.md](p8-plugin-host.md).

## Threat model

Assets are the user's workspace, AOX configuration and session logs, provider
credentials, the approval boundary, and the integrity of the model-visible
conversation. Adversaries include a malicious repository, a malicious MCP
server, a compromised package command, a server that emits prompt injection or
protocol noise, and a server that tries to escape its declared tool surface.
A local user who can edit user config or replace the helper already has the
user's authority; that is not an isolation boundary.

The security goals are:

- a repository cannot grant itself tool permissions, bypass permissions, or
  start an MCP server;
- a lower-precedence configuration source cannot erase a user deny rule;
- a server cannot lower its approval friction by claiming annotations;
- server output is data, not authority;
- protocol, environment, output, and process-tree use are bounded;
- optional Windows sandboxing fails closed and never silently falls back to an
  unsandboxed process;
- the chosen mechanism cannot execute a tool without the normal policy and
  approval path.

## Source-trust matrix

| Capability | User config | `--config` | ACP/SDK controller | Project `.aox/config.toml` |
|---|---|---|---|---|
| Provider/model selection | yes | yes | yes (initialize) | yes |
| Add permission allow rules | yes | yes | yes (controller settings) | **no** |
| Set bypass/accept-edits mode | yes | yes | yes | **no** |
| Define/enable MCP servers | yes | yes | yes (`mcpServers`) | **no** |
| Add deny rules | yes | yes | yes | yes |
| Disable MCP for the workspace | yes | yes | yes | yes (`enabled = false`) |
| Non-capability settings | yes | yes | yes | yes, subject to validation |

Project configuration is read only after an explicit workspace trust grant.
Trust does not turn a repository into an authority; it only allows the
non-capability parts of project configuration, instructions, rules, and memory
to load. `reject_project_widening` blocks `hooks`, `lsp`, `subagent.acp`,
`permissions.bypass`, `permissions.auto`, `ui.approval_arming_ms`,
`mcp.default_sandbox`, `mcp.sampling`, `plugins` security/trust flags, `web.*`,
`session.root`, `agent.system_prompt`/`sandbox_mode`, and `${credential:...}`
interpolation in project config. Project interpolation is restricted to a safe
OS-variable allowlist so a repository cannot copy parent secrets into
configuration values. Security structs reject unknown keys, and deny lists are
unioned rather than replaced, so a project cannot erase a user deny rule or
silently misspell a security field. User, explicit `--config`, and
controller-supplied server definitions remain trusted installation decisions.

## MCP as the P8 plugin

Every MCP server is an out-of-process JSON-RPC program. It is trusted code once
started, but it is not trusted to grant itself authority:

- Tools are registered as `mcp__<server>__<tool>`. Server names cannot contain
  `__` and cannot start or end with `_`, so `mcp__<server>` and
  `mcp__<server>__*` scopes cannot cross server boundaries.
- Tool capabilities are fail-closed: MCP tools are not read-only, not
  concurrency-safe, destructive, and open-world. Server annotations are
  ignored.
- Every call enters the normal deny-first policy pipeline and asks by default.
  Auto mode does not auto-approve open-world plugin tools. A server-scoped rule
  is the only way to suppress per-call approval.
- Content-scoped `mcp__...(...)` rules are rejected because AOX has no
  declared content-argument mapping for MCP tools.
- Server instructions, descriptions, schemas, resources, and results are
  untrusted data. Instructions are bounded, HTML-escaped, and framed as a
  Plugin user message; they are never a system prompt.
- Server-initiated protocol requests support only the three capability-advertised
  handlers: `sampling/createMessage` (`CoreSamplingHandler` gated behind explicit
  human consent, model routing, and token/turn accounting), `roots/list` +
  `notifications/roots/list_changed` (returning configured workspace file roots),
  and `elicitation/create` (`ApiElicitationHandler` routed through the host
  question seam / hooks). All other server-initiated methods fail closed with
  `-32601`, and no arbitrary host filesystem handler exists.
- The session log remains the only mutable message store; MCP calls and results
  are ordinary `ToolCall`/`ToolResult` events.

## Protocol and process bounds

- One JSON-RPC object per line over stdio. The inbound line cap is 16 MiB and is
  enforced incrementally, before unbounded buffering.
- Stderr is retained as a bounded tail (at most 200 lines and 64 KiB); explicit
  config environment values of eight or more bytes are redacted from the tail.
- Children receive an allowlisted environment plus explicit config values.
  `NoDefaultCurrentDirectoryInExePath=1` prevents workspace executable
  shadowing.
- Tool calls have a default 60-second timeout, observe cancellation, and use a
  bounded startup deadline shared by `initialize` and `tools/list`.
- Protocol versions are allowlisted. Unsupported versions, malformed JSON,
  oversized frames, duplicate raw tool names, oversized schemas, and excessive
  tool/resource/prompt counts fail closed with bounded errors.
- The manager terminates the process tree on shutdown. The unsandboxed path
  uses `taskkill /T /F`; the sandboxed path uses a kill-on-close Job Object.

## Optional restricted-token MCP child

`mcp.servers.<name>.sandbox` selects `read-only` (default), `workspace-write`,
or `off`. Servers inherit `mcp.default_sandbox` when the field is omitted; the
default is read-only. Ordinary Node/Python servers often need caches that the
private temp cannot provide, so an operator who trusts such a server must set
`workspace-write` or `off` explicitly. The effective mode is always visible in
server status, diagnostics, and tool descriptions.

In sandboxed mode:

- the command must be an absolute native `.exe`;
- batch launchers and non-Windows hosts fail closed with
  `MCP_SANDBOX_UNAVAILABLE`;
- the helper creates a private temp directory, a per-workspace write SID, a
  per-run temp SID, a restricted token, and a kill-on-close Job Object with
  process-memory, job-memory, and active-process limits;
- `read-only` grants only the private temp; `workspace-write` also grants the
  workspace, pre-creates `.aox`, and adds deny-write ACEs to `.aox` and an
  existing `.git` control directory or worktree file;
- direct stdio forwarding uses the helper's own three pipe handles, a
  `STARTUPINFOEXW` handle whitelist, and `CreateProcessAsUserW`; the helper
  never reads or writes protocol bytes;
- a missing helper, invalid command/cwd, helper failure, or startup failure is
  fail-closed; there is no unsandboxed fallback.

This is write confinement, not a containment boundary. The child is the same
user at the same integrity level; reads, network, and same-user IPC remain
available. It is not a defense against malicious same-user code. The helper
and the ACP/SDK binaries are trusted at the same level as `aox.exe`.

## General plugin host (P8-05b)

`plugin.json` is data, never executable configuration. The host records a
canonical manifest hash, an entrypoint hash, and a sorted tree hash; the tree is
bounded and rejects reparse points. Installation registers a plugin as disabled,
`enable` requires a grant no broader than the manifest, and `disable`/`uninstall`
are explicit lifecycle operations. The registry is user-level only, uses strict
JSON and a lock plus atomic replacement, and a parse failure is an error rather
than an empty grant.

- Plugin state is strictly user-level only (`aox-api::plugin_contrib::apply_scoped`
  never loads `<workspace>/.aox/plugins/installed.json` even when
  `trust_project == true`, emitting a diagnostic notice if a project-scoped
  registry exists). A repository cannot install, enable, or grant a plugin. The
  startup path auto-loads only enabled user-level records into ordinary MCP
  configs and plugin contributions; a registry or digest failure is logged and
  plugin loading is skipped, while a process handshake failure appears in the
  MCP diagnostics line. The host API remains fail-closed. The L4 market adds a
  local or HTTPS/SSRF-bounded index, Ed25519 manifest signature verification
  (`trusted_keys`, `allowed_publishers`, `require_signature`), digest-verified
  updates/rollback, and a Discover panel; project-scoped grants remain
  disallowed.

See [p8-plugin-host.md](p8-plugin-host.md) for the manifest fields, registry
layout, install-by-reference rule, and residual same-user risks.

## Conformance corpus

`crates/aox-mcp/tests/corpus/p8-05-v1.json` is an offline, versioned case
manifest. The corresponding tests cover:

- configuration source rejection and deny-rule unioning;
- names and content-scoped MCP rules;
- default ask, deny precedence, and E2E execution only through policy plus
  `AllowedOnce`;
- annotations that claim read-only;
- frame, stderr, instructions, protocol, duplicate-tool, schema, capability,
  server-request, and crash failures;
- restricted-token roundtrip, stdout purity, cwd containment, read-only and
  workspace-write boundaries, private temp, and grandchild termination;
- helper-missing and batch launcher fail-closed behavior.

The manifest and fixtures are local; no network or third-party package is
required. `crates/aox-mcp/tests/security.rs`,
`crates/aox-mcp/tests/policy.rs`,
`crates/aox-mcp/tests/sandbox.rs`, and
`crates/aox-sandbox-win/tests/stdio.rs` are the executable cases. The general
plugin corpus is `crates/aox-plugin/tests/corpus/p8-05b-v1.json`; its runner
covers manifest rejection, install/disable/enable/uninstall, digest and tree
tampering, grant narrowing, and filtered host startup.

## Non-goals and deferred work

- The general plugin manifest, install registry, grants, and host are
  implemented; the TUI has install and Discover panels, Ed25519 signature/
  publisher verification (`require_signature`), and a local or bounded HTTPS
  market with digest-verified updates/rollback. Dynamic publisher key discovery
  and in-process Cordis plugins are not implemented.
- Streamable HTTP/SSE and WebSocket transports, OAuth (with step-up scopes
  and token refresh), reconnect / 404 session recovery, `tools/list_changed`
  live tool refresh, `sampling`, `roots`, `elicitation`, prompt commands, and
  on-demand deferred tool loading (`tool_search`) are implemented. Legacy
  pre-Streamable HTTP+SSE transport, MCP server mode, and full resource-template
  UI remain non-goals / deferred.
- Read/network/confidentiality confinement, Low integrity or AppContainer, and
  CPU limits are not implemented. Job memory/process limits and deny ACEs for
  `.aox` and `.git` control paths are implemented; `.aox` is pre-created for a
  workspace-write session and an existing `.git` file is protected.
- Project-defined MCP servers and digest-bound per-server approval are not
  available. A future return of project servers must key approval by canonical
  executable identity plus command/args/cwd/env-name digest and re-prompt on
  change.
- A real third-party MCP package smoke test and independent external audit are
  still open.

## Residual risks

- `workspace-write` pre-creates `.aox` and protects `.aox` plus an existing
  `.git` directory or worktree file with deny-write ACEs. A missing `.git` is
  not created. The ACL changes are standing, like the workspace write grant.
- Job memory and active-process limits are fixed at 1 GiB per process, 2 GiB
  per job, and 32 processes; they are backstops, not a scheduling policy. The
  Job Object still does not cover broker activation through COM, WMI, Task
  Scheduler, or Explorer.
- Exact-value stderr redaction does not catch encoded or transformed secrets.
  Tool output is model-visible and is not a confidentiality boundary.
- Instructions framing reduces tag breakout but does not eliminate prompt
  injection. Policy and approval remain the primary controls.
- Sandbox defaults to read-only. Servers that need `off` or `workspace-write`
  must say so explicitly; status and tool descriptions are the in-product
  warning. The general plugin host has the same default and requires an
  explicit unsandboxed acknowledgement for a grant.
- Plugin install is by reference and re-hashed on every startup. A same-user
  process can race between the digest check and process creation; this does not
  cross the same-user boundary.
- A trusted project config can still steer provider/model and a custom
  `provider.base_url`; a malicious trusted repository could redirect model
  traffic. The trust prompt says project files can steer the agent, and a
  provider/base-url source guard is deferred.
