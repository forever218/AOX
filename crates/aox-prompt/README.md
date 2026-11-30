# aox-prompt

Prompt sections and assembly

`ContextSource` supplies host-owned items such as project instructions, skills,
and MCP instructions. `render_context_snapshot` joins provider facts and source
items into one framed meta message, or into a delta of new, changed, and removed
items, under a per-item and total byte budget.

`ToolHistoryProjection` folds request headers and tool-set change messages into
per-route declaration history; `tool_set_change_message` renders the developer
notice that names the added and removed tools and cites the defining header.
`PromptFacts.permission_mode` adds the plan-guidance section when the turn
starts in Plan; a custom system prompt still receives it. `plan_tool` says
whether the plan review tool is active and answerable, so a session without it
gets read-only plan guidance instead of an instruction to call a missing tool.
`goal_tools` adds the goal-management guidance only when the goal service and
its tools are attached. `job_tools` adds the background-job guidance: track ids,
do not busy-poll, collect relevant output before finishing, and kill jobs that
stopped mattering. `schedule_tools` adds the durable-schedule guidance:
create only on request, default to the current session, keep a 60-second floor,
and edit by exact id and revision.
