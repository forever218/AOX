# aox-acp

ACP v1 automation server for AOX, exposed as the separate `aox-acp` binary. It
speaks newline-delimited JSON-RPC 2.0 over stdio and drives the same
`aox-api` core as the TUI. It is not a subcommand of `aox`; a controller starts
it directly.

## Supported surface

- `initialize`, `authenticate`
- `session/new` with an absolute `cwd` and optional stdio `mcpServers`
- `session/list`, `session/resume` (with `continueInterrupted?: boolean`
  returning an optional `continuation` message id), `session/close`
- `session/prompt` with text and resource-link prompt blocks
- `session/cancel` and `$/cancel_request`
- `session/update` notifications: committed assistant messages and reasoning,
  generic tool call lifecycle
- `session/request_permission` with allow-once, always-allow, and reject
  options
- `session/request_user_question` (AOX extension): `{sessionId, toolCallId,
  intent, detail?, questions}` → `{answers}` or `{cancelled: true}`; a client
  that does not implement it resolves the question as unavailable

Each session permits one prompt in flight. Updates are serialized per session;
the pump sends committed messages and tool-card transitions, not raw provider
deltas. `session/new` returns the AOX session id and starts the core with the
workspace and configuration loaded for the requested directory.

## Errors

An application failure returns a JSON-RPC error whose `data` carries
`{"code": "<ErrorCode>", "messageKey": "<fluent-id>", "detail": "<redacted>"}`;
route on `data.code`, never on `error.message`. Malformed protocol frames keep
the numeric JSON-RPC code and raw text without `data`. The closed code set and
its message keys are listed in `docs/errors.md`.

## Trust and limits

- The ACP controller is trusted and local. There is no authentication; never
  expose this server on a network.
- `--config` and user configuration are trusted. Project `.aox/config.toml` is
  loaded only when the requested directory is trusted, either from the persisted
  trust store or because `--trust-project` names the process directory.
- ACP-supplied MCP servers must use an absolute command. They are validated and
  started as trusted processes; HTTP/SSE MCP transports are rejected. The
  optional `sandbox` field defaults to `read-only` and accepts `off`,
  `read-only`, or `workspace-write`; sandboxed servers require an absolute
  native `.exe` and the `aox-sandbox-win` helper. There is no unsandboxed
  fallback.
- Prompt images and resource links are accepted; audio and unsupported blocks
  fail the prompt request.
- `session/set_config_option` applies a permission mode at runtime. The
  provider/model route remains the AOX configuration for the session.
- stdout carries only JSON-RPC frames. Diagnostics go to stderr.

## Build and run

```sh
cargo build --workspace --release
target/release/aox-acp.exe --config E:/work/aox.toml
```

The ACP client sends `initialize` first, then `session/new`/`session/resume`,
`session/prompt`, and `session/close`. Tests in `tests/acp.rs` spawn the binary
with a mock provider and cover prompt/update delivery, session listing, resume,
close, unknown sessions, unsupported image prompts, and relative MCP command
rejection. Prompt images and workspace files are stored as content-addressed
references; a file URI outside the session workspace is rejected.
