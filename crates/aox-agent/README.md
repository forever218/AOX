# aox-agent

Turn/step agent loop with inbox/steering, durable attempts, retries with
`Retry-After`, fallback models, an idle watchdog, tool orchestration, usage
anchoring, and baseline auto/reactive compaction. Every step close appends an
`ABORTED` result for a tool call left unresolved by cancellation, keeping
provider tool histories paired; interrupted responses record only visible text.
Compaction summaries start from the latest answered model and use the same
fallback policy as foreground requests, and failed compactions keep the usage
anchor. It depends only on block traits and the session
log, never on a frontend.

Plan mode adds a prompt section and exposes `exit_plan_mode`; an approved
review restores the pre-plan mode, appends the durable mode change and a
developer notice, and rebuilds that step's prompt and tool set. A live mode
change during a turn rebuilds the mode-dependent scope, tool set, and prompt at
the next step. At most one interactive tool runs per step, matching the
single-question host seam. Goal tools receive the live `GoalControl` and the
turn's `GoalAuthority`; their result metadata carries a durable goal change that
the agent appends before the tool result, and the goal prompt section appears
only while the service is attached. The job service reaches tools the same
way: `ToolContext.job_control` is live for every call, and a jobs prompt section
appears only while the service and its tools are admitted. `ScheduleControl`
reaches tools the same way, and its prompt section appears only while the
schedule tools are admitted. At request assembly the agent projects
`ImageRef` blocks for the active provider, base64-encodes the route-sized
variant, caps images at the request media limit, turns `FileRef` blocks into
bounded text, and leaves damaged attachments as visible placeholders.

Context arrives as one durable meta user message (`ContextSnapshot`) built from
runtime providers, a host context source, and the admitted tool set. It is full
on the first turn, after a checkpoint, and after a working-directory move, and a
delta otherwise; dedup reads the retained snapshot from the surface.
