# aox-compact

Deterministic token estimation and baseline compaction policy. It exposes the
CC threshold arithmetic (`effective`, trigger, blocking), a tool-pair-safe
surface range planner, the summary request and checkpoint prompt framing, and a
usage-anchored context estimator. Plans may span a previous checkpoint and
older retained rows; the agent validates them by surface position. The crate
never mutates the log; the agent writes the compaction events and surface
checkpoint.
