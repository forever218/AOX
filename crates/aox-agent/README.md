# aox-agent

Turn/step agent loop with inbox/steering, durable attempts, retries with
`Retry-After`, fallback models, an idle watchdog, tool orchestration, usage
anchoring, and baseline auto/reactive compaction. Every step close appends an
`ABORTED` result for a tool call left unresolved by cancellation, keeping
provider tool histories paired; interrupted responses record only visible text.
Compaction summaries start from the latest answered model and use the same
fallback policy as foreground requests, and failed compactions keep the usage
anchor. It depends only on block traits and the session
log, never on a frontend.
