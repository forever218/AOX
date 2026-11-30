# aox-tools

Tool contracts, registry, pipeline, scheduler, and spill

## Progress

Tools may call `ToolContext::report_progress` from any execution path. The text
is redacted before observers see it, carries the call id and tool name, and is
delivered as an ephemeral host event; it never enters the session log.

## Scheduling

`ToolScheduler` runs consecutive concurrency-safe calls in a bounded rolling
pool and treats every non-safe call as a serial barrier. A shell failure skips
later shell calls in the batch while other tools continue. The agent may start
the leading read-only concurrency-safe run while a model response is still streaming; the
same permit pool bounds both that run and the post-stream batch.
