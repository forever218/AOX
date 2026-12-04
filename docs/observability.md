# Observability

Date: 2026-11-28. Status: implemented for the Windows v1 TUI.

AOX records runtime diagnostics without changing the session log or exposing
prompt, tool, and credential content. The session JSONL remains the source of
truth; metrics and traces are auxiliary views.

## JSONL trace

Set `AOX_DIAGNOSTICS_FILE` to enable tracing. A relative path is resolved under
the session directory; an absolute path is used as written. If the file cannot
be opened, tracing is disabled and the session continues.
`AOX_DIAGNOSTICS_LEVEL` sets the minimum level (`error`, `warn`, `info`,
`debug`, `trace`; default `info`). The file rotates at 8 MiB to `<name>.1`.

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
| `session.recovered` | interrupted turn, closed tools/approvals/compaction, truncated bytes | no paths or content |
| `cwd.changed` / `cwd.rejected` | inside/trusted/granted booleans or rejection reason | no paths |
| `request.header` | reason, tool count | level `debug`, no prompt text |
| `compaction.started` / `compaction.finished` | turn, ok, tokens | no summary text |

Every field passes through `aox_types::redact_value`, so credential-shaped
keys and bearer/private-key material become `[REDACTED]` even if a future
caller adds them. Spans are explicit start/end guards around a core loop and
each turn; `duration_ms` is added automatically.

## Runtime metrics

The core keeps session counters: turns started/completed, steps, tool
calls/failures, approvals, token totals, cache creation/read tokens, token-size
histogram, compactions, errors, the last error code, and observed provider
health. Counters are replayed from the recorded session log when a session is
opened, so a resumed session reports session totals rather than process-local
totals. Provider health is derived from actual responses (`assistant message` =
reachable, `LLM_ERROR` = failed); there is no background network probe.

The cost estimate multiplies usage by advisory per-million prices for catalog
models and is reported only when the model has a price (`mock` does not). The
provider invoice remains authoritative. Cache-break counts and their reasons
come from recorded request headers: tools changed, system prefix changed,
parameters/model changed, retry, or compaction. A cache break is a diagnostic
fact, not a provider error.

Automatic policy decisions are counted separately from approval prompts:
allow, review, and deny counts in Auto mode. The F3 diagnostics panel also
shows the policy-audit projection with the same three buckets.

## Diagnostics and export

The TUI diagnostics panel (F3) shows:

- version, session, workspace, permission mode, sandbox mode and availability;
- provider/model and observed provider health;
- credential presence and the configured environment-variable *name* (never
  its value);
- runtime counters, estimated cost, cache write/read, token-size histogram,
  cache-break count and last reason, automatic decision counts;
- disk free space, locale, queue, trust, recovery;
- managed-policy origin/rules, MCP/plugin errors, trace path, last turn/error.

Press `x` to write a redacted JSON export to
`<session-dir>/diagnostics-export.json`. The export contains the diagnostics
view, metrics, trace path, version, OS, architecture, and build profile.
Credential-shaped values and URL userinfo are redacted, but local paths and
session identifiers remain because they are needed to diagnose a report.
Review an export before sharing it.

## Limits

- The trace rotates once at 8 MiB; there is no multi-file retention policy.
  OTLP export is opt-in through `AOX_OTLP_ENDPOINT` and has no durable outbox
  or delivery acknowledgement.
- Cost uses a static advisory price table; unknown or private models report no
  cost, and provider discounts or price changes are not reflected.
- Metrics are reconstructed from the session log at open; live metrics cover
  this process only until the next reopen.
- Provider reachability is observed, not actively probed.
- The trace records event metadata only; reproducing a model/tool failure may
  still require the session log and provider request IDs.

## Latency and context pressure

Runtime metrics now include LLM wall time, tool wall time, completed-turn wall
time, and a timed-turn count, derived from the timestamps of `StepStart`,
`AssistantMessage`, `ToolStarted`, `ToolResult`, `TurnStart`, and `TurnEnd`.
They also carry the latest assistant total-token count, the latest request's
context window, the resulting occupancy percentage, and an input/output/
cache-read/cache-creation breakdown. The F3 diagnostics panel renders the
latency and occupancy inline with the runtime and usage rows.

## Telemetry sink

`TelemetrySink` is the optional copy-consumer seam. `JsonlTelemetry` appends one
redacted JSON object per committed `SessionEvent`; `OtlpTelemetry` maps the
same events to OTLP/HTTP JSON logs when `AOX_OTLP_ENDPOINT` is set (headers in
`AOX_OTLP_HEADERS`). Both use a bounded or streamed local path;
`CoreHandle::with_telemetry_sink` subscribes a sink to the core event stream.
The session log remains the source of truth: a sink cannot mutate it, and a
slow or failed sink does not block a turn. There is no durable outbox or
delivery acknowledgement; a full OTLP queue drops records.
