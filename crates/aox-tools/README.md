# aox-tools

Tool contracts, registry, pipeline, scheduler, and spill

## Progress

Tools may call `ToolContext::report_progress` from any execution path. The text
is redacted before observers see it, carries the call id and tool name, and is
delivered as an ephemeral host event; it never enters the session log.

## Questions

`QuestionGate` is the host answerer behind `ToolContext::question_gate`. A tool
passes a `UserQuestionRequest` and a cancellation token and receives an answer
batch, cancellation, or unavailability; the trait never synthesizes an answer.
`ToolScopeContext.permission_mode` and `ToolContext.permission_mode` let a tool
such as `exit_plan_mode` exist only in one mode and recheck it at execution.
`Tool::is_interactive` marks tools that block on a host question; the agent runs
at most one per step so the host never has to surface two pending questions.
`GoalControl` is the host goal service behind the model goal tools; mutations
return a durable change that the agent appends, and `ToolContext.goal_authority`
records whether the open turn carries direct human input or the exact goal
round. `JobControl` is the host background-job service: a `JobRequest` carries
the already-confined argv, working directory, and environment, and the trait
exposes start, get, list, consuming reads, waits, and kills. `ScheduleControl`
is the host durable-schedule service behind `schedule_create`,
`schedule_list`, and `schedule_edit`; an omitted target resolves to the acting
session.

## Scheduling

`ToolScheduler` runs consecutive concurrency-safe calls in a bounded rolling
pool and treats every non-safe call as a serial barrier. A shell failure skips
later shell calls in the batch while other tools continue. The agent may start
the leading read-only concurrency-safe run while a model response is still streaming; the
same permit pool bounds both that run and the post-stream batch.
