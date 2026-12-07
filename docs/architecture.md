# AOX Architecture

This is the implementation-level architecture of the current Windows-first
build (P0-P5 complete, P6 skipped, P7 hardening complete, P8 automation
adapters and plugin security implemented; P8-04 remote sessions are skipped).
Unix targets compile and test with an explicitly fail-closed sandbox but have
no confinement backend and are not a release surface. The phase plan,
reference audit, and intentional divergences live in
[`docs/aox-implementation`](aox-implementation/README.md). Chinese summaries
are in [`docs/zh-CN/architecture.md`](zh-CN/architecture.md) and
[`docs/zh-CN/adr.md`](zh-CN/adr.md).

## Shape

AOX is one Rust core with a ratatui frontend. `aox` opens the TUI; there is no
CLI subcommand surface. Frontends consume `aox-api` view models and commands;
the core owns the agent loop, tools, policy, persistence, and provider
adapters.

Dependency direction:

```text
aox-types
  -> aox-session -> aox-session-jsonl
  -> aox-config, aox-i18n, aox-credentials, aox-commands
  -> aox-llm -> aox-llm-openai, aox-llm-anthropic
  -> aox-prompt, aox-compact, aox-memory
  -> aox-policy, aox-sandbox, aox-tools -> aox-tools-builtin
  -> aox-mcp (MCP tools adapt into aox-tools)
  -> aox-plugin (manifests and grants become MCP configs)
  -> aox-agent
  -> aox-subagent
  -> aox-api
  -> aox-tui
  -> aox-adapter -> aox-acp, aox-sdk (separate stdio binaries)
```

`aox-testkit` is test-only. Every crate forbids unsafe code except
`aox-sandbox-win`, the audited Win32 restricted-token helper.

## Session log

The append-only JSONL event log is the only message store. A session directory
contains `header.json`, the current event generation (`events.jsonl` for the
released v1 generation; a generation at vN where N > 1 uses `events.vN.jsonl`,
so a v1 -> v2 migration targets `events.v2.jsonl`, and the current v5 targets
`events.v5.jsonl`), `artifacts/tool-results/`,
and `memory/summary.md`. `session-index.json` at the session root caches each
header and summary keyed by file length and modification time; list and header
reads use a matching entry and refresh it on a miss. The index is advisory and
regenerable: deleting or corrupting it only causes a rescan, and it never
replaces the log. Events carry a contiguous `seq`, a timestamp, surface
intent, and an ignorable flag. `derive_messages()` replays the surface to the
model-visible history; replacements rebuild it deterministically.

Format v2 adds runtime-state events (`WorkingDirectoryChanged`,
`AdditionalDirectoriesChanged`, `PermissionModeChanged`, `PolicyDecided`,
`GoalChange`) that
carry no model content and never enter the surface, plus `ToolResultReplaced`,
which carries a model-visible replacement and a surface replacement of the
original result event. Format v3 adds `ContextSnapshot`, the durable meta user
message and its item ledger. Format v4 adds the client-only
`DeliverablePresented` and `WorkspaceChanges` events. Format v5 (`CURRENT_FORMAT_VERSION = 5`)
adds `ModelSelectionChanged` (`ModelSelection` via `v4_to_v5`). Older logs migrate
through identity steps that preserve every event and sequence, so the folded
directory falls back to the
header origin and the permission mode to the configured value. An older binary
refuses a newer generation as a future format instead of failing on an unknown
event.

The store returns only a contiguous valid prefix, truncates a torn tail before
the next append, and appends synthetic closers for an open turn, step, tool
call, or approval during recovery. Reads require the sequence to start at 0 and
advance by one, including unknown ignorable events; a gap or reordering is
corruption and the session fails to open. A read on a write handle flushes
buffered appends first, so it includes every accepted event. A failed write or
flush poisons the handle (`StoreError::Broken`): later appends cannot reuse a
sequence, reads refuse, and close still attempts to flush the accepted prefix.
Surface derivation is checked at open, so an underivable log fails the open
instead of yielding an empty history; a live derivation failure is reported as
a `SESSION_DERIVE` error and suppresses the conversation view. A pending tool
call becomes `TOOL_NOT_STARTED` when the log proves dispatch never began and
`TOOL_OUTCOME_UNKNOWN` otherwise, so the model verifies side effects before
retrying. Store-level read opens take no lock and write no recovery events.
One writer per session is enforced by a lock file.

`header.json` carries `format` and the authoritative `version`. Opening an
older session for writing applies one adjacent migration module per step,
stages the migrated events as a new generation, validates them with the current
typed reader, renames the generation into place, and then atomically replaces
the header as the commit point; the source generation is never modified.
Read-only opens of an older generation report `MigrationRequired`. A newer
version is refused before header decoding with the session path and the upgrade
direction; an older version without a complete adjacent chain is refused the
same way. A future version is not listed or pruned; an older unregistered
version is listed but excluded from pruning. Steps may rename or
rewrite event fields but must keep the event count, order, and sequence numbers,
because surface ranges and compaction summaries reference absolute sequences.

Pending user input is also durable. `InboxSpliced` events splice two lists,
next-turn and next-step; the inbox projection rejects out-of-bounds splices and
duplicate message ids. Submit and steer validate the message, then append their
splice before returning, so the returned message id is a durable receipt. At a
turn start the core claims one next-turn entry after publishing Running; the
agent then claims all pending next-step input and admits it before the new
prompt, matching DSH's order. A running turn claims next-step input at each step
boundary. Claims write the removal splice first. A reopen folds the same events
and executes whatever is still pending, but only after a frontend subscribes or
a new submit arrives, so the turn's events have a receiver. Subagent/plugin
notices remain process-local and are recovered by F5-06.
Fork copies the contiguous valid event prefix byte-for-byte with its sequence
numbers, appends `SessionEndSeed { inherited: true }`, and closes an open tail
with fork-specific tool results, `StepEnd`, and `TurnEnd { Forked }`. The new
header copies the cwd and sets `parent`, `seeded`, and `SessionOrigin::Fork`;
message ids, usage, request headers, and pending inbox entries are inherited.
A torn source is refused. Resume replays without mutating the source. The
default session root is `.aox/sessions` under the launch directory.

Retention is explicit. `[session].retention_days` defaults to 30 and 0 disables
the age filter. A session is eligible when its latest persisted event time
(clamped to `created_at`) is strictly older than `now - days * 24h`. The current
session, subagent sessions (including legacy child logs with a delegation
depth), non-current formats, sessions locked by another process, and logs this
build cannot decode or derive are never selected. The TUI prune flow is a
dry-run preview, confirmation, then deletion of exactly the previewed ids;
confirmation re-checks age, format, interpretability, and the writer lock. The
API also exposes `delete_session` for one id. There is no background sweep, so
age never deletes history without the preview. An unreadable log falls back to
its file time only for display and sorting. Project config cannot set retention.

`SurfaceCache` is the incremental form of `derive_messages()`: appending one
event costs its own message plus a push, while a replacement locates the two
endpoint rows, splices the inclusive range, and increments `replace_generation`
and `content_generation`; appends bump neither. `try_derive_surface` is the
same fold rebuilt from scratch, so live and replayed surfaces cannot drift. The
agent folds one cache per turn from the events the core read and syncs it with
the turn's growing event vector. The core keeps one `SessionView` (surface plus
tool cards) across turns; the observer appends only the new row, and a
log-only event updates projections without a conversation snapshot. A
view-changing event materializes the current message and card lists for
`ConversationView` behind `Arc` caches, so a snapshot reuses an unchanged list.
Tool cards fold incrementally and rebuild only on a surface replacement; their
full-fold ordering is event-created cards in log order followed by row-created
cards in surface order. `send_conversation`, context assembly, and session
memory use the view; only the turn's shared event read touches disk.
`aox-bench` records the fold-only append, append-plus-message materialization,
and one-step context estimation.

### Request normalization, resume continuation, and chain links

Every provider request and the compaction summary prefix passes the materialized
surface through `aox_session::normalize_for_request`; the log is never modified.
The passes run in order: merge assistant blocks that share a message id (a
repair for fragment rows, see D-81), drop reasoning-only messages whose id has
no non-reasoning partner, strip trailing reasoning from the final assistant,
then repair tool pairs. Missing results are flushed before the next turn in
tool-use declaration order; orphan results and whitespace-only user or assistant
messages are dropped.

`resume_state()` classifies a recovered log. A turn that is open, interrupted,
aborted, or failed is continuable when the last surface message is not an
assistant message; an assistant tail means the model already answered.
`CoreHandle::continue_interrupted`, or `continueInterrupted` on ACP/SDK resume,
queues one durable, plugin-sourced user message "Continue from where you left
off." The core never starts work on its own.

`SessionChain` derives parent links from the same events: an append continues
the previous row, a tool result continues the assistant that declared its call
(parallel results share a parent), a replacement continues the replaced row, and
a compaction checkpoint starts a new chain whose logical parent is the last
summarized row. If a checkpoint preserves a tail, the head row is relinked to
the checkpoint; a missing head relinks nothing (fail-open). Links are provenance;
the surface stays authoritative for content and order.

### Durable context snapshots

One meta user message, sourced `aox.context.snapshot`, carries project
instructions, the date, working directory and other runtime facts, the
available tools and skills, and MCP server instructions. The first snapshot and
every snapshot after a checkpoint or a working-directory move are full; later
turns emit only new, changed, or removed items as a delta. The message is a
typed `ContextSnapshot` event whose `items` records name, kind, and a digest of
the full text before budget truncation. Dedup reads the latest snapshot still
present on the surface, so a checkpoint that shadowed it forces a full
reannouncement and no separate announcement cache exists. A changed `cwd` fact
also invalidates the snapshot. Per-item and per-snapshot byte budgets truncate
deterministically with omission lines. Project instructions arrive through a
host `ContextSource`; conditional rules remain path-scoped messages. Tool names,
skills, and MCP instructions are no longer in the stable system prompt, so
announcements cannot change the cached prefix; the environment tail stays after
the cache boundary (D-82). Read-only sessions cannot persist a snapshot and stay
without project context. The snapshot also carries the latest plan submitted
through `exit_plan_mode` and a bounded list of background jobs, so a
post-compaction rebuild re-announces both without a second store.

### Tool-set changes

When a request header changes and the request's tool names differ from that
route's last header, the agent appends a `DeveloperMessage` (role `developer`,
source `system`) that names the added and removed tools and cites the new
header's sequence. The event carries the same typed `ToolSetChange`, while the
header keeps the full declarations. The message is appended after the current
user message and header, so earlier messages and the prefix-only system digest
stay cacheable; no earlier header or message is rewritten. The
`ToolHistoryProjection` in `aox-prompt` folds headers and change messages into
per-route history: baseline declarations, ordered updates that carry the cited
header's exact schema set, and the latest active set. A schema change to a
retained name restarts the series; an inconsistent update or an unexplained
later header falls back to the active declarations, so sessions written before
this record remain reconstructible (D-85).

## Working directory

`header.cwd` is the immutable project origin: it anchors trust, project rules,
session storage, and approval history. The live directory is a session value
stored as a `WorkingDirectoryChanged` event and folded by
`WorkingDirectoryProjection`. `CoreHandle::set_working_directory` applies a
change at a turn boundary, appends the event and a model-visible
`source: working_directory` notice quoting the old and new paths in one write,
updates the policy workspace and the cwd used by tools, shell, and the sandbox,
and never calls process-wide `chdir`. A repeated path is a no-op; a change
during a running turn returns Busy. A relative path resolves against the live
directory, not the process working directory. The TUI exposes `/cd`, the SDK exposes
`session/working-directory/get|set`, and ACP exposes the
`session/set_working_directory` extension. `RuntimeContext` carries the
project origin, live directory, permission mode, approval policy, and sandbox
mode. A change inside the project origin needs no extra trust; a directory
outside it is refused unless the trust store already records it, and
`/cd --trust`, `set_working_directory_trusted`, or `"trust": true` in the
SDK/ACP request grants that trust first. File tools, shell, the sandbox write
root, context providers, and newly spawned subagents follow the live
directory. Trust, session storage, MCP approval history, LSP startup, skills,
project instructions, and memory stay anchored to the origin: an outside move
is a scoped execution change, not a change of project identity (D-73).
Historical relative tool paths in memory and compaction resolve against the
directory recorded when the call ran. If a recorded directory disappears, the
next write open commits a recovery back to the origin; a read-only open folds
the same fallback without writing.

Additional directories are session-scoped roots. `AdditionalDirectoriesChanged`
records the full list, so folding is last-write-wins and clearing writes an
empty list. A root widens `PathPolicy` (read and write), the shell read check,
the Auto classifier's in-workspace signal, and the sandbox write SIDs; protected
paths stay protected inside every root. `/add-dir` and the directory picker in
the TUI, `CoreHandle::set_additional_directories`, and ACP
`additionalDirectories` on `session/new`/`session/resume` all use one service.
A root outside the origin needs durable trust, a missing or non-directory root
is a typed `WORKING_DIRECTORY_*` error, the filesystem root is refused, and a
change during a running turn returns Busy. A recorded root that disappeared is
dropped at open, and a write open records the retained list. The model sees the
list in the context snapshot, and subagents do not inherit it (D-79).

The permission mode is durable too: `PermissionModeChanged` is appended when
the mode changes, and on resume the last recorded mode overrides the configured
one. A change during a turn is enforced immediately and recorded when the turn
ends. When plan mode is entered, the event carries the pre-plan mode so a
resumed session can restore it after approval.

### Plan mode

Plan mode is a permission mode with one review tool. The policy still denies
writes, memory writes, shell, and destructive or open-world calls. The system
prompt gains a plan section that directs the model to investigate with the read
tools and submit its plan through `exit_plan_mode`; the tool is active only
while the mode is Plan. The plan is one Markdown string that must start with a
level-1 heading.

The durable tool call is the plan and the tool result is the review outcome, so
there is no second store. `QuestionProjection` presents the call as a
plan-review question (intent `plan_review`, detail = the plan) with the fixed
question id `plan-review` and the options Approve and Keep planning; the TUI,
SDK, and ACP reuse the question seam. Approve leaves plan mode, restores the
recorded pre-plan mode, appends a mode-change event and a developer notice, and
rebuilds the step's prompt and tool set so the next request drops the plan
section and `exit_plan_mode`. Keep planning returns the feedback in the tool
result and stays in plan mode. Cancelling the review keeps plan mode and
concludes the turn. A review with no answerer fails closed with
`QUESTION_UNAVAILABLE`; no layer fabricates approval. `/plan`, `/plan off`, and
`/plan <message>` enter, leave, and enter-with-a-prompt from the TUI. Tool calls
prepared in the same batch as `exit_plan_mode` were already prepared under plan
mode, so a write in that batch is denied and must be retried after approval
(D-87). A live mode change during a turn is applied to the policy immediately,
and the next step rebuilds the mode-dependent scope, tool set, and prompt; the
durable mode event is written when the turn ends, including on shutdown. The
refresh repeats after the model response, before its tool calls are prepared,
and `ToolContext.permission_mode` reads the live policy, so a change during
streaming cannot leave a plan review running under a stale mode. The plan
section names `exit_plan_mode` only when the tool is active and a question
answerer is attached, so a subagent without an answerer gets read-only plan
guidance. At most one interactive tool runs per step, because the host surfaces
question; a later interactive call gets an `INVALID_INPUT` result and can be
retried in the next step.

### Same-session goals

One durable goal can span turns. `GoalChange` events carry a complete snapshot
or a revisioned clear tombstone; the strict fold validates ids, revision
continuity, phase transitions, monotonic timestamps, the round cap, and
sequential goal-round attribution on `UserMessage` sources. `aox-goal` owns the
live service: phases active, paused, blocked, and complete; compare-and-set
revisions; a default 256-round cap; objective edits; and a lower-kebab blocker
reason. A completed goal can be replaced; every other current goal must be
edited, paused, resumed, blocked, or cleared first. Process-local activation is
separate: create and resume arm it; pause, complete, block, clear, a restart,
and a failed round disarm it.

The model tools `get_goal`, `create_goal`, and `update_goal` are active only
when the goal service is attached. Create, edit, pause, and resume require a
direct human turn; complete and blocked also accept the exact current goal
round. A tool result carries the durable change in its metadata, and the agent
appends it, so the log remains the only store. `update_goal blocked` asks the
user to confirm through the question seam before the goal stops; a goal-round
blocker is refused before three admitted rounds. A round-limit stop is recorded
by the driver as a blocked goal with code `round-limit`.

The optional idle driver (`goal_round_driver`, enabled by default) starts one
automatic round at a time when the agent is idle, the inbox has no other input,
and the goal is active and armed. A round is a normal turn whose user message
source is `Goal { goal_id, revision, round }`; only that admitted message
advances `rounds_started`. The driver reserves at most one round, removes a
reservation made stale by a goal mutation, and blocks at the cap. A goal round
that ends abnormally disarms continuation instead of retrying. A restart or fork
loads the durable goal but starts disarmed; the TUI shows `/goal resume`, and a
human request to continue lets the model rearm it. The `/goal` command supports
show, create, edit, pause, resume, and clear (D-88).

### Background jobs

`run_in_background` on the shell tool registers a child process in the
per-core `aox-jobs` registry after policy and sandbox confinement are resolved,
so the argv and environment a job runs with are fixed at start. Jobs outlive
the turn that started them. Each job owns one bounded output ring with absolute
UTF-8 byte offsets and a model cursor: live retention is 256 KiB, settlement
keeps 16 KiB plus the bytes the model has not consumed, and the complete stdout
and stderr streams spill to files under the session's `jobs` directory. Reads
through `job_output` consume the cursor; `job_list` and status projections do
not. A foreground shell also runs through the registry; when it is still
running at the tool timeout, the job is killed (`control.kill`) and the call
returns `ErrorCode::Timeout` (`is_error: true`). Use `run_in_background` to
start a detached background job. `wait_agent` detaches on timeout, leaving the
child running until its settlement notice.

A command's exit code is reported as completed, not failed; killed and failed
are terminal outcomes of their own. A settlement releases waiters first; only a
settlement no waiter collected and no kill suppressed becomes one completion
notice. The core turns that notice into a `Plugin { name: "jobs" }` user message
in the agent inbox, so a busy agent sees it before its next step and an idle
agent starts a turn. `job_output`, `job_list`, and `job_kill` are active only
while the service is attached; the tools are in the default allowed set.
`shutdown` kills every live job tree and waits a bounded time for settlement.
The TUI opens the job roster with Ctrl+B (D-89).

### Durable schedules

The core owns a host-wide schedule store at `<session-root>/schedules.json`.
Each task has a title, an instruction, one timing kind (`after`, `at`, `every`,
`daily`, `weekly`, five-field `cron`, or a bounded `RRULE`), a target (existing
session, one reserved-and-reused new session, or a fresh session per delivery),
one committed occurrence, a status, and bounded delivery history. Opening the
service delivers every overdue task once, the latest missed occurrence, before
the timer starts; recurring delivery keeps the rule anchor and enforces a
60-second floor. A target is a durable session inbox (`ScheduleTarget::Session`,
`ScheduleTarget::NewOnce`, or `ScheduleTarget::New`): the current session is
queued through the live inbox and woken, while another existing session, a
`NewOnce` target (which reserves one session ID and rewrites itself to
`ScheduleTarget::Session` after its first successful delivery), or a `New`
target (which allocates a fresh session ID per delivery) receives the reminder
as a durable `InboxSpliced` entry on disk and remains dormant until that
session is next opened. Reminders are `Schedule`-sourced user messages.
`schedule_create`, `schedule_list`, and `schedule_edit` are active only while
the service is attached; F7 opens the roster with pause/resume, run-now, and
delete (D-90).

### Content-addressed attachments

Composer and automation frontends admit images and files through the
per-root attachment store (`<session-root>/attachments`). Images are fully
decoded, EXIF-oriented, converted to a single 8-bit sRGB frame, stripped of
metadata, bounded to 4096 px and about 3.5 MB, and published under the SHA-256
of the normalized bytes; generic files are copied byte-for-byte under their
digest. Identical bytes deduplicate. A stored reference carries no path and no
inline bytes, and every read re-verifies digest, length, format, and
dimensions.

Session messages and MCP tool results store `ImageRef` and `FileRef` blocks
instead of inline base64 or local paths. At request assembly the agent projects
each image for the active provider (Anthropic 1568 px/3.75 MB, OpenAI
2048 px/20 MB, otherwise 1568 px/3.75 MB), base64-encodes the route-sized
variant, and turns file references into bounded text or a size placeholder.
References past the 20-image request cap become a text placeholder, and a
damaged object becomes a visible error placeholder instead of failing the
turn. Legacy inline blocks from older logs still parse and render (D-91).

### Deliverables and turn changes

`present` declares one to eight existing regular files as the turn's
deliverables. It requires an open turn, resolves relative paths against the
working directory, and appends a client-only `DeliverablePresented` event only
after the tool succeeds. File contents are not copied; the event carries the
absolute paths and optional descriptions.

Each top-level turn opens a workspace recorder. The agent captures a
`write_file` or `edit_file` target once, after policy and approval, before the
tool body mutates it. At turn end the captured side is compared with the final
content: text files get line counts from a bounded diff, binary files (a NUL in
the first 8,000 bytes) and files larger than 2 MiB are listed without counts,
and scratch files outside the working directory are excluded. The
`WorkspaceChanges` event carries the durable summary: path, display path, added
and deleted lines, and binary/oversized markers for up to 500 files, with the
complete count and totals. Neither event enters the model surface. The TUI
renders the latest delivery and changed-file cards after the turn ends (D-92).

`write_file` and `edit_file` also report prior bytes to an optional
`FileHistorySink` after policy and approval. The core installs a
`SessionFileHistory` at `<session>.file-history/`: `history.jsonl` records the
session turn, path, and a content-addressed blob digest, while `blobs/` holds
one copy per distinct prior content. `/rewind` restores the contiguous records
of the latest turn newest-first, recreating prior contents and deleting files
that did not exist. Snapshots are a sidecar, not a message store; paths outside
the session workspace are refused, and rewind is unavailable while a turn is
running or in a read-only session. Shell mutations are not snapshotted (D-109).

## Agent loop

Before each turn the agent builds a sectioned system prompt: identity,
operating rules, tool guidance, task/todo guidance, safety, optional
embedded-agent constraints, and the workspace/platform/shell/model environment.
`[agent].system_prompt` replaces the whole prompt; memory and project context
remain messages. The environment section is dynamic, so the preceding sections
form a byte-stable prefix that the Anthropic adapter sends with `cache_control`;
OpenAI-compatible providers cache automatically and their cached-token usage is
parsed. `[cache]` sets whether caching is enabled, the TTL (`5m` or `1h`) and
the message breakpoint; a request with no cache boundary still marks the whole
system block, and a disabled policy emits no breakpoint. A `ContextRegistry` refreshes date, working directory, model, git
status, and carried todos with per-provider timeouts and fail-open notes. One
meta user message (`aox.context.snapshot`) carries those facts, project
instructions through a host `ContextSource`, the admitted tool names, a bounded
skill catalog from `~/.config/aox/skills` and, when trusted,
`<workspace>/.aox/skills`, and MCP server instructions; the full `SKILL.md` body
is loaded on demand through the `skill` tool. The snapshot is full on the first
turn, after a checkpoint, and after a directory move, and a delta otherwise, so
tool and skill changes never alter the cached system prefix (D-82). `SKILL.md`
frontmatter adds `paths` (gitignore patterns that gate activation until a
read/write/edit touches a match), `allowed-tools` (session allow rules applied
only after the skill call passed policy, with deny rules still winning),
`disable-model-invocation`/`user-invocable`, `model`/`effort`, and
`context: fork`/`agent` (the
body runs through the subagent provider with the named preset). A slash
invocation applies the declared model/effort; `context: fork` runs the skill in
a child session and delivers its report as an `aox.skill` notice instead of
inlining the body. Skill directory
mtime stamps are checked before each snapshot, so edits and new skills are
picked up without a restart. Inline invocations are recorded and their bounded
bodies are re-stated after compaction in an `aox.context.skills` message. A
turn contains steps; each
step is one model request plus its tool batch. Retries happen at the step's
request boundary and never repeat user admission or `pre_step` work. Recoverable
provider errors are withheld until recovery is exhausted; fallback is a
control signal. A 90-second idle watchdog aborts stalled streams. Cancellation
propagates to the stream and tool calls; a cancelled stream with visible text
records an interrupted assistant message, otherwise an assistant attempt.

Token estimates count ASCII at four characters per token and other scripts at
one token per character, so CJK and mixed sessions compact at roughly the right
size. Provider finish replay metadata is appended as a non-surface
`AssistantReplayState` event and survives resume.

Durable intent precedes side effects: the committed request header and
context are flushed before the provider call, an approval request is flushed
before AOX waits, and each `ToolStarted` is flushed before any tool body runs.
A flush failure aborts the turn instead of dispatching an unlogged action.

Tool execution overlaps the rest of a model response. Adapters emit a `BlockEnd`
with the complete tool call when its block stops (Anthropic) or when its
top-level JSON object closes (OpenAI); incomplete arguments produce no block end
and fail schema validation at prepare time. The agent admits only the leading
run of read-only concurrency-safe calls whose hooks and deny-first policy allow
without a prompt: it appends the durable `ToolCall`, runs the pre-hook and policy audit,
appends `ToolStarted`, flushes, and spawns the body. The first call that is not
concurrency-safe, needs approval, is denied, or fails preparation stops
admission for the rest of the response, so an exclusive call is always a full
barrier. Admission follows tool-use order, not block arrival order: a completed
later block waits for every earlier tool block, so an interleaved provider
cannot start a later call across an earlier barrier. Early bodies are awaited
before the remaining batch runs; results are
committed in tool_use order after the durable assistant message, and post-tool
hooks run in that order. A failed, interrupted, or truncated stream cancels the
early bodies and appends non-surface outcome-unknown or aborted results that
recovery treats as resolved; a retried or fallback response reissues its calls.
Approvals reached during admission are deferred to the post-stream phase, so a
prompt never blocks stream consumption. A shell failure skips later shell calls
in the same batch (`ABORTED_BEFORE_DISPATCH`) while other tools continue.

Hooks are a declarative event bus, not a second policy engine. Command, HTTP,
and prompt executors share one JSON protocol; events cover the user prompt,
session start/end, stop/subagent stop, compaction boundaries, permission
requests, notifications, working-directory changes, and watched-file changes.
A hook may return `additionalContext`, a bounded `updatedInput` for PreToolUse
(re-validated before dispatch), or `watchPaths`; a command hook may answer
`{"async":true}` early and deliver bounded context later through a queued
injection. Deny precedes ask and ask precedes allow; a hook allow never
overrides a policy deny or ask. Tool failures additionally fire
`PostToolUseFailure`. HTTP hook URLs must be http(s), and loopback, private,
link-local, and unspecified targets are refused unless the hook sets
`allow_private`; redirects are not followed.

Tools may call `ToolContext::report_progress`; the agent forwards each update to
the host as an ephemeral `StreamDelta::ToolProgress` keyed by call id, redacted
and length-capped. Progress is never written to the session log and may be
dropped under broadcast lag.

Before every provider request the surface messages pass through a repair
step: a missing tool result for an assistant tool call becomes a synthetic
unknown-outcome tool message, orphan tool results are dropped, and
whitespace-only user/assistant messages are removed. The repair is request-only
and never rewrites the durable log.

A closed `RecoveryAction` state machine drives recovery. A prompt overflow
first snips every pruneable tool result on the surface (no model call) and
retries; a second overflow compacts reactively before the error can surface. A
media error strips image blocks once and retries. A length finish at the
implicit output budget retries the same request at 64k, and further length
finishes add up to three meta user "resume mid-thought" messages before the
turn ends with `MaxTokens`; a pending steer takes precedence over automatic
resume so user input is never delayed. Retryable transport failures retry and
fall back as before. Each recovery step records one ignorable `recovery`
custom event; intermediate failures never enter the model-visible surface.

The core reads the session log once per turn and passes the events to the
agent; the agent folds one surface from them, and the core's persistent view
applies each committed event incrementally. Context estimates reuse cached row
estimates, and step recovery scans only the current step. `max_turns` caps how many
queued next-turn inputs one activity may run; 0 is unlimited. When the cap is
reached the core does not claim another turn, retains the queue, reports a
`TURN_LIMIT` notice, and a new submit starts a fresh budget. `max_steps` bounds
model requests within one turn (default `100`, `0` = unlimited); hitting it ends
the turn with `MaxSteps`. When `[agent] token_budget` is set, a finished
no-tool-call response below 90% of the budget appends an `aox.budget` user
nudge and continues, stopping once output reaches `>= 90%` of the budget or on
diminishing returns (`continuations >= 3 && low_deltas >= 2`, i.e., consecutive
continuations adding fewer than 500 output tokens each, with no fixed
10-continuation cap); the decision and usage are recorded as an ignorable
`aox.budget` event.
`cancel(reason, keep_inbox)` durably cancels queued next-turn and next-step
input unless kept, then aborts the active turn; the first cancel cause wins.
Session-memory writes run under `Maintenance`. Shutdown, a core panic, or a
runtime failure ends in `Disposed`; an unexpected unwind reports `CORE_PANIC`.
`when_idle()` waits through maintenance and every queued next-turn turn, treats
a turn-limit pause as idle, and fails once the core is disposed.

Token usage is a projection shown in the TUI header. Compaction first runs a
model-free microcompaction: each tool result over 8,192 code points on the
current surface becomes a `ToolResultPruned` replacement keeping a 4,096-point
head, a marker, and a 1,024-point tail, while the full original event stays in
the log. If the remeasured request falls below the trigger, no summary is
requested. The summary request reuses the main request's provider, model, system
prompt, tool schemas, and cache boundary, adding one instruction message; it
never executes tools, and a response that calls a tool is rejected. The
checkpoint records the retained tail's range and the tools discovered in the
summarized span, so deferred tools found before compaction are re-admitted on
the next turn. A summary that would not shrink a substantial span (at least 64
estimated tokens) is rejected, and the memory fallback is held to the same
rule. Destination-model pressure at a fallback switch surfaces as
`ContextWindowExceeded`, which the step loop converts into compaction before
retrying; an overflow retry happens only after a compaction durably changed
the surface.

Otherwise automatic or overflow-triggered compaction writes
`CompactionStart`, `CompactionSummary`, and `CompactionEnd`, replaces a surface
range with a user checkpoint built from the pruned prefix, and retains a
tool-paired tail. An explicit `CoreHandle::compact()` runs the same maintenance
at idle, so a blocked session recovers without losing queued input. Three
consecutive failures disable automatic compaction for the session. A
successful compaction also rebuilds the context it shadowed: the agent refreshes
its runtime snapshot, re-announces the latest plan and background jobs, then
restores project instructions, the memory index, conditional rules for touched
paths, and the current contents of recently read files through
`PostCompactContext`; messages already on the surface are not duplicated. It
also fires `SessionStart` with `source: compact` after `PostCompact`; the
once-per-session startup marker is unchanged.

Model budgets come from `aox_types::MODEL_CATALOG` unless the config sets an
explicit context window or output budget; the active model's limits are
recomputed after a fallback switch. Reasoning effort is a five-value request
option mapped to Anthropic thinking budgets or OpenAI `reasoning_effort`.
Provider extra headers and an optional request timeout are config-only and
never logged; HTTP errors carry status and request id. Usage includes cache
reads/creation, reasoning tokens, and compaction summary calls. Provider retries
use five attempts by default with equal-jitter exponential backoff capped at
30 seconds; a provider `retry-after` takes priority. A configured fallback
route can change both provider and model; the destination's catalog limits and
effort are applied, and the request must fit its blocking threshold or the turn
enters overflow compaction. A router dispatches each request by provider.

A changed request identity writes `RequestHeader` plus `RequestContext`:
provider/model/params, a SHA-256 digest of the cached system-prompt prefix, the
full tool schemas, and a digest of them. A change confined to the dynamic
environment tail does not change the prefix digest. Reasons are `Initial`,
`SystemChanged`, `ToolsChanged`, `ParamsChanged`, `Retry`, and `Compaction`.
Resume compares against the last persisted header, so an unchanged
configuration logs nothing; a fork starts with `Initial`. The persisted schemas
and digests let a request be reconstructed and a replay detect drift. A changed
tool-name set also appends a developer message citing the new header (see
Tool-set changes).

## Tools, policy, and sandbox

The todo list is one session-level projection shared by the model's runtime
snapshot and the TUI. It survives turn boundaries and clears only when every
item is completed; at 72+ columns a right-hand Plan sidebar shows it next to
the transcript.

The tool pipeline is validate -> pre-execute -> approval -> guards -> execute
-> post-execute -> finalize -> validate output -> result. Guards can only deny.
Arguments are frozen before policy evaluation. A successful result validates
against the tool's declared output schema; structured meta is frozen as the
canonical value, and a post-execute value replacement recomputes both its
content and meta so spill, compaction, and cards agree. Scheduling uses a
bounded semaphore; concurrency-safe tools may overlap, everything else is an
exclusive barrier, and results are emitted in model order. A tool declares
`max_result_size` and an interrupt behavior: `Cancel` aborts with the turn,
`Wait` finishes after an interrupt. Oversized results spill under the session
artifacts directory with a locator; the replacement keeps a bounded head and
tail with an exact omitted-byte notice. Before every provider request an
aggregate budget over the current surface appends a durable
`ToolResultReplaced` for each result it shrinks, trying smaller retention until
the text strictly shrinks; derivation applies the recorded surface
replacement, so a crash-lost replacement is recreated before the next dispatch. A tool
marked deferred, or an MCP catalog
over 20 tools, stays out of the request schema until `tool_search` matches it
and admits it for later steps; the admitted set is rebuilt per step and checked
again at dispatch. Tool admission carries a generation counter, so a
mid-turn search refreshes the schema set and produces a `ToolsChanged` header
on the next step instead of waiting for the next turn. When `[web]` is enabled,
`web_fetch` and (with a search endpoint) `web_search` join the registry as
open-world tools. They reject non-http(s), private/link-local URLs, validate
every redirect, cap the body, and return bounded text; the search provider key
comes from the configured environment variable.

Policy is deny-first: tool deny, tool ask, policy self-check, tool deny,
interaction requirement, content ask, safety check, bypass, tool allow, then
the mode fallback. `auto` (the V2 default) allows ordinary workspace-bounded
calls, asks for open-world or unknown destructive tools, and runs the
deterministic risk classifier over the remaining gray zone. The classifier's
baseline signals (`tool.process`, `tool.workspace_mutation`,
`path.in_workspace`) do not force a prompt; path/shell escalations, unknown
tools, and critical scores do, and a critical score denies. Every evaluation,
in every mode, appends a `PolicyDecided` ledger event with the mode, matched
rule or reason, and signals. Every gray-zone
allow and deny appends `PolicyDecided` with its signals; three consecutive or
twenty total auto denials make Auto ask for the rest of the session. `default`
is the explicit manual mode and asks for unlisted tools; `[permissions.auto]
enabled = false` or `AOX_AUTO_MODE=off` is the kill switch and forces manual
mode. `AllowedOnce` is the only approving outcome; every approval writes
audit events. Path checks canonicalize and resolve symlinks, enforce the
workspace boundary, and reject UNC, device, ADS, environment-expansion, and
protected paths. Shell rules distinguish exact, prefix, and wildcard forms and
reject known dangerous patterns; unparsable or compound commands stay
conservative.

On Windows the shell runs through `aox-sandbox-win.exe`, which sits next to
`aox.exe` (or via `AOX_SANDBOX_WIN`). The helper derives a per-workspace write
SID and a per-run temp SID, grants inheritable write ACEs on the workspace and
a disjoint `--temp` directory, denies `FILE_DELETE_CHILD`, creates a
`WRITE_RESTRICTED` token, starts `pwsh.exe` (preferred) or System32
`powershell.exe` with `CreateProcessAsUserW`, forwards stdio pipes in streaming
chunks, and owns the process tree with a kill-on-close Job Object. The helper
resolves an absolute PowerShell path and sets
`NoDefaultCurrentDirectoryInExePath` so the workspace cannot shadow the
executable; shell children receive a filtered environment (excluding internal
`AOX_*` and sensitive variables) rather than a minimal allowlist.
`aox-lsp` adds an optional read-only `lsp` tool for definition, references,
implementation, and hover. `[lsp]` is disabled by default; enabled servers are
trusted configs (`command`, `args`, `env`, `extensions`, `root`,
`request_timeout_ms`). A file routes by extension to the first matching server,
which starts lazily over stdio with Content-Length framed JSON-RPC. The tool
opens and synchronizes documents in memory, converts 1-based positions to
UTF-16, and never edits files. Timeouts and server exits surface as tool
errors.

Git commands require approval because repository config can invoke external
programs. Every confined execution carries a `SandboxExecutionPolicy`: mode,
canonical workspace root, additional roots, session id, and the requested read
and network dimensions. Shell calls resolve it from the live directory; MCP
stdio servers carry it at spawn. Classification applies structured
runner-failure rules first (a matching nonzero exit code plus a fatal signature
on one non-informational stderr line), then the backend's denial dialect; a
denial marker on a successful command is ignored. Windows reports `Partial`
enforcement and lists read, network, and IPC as unenforced: reads and network
are not confined, the Low integrity label is unavailable to a standard user,
and the workspace ACL grant is standing. A policy that requests network denial
or workspace-only reads fails closed on this backend instead of running
unconfined; other platforms fail closed for every confined mode. Hooks, LSP
servers, the git-status probe, MCP HTTP/WebSocket transports, and proxied MCP
tool bodies are explicitly outside this seam (see `SECURITY.md`). The internal
review is in [`security-review-2026-11-26.md`](security-review-2026-11-26.md).

### User questions

`ask_user` presents one to four structured questions (id, short header, text,
two to four options, single or multi select) and blocks until the host answers.
The tool call is the durable question and its tool result is the durable
answer; `QuestionProjection` in `aox-api` folds `ToolCall`, `ToolStarted`, and
`ToolResult` into a `pending_question` view, so nothing is stored twice and a
crash-recovered call settles as unknown instead of staying answerable. The host
`QuestionGate` is injected through `ToolContext`; the core gate buffers an
answer that arrives before the tool awaits it and resolves once. A missing or
unreachable answerer returns `QUESTION_UNAVAILABLE`, cancellation returns an
aborted tool result, and an answer batch is validated against the request (one
answer per question, known options, single/multi-select rules) before the
model sees it. The TUI renders a question modal, the SDK exposes the
`userQuestions` capability and a `user-questions/request` reverse request, and
ACP defines the `session/request_user_question` extension. A question request
can carry a presentation intent (plain, plan review, approval) for programmatic
callers; the `ask_user` tool always uses the plain intent (D-86), and
`exit_plan_mode` uses the plan-review intent with the plan as detail (D-87).

## Context and memory

Workspace trust is explicit and persisted in `~/.config/aox/trust.json`;
project configuration cannot grant it. Untrusted runs ignore project
`.aox/config.toml`. A trusted project config can steer non-capability settings
and add deny rules, but cannot add allow rules, enable bypass/accept-edits
mode, define MCP servers, hooks, LSP servers, ACP subagent commands, or a
plugin market, or interpolate arbitrary parent secrets. It loads
together with the `.git`-bounded
`AGENTS.md` chain, `.aox/rules` (including lazy `paths:` rules), and the
`.aox/memory` index. Memory has three levels: managed
(`%PROGRAMDATA%/AOX/memory`), user (`~/.config/aox/memory`), and project
(`<workspace>/.aox/memory`, trusted only). Each level's index and recalls merge
with managed > user > project precedence; merged indexes carry an age, and
recall adds a level bonus. Only the project level is written by `memory_write`.
Includes are depth-limited, cycle-checked, and contained to
the instruction root. Memory recall is deterministic and lexical;
session memory is a sectioned digest derived from the log, written atomically
with coverage and digest markers and with empty or duplicate content omitted.
A digest matching its marker can serve as a manual compaction checkpoint
without a model call, and a failed summary falls back to it. Trusted workspaces
also get a stable memory prompt section and a bounded `memory_write` tool that
validates frontmatter, updates one deduplicated index line, and rejects
secrets; the tool is absent in untrusted workspaces and read-only subagents.
Memory writes and injections pass a secret-redaction backstop. Persisted always-allow rules are replayed only when
the session workspace and launch context are trusted.

## Subagents

`aox-subagent` runs in-process one-shot children with their own JSONL session,
cancellation token, and dedicated Tokio runtime. A child at a depth below
`[subagent] max-depth` also receives `task`, `list_agents`, `wait_agent`,
`interrupt_agent`, and `send_message`, so delegation can nest; the task allow
rule is scoped to that child policy, and a child at the depth limit is told it
cannot delegate further. Children with the skill or MCP providers also receive
the `skill` tool and the parent's MCP tools, filtered by the preset like every
other tool. Children may otherwise use `read_file`,
`list_dir`, `glob`, `grep`, and `todo_write` only. An `AgentCatalog` of built-in
(`explore`, `review`, `plan`), user, and trusted project presets can be selected
with `task.agent`; a preset may narrow the read-only tool set, choose a model,
tighten the permission mode, and lower the step cap. A preset that declares
`write` or shell prefixes may add workspace write/edit and prefix-scoped shell
tools; the child policy allows only those tools and matching shell prefixes,
and the approval on the parent `task` call covers that scope. Foreground `task`
calls return the child result; background calls deliver
one Plugin user-role notice to the parent. The task registry exposes status, output, usage, tool count, and
duration; the TUI F5 panel renders it and can stop running children. Child
sessions carry non-surface `aox.subagent` metadata (preset and name), so the
task registry can be rebuilt from the log after a restart. A shared `TeamHandle`
gives the parent and every child one CAS-guarded task board (status, owner,
dependencies, version) and per-owner mailbox through the `team` tool; only the
owner may complete a task and dependencies must be completed first. The board
is a `team.json` sidecar in the session directory: every operation takes an
exclusive file lock, reloads, mutates, and writes atomically, so resumed
sessions and two processes share one board. A child whose policy asks for
approval relays a permission request to the lead through the same board; the
lead's `team` tool lists it and `approve`/`deny` answers it, and the child
continues with that decision. The `coordinator` preset prompts a child to split
work into dependent tasks and route them by owner. `send_message`
resumes an idle child or forks it, while `list_agents`, `wait_agent`, and
`interrupt_agent` operate on the durable catalog. All children are cancelled
and joined at shutdown. `[subagent]` configures
enablement, depth, active capacity, a default model, and extra prompt text;
providers are named in a registry and `task.provider` selects one (default
`in-process`). Providers advertise `agentPreset`, `outputSchema`, and
`depthLimit` capabilities; the task tool rejects a request for an unsupported
option instead of ignoring it. An `output_schema` is an object-rooted schema in
a closed subset; the provider parses the child's final message as JSON,
validates it, and returns the value as the tool's canonical result. A child
starts in the caller's directory unless the request names another one.
`[subagent.acp]` registers an out-of-process `acp` provider: a fresh process
per activation speaks newline-delimited JSON-RPC over stdio (`initialize`,
`session/new`, one `session/prompt`, and `session/load` for a resumed child),
collects committed `agent_message_chunk` text, auto-answers permission requests
from configuration, scrubs credential-shaped environment variables, and maps
the ACP stop reason. It advertises no preset, schema, or depth support.

## API and TUI

### Runtime assembly

`aox-api` is the composition root. `RuntimeBuilder` assembles the tool
registry, policy, approval service, MCP/LSP/skill managers, context sources,
and the agent from a typed `RuntimeProviders` set: sandbox, compaction,
memory, workspace, prompt, and an optional adapter. The TUI, ACP, and SDK open
sessions through the same builder, and `open_local_with_builder` lets a host
replace any slot; subagent children inherit the parent's providers. Defaults
are the production implementations, so assembly behavior is unchanged. The
workspace provider resolves a new session's project root before the header is
written; existing sessions keep the recorded root, so policy, tools,
MCP/LSP/skills, and memory always name the same workspace.

The TUI composer turns `@path` tokens into image blocks (base64, 5 MiB cap) or
file references; ACP `session/prompt` and SDK `contentBlocks` accept text,
image, and file/resource-link content under the same caps. Providers send
images natively (Anthropic also inside tool results; OpenAI through a following
user message), cap a request at 20 images with explicit placeholders, and a
text-only adapter rejects images with `UNSUPPORTED_CONTENT`.

`CoreHandle` exposes submit (with a durable message receipt), steer, queue
list/edit/remove, `cancel(reason, keep_inbox)`, `when_idle`, `turn_limited`,
`status` (`Idle`, `Running`, `Maintenance`, `Disposed`), permission responses,
event subscription, projection snapshots, derived conversation views, session
list/prune, diagnostics, and task controls. The core owns one `ProjectionRegistry`: usage, todos, request
(model/provider/context), turn, approval queue, permission mode, and status. It
replays at open, applies each event once, and exposes `ProjectionSnapshot`s
with `as_of_seq` through `CoreHandle::projections()` and
`CoreEvent::Projections`; `ConversationView` usage, last turn, and pending
approval come from the same projections. Messages and tool cards come from the
persistent incremental surface view; snapshots share unchanged message/card
lists through `Arc` caches. A frontend-level read-only session view is still
F6-04.
`CoreEvent` carries raw session events, derived conversation views, transient
frames, status, queue changes, and approval requests. Frontends never fold
logs or evaluate policy. `[ui] notifications` selects BEL, OSC 9, and/or a
window-title escape for first approvals and new subagent notifications; the
messages are control-character stripped and bounded, and the first transcript
snapshot primes history so a resume does not replay old notices.

The F4 settings panel edits provider, model, API-key variable, and permission
mode, persists locale/notifications, and can revoke workspace trust; permission
mode changes apply live while provider changes wait for a new session. The TUI
renders a header (provider/model, workspace, session, usage), a
height-cached virtual transcript with markdown assistant text, numbered diff
and tool cards, a multiline composer, and a footer. Ctrl+E expands diff
bodies, `NO_COLOR`/`AOX_THEME` adjust color output, and terminals below 40x12
show a stable minimum-size notice. F1 help, F2 sessions, F3 diagnostics, F4 settings, F5
tasks, and Ctrl+K commands are the primary surfaces. Switching sessions parks
the whole app and keeps its core running; returning drains queued events. The
read-only client opens a session with `Access::Read`, takes no writer lock, and
rejects every mutation. F3 also shows credential presence, sandbox and disk
state, locale, session cost, cache read/write and break attribution, token-size
counters, automatic decision counts, runtime metrics, and observed provider
health; `x` exports a redacted report, and `AOX_DIAGNOSTICS_FILE` enables the
JSONL trace. The palette is generated
from the typed slash-command registry: prompt, local, and panel commands, plus
user prompt files, when the workspace is trusted, project prompt files,
user-invocable skills, plugin commands, and MCP prompts named
`server:prompt`. An MCP prompt invocation fetches the prompt off-thread and
submits its rendered text as a notice message.
Aliases resolve at parse time; hidden and idle-only commands stay out of the
palette while a turn runs; the selected entry shows its description and
argument hint. Panel commands execute immediately even during a turn. Prompt
input is queued by priority: Ctrl+Enter steers the running turn (`now`), Enter
queues the next turn (`next`), and F8 holds input client-side (`later`) until
the core is idle with no queued message. `/context`, `/cost`, `/diff`,
`/export`, `/theme`, `/keybindings`, and `/doctor` open read-only panels; the
composer also executes `/name args` directly. Interaction depth: mouse capture
selects transcript rows and copies through OSC 52; Ctrl+F searches the rendered
transcript and n/N wrap through matches; a sticky first prompt and an unseen
pill appear while scrolled up. `~/.config/aox/keybindings.json` maps contexts
and chords to actions and hot-reloads on its modification stamp. Vim mode
(Esc, h/l/0/$, i/a/A, x, dd/yy, p) shares a kill ring with Ctrl+U/Ctrl+Y, and
Ctrl+R searches history. Large pastes fold into bounded placeholders, `@file`
tokens offer fuzzy completions, and image `@` tokens render as composer chips.
`AOX_THEME=auto` selects light or dark from `COLORFGBG`. Search, mention, and
info panels use a bottom modal layer. The approval modal defaults to deny; Ctrl+C cancels the
turn. Rendering is dirty-driven, token
deltas are coalesced per frame, and the terminal is restored on every exit
path.

## Credentials and secret references

`aox-credentials` owns credential values; configuration only names them.
A `CredentialRef` is a POSIX-style environment-variable name, and a
`${credential:NAME}` placeholder may appear in provider headers, MCP header and
environment values, LSP environment values, and ACP environment values. The
parser validates the name, resolves it on every operation, and fails the whole
value closed when the reference is missing or malformed. Provider API keys,
the MCP bearer-token variable, and the OAuth client-secret variable resolve
through the same reference layers instead of reading the process environment
directly. `CredentialInfo` exposes only `configured`, `source`, `writable`, and
a bounded masked preview; values, records, errors, and exports never contain a
secret.

Resolution order is fixed: the stored value wins, then the process environment,
then `<workspace>/.env`, then `<home>/.config/aox/.env`. Stored values reject
empty strings, and an empty fallback is treated as absent rather than as a
configured secret. The store re-reads its file on every operation, so an
external edit is visible without restarting the process. A corrupt or
unreadable store fails mutations and resolution closed instead of silently
falling back.

The local store lives at `~/.config/aox/credentials.bin` (override with
`AOX_CREDENTIALS_FILE`). On Windows the JSON document is encrypted with DPAPI
at user scope and an application entropy value, so another user or machine
cannot decrypt it. Other platforms rely on an owner-only file; this is a
documented platform limitation. Writes take an exclusive sidecar lock,
serialize the document, and replace the file atomically.

Credential records use the `<owner>/<id>` address space for plugin-held grants.
The only write path is a serialized `modify_record` callback, which makes token
refreshes safe across processes. MCP OAuth grants are stored as
`mcp-oauth/<server>` grant records; a legacy plaintext `mcp-oauth.json` is
imported once and removed after every grant is committed. Diagnostics report
credential presence through the same layers but never include the store path
or a value.

## Errors and diagnostics

Every user-visible failure carries a stable `ErrorCode`, a Fluent message key,
and an optional redacted detail. `aox-types::error` defines both closed sets in
one table, so the generated `ErrorCode::ALL`/`parse`/`as_str` and
`MessageKey::ALL`/`english` views cannot drift apart. `AoxError` (re-exported as
`aox_api::Notice`) redacts its detail in constructors and on deserialization,
never serializes its source, and formats as `CODE: English (detail)`.

Classification happens once in the layer that understands the failure: provider
adapters map HTTP and stream conditions, built-in tools emit their own variants,
`StoreError::error_code` (in `aox-session`) supplies the session condition code, and ACP/SDK report
`{code, messageKey, detail}` in JSON-RPC error data while malformed protocol
frames keep numeric codes and raw text. No consumer routes on message text or on
a code substring. The TUI localizes the key in the footer, diagnostics, tool
cards, and the turn-end line; F6 opens an error-details overlay with the code,
the localized message, and the redacted detail. Persisted `ToolErrorInfo.code`
and turn-end codes stay strings so old logs remain readable; producers can only
supply an `ErrorCode`, and readers fall back for values written by another
build. The complete code-to-message table is in [errors.md](errors.md).

## MCP and external processes

`aox-mcp` is a local Model Context Protocol client. It starts configured stdio
servers on a dedicated runtime thread, performs the `initialize` handshake,
discovers tools and resources, and registers every server tool as
`mcp__<server>__<tool>` in the normal tool registry. Resource-capable servers
also get `list_resources` and `read_resource` tools. Names are sanitized to
`[A-Za-z0-9_-]`, capped at 64 characters, and disambiguated with a short hash on
collision.

Prompt-capable servers get a `prompt` tool that lists prompts with their
required arguments and renders a selected prompt as role-tagged content blocks.
Resource-capable servers get list/read and subscription tools; resource
templates are listed with a marker, text and image contents are preserved, and
other binary or audio content is explicitly omitted with its MIME type and
size. No MCP content is silently dropped.

An opt-in browser preset selects a pinned Playwright (`@playwright/mcp@0.0.80`)
or Chrome DevTools (`chrome-devtools-mcp@1.9.0`) Node stdio server. Both launch
isolated profiles; the browser is headed by default, and extra args can add
headless or endpoint options. A preset entry conflicts
with command, URL, cwd, headers, auth, and OAuth fields; extra args and env are
appended. The preset disables MCP sandboxing because the Windows launcher is a
batch file and the browser must leave the workspace, but every browser tool is
still open-world and requires approval. Each session assembles its own manager,
so the preset starts one browser client per session, namespaces tools as
`mcp__<name>__<tool>`, and stops the client on session shutdown. The `/mcp`
panel's `b` action adds the Playwright preset to the current session.

MCP tools are fail-closed: they are open-world and require approval unless a
rule allows them. Rules can target `mcp__<server>` for a whole server or
`mcp__<server>__*` for its tools; names cannot cross those scopes, and
content-scoped MCP rules are rejected. Tool annotations may only widen safe
capabilities: `readOnlyHint` marks a tool read-only, and `idempotentHint` makes
that read-only tool concurrency-safe; destructive and open-world hints never
lower the conservative defaults. `on_demand` keeps a server's tools deferred
until `load_tools` admits them. Instructions are escaped, bounded, and injected
as a framed Plugin context message. Startup failures are isolated per server;
`fail_on_startup` can make one fatal. A failed server does not remove tools
from the others.

stdio framing is one JSON-RPC object per line; the 16 MiB inbound cap is
enforced incrementally, and stderr keeps a bounded, secret-redacted tail that
never enters the protocol stream.

A server may instead be a Streamable HTTP endpoint. The client POSTs JSON-RPC
with `Accept: application/json, text/event-stream`, replays `Mcp-Session-Id`,
adds configured headers and an optional bearer token read from
`auth_token_env`, and accepts JSON or SSE responses. Redirects are disabled,
URL credentials are rejected, and header/token values never enter `Debug`.
401/403 is `MCP_AUTH`; a 404 after a session is expiry. Safe list/initialize
requests retry network and 5xx failures with exponential backoff, while tool
calls never retry. A GET SSE stream reconnects with backoff and forwards
notifications; `tools/list_changed` rebuilds the manager's tool snapshot
atomically. WebSocket MCP uses one JSON-RPC message per frame with header/bearer
auth. HTTP servers may use OAuth instead of a static token: protected-resource
and authorization metadata discovery, dynamic client registration, PKCE S256
with a loopback callback, refresh, and `insufficient_scope` step-up. Grants are
stored beside the approval store and a server without a usable grant reports
`needs-auth`; the `/mcp` panel starts authorization and shows the URL. The
manager also adds, edits, removes, enables, disables, restarts, and probes
servers, and reports connected, needs-auth, failed, and disabled states.
`sampling/createMessage` is advertised and routed to the active LLM adapter;
`roots/list` returns the workspace file root. `elicitation/create`
is advertised and answered through the host question gate, with form fields
mapped to questions and URL mode asking before an external page; an
`elicitation` hook may deny or supply a programmatic response first. A live
core's request schema is assembled when it opens, so tool changes from a
manager operation apply to later assemblies, while the initial on-demand
catalog loads through `load_tools`. Children receive an allowlisted environment
plus explicit config values, never the caller's full environment. Tool calls
have a 60-second default timeout and observe AOX cancellation. The manager
terminates the process tree on Windows (`taskkill /T /F`) in addition to
`kill_on_drop`. Per-server mode defaults to `read-only`; `workspace-write`
pre-creates `.aox` and adds workspace write plus deny ACEs on `.aox` and an
existing `.git` directory or worktree file, and `off` is an explicit opt-out.
It runs an absolute native `.exe` through
`aox-sandbox-win --stdio`: the helper forwards the three stdio pipes, creates a
private temp, uses a restricted token and a memory/process-limited kill-on-close
Job Object, and fails closed without an unsandboxed fallback.
`crates/aox-mcp/README.md` has the full invariants. Configured stdio and HTTP
servers are trusted code, but a server built from configuration does not start
until its authority digest is approved for this workspace. The approval file
stores only digests; changing a command, URL, argument, environment, header,
working directory, sandbox, enabled surface, or OAuth options invalidates the
approval and shows the server as pending. Plugin-provided servers are bound by the plugin
install digest and grant instead. Approval is not a signature, and the sandbox
is write confinement only. The plugin mechanism choice is
[ADR-011](adr/0011-dynamic-plugins.md); the threat model and corpus are in
[p8-plugin-security.md](p8-plugin-security.md).

`aox-plugin` adds a data-only `plugin.json` layer over the same MCP transport.
A local market index format 1 lists exact SemVer versions with relative package
paths, declared manifest/tree/entrypoint digests, exact dependency edges, and
user-config declarations. Install copies a version into the registry-owned
package store, verifies its digests, and replaces the active entry; rollback
re-verifies the recorded previous version. Dependency closures resolve before
any copy, enterprise strict mode requires digests and confines sources, orphan
collection keeps the active version plus a bounded number of newer ones, and
userConfig secrets reach the child environment while views and Debug output
expose only names. The `/discover` panel searches the configured index and
installs, rolls back, or collects versions (D-94).

A plugin is installed by reference, disabled by default, and enabled only with a
grant no broader than its manifest. The registry is strict and fail-closed;
every load re-hashes the canonical manifest, entrypoint, and a bounded tree.
`PluginHost` exposes granted tools/resources/instructions; `aox-api` appends
enabled records to ordinary MCP settings and loads their granted command,
skill, agent, hook, LSP, and prompt-section contributions when core settings
are assembled, so TUI, ACP, and SDK share one path and plugin tools use the same
policy and approval pipeline. Plugin commands, skills, and agents sit below
user/project content; prompt sections become framed untrusted instruction
context; hooks and LSP servers execute at user trust, and plugin LSP env values
cannot reference credentials. Each surface needs its capability and grant, and
contribution-only plugins need no executable. The `/plugin` panel lists installed plugins with digest status,
declared and granted surfaces, contribution counts, and MCP server status;
install, enable, disable, uninstall, and refresh call the same registry, and an
installed plugin stays disabled until enabled. `[plugins]` selects a local
market index and strict mode; the `/discover` panel searches that index,
installs or rolls back exact versions, and collects orphans. There is no CLI
subcommand, remote registry protocol, or in-process loader.
See [p8-plugin-host.md](p8-plugin-host.md). The P8-06 deterministic classifier
is wired into the Auto gray zone after every deny-first check; its evaluation is
in [p8-classifier.md](p8-classifier.md).

## ACP automation adapter

`aox-acp` advertises the prompt capabilities it actually enforces: text,
images, and embedded file links are accepted, while audio is not. It also
advertises `loadSession`, list/resume/close session capabilities, and Streamable
HTTP MCP support; SSE-only MCP transport is not advertised. Sessions return the
available permission modes, and `session/set_mode`/`session/set_config_option`
apply a mode at runtime. The SDK adapter implements `session/query` as prompt,
wait, and final assistant text; it streams every session event, including Plugin
task notifications. ACP also forwards user and Plugin updates. Both adapters
bridge `ask_user` (ACP via the `session/request_user_question` extension, the
SDK via `user-questions/request` after the client opts in with
`userQuestions`), and both support a working-directory change at a turn
boundary with the same trust rules.

`aox-acp` is a separate binary, not a subcommand of `aox`. It speaks
newline-delimited JSON-RPC 2.0 over stdio using ACP v1. The controller sends
`initialize`, `session/new`/`session/load`/`session/resume`, `session/list`,
`session/prompt`, `session/cancel`, and `session/close`; the adapter sends
`session/update` notifications for committed assistant messages, reasoning, and
tool-call lifecycle, and `session/request_permission` requests with allow-once,
always-allow, and reject choices. `session/list` returns newest-first summaries
ordered by creation time and session id, accepts an opaque canonical cursor and
an optional `limit` (1–100, default 100), and emits `nextCursor` only when
another page exists. `session/load` opens a persisted session without
continuing an interrupted turn; `session/resume` keeps its explicit
`continueInterrupted` behavior.

Each session owns a `CoreHandle`. One prompt runs at a time per session; the
event pump serializes updates and the prompt response follows the final
committed update. A session prompt is text plus resource-link references;
images and `session/set_config_option` are accepted. Session list/resume/close
are automation extensions over the standard surface. Project configuration is
loaded only for a trusted workspace; `--trust-project` names the process
directory. ACP-supplied MCP servers may use absolute stdio commands or a
Streamable HTTP URL with headers; HTTP servers validate URL, transport, and
header constraints through the same MCP config path as user-configured
servers.
stdout carries only protocol frames; diagnostics go to stderr.

## SDK automation adapter

`aox-sdk` is the DSH-shaped SDK JSON-RPC server, also a separate stdio binary.
The controller calls `initialize` with a canonical working directory, provider,
model, optional `maxTokens`, and an `approvalRequests` opt-in; then
`session/prompt` with ordered text/image content blocks. A prompt returns the
identity of the queued user message, not a turn result. `session/wait` returns
after the root and its managed subagents are idle, queued input is drained, and
the session sequence is stable. `session/resume` reopens a persisted session;
`session/working-directory/get` reports its workspace; `shutdown` closes every
root.

Every newly committed `SessionEvent` is forwarded as `session.event`, and
whole-agent transitions are sent as `session.status`. The `initialize` response
advertises command, host-hook, and reload capabilities. `commands/list` exposes
the SDK-safe subset of the shared `aox-commands` registry (prompt commands,
user-invocable skills, plan, goal, compact, and cancel); `commands/dispatch`
executes plan and goal changes without a model turn and submits prompt/skill
commands as ordinary user messages with their tool and model metadata applied.
`commands/reload` re-discovers user and trusted project commands; `plugins/reload`
re-reads the plugin registry, refreshes commands, and upserts digest-verified
plugin MCP servers. When the client opts in with `hostHooks`, prompt hooks are
forwarded as `hook/prompt` requests with the condition and payload, and the
client's JSON response drives the hook decision. When approval handling is
enabled, the adapter sends `approval/request` with the tool, call id, and reason,
accepting only allowed-once, rejected, or cancelled; with approvals disabled,
asks fail closed as rejected. Unknown SDK session names lazily create a root
session; a UUID name is used as the durable session identity and any other name
derives a stable UUIDv5, so `session/resume` works after a restart. A resumed
session must belong to the initialized workspace. Project configuration still
loads only after workspace trust, and `--trust-project` names the process
directory.

The SDK surface is deliberately smaller than DSH: user questions use the opt-in
`userQuestions` capability; `session/query` and subagent notifications are
implemented; `timeZone` is validated but not applied; images require non-empty
accompanying text; and an approval grants only one operation. stdout is
protocol-only.
`crates/aox-adapter` holds the shared newline framing, config loader, and MCP
config validation used by both adapters.

## Profiles and patch layers

`[profiles]` names ordered patch stacks: `active` selects the default profile
and `definitions.<name>.patches` lists patch ids in application order. Patch
ids are plain Rust values registered by the runtime (`provider.anthropic`,
`provider.openai`, `model.sonnet`, `model.haiku`, `tools.read-only`,
`policy.manual`, `policy.auto`); a profile can overlay provider, model, allow
and deny rules, and permission mode without executing configuration code.
Unknown profile names, empty or duplicate patch lists, and unknown patch ids
fail closed before the session is created. Applying a profile returns an
`AppliedProfile` that snapshots the pre-profile settings; reverting restores
the exact baseline, including capability-derived fields.

A definition may also carry five optional ordered capability lists:
`plugins`, `mcp_servers`, `hooks`, `skills`, and `agents`. An absent list
leaves that kind exactly as assembled; a present list, including `[]`, is an
exact allowlist in listed order. The lists only select from what the config,
user/project roots, and enabled plugins already supplied: they cannot enable a
disabled plugin, install a market item, approve an MCP digest, define a hook or
skill, or widen a plugin grant. `plugins` gates every plugin-derived kind
first; per-kind lists then filter and order the gated set. Config items are
never removed by plugin selection.

Reference identities are stable: plugin manifest ids, MCP server names, skill
`SKILL.md` names, agent preset names, config hook ids, and host-assigned plugin
hook ids (`plugin:<plugin-id>/<relative-path>#<index>`). Config hooks without
an explicit `id` are not individually addressable; they survive when the
`hooks` list is absent and are dropped when it is present. `plugin:` ids are
reserved for plugin contributions and cannot be authored in config.

Plugin contributions are attributed once when settings are loaded. A profile
rebuilds plugin-derived hooks, LSP servers, MCP servers, skill roots, agent
files, command files, and prompt sections from that attribution rather than
re-reading the registry, so reapplication cannot duplicate items and selection
cannot widen a grant. Unknown, duplicate, disabled-plugin, unselected-plugin,
and over-cap references fail closed before the session directory is created.
Reopening a session whose header names a profile whose referenced item has
disappeared also fails closed; there is no silent fallback to the active
profile. The TUI and SDK read `CoreHandle::assembly()` for their command
palettes and plugin reloads instead of the global plugin registry.

The selected profile is applied before adapter resolution and runtime assembly,
after the effective workspace and trust decision are known. A new session
writes the selection into its header; reopening uses the header profile even
when the current configuration selects another one. There is no Cordis or
in-process plugin runtime.

## Configuration, performance, and quality

Configuration precedence is launch flags > explicit `--config` >
`AOX_PROVIDER`/`AOX_MODEL`/`AOX_LOCALE`/`AOX_SESSION_ROOT` > project
`.aox/config.toml` > user `~/.config/aox/config.toml` > defaults, with typed
values and `${ENV}` interpolation only. Allow rules union across sources; deny
rules union and can only widen. A missing explicit `--config` is an error.
`[session].retention_days` (default 30; 0 = no age filter) is accepted only
from user config or `--config`; project config cannot set it. The default
provider is `mock`.

The agent keeps one `SurfaceCache` and one `RequestAssembler` across turns.
Appends extend one shared message vector in place; a positional replacement or
a malformed-history repair rebuilds it. Request construction clones the shared
`Arc`, so a step that adds one message does not copy the transcript. A replay
test rebuilds the same provider request from the log.

`crates/aox-bench` records startup, 10k-event derivation, cached surface tail
append (fold only and with message materialization), 10k-event session open,
1k-event append, and tool-scheduling medians against `benchmarks/baseline.json`;
a 20% regression and the 5 ms cached-derive ceiling fail. TUI latency budgets are
covered by the release latency test. Idle and 100k-token RSS are measured by
`scripts/measure-rss.ps1`; binary size and LLVM snapshots are in
`benchmarks/size.md`. `fuzz/` holds the cargo-fuzz targets for session-event
JSON and permission-rule parsing. Security boundaries are in `SECURITY.md`.
