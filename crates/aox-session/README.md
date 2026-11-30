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
