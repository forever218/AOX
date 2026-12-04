# Security Policy

AOX is a local coding agent. Treat its session logs, approval previews, and
provider credentials as sensitive.

## Reporting

Do not open a public issue for a suspected vulnerability. Report it privately to
the maintainers with reproduction steps, affected version, and impact. Do not
include live API keys or private session logs in the report.

## Trust boundaries

- Project instructions, rules, memory, and project `.aox/config.toml` are
  loaded only after an explicit workspace trust grant. Untrusted runs use user,
  flag, and environment configuration only.
- Project configuration can add deny rules and steer non-capability settings,
  but cannot add allow rules, relax the permission mode (Auto, accept-edits, or
  bypass), define or enable MCP servers, define hooks, LSP servers, ACP subagent
  commands, or a plugin market, install or grant plugins, or interpolate
  arbitrary parent environment variables. Deny lists are unioned across user,
  project, and flag sources. Hook-rewritten tool input is re-evaluated by the
  policy engine before the call can run. A managed policy can lock Auto or
  Bypass (`[modes] allow_auto = false` or `allow_bypass = false`); configuration,
  resume, reload, settings, SDK, and ACP cannot enter a locked mode, and
  managed ask rules still apply in bypass.
- Persisted `AllowedAlways` rules are replayed only for a trusted workspace;
  rules from a workspace-local log opened from an untrusted launch directory
  are not installed.
- Permission policy is deny-first: deny rules, protected paths, plan mode,
  self-checks, content rules, and safety checks run before any allow. `auto` is
  the V2 default: it allows ordinary workspace-bounded calls, asks for
  open-world or unknown destructive tools, and runs a deterministic gray-zone
  classifier. Three consecutive or twenty total auto denials switch the session
  to asking. Auto is not bypass. `default` is the explicit manual mode;
  `[permissions.auto] enabled = false` or `AOX_AUTO_MODE=off` forces manual
  mode. `accept_edits` and `bypass_permissions` are explicit user-selected
  relaxations, and `dont_ask` converts asks to denials. `AllowedOnce` is the
  only approving outcome; every approval and every gray-zone decision
  writes audit events. Git commands require approval.
- Approving keys are ignored for a configurable arming window
  (`ui.approval_arming_ms`, default 750 ms); deny keys and cancellation are
  immediate, and repeated key events never approve. Selecting bypass
  permissions requires a second confirmation.
- `header.cwd` is the immutable project origin for trust, project rules,
  project instructions, session storage, MCP approval history, LSP startup,
  skills, and memory. The live working directory is a durable session value
  (`WorkingDirectoryChanged`); file tools, shell, the sandbox write root,
  context providers, and newly spawned subagents follow it. A move outside the
  origin requires durable trust (`/cd --trust`, `set_working_directory_trusted`,
  or the SDK/ACP `trust` flag) and is refused otherwise. A change never calls
  process-wide `chdir`; relative paths resolve against the live directory.
- The JSONL session log is the source of truth and can contain model-visible
  conversation content in clear text. Redaction applies to diagnostics, errors,
  request headers, non-conversation events (including approval decision rules),
  and subagent notifications, not to the model-visible log. `AoxError.detail`
  is redacted in constructors and on deserialization, its source is never
  serialized or Debug-printed, and the TUI error-details overlay (F6) shows
  only the redacted detail. A core panic is re-reported as a redacted `CORE_PANIC` notice, but the
  process panic hook still writes the raw payload to stderr before that guard
  runs; captured stderr is not secret-free.
- Streaming tool admission never bypasses approval: only read-only
  concurrency-safe calls whose hooks and deny-first policy already allow without
  a prompt start before the response ends, in tool-use order so an interleaved
  provider cannot cross an earlier barrier. Approval requests are deferred
  until the stream completes.
  Tool progress is ephemeral, redacted, length-capped, and never session
  content; a failed or truncated stream closes early calls with a non-surface
  unknown-outcome result.
- Secrets are referenced, not stored in configuration. `${credential:NAME}`
  placeholders in provider headers, MCP/LSP/ACP environment and header values,
  and OAuth client-secret variables resolve from the stored value first, then
  the process environment, then `<workspace>/.env`, then
  `<home>/.config/aox/.env`; a missing, empty, or malformed reference fails the
  whole value closed. `~/.config/aox/credentials.bin` is DPAPI-encrypted at
  user scope with application entropy on Windows; other platforms use an
  owner-only file and therefore have weaker at-rest protection. The store
  re-reads on every operation, takes an exclusive sidecar lock for writes, and
  replaces the file atomically. Diagnostics expose presence, source, and a
  masked preview only; values, records, errors, and exports are redacted.
- The Windows shell sandbox is partial and per call. A `SandboxExecutionPolicy`
  carries the mode, the canonical workspace, the additional roots the session
  was explicitly granted, the session id, and the requested read and network
  dimensions. The workspace, roots, and a private temp directory named for the
  session are write-restricted, and the process tree is owned by a Job Object,
  but reads, network, and same-user IPC are unconfined; enforcement is reported
  as `Partial` with those dimensions listed as unenforced. A policy that
  requests network denial or workspace-only reads fails closed with no
  unsandboxed fallback. Workspace and root ACL grants are standing. Additional
  roots outside the project origin require durable trust and are never granted
  implicitly.
  A standard user cannot set the Low mandatory-integrity label. The helper
  launches the absolute System32 PowerShell path and does not search the
  workspace for the executable. Shell children receive an allowlisted
  environment, not the full user environment. A workspace-write sandbox refuses
  to start when `aox.exe` or the helper lives inside the workspace, because the
  child could otherwise replace the binary that later runs with user authority.
  A denial is inferred from the backend's stderr dialect (`Access is denied`,
  `UnauthorizedAccessException`, `0x80070005`) only after structured
  runner-failure rules; a successful command is never reclassified, and a
  runner failure requires a matching exit code plus the helper prefix on one
  stderr line.
- MCP servers are trusted code from user config, an explicit `--config`, or an
  ACP controller. Project definitions are rejected even after trust. A
  configured stdio or HTTP server does not start until its authority digest is
  approved for the workspace; the approval file stores only digests, and a
  change to the command, URL, args, environment, headers, cwd, sandbox, enabled
  surfaces, or OAuth options invalidates it. Plugin-provided servers are bound
  by the plugin install digest and grant instead. Stdio servers receive an
  allowlisted environment plus explicit config values. Tool annotations may
  only widen safe capabilities: `readOnlyHint` marks a tool read-only and
  `idempotentHint` makes that read-only tool concurrency-safe; destructive and
  open-world hints never lower the conservative defaults. MCP tools are
  open-world and require approval unless a rule allows them. Server
  instructions and tool output are untrusted data that can contain prompt
  injection. The browser preset is an explicit opt-in that launches a pinned
  Playwright or Chrome DevTools server through `npx`, disables MCP sandboxing
  for that server, and remains outside the workspace sandbox.
- MCP restricted-token sandboxing applies to stdio servers and defaults to
  `read-only`; `off` is an explicit opt-out and `workspace-write` also grants
  the workspace. A workspace-write session pre-creates `.aox` and adds
  deny-write ACEs to `.aox` and an existing `.git` directory or worktree file.
  The helper forwards stdio directly under a restricted token and a
  memory/process-limited kill-on-close Job Object. The spawn policy carries the
  session id and shares the shell's read/network fail-closed rules. It is write
  confinement only: reads, network, same-user IPC, and malicious same-user code
  are not contained. Missing helpers, batch launchers, non-.exe commands, and
  cwd escapes fail closed with no unsandboxed fallback; the browser preset is
  the only built-in exception and must be selected explicitly. A running server
  is pinned to its startup workspace: later working directory or
  additional-root changes do not re-confine it, and proxied tool calls inherit
  only the server process boundary plus name policy and approval. The helper is
  trusted at the same level as `aox.exe`. HTTP and WebSocket servers are remote
  processes and are not sandboxed; the client enforces URL, transport, header,
  redirect, and body-size rules only.
- Explicitly unconfined surfaces: command hooks (trusted user configuration,
  full environment, AOX launch directory), LSP servers (trusted executables,
  inherited environment), the git-status prompt probe, MCP HTTP/WebSocket
  transports, the OAuth loopback callback and any user-opened authorization
  page, and tool bodies executed inside an MCP server. They are outside the sandbox seam and must not be
  described as write-confined. HTTP hooks are additionally restricted to
  http(s) and refuse loopback, private, link-local, unspecified, and multicast
  targets unless the hook sets `allow_private`; redirects are not followed.
- `[web]` is opt-in. `web_fetch` and `web_search` reject non-http(s) and
  private/link-local URLs, revalidate redirects, cap response bodies, and use
  only the configured search endpoint and environment-named key. A DNS name
  that resolves to a private address is not detected before the connection,
  so the tools remain open-world and require approval under the policy engine.
- Plugins are user-level, data-only manifests backed by an MCP process. The
  registry is strict and fail-closed; a newly installed plugin stays disabled,
  enablement requires a grant no broader than the manifest, and every load
  re-hashes the canonical manifest, executable, and bounded tree. Install is by
  reference, so a same-user process can race the digest check and process
  creation. The TUI `/plugin` panel installs a local manifest path and toggles
  lifecycle; `/discover` installs exact versions from a configured local
  market index with rollback and orphan collection. There is no remote registry,
  signature verification, or marketplace trust; index metadata and install
  directories are only as trustworthy as the local index. `aox-api` loads only
  enabled plugins for every frontend; project configuration cannot install,
  enable, or grant one.
- File-tool path policy canonicalizes the existing prefix, so a symlink or
  junction that resolves outside the workspace becomes an ask, and a resolved
  target under `.aox`/`.git` becomes deny or protected. The canonicalize-then-open
  sequence is still TOCTOU: a same-user process can swap a path between the
  policy check and the tool's open. There is no handle-based path traversal or
  `O_NOFOLLOW` equivalent on Windows, so the boundary assumes the workspace
  owner is not adversarial toward themself.
- MCP transports are local stdio, Streamable HTTP, and WebSocket. HTTP uses
  POST JSON-RPC with JSON or SSE responses, `Mcp-Session-Id` replay, bounded
  bodies, disabled redirects, rejected URL credentials, and optional bearer
  tokens from a named environment variable or `${credential:...}`. WebSocket
  uses `ws://`/`wss://` with one JSON-RPC message per frame. HTTP servers may
  use OAuth: protected-resource and authorization-server metadata discovery,
  dynamic client registration, PKCE S256 with a loopback callback, refresh, and
  `insufficient_scope` step-up; grants live in the credential store.
  `elicitation/create` form fields and URL prompts are answered through the
  host question gate, and a URL mode asks before an external page is used.
  SSE-only servers are not supported. Safe initialize/list requests retry with backoff,
  tool calls never retry, and `tools/list_changed` rebuilds the tool snapshot.
  HTTP/WebSocket and OAuth traffic leave the machine; there is no remote
  session relay, and these transports are outside the Windows sandbox.
- `aox-acp` is a local stdio ACP v1 controller with no authentication. Any local
  process that can spawn it and speak its stdin is trusted. Do not expose it on
  a network. It advertises `loadSession` and implements `session/load`,
  `session/list`, `session/resume`, `session/close`, image and
  embedded-context prompts, permission modes through
  `session/set_mode`/`session/set_config_option`, the
  `session/set_working_directory` extension, and the
  `session/request_user_question` extension; audio and SSE-only MCP are not
  advertised. ACP-supplied MCP servers may use an absolute stdio command or a
  Streamable HTTP URL with headers; both pass the shared MCP config validation.
  Project configuration is loaded only for a trusted directory;
  `--trust-project` trusts only the process directory. stdout carries only
  protocol frames.
- `aox-sdk` is a local stdio SDK controller with no authentication. Any local
  process that can spawn it and speak its stdin is trusted. Do not expose it on
  a network. `initialize` selects the provider/model and session workspace;
  project configuration still loads only for a trusted directory, and
  `--trust-project` trusts only the process directory. With `approvalRequests`
  off, every ask fails closed as rejected; with it on, only an allowed-once
  response permits an operation. Resumed sessions must belong to the
  initialized workspace. `session/working-directory/set` follows the same
  inside-project and durable-trust rules as the TUI and takes an explicit
  `trust` flag. The adapter also exposes `session/query`, the SDK-safe
  `commands/list`/`commands/dispatch`/`commands/reload` surface (plan, goal,
  compact, and cancel execute without a model turn; prompt and skill commands
  are submitted as user messages), opt-in `userQuestions` and `hostHooks`
  reverse requests, and plugin reloads that re-read the registry without an
  approval prompt. A host-hook timeout or closed client fails the hook closed.
  Images require non-empty text; stdout carries only protocol frames.
- Linux and macOS shell backends are not implemented; shell fails closed there.
  The credential store relies on an owner-only file on those platforms, and
  release artifacts remain Windows-only.
- P6 GUI and the remote session relay are not part of the current Windows-only
  product. Subagents run in-process, through the local ACP provider, or share
  the local file-locked team board; there is no remote teammate service. MCP
  stdio/HTTP/WebSocket, the data-only plugin host with
  a local market index and TUI panels, the deterministic Auto classifier,
  profiles, and the ACP/SDK automation adapters are implemented with the trust
  and residual risks above. Plugin signatures, a remote registry, and an
  independent external audit are not implemented.

## Review status

The local quality gates are `cargo fmt --all --check`, clippy with warnings
denied, the workspace test suite, rustdoc with warnings denied, and the
benchmark regression check. An internal adversarial review was completed on
2026-11-26; its findings, fixes, and residual risks are recorded in
[`docs/security-review-2026-11-26.md`](docs/security-review-2026-11-26.md).
An independent external security audit has not been completed; P7-05 remains
open. The P8 MCP, ACP, and SDK adapters were added after that review. V2 then
added HTTP/WebSocket/OAuth/elicitation MCP, the DPAPI credential store, durable
working-directory changes, ACP loadSession and working-directory set, SDK
commands and host hooks, user questions in both adapters, profiles, and the
browser preset; the V2 items in
[`docs/v2-task-list.md`](docs/v2-task-list.md) record their local test coverage,
and none of them has a separate external audit. The P8-05 plugin model is in
[`docs/p8-plugin-security.md`](docs/p8-plugin-security.md); the P8 MCP baseline
has a separate model in [`docs/p8-mcp-security.md`](docs/p8-mcp-security.md);
it covers trust, policy, environment, protocol, and process-tree invariants
plus residual unsandboxed server risk. `scripts/check-doc-claims.ps1` is the
documentation-truth gate; it checks claims against source symbols and does not
prove runtime behavior.
