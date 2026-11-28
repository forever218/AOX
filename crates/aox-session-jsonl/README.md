# aox-session-jsonl

JSONL session persistence, locking, crash recovery, session summaries
(list/fork/prune with an age cutoff), versioned format generations
(`events.jsonl` for v1, `events.vN.jsonl` for later versions), adjacent
migration modules that publish a new generation without rewriting the source,
and a recovery report covering interrupted turns, aborted tool calls, closed
approvals, interrupted compactions, and discarded tail bytes.
