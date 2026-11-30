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
`CoreApprovalGate` resolves interactive approvals and `CoreQuestionGate`
resolves `ask_user` calls; `respond_permission` and `respond_question` are
resolve-once and only the currently pending question is answerable.
`pending_question` in the conversation view is projected from the durable tool
call/start/result events. Plan mode records its pre-plan mode durably,
`leave_plan_mode` restores it, and an approved review exits plan mode through
the same projected question. A same-session goal service is seeded from the
log, exposed as `CoreHandle::goal`, mutated by `goal_command`, and driven by an
optional idle round loop; a restart loads its durable phase disarmed. A
per-core `JobService` owns background processes, spills their full output under
the session directory, and turns uncollected settlements into plugin notices in
the agent inbox; `shutdown` kills every live job before the core thread joins.
A host-wide `schedules.json` beside the session store backs the schedule
service. Opening the core catches up each overdue task once; reminders to the
open session enter its live inbox and wake it, while other targets receive a
durable inbox splice. The timer stops before the core thread joins. One
content-addressed attachment store per session root is exposed as
`CoreHandle::attachments`; frontends admit images and files there before a
message is submitted.
Session list/fork/prune (age-based) helpers keep directory access inside the
API.
