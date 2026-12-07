# Observability

Date: 2026-12-04. Status: complete (D1–D8 DONE).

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
| `turn` / `turn.ended` | `ok`, `duration_ms`, reason, error code | no message text (`TurnEndReason::MaxSteps`, `Error`, and `Blocked` end `turn` at `"warn"` with `"ok": false`) |
| `llm.step` | `turn`, `step`, `ttft_ms`, `decode_ms`, `duration_ms` | no prompts or model output |
| `llm.http_response` / `llm.stream_recovery` / `llm.oauth_refresh` | provider, model, status, request_id, retry_after_ms, elapsed_ms, code | adapter-level HTTP/stream/OAuth telemetry via `LlmTelemetryObserver` (redacted, no secrets or prompts) |
| `telemetry.otlp_error` / `telemetry.otlp_truncated` / `telemetry.otlp_dropped` | redacted endpoint, status, error, byte counts | OTLP transport failures and 4 MB batch-cap truncations/drops (`"warn"`) |
| `tool.started` / `tool.finished` | tool name, ok, error code | no arguments or output |
| `tool.call` | `turn`, `step`, `call_id`, `name`, `ok`, `code`, `duration_ms` | no arguments, paths, or output |
| `approval.asked` / `approval.decided` | allowed boolean | no rule text |
| `turn.failed` | error code | no provider message |
| `session.recovered` | interrupted turn, closed tools/approvals/compaction, truncated bytes | no paths or content |
| `cwd.changed` / `cwd.rejected` | inside/trusted/granted booleans or rejection reason | no paths |
| `request.header` | reason, tool count | level `debug`, no prompt text |
| `compaction` / `compaction.started` / `compaction.finished` | `turn`, `ok`, `tokens`, `duration_ms` | no summary text |

Every field passes through `aox_types::redact_value`, so credential-shaped
keys and bearer/private-key material become `[REDACTED]` even if a future
caller adds them. Spans are explicit start/end guards around a core loop and
each turn; `duration_ms` is added automatically.

## Runtime metrics and audit

The core keeps session counters: turns started/completed/failed/aborted
(`turns_failed` includes `TurnEndReason::Error`, `Blocked`, and `MaxSteps`),
steps, tool calls/failures (plus per-tool `tool_metrics` call/failure/duration maps),
approvals, token totals, cache creation/read tokens, token-size histogram,
compactions, errors, the last error code, and observed provider health. Counters
are replayed from the recorded session log when a session is opened, so a
resumed session reports session totals rather than process-local totals.
Provider health is derived from actual responses (`assistant message` or
2xx `AdapterTelemetryEvent::HttpResponse` = reachable, `LLM_ERROR` or 429/5xx
adapter responses = error/failed); there is no background network probe.
`CoreLlmTelemetryObserver` implements `aox_llm::LlmTelemetryObserver` on
`OpenAiAdapter` and `AnthropicAdapter`, forwarding `HttpResponse`,
`StreamRecovery`, and `OAuthRefresh` events to `Metrics`, `TraceSink`, and all
attached `TelemetrySink`s.

The cost estimate multiplies usage by advisory per-million prices for catalog
models and is reported only when the model has a price (`mock` does not). The
provider invoice remains authoritative. Cache-break counts and attributed causes
come from `CacheBreakTracker` and recorded request headers: added/removed/changed
tool schemas, stable system-prefix digests and boundary shifts, model/provider/
effort/parameter switches, TTL/prefix evictions, retry, or compaction. A cache
break is a diagnostic fact, not a provider error.

Policy decisions across rule matches, plan mode, self-checks, safety checks,
mode transitions, and Auto-mode risk assessments record `PolicyDecided` with
`call_id`, `turn`, `step`, and `source` identity; `PolicyAuditProjection` folds a
bounded 128-entry decision ledger and per-source breakdown (`entries`,
`by_source`). Full per-step request envelopes (`request_log`) and compaction
summary envelopes (`compaction_request`) are gated behind opt-in
`AOX_LOG_REQUESTS` / `AgentConfig.log_requests`, while content-addressed
`request_system` entries avoid repeating unchanged system prompts. Cross-session
queries (`SessionQuery` and SDK `sessions/query`) filter by text, cwd, model,
provider, title, tool, time range (`since_ms`/`until_ms`), origin, and errors.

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

Runtime metrics include LLM wall time, TTFT (`ttft_ms`, `ttft_samples`,
`last_ttft_ms`), decode duration (`decode_ms`, `last_decode_ms` via
`llm_timing`), tool wall time (`tool_ms` and per-tool totals), completed-turn
wall time, and a timed-turn count, derived from session timestamps and stream
timings. They also carry the latest assistant total-token count, the latest
request's context window, the resulting occupancy percentage, and an
input/output/cache-read/cache-creation breakdown. The F3 diagnostics panel
renders latency, cache breaks, and occupancy inline with runtime rows.

## Telemetry sink

`TelemetryProvider` / `DefaultTelemetryProvider` (`RuntimeProviders::telemetry`)
and `TelemetrySink` form the optional copy-consumer seam. `JsonlTelemetry`
appends one redacted JSON object per committed `SessionEvent`; `OtlpTelemetry`
batches redacted events with `service.name` and `telemetry.sdk.language`
attributes into OTLP/HTTP JSON logs (`OtlpConfig`, `AOX_OTLP_ENDPOINT`,
`AOX_OTLP_HEADERS`, `AOX_OTLP_BATCH_SIZE`, `AOX_OTLP_FLUSH_MS`,
`AOX_OTLP_RETRIES`), falls back to a dedicated `aox-otlp` worker thread outside a
Tokio runtime (such as the TUI main thread), retries transient 429/5xx failures,
enforces a 4 MB (`MAX_OTLP_BATCH_BYTES = 4_000_000`) JSON payload cap per POST
batch (splitting oversized batches and truncating/dropping oversized records),
surfaces HTTP/transport failures via `last_error()` / `failed_batches()` and
`telemetry.otlp_error` trace events, and supports bounded `flush()` plus
synchronous drain and worker-thread join on `shutdown()` (`CoreHandle::shutdown()`).
The session log remains the source of truth: a sink cannot mutate it, and a
full queue drops records rather than blocking.
