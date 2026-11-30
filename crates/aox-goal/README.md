# aox-goal

Durable same-session goals: a strict fold over `GoalChange` events, a live
compare-and-set service, and the `goal` session projection.

A goal has a UUID identity, a revision, an objective, a positive round cap
(256 by default), and one durable phase: active, paused, blocked, or complete.
Every mutation appends a full snapshot or a revisioned clear tombstone; a
completed goal may be replaced, while any other current goal must be edited,
paused, resumed, blocked, or cleared first. The fold validates revision
continuity, phase transitions, definition changes, timestamps, the round cap,
and sequential admitted rounds from `MessageSource::Goal` user messages.

`GoalService` is the live view used by the model tools, the `/goal` command,
and the core's idle round driver. It returns a `GoalMutation` carrying the
durable `GoalChange` for its caller to append; activation (`armed`/`disarmed`)
is process-local and never persisted. Resume, fork, and `from_events` seed a
goal disarmed, so a restart never spends a round without a new human decision.
`render_goal_round_prompt` produces the model-visible continuation prompt.
