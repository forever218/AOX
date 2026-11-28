# aox-llm-anthropic

Anthropic Messages streaming adapter. `AnthropicConfig` carries the API key,
base URL (default `https://api.anthropic.com`), version header, and optional
beta header. The adapter maps content blocks (text, thinking with signature,
tool use), cumulative usage, stop reasons, and error events into `aox-llm`
chunks. Requests use the system text-block array, merged user/assistant turns,
tool schemas, and `stream: true`. `ping` events become heartbeats;
usage-only `message_delta` events are accepted before the terminal stop reason.
