# aox-jobs

Process-local background jobs. Each job is a child process started from the
shell tool's `run_in_background` path after policy and sandbox confinement are
resolved, so the argv and environment a job runs with are fixed at start.

A job owns one bounded output ring with absolute UTF-8 byte offsets and a
model cursor. Live retention is 256 KiB; settlement keeps 16 KiB plus any bytes
the model has not consumed. The complete stdout and stderr streams also spill
to `<spill-dir>/<job-id>-{stdout,stderr}.log`, which every read names when the
ring dropped bytes. Reads consume the cursor; list and status projections do
not.

Jobs outlive the turn that started them and settle as completed (any command
exit code is reported, not failed), killed, or failed (watcher or spawn
failure). A settlement releases waiters first; only a settlement no waiter
collected and no kill suppressed becomes one completion notice through
`JobNotifier`. The core turns that notice into a user message in the agent
inbox, so an idle agent starts a turn and a busy agent sees it next step.
`shutdown` cancels every live job and waits a bounded time for its record to
settle.
