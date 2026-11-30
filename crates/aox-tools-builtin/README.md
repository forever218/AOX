# aox-tools-builtin

Built-in filesystem, search, shell, todo, question, and plan tools.
`register_builtins` adds `read_file`, `write_file`, `edit_file`, `list_dir`,
`glob`, `grep`, `todo_write`, `ask_user`, `exit_plan_mode`, `job_output`,
`job_list`, `job_kill`, `schedule_create`, `schedule_list`, `schedule_edit`,
and `shell`.
`ask_user` presents one to four structured questions and fails closed with
`QUESTION_UNAVAILABLE` when no host answerer is attached. `exit_plan_mode` is
active only in plan mode, requires a Markdown plan starting with `# `, and
returns the user's Approve or Keep-planning decision through the same question
gate. `register_read_only_builtins` (used by subagents) also includes
`exit_plan_mode` so a plan-mode preset does not carry a plan prompt without the
tool; without an answerer the call fails closed. `get_goal`, `create_goal`, and
`update_goal` expose the same-session goal service; they are active only when a
goal service is attached, mutations return their durable change in tool
metadata, and a model-reported blocker asks the user to confirm through the
question gate. Shell `run_in_background` registers the confined argv with the
job service and returns at once; `job_output`, `job_list`, and `job_kill` read,
enumerate, and stop those jobs, and are active only while the service is
attached. The schedule tools create, list, and edit durable timed tasks; they
accept one timing selector, default the destination to the acting session, and
are active only while a schedule service is attached.
