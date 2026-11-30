# aox-schedule

Durable scheduled instructions. A task stores a title, an instruction, one
timing kind (`after`, `at`, `every`, `daily`, `weekly`, five-field `cron`, or a
bounded `rrule`), a delivery target, one committed next occurrence, and bounded
delivery history.

The store is one JSON file with atomic replacement. Opening the service loads
its tasks and delivers each overdue task once (the latest missed occurrence),
then computes the next future occurrence; this is restart catch-up. A timer
thread fires due tasks and wakes early on mutations. Tests use `ManualClock` and
call `tick()` explicitly.

Recurring delivery keeps the rule's anchor and enforces a 60-second floor
between occurrences. One-shots end after delivery. Targets are an existing
session, one reserved-and-reused new session, or a fresh session per delivery;
the host supplies a `ScheduleDelivery` adapter that writes the reminder into a
durable session inbox. A failed delivery keeps the task and retries after a
bounded delay; it never advances the occurrence. Every acknowledged delivery
appends a receipt and immutable prompt snapshot to the task's history, pruned to
30 days and the newest 200 records.
