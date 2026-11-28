# Observability

Date: 2026-11-28. Status: implemented for the Windows v1 TUI.

AOX records runtime diagnostics without changing the session log or exposing
prompt, tool, and credential content. The session JSONL remains the source of
truth; metrics and traces are auxiliary views.

## JSONL trace

Set `AOX_DIAGNOSTICS_FILE` to enable tracing. A relative path is resolved under
the session directory; an absolute path is used as written. If the file cannot
be opened, tracing is disabled and the session continues.

Each line is one JSON object:

```json
{"ts":1795858000000,"level":"info","event":"tool.finished","fields":{"ok":true,"code":"","duration_ms":12}}
```

Recorded events:

| Event | Fields | Content |
|---|---|---|
| `core.start` / `core.loop` | `session`, `duration_ms` | no paths or prompts |
| `turn` / `turn.ended` | `ok`, `duration_ms`, reason, error code | no message text |
| `tool.started` / `tool.finished` | tool name, ok, error code | no arguments or output |
| `approval.asked` / `approval.decided` | allowed boolean | no rule text |
| `turn.failed` | error code | no provider message |

Every field passes through `aox_types::redact_value`, so credential-shaped
keys and bearer/private-key material become `[REDACTED]` even if a future
caller adds them. Spans are explicit start/end guards around a core loop and
each turn; `duration_ms` is added automatically.

## Runtime metrics

The core keeps process-local counters: turns started/completed, steps, tool
calls/failures, approvals, token totals, compactions, errors, the last error
code, and observed provider health. Provider health is derived from actual
responses (`assistant message` = reachable, `LLM_ERROR` = failed); there is no
background network probe.

## Diagnostics and export

The TUI diagnostics panel (F3) shows:

- version, session, workspace, permission mode, sandbox mode and availability;
- provider/model and observed provider health;
- credential presence and the configured environment-variable *name* (never
  its value);
- runtime counters, disk free space, locale, queue, trust, recovery;
- managed-policy origin/rules, MCP/plugin errors, trace path, last turn/error.

Press `x` to write a redacted JSON export to
`<session-dir>/diagnostics-export.json`. The export contains the diagnostics
view, metrics, trace path, version, OS, architecture, and build profile.
Credential-shaped values and URL userinfo are redacted, but local paths and
session identifiers remain because they are needed to diagnose a report.
Review an export before sharing it.

## Limits

- No OpenTelemetry/remote collector, log rotation, or retention policy exists;
  the trace file grows while enabled.
- Metrics start when the process opens a session and are not reconstructed from
  history.
- Provider reachability is observed, not actively probed.
- The trace records event metadata only; reproducing a model/tool failure may
  still require the session log and provider request IDs.
