# aox-api

Frontend-neutral core handle and view models. `CoreSettings` selects the mock,
OpenAI-compatible, or Anthropic provider, assembles built-ins and policy, and
opens/creates a JSONL session. `CoreHandle` exposes submit/steer/cancel,
conversation and usage views, transient stream deltas, and tool/approval events.
Frontends render these views and never fold session events. Provider and rule
validation run before a session directory is created; resumed handles expose
initial messages, usage, the last turn end, tool cards, and recovery counts.
`CoreApprovalGate` resolves interactive approvals, `respond_permission` is
resolve-once, and session list/fork/prune (age-based) helpers keep directory access inside
the API.
