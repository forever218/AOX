# Internal Security Review 2026-11-28

Scope: MCP WebSocket/HTTP transports, ACP session updates, and diagnostics
trace/metrics. Reviewer: an independent review agent with read-only access; this
is **not** the external audit required by F6-07.

## Findings and disposition

| # | Severity | Finding | Disposition |
|---|---|---|---|
| 1 | High | HTTP `bounded_text` buffered the entire body before checking the 16 MiB/8 KiB limit. | Fixed: stream `Response::chunk()` and abort before appending beyond the limit; oversized-body regression test. |
| 2 | High | GET SSE buffer checked only one chunk, accepted `\n\n` only, and used an unbounded queue; `list_changed` could flood rebuilds. | Fixed: pending-byte cap, `\n\n`/`\r\n\r\n`/`\r\r` separators, bounded queue with backpressure, coalesced refresh queue; CRLF/bound test. |
| 3 | Medium | ACP exposed `aox.context.*` and other plugin context as `agent_message_chunk`. | Fixed: only `aox.subagent` plugin messages are emitted; internal context is suppressed and tested. |
| 4 | Medium | WebSocket send had no timeout; a peer with a zero window could pin the connection task and fill the command queue. | Fixed: bounded send/pong/close and bounded command-queue sends. |
| 5 | Medium | ACP inbound `read_until` allocated an unbounded line before the 16 MiB check. | Fixed: incremental `fill_buf`/`consume` read with an immediate limit. |
| 6 | Low | Bearer tokens and sensitive headers could be sent over plaintext HTTP/WS to non-loopback hosts. | Fixed: `https`/`wss` required for tokens and sensitive headers except loopback; config test. |
| 7 | Low | Trace module documentation implied the redactor prevents prompts/paths, but it only redacts secret-shaped data. | Fixed documentation: current call sites are metadata-only, and new callers must preserve that contract. |

No header/URL injection, authentication bypass, response-ID confusion, or MCP
cross-session state sharing survived review. The reviewer did not find a
remaining high/medium issue after these fixes.

## Limits

This review is not independent of the project in the F6-07 sense. A human
external auditor must still repeat the scope in
[real-world-verification.md](real-world-verification.md); this report does not
close F6-07.
