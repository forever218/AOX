# aox-api

Frontend-neutral core handle and view models. `RuntimeBuilder` is the
composition root: it assembles built-ins, policy, MCP/LSP/skills, context
sources, and the agent from typed sandbox, compaction, memory, workspace,
prompt, and adapter providers. `CoreSettings` selects the mock,
OpenAI-compatible, or Anthropic provider when no adapter is injected;
`open_local_with_builder` accepts host providers, and the standard open/create
paths use production defaults. `CoreHandle` exposes submit/steer/cancel,
conversation and usage views, transient stream deltas, and tool/approval events.
Frontends render these views and never fold session events. Provider and rule
validation run before a session directory is created; resumed handles expose
initial messages, usage, the last turn end, tool cards, and recovery counts.
`CoreApprovalGate` resolves interactive approvals, `respond_permission` is
resolve-once, and session list/fork/prune (age-based) helpers keep directory access inside
the API.
