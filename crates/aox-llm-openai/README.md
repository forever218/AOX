# aox-llm-openai

OpenAI-compatible chat-completions adapter. `OpenAiConfig` carries the API key,
base URL (default `https://api.openai.com/v1`), and optional organization. The
adapter sends `stream: true` with usage reporting, maps text, reasoning content,
tool-call deltas, usage, and finish reasons into `aox-llm` chunks, and maps HTTP
or in-band errors to the closed `LlmError` classes with `Retry-After`. Contentless chunks become heartbeats, and `insufficient_quota`
is a terminal `QUOTA_EXHAUSTED` error rather than a retryable rate limit.
