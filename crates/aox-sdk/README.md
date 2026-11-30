# aox-sdk

`aox-sdk` is AOX's SDK automation adapter: a newline-delimited JSON-RPC 2.0
server over stdio, shaped after the DeepSeek Harness SDK protocol. It is a
separate binary, not an `aox` subcommand.

```sh
aox-sdk [--config PATH] [--trust-project]
```

`--config` loads a specific config file. `--trust-project` trusts only the
process launch directory; `initialize` must use that directory for the grant to
apply. stdout carries protocol frames only; diagnostics go to stderr.

## Protocol

One JSON-RPC 2.0 object per line. Requests with an id receive a response;
malformed lines are ignored; unknown methods return `-32601`; invalid parameters
return `-32602`; handler failures return `-32603`.

| Direction | Method | Shape |
|---|---|---|
| client → server | `initialize` | `{cwd, provider, model, approvalRequests?, userQuestions?, maxTokens?, reasoningEffort?, capabilities?}` → `{serverInfo}` |
| client → server | `session/prompt` | `{sessionId, contentBlocks, timeZone?}` → `{messageId}` |
| client → server | `session/resume` | `{sessionId, permissionMode?, continueInterrupted?}` → `{continuation?}` |
| client → server | `session/wait` | `{sessionId}` → `{}` |
| client → server | `session/working-directory/get` | `{sessionId}` → `{cwd}` |
| client → server | `shutdown` | `{}` |
| server → client | `session.event` | `{sessionId, event}` |
| server → client | `session.status` | `{sessionId, status: "idle" \| "running"}` |
| server → client | `approval/request` | `{sessionId, toolName, callId?, reason?}` → `{outcome}` |
| server → client | `user-questions/request` | `{sessionId, callId, intent, detail?, questions}` → `{answers}` or `{cancelled: true}` |

`session/resume` accepts `continueInterrupted: true` when the reopened
log ended an interrupted turn; the response then carries `continuation`,
the durable message id of the queued "Continue from where you left off."
prompt. A balanced session ignores the flag.

`initialize` is required before session calls. `provider` and `model` select the
route for every session; AOX currently supports `mock`, `openai`,
`openai-compatible`, and `anthropic`, and validates the route at initialization.
`maxTokens` overrides the output cap. `reasoningEffort` and `capabilities` are
validated and accepted for wire compatibility but are not applied by AOX.

`session/prompt` queues content blocks and returns the durable identity of the
queued user message. The receipt is not a turn result. Supported blocks are
`{"type":"text","text":...}` and the SDK encoded image
`{"type":"image","data":...,"mimeType":...}`. An image must accompany non-empty
text. `session/wait` joins the core's `when_idle()` instead of polling; it
returns after the root status is idle, queued prompts are drained, pending
subagent tasks have finished, and the session event sequence is stable.
Notifications committed during the wait precede its response. A disposed core
fails the wait once it is no longer available; its `CORE_PANIC`/`CORE_RUNTIME`
notice is available through `session.event` and the status projection. A
per-activity turn-limit stop fails the wait with the `TURN_LIMIT` notice; a
turn that ends with an error stays a `session.event` and does not fail the
wait. The wire status stays `idle`/`running`; `maintenance` and `disposed` are
core-local.

`session.event` forwards each newly committed AOX session event envelope. The
event vocabulary is AOX's `SessionEvent`, not DSH's event types. Historical
events are not replayed. `session.status` reports whole-agent transitions.

## Errors

An application failure returns a JSON-RPC error whose `data` carries
`{"code": "<ErrorCode>", "messageKey": "<fluent-id>", "detail": "<redacted>"}`;
route on `data.code`, never on `error.message`. Malformed protocol frames keep
the numeric JSON-RPC code and raw text without `data`. The closed code set and
its message keys are listed in `docs/errors.md`.

## Session identity

An unknown `sessionId` on `session/prompt` or
`session/working-directory/get` lazily creates a root session. A UUID string is
used directly as the AOX durable session identity; any other name derives a
stable UUIDv5 from the name. This lets `session/resume` work after a process
restart. `session/resume` requires the session to exist, to be a root session,
and to belong to the initialized workspace. A prompt against an id that already
exists on disk but is not open fails; use `session/resume`.

`permissionMode` accepts `default`, `accept_edits`/`acceptEdits`, `plan`,
`bypass_permissions`/`bypassPermissions`, and `dont_ask`/`dontAsk`. It applies
to the opened process session only and is not persisted into the AOX log.

## Approvals

With `approvalRequests: true`, AOX sends a reverse `approval/request` and accepts
only:

- `{"outcome":"allowed-once"}` — run this operation once;
- `{"outcome":"rejected"}` — deny it;
- `{"outcome":"cancelled"}` — abandon it.

Any other response, timeout, client disconnect, or transport failure maps to
unavailable and fails closed. With approval handling disabled, every ask is
rejected. Grants never persist across operations.

## Deliberate limits

- No cancel method or working-directory mutation.
  `session/working-directory/set` returns `-32601`. User questions use the
  `userQuestions` capability and `user-questions/request`; `session/query` and
  subagent notifications are implemented.
- `timeZone` is accepted but not recorded. Images require text. DSH's
  image-only prompts are rejected.
- Session IDs other than UUIDs map through UUIDv5; the original SDK name is
  used only on the wire and in notifications.
- `shutdown` closes every root and exits the process. There is no per-session
  close method.
- The server has no authentication or transport encryption. It is a local
  trusted-controller boundary only.

## Tests

`cargo test -p aox-sdk` covers framing, prompt receipt, event/status delivery,
wait ordering, restart/resume for UUID and arbitrary names, cross-workspace
resume rejection, unsupported methods, prompt validation, session identity
mapping, permission-mode parsing, and strict approval outcomes. Prompt images
and workspace files are admitted into the content-addressed attachment store;
file paths outside the session workspace are rejected.
