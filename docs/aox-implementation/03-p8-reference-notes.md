# P8 Reference Notes

Date: 2026-11-27. Scope: Claude Code and DeepSeek Harness MCP, plugin,
ACP/SDK, remote, and permission-classifier implementations. This note records
what the P8 slice adopts and what it defers; the mechanism decision is
[ADR-011](../adr/0011-dynamic-plugins.md).

## Claude Code MCP

- Transports: stdio, SSE, Streamable HTTP, WebSocket, IDE SSE/WS, SDK control
  channel, claude.ai proxy, and in-process linked transports. stdio uses the
  MCP SDK with a scrubbed parent environment plus explicit config env.
- Names are `mcp__<normalized server>__<normalized tool>`; non
  `[A-Za-z0-9_-]` characters become `_`. Prompts become commands with the same
  namespace. Raw names remain the wire identity.
- Discovery is capability-gated: tools/list, resources/list, prompts/list;
  `list_changed` invalidates a per-kind LRU and refreshes state.
- Resources are exposed through two auto-injected tools
  (`ListMcpResourcesTool`, `ReadMcpResourceTool`); binary content is persisted
  rather than injected.
- Project `.mcp.json` servers require approval (`enabledMcpjsonServers`,
  `enableAllProjectMcpServers`, or a dialog). Bypass-mode auto-approval ignores
  repository settings so a repo cannot approve itself.
- Tool calls carry cancellation and a per-call timeout; results are transformed
  for text/image/audio/resource/resource_link with a token/character cap and
  optional large-output files. Tool annotations (`readOnlyHint`, etc.) flow into
  the normal permission pipeline; they do not bypass it.
- States include pending/connected/failed/needs-auth/disabled; non-stdio
  transports retry with bounded backoff, stdio does not.

## DeepSeek Harness MCP

- MCP is a Cordis plugin (`mcp-client`) with a host surface for runtime server
  managers. No server is enabled by default.
- Config: `serverName` `[A-Za-z0-9_-]{1,32}`, stdio command/args/env/cwd or
  Streamable HTTP URL/headers, 60s tool-call timeout, optional startup/close
  budgets, reconnect policy, on-demand tool loading, instruction byte cap.
- Names are `mcp__<serverName>__<rawName>`; names are stable across restarts,
  and lossy normalization/collisions append a SHA-256 suffix. Server names are
  local config, not the remote `serverInfo.name`.
- stdio uses the official SDK with scrubbed parent env plus explicit env.
  Tools/resources/prompts are discovered after negotiation; tool-list
  notifications refresh them; discovery failure preserves the previous set.
- Reconnect uses exponential backoff (500 ms to 30 s, 10 attempts) and removes
  tools after exhaustion. `toolLoading: on-demand` keeps large tool sets out of
  the prompt until loaded.
- Resources are a separate package; prompt templates are unsupported; server
  instructions are added to the system prompt as literal text. DSH has no WASM
  plugin path and documents `node:vm` as not a containment boundary.

## Claude Code plugins and hooks

- A plugin can contribute commands, skills, agents, hooks, and MCP servers. The
  manifest is data; the loader does not import or evaluate plugin JavaScript
  in-process. Execution is confined to spawned shells, MCP servers, and LSP.
- Trust and enterprise controls gate installation; project settings cannot
  approve themselves in bypass auto-approval.
- Hooks have their own permission events; a hook `allow` is advisory and cannot
  override deny/ask or skip updated-input rechecks.

## ACP, SDK, remote

- DSH ships ACP and SDK bundles, subagent ACP/SDK providers, a web/host remote
  stack, and remote event delivery. ACP and SDK are JSON-RPC-family protocol
  surfaces; remote adds authentication, event cursors, and session ownership.
- Claude Code uses a Bridge (Environments + Ingress/CCR) with worker JWT,
  permission callbacks, and peer sessions; `claude mcp serve` reverses the MCP
  direction.
- AOX reuses the same JSON-RPC/process mechanism. P8-03 now provides ACP v1
  and a DSH-shaped SDK subset over `CoreHandle`; P8-05 adds the plugin security
  model and restricted-token MCP child; P8-05b adds the general data-only
  plugin host. Remote transport (P8-04) is skipped by user decision.

## Permission classifier

- CC has a permission classifier job with model calls, deny/allow thresholds and
  a feature-gated path into the permission pipeline. DSH relies on permission
  presets/rules rather than an LLM classifier.
- AOX P8-06 now has a deterministic signal-score classifier and a versioned
  offline corpus with fixed gates. It is evaluation-only: no model call and no
  policy/auto-mode integration. A closed wire contract, strict duplicate-key
  parsing, audit replay, denial limits, and an independent corpus remain before
  any live use.

## P8 decisions

- Choose out-of-process JSON-RPC (ADR-011); no WASM.
- Implement the local stdio MCP client first (P8-01): tools, resources, prompt
  API, server-scoped rules, trust gating, env allowlist, frame/output limits,
  process-tree shutdown.
- Implement the ACP v1 automation subset in `aox-acp` (session
  create/list/resume/close, prompt/cancel, committed updates, permission
  bridging, stdout purity).
- Implement the SDK subset in `aox-sdk` (durable prompt receipt, wait/resume,
  working-directory read, session events/status, reverse approvals, shutdown);
  share framing and config loading through `aox-adapter`.
- P8-05 narrows project config to non-capability settings plus deny rules,
  unions deny lists, hardens MCP identity/protocol/output, adds a default
  read-only restricted-token stdio child with direct handle forwarding, and
  checks it with a versioned offline corpus and policy E2E tests.
- P8-05b adds the data-only plugin manifest, strict install registry, explicit
  capability grants, and digest-bound tree checks over the same MCP supervisor;
  TUI startup loads only enabled records and installation remains API-only.
- P8-06 adds an offline deterministic classifier with a versioned corpus and
  fixed gates; it is not connected to approvals.
- Defer HTTP/SSE/WebSocket, OAuth, reconnect, list_changed, binary content,
  prompt UI, on-demand loading, native SDK commands, user questions, remote
  transport, broad read/network containment, and live classifier/auto mode.
