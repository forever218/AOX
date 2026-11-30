# aox-session

Session event model, surface derivation, and projections. Surface replacements
are addressed by derived row position, not event sequence order, so compaction
checkpoints can precede older retained rows.

`normalize_for_request` repairs a materialized surface for one provider request
without touching the log: same-id assistant fragments merge, reasoning-only
orphans and whitespace-only messages are dropped, and tool calls are paired.
`resume_state` classifies a recovered log and `continuation_message` supplies
the opt-in resume prompt. `SessionChain` derives parent and logical-parent
links, including the preserved-head relink after a compaction checkpoint.

Format v3 adds the typed `ContextSnapshot` event: one model-visible meta user
message plus the cumulative item records (name, kind, text digest) used as the
next delta's ledger. The surface derives the message; a checkpoint that
shadowed it makes the next snapshot full.

`DeveloperMessage` cites a request header (`header_seq`) whenever it carries a
typed `ToolSetChange` with the added and removed tool names. Both fields are
additive within format v3: earlier events parse with neither, and readers that
predate them ignore the fields. `PermissionModeChanged` likewise carries an
optional `previous`, the mode to restore after plan mode; it is additive and
`PermissionProjection` exposes the restore mode. `GoalChange` carries the
complete goal snapshot or a revisioned clear tombstone, and goal-sourced user
messages attribute admitted automatic rounds; both are additive durable records
in format v3.
