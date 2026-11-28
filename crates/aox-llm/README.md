# aox-llm

Provider-neutral request, stream-chunk, assembler, idle-collection, and error
contracts. `StreamChunk::Heartbeat` marks transport activity with no model
content so idle collection can tell a live connection from a stalled model.
Provider crates implement `LlmAdapter`; the agent owns retries and durable
attempt records.
