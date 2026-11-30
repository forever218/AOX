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
  but cannot add allow rules, set bypass/accept-edits mode, define or enable
  MCP servers, or interpolate arbitrary parent environment variables. Deny
  lists are unioned across user, project, and flag sources.
- Persisted `AllowedAlways` rules are replayed only for a trusted workspace;
  rules from a workspace-local log opened from an untrusted launch directory
  are not installed.
- Tool calls are deny-first; `ask` decisions require an explicit approval unless
  a session or policy rule allows them. Git commands require approval.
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
- The approval modal accepts single-keystroke decisions and intentionally omits
  the reference typing-idle gate (D-14); a keystroke already in flight can
  approve an action.
- MCP servers are trusted executables from user config, an explicit `--config`,
  or an ACP/SDK controller. Project definitions are rejected even after trust.
  Servers receive an allowlisted environment plus explicit config values, and
  their process tree is terminated on shutdown. MCP tools require approval by
  default; server annotations are ignored and instructions/output are
  untrusted data that can contain prompt injection.
- MCP restricted-token sandboxing defaults to `read-only`; `off` is an explicit
  opt-out and `workspace-write` also grants the workspace. A workspace-write
  session pre-creates `.aox` and adds deny-write ACEs to `.aox` and an existing
  `.git` directory or worktree file. The helper forwards stdio directly under a
  restricted token and a memory/process-limited kill-on-close Job Object. The
  spawn policy carries the session id and shares the shell's read/network
  fail-closed rules. It is write confinement only: reads, network, same-user
  IPC, and malicious same-user code are not contained. Missing helpers, batch
  launchers, non-.exe commands, and cwd escapes fail closed with no unsandboxed
  fallback. A running server is pinned to its startup workspace: later working
  directory or additional-root changes do not re-confine it, and proxied tool
  calls inherit only the server process boundary plus name policy and approval.
  The helper is trusted at the same level as `aox.exe`.
- Explicitly unconfined surfaces: command hooks (trusted user configuration,
  full environment, AOX launch directory), LSP servers (trusted executables,
  inherited environment), the git-status prompt probe, MCP HTTP/WebSocket
  transports, and tool bodies executed inside an MCP server. They are outside
  the sandbox seam and must not be described as write-confined.
- Plugins are user-level, data-only manifests backed by an MCP process. The
  registry is strict and fail-closed; installation is disabled by default,
  enablement requires a grant no broader than the manifest, and every load
  re-hashes the canonical manifest, executable, and bounded tree. Install is by
  reference, so a same-user process can race the digest check and process
  creation; signatures, marketplace trust, and a TUI installer are not
  implemented. `aox-api` loads only enabled plugins for every frontend; project
  configuration cannot install, enable, or grant one.
- File-tool path policy canonicalizes the existing prefix, so a symlink or
  junction that resolves outside the workspace becomes an ask, and a resolved
  target under `.aox`/`.git` becomes deny or protected. The canonicalize-then-open
  sequence is still TOCTOU: a same-user process can swap a path between the
  policy check and the tool's open. There is no handle-based path traversal or
  `O_NOFOLLOW` equivalent on Windows, so the boundary assumes the workspace
  owner is not adversarial toward themself.
- MCP uses local stdio only. HTTP/SSE, OAuth, reconnect, and remote servers are
  not implemented.
- `aox-acp` is a local stdio ACP controller with no authentication. Any local
  process that can spawn it and speak its stdin is trusted. Do not expose it on
  a network. Project configuration is loaded only for a trusted directory;
  `--trust-project` trusts only the process directory. ACP-supplied MCP servers
  must use absolute stdio commands. Prompt images and session configuration
  options are rejected. stdout carries only protocol frames.
- `aox-sdk` is a local stdio SDK controller with no authentication. Any local
  process that can spawn it and speak its stdin is trusted. Do not expose it on
  a network. `initialize` selects the provider/model and session workspace;
  project configuration still loads only for a trusted directory, and
  `--trust-project` trusts only the process directory. With `approvalRequests`
  off, every ask fails closed as rejected; with it on, only an allowed-once
  response permits an operation. Resumed sessions must belong to the
  initialized workspace. Images require non-empty text; a working-directory
  change follows the same inside-project and durable-trust rules as the TUI
  (`session/working-directory/set` with an explicit `trust` flag); stdout
  carries only protocol frames.
- Linux and macOS shell backends are not implemented; shell fails closed there.
- P6 GUI, remote sessions, cross-process teammates, and a TUI plugin installer
  are not part of the current Windows-only build. MCP stdio, the data-only
  plugin host, the deterministic Auto classifier, and the ACP/SDK automation
  adapters are implemented with the trust and residual risks above.

## Review status

The local quality gates are `cargo fmt --all --check`, clippy with warnings
denied, the workspace test suite, rustdoc with warnings denied, and the
benchmark regression check. An internal adversarial review was completed on
2026-11-26; its findings, fixes, and residual risks are recorded in
[`docs/security-review-2026-11-26.md`](docs/security-review-2026-11-26.md).
An independent external security audit has not been completed; P7-05 remains
open. The P8 MCP, ACP, and SDK adapters were added after that review and are
covered by local tests, not by a separate external audit. The P8-05 plugin
model is in [`docs/p8-plugin-security.md`](docs/p8-plugin-security.md); the P8
MCP baseline has a separate model in
[`docs/p8-mcp-security.md`](docs/p8-mcp-security.md); it covers trust, policy,
environment, protocol, and process-tree invariants plus residual unsandboxed
server risk.
