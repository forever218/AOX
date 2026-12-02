# AOX V3 UI/UX Design: TUI Interaction, Model/Provider Switching, and GUI-Ready Contracts

Date: 2026-12-01. Status: V3 design proposal; no V3 implementation has started.
Audience: AOX core, TUI, SDK/ACP, and future GUI maintainers.

This document is the working design for the V3 user-experience line. It starts
from a code-level audit of the current TUI and proposes a frontend-neutral
interaction layer that the ratatui TUI and a future egui GUI can both consume.
It deliberately does not implement the GUI and does not add a second session
store. The session JSONL log remains the single source of truth.

## Contents

- [0. Executive summary](#0-executive-summary)
- [1. What exists today](#1-what-exists-today)
- [2. Goals, non-goals, and principles](#2-goals-non-goals-and-principles)
- [3. Target architecture](#3-target-architecture)
- [4. Interaction model](#4-interaction-model)
- [5. Provider and model catalog](#5-provider-and-model-catalog)
- [6. Surface-by-surface design](#6-surface-by-surface-design)
- [7. Future GUI contract](#7-future-gui-contract)
- [8. i18n, theme, accessibility, and performance](#8-i18n-theme-accessibility-and-performance)
- [9. Test and acceptance matrix](#9-test-and-acceptance-matrix)
- [10. Migration roadmap](#10-migration-roadmap)
- [11. Risks and open decisions](#11-risks-and-open-decisions)
- [12. Evidence and reference index](#12-evidence-and-reference-index)

## 0. Executive summary

The current TUI is a functional but keyboard-only transcript viewer with a
multiline composer and a stack of modal text panels. The core/data plane is
strong; the product interaction layer is not. The main conclusions are:

1. The TUI needs an interaction foundation, not a coat of paint. It has no
   click hit-testing, hover, focus/tab order, buttons, reusable list/picker
   components, or general overlay stack. Mouse capture is enabled but only
   selects transcript text and scrolls (`crates/aox-tui/src/lib.rs:313-328`,
   `crates/aox-tui/src/mouse.rs:1-105`).
2. `app.rs` is 3,859 lines with a 119-field `App` struct and about twenty
   overlay flags (`crates/aox-tui/src/app.rs:161-282`); `screens.rs` is a
   ~99 KB module whose 70-line `render` dispatcher selects among one-off
   per-surface renderers (`crates/aox-tui/src/screens.rs:19-88`). Adding a
   surface means editing `App`, key routing, render ordering, help text, and
   footer text separately.
3. Provider/model switching is a core capability gap, not a TUI widget gap.
   The config has one provider route; the adapter is built at session open;
   `/model` only opens a four-row text settings panel and requires a restart
   (`crates/aox-config/src/lib.rs:252-269`,
   `crates/aox-api/src/lib.rs:1461-1537`,
   `crates/aox-tui/src/app.rs:2020-2023`). A picker without a catalog, router,
   and durable selection would display a lie.
4. V3 must introduce a renderer-free UI kernel (`aox-ui`), a provider/model
   catalog in core, typed UI intents and action metadata, and an explicit
   focus/overlay/hit-region model. The TUI becomes a renderer/input adapter;
   the future GUI consumes the same view models and intents. No provider/model
   list or action vocabulary may live only in `aox-tui`.
5. The first deliverable should be the architecture and the model/provider
   foundation, followed by mouse/focus/palette, then the richer surfaces. A
   big-bang TUI rewrite is a risk; migrate surface by surface with parity
   tests.

The recommended dependency direction is:

```text
aox-types / aox-session          durable DTOs and event log
        |
aox-config / aox-credentials     provider/model definitions and secrets
        |
aox-api                          CoreHandle, routing, projections, sessions
        |
aox-ui                           renderer-free UI kernel:
                                 snapshots, intents, focus/overlay/list/picker
                                 state, action catalog, model-selection view
        |
aox-tui              aox-gui (future)              aox-sdk / aox-acp
ratatui + crossterm    egui/eframe                   headless JSON-RPC
```

`aox-ui` must not depend on `ratatui`, `crossterm`, or `egui`. The GUI must not
depend on `aox-tui`. This is the enforcement boundary that keeps V3 features
out of the TUI.

## 1. What exists today

### 1.1 Verified current state

| Area | Current behavior | Evidence |
|---|---|---|
| Shell | Header line, transcript, multiline composer, fixed footer | `crates/aox-tui/src/screens.rs:19-43,110-163,784-968` |
| UI state | `app.rs` is 3,859 lines; one `App` struct with ~119 fields and ~20 overlay flags | `crates/aox-tui/src/app.rs:161-282` |
| Rendering | `screens.rs` is ~99 KB / 2,785 lines; a 70-line `render` dispatcher calls one-off per-surface functions, each a `Paragraph` over `Vec<Line>`; no `List`, `Table`, `Tabs`, `Button`, `Gauge`, or stateful widget | `crates/aox-tui/src/screens.rs:1-90` |
| Input | Blocking one-event loop; one keyboard action enum; no focus graph | `crates/aox-tui/src/lib.rs:272-342`, `crates/aox-tui/src/keymap.rs` |
| Mouse | Transcript selection and wheel scroll only; ignored whenever any overlay is open | `crates/aox-tui/src/lib.rs:313-328`, `crates/aox-tui/src/app.rs:851-880` |
| Overlays | Fixed `if/else` render precedence; input precedence is a second hand-written chain; one visible overlay | `crates/aox-tui/src/screens.rs:46-85`, `crates/aox-tui/src/app.rs:507-612` |
| Commands | Typed registry exists, but panels are booleans and per-panel single-letter handlers; `/model` opens settings | `crates/aox-commands/src/lib.rs:13-79`, `crates/aox-tui/src/app.rs:2011-2039,2313-2354` |
| Provider/model | One `[provider]` route plus one fallback; hardcoded adapter kinds; static catalog/prices keyed only by model id | `crates/aox-config/src/lib.rs:9-38,252-269`, `crates/aox-api/src/lib.rs:1461-1537`, `crates/aox-types/src/model.rs:23-72,96-151` |
| Switching | Settings edits persist config but do not update the live agent; model override is process-only and provider cannot change | `crates/aox-tui/src/app.rs:2313-2390`, `crates/aox-api/src/lib.rs:3771-3779`, `crates/aox-agent/src/lib.rs:847-866` |
| Resume | `SessionHeader` records cwd/profile, not a model route; the recorded profile can set provider/model at open, otherwise current config wins | `crates/aox-session/src/store.rs:24-58`, `crates/aox-api/src/lib.rs:2743-2757`, `docs/architecture.md:773-775` |
| Future GUI | `aox-gui` is an empty skeleton; no shared UI model exists | `crates/aox-gui/src/lib.rs:1-2` |
| Tests | 83 smoke tests, 15 snapshot assertions/files, latency/soak tests; almost all use `TestBackend` and direct `screens::render`; no hit/focus/mouse contract tests | `crates/aox-tui/tests/smoke.rs`, `crates/aox-tui/tests/snapshots.rs`, `crates/aox-tui/tests/latency.rs` |

### 1.2 What is already good and should be preserved

- The core is already frontend-leaning: `CoreHandle` is cloneable and owns the
  agent thread, projections, inbox, jobs, schedules, attachments, and MCP/plugin
  views (`crates/aox-api/src/lib.rs:2593-2630`).
- `ConversationView` carries `Arc<Vec<Message>>` and `Arc<Vec<ToolCardView>>`;
  unchanged snapshots share memory (`crates/aox-api/src/lib.rs:263-285`,
  `crates/aox-api/src/view.rs:10-78`). This is the right basis for cheap UI
  snapshots.
- The projection registry folds usage, todos, request, turn, approvals,
  questions, `policy_audit`, permission, working directory, status, goal,
  deliverables, and workspace changes. `ProjectionSnapshot` exposes them as
  raw JSON values (`crates/aox-api/src/projections.rs`,
  `crates/aox-api/src/lib.rs:3119-3137`); typed accessors are new V3 work.
- `aox-commands` is a typed, discoverable registry with aliases, availability,
  prompt commands, skills, and panel commands (`crates/aox-commands/src/lib.rs`).
- The composer already supports grapheme-aware wrapping, paste folding,
  `@file` mentions, and image/file attachment construction
  (`crates/aox-tui/src/input.rs`, `crates/aox-tui/src/attachments.rs`).
- The transcript is already cached and virtualized at the line level
  (`crates/aox-tui/src/screens.rs:189-303`), and latency/soak budgets exist.
- The policy/approval/question/goal/session event model is strong; V3 should
  build on it rather than invent another state store.

### 1.3 Structural problems to fix

1. **No retained interaction geometry.** Layout rects are local variables and
   discarded after drawing; no hit map exists. Every clickable feature would
   re-derive geometry or invent its own coordinates.
2. **Two sources of truth for modal state.** `App` booleans decide what is
   drawn; a parallel condition chain decides what receives keys. They already
   disagree: `info_panel`/`error_details` can consume keys while approval or
   question is rendered first (`crates/aox-tui/src/app.rs:519-548`,
   `crates/aox-tui/src/screens.rs:46-49`).
3. **No focus model.** `keymap::map_key(... help_open, approval_open,
   picker_open, question_open)` encodes context as a growing set of booleans
   (`crates/aox-tui/src/keymap.rs:62-120`); keybinding contexts have no
   settings/tasks/jobs/MCP/plugin contexts
   (`crates/aox-tui/src/keybindings.rs:17-27`).
4. **Metadata drift.** Shortcut-to-action data is duplicated in the keymap,
   footer, static help list, locale hint strings, and `action_from_name`.
   The footer already omits F6/F8/Ctrl+B/Ctrl+U/Ctrl+E
   (`crates/aox-tui/src/screens.rs:910-923`,
   `crates/aox-tui/src/keybindings.rs:219-254`).
5. **Blocking work on the UI thread.** `@file` walks the whole workspace
   synchronously on every keystroke while an `@mention` token is open
   (`crates/aox-tui/src/input.rs:99-152` via `app.rs:983-1010`);
   session listing/fork/prune, plugin market, MCP probes/OAuth, config writes,
   attachment reads, and diagnostics export also run synchronously from
   handlers (`crates/aox-tui/src/app.rs:1473-1528,2363,2490,2692,2730,2831-2944,3304-3449`).
6. **Hardcoded presentation vocabulary.** Over 150 inline `Color::` literals,
   hardcoded footer keys, and duplicated i18n hint strings live in the TUI
   (`crates/aox-tui/src/screens.rs`); the TUI formats provider/model runtime
   values but does not contain provider/model literals. Theme is a post-render
   remap (`crates/aox-tui/src/theme.rs:70-78`).
7. **Selection is not scroll-aware.** `finish_selection` passes a fixed
   `top_row=1` (`crates/aox-tui/src/app.rs:857-860`); `take_text` never adds
   `scroll_top`, and only committed cache lines are addressable
   (`crates/aox-tui/src/mouse.rs:35-73`,
   `crates/aox-tui/src/screens.rs:202,235-242`). This is a correctness bug to
   fix as part of the hit/selection layer, not a cosmetic detail.
8. **Provider switching is open-time only.** `provider_adapter` eagerly builds
   one primary adapter and at most one fallback
   (`crates/aox-api/src/lib.rs:1461-1537`); provider/model/API-key settings
   edits do not reach the live agent (permission mode does apply live), and
   `SessionHeader` does not record the selected route
   (`crates/aox-session/src/store.rs:24-58`,
   `crates/aox-tui/src/app.rs:2335-2390`). The recorded profile is applied at
   open and can change provider/model before the adapter is built
   (`crates/aox-api/src/lib.rs:2743-2757`). The architecture note says provider
   changes wait for a new session (`docs/architecture.md:773-775`). V3 must
   replace that with an explicit, auditable next-step switch.
9. **No atomic resync for a second frontend.** `CoreHandle` exposes initial
   snapshots fixed at open; `ConversationView` has no `as_of_seq`; a late
   subscriber only gets future events; broadcast lag handling differs by
   frontend (TUI partial refresh, SDK log-only, ACP silent). A GUI needs a
   subscribe-then-snapshot resync protocol.

## 2. Goals, non-goals, and principles

### 2.1 Goals

- Make the TUI feel like an application, not a command shell: clickable rows,
  buttons, tabs, chips, menus; hover/focus/pressed states; keyboard parity.
- Make model/provider selection a first-class, discoverable, session-scoped
  operation available from the conversation, the composer, `/model`, and the
  context bar.
- Make the same interaction behavior consumable by a future GUI without
  importing `aox-tui` or reimplementing command/model/approval logic.
- Keep the session JSONL log as the only message and selection truth; UI state
  is derived or transient.
- Preserve keyboard-first operation, terminal compatibility, i18n, and the
  existing safety model.

### 2.2 Non-goals

- Implementing the egui/eframe GUI in V3. Only the contract and headless
  adapters are in scope.
- Porting CC's React/Ink reconciler, Yoga layout, or cell-diff pipeline. Ratatui
  already provides layout and a diffing backend.
- A general-purpose plugin/slot UI framework, a second message store, or
  in-process runtime configuration code.
- Rewriting the core agent loop. V3 changes the UI seam and provider selection,
  not the turn engine.
- Making mouse mandatory or removing the keyboard command surface.

### 2.3 Principles

1. **One semantic action path.** Keyboard, mouse, palette, slash command, SDK,
   and future GUI all invoke the same typed intent or command ID. Only the
   gesture mapping is frontend-local.
2. **Keyboard-first, mouse-complete.** Every interactive region has a keyboard
   equivalent, visible focus, and an accessible label. Hover is additive.
3. **One visible truth.** The renderer draws from a snapshot; the session log is
   the ultimate truth; UI state never forks conversation or selection history.
4. **No TUI-only features.** If the GUI will need it, its state and operations
   belong in `aox-api`/`aox-ui`, not in `App` or `screens.rs`.
5. **Progressive disclosure.** The common path is a chip or a row, not a hidden
   F-key; advanced actions live in a searchable palette/help surface.
6. **Fail closed and explain.** Missing credentials, removed routes, unsupported
   effort, and unavailable providers produce typed errors with a recovery
   action; never silently switch.
7. **No source drift.** Generate footer hints, help, palette entries, and
   shortcut labels from the action/command registry.

## 3. Target architecture

### 3.1 New crate: `aox-ui`

`aox-ui` is a **renderer-free UI kernel**, not a widget library. It depends on
`aox-api`, `aox-commands`, `aox-config`, `aox-types`, and `aox-i18n`; it must
not depend on ratatui, crossterm, egui, or any terminal type. Provider/model
catalog views and selection validation live in `aox-api` (built from the same
authorized config, credential status, and adapter factory as the runtime) so
SDK/ACP can use them without depending on `aox-ui`. `ModelSelection`,
`SelectionScope`, and the durable selection payload live in `aox-types` and are
re-exported by `aox-api`/`aox-ui`, because `aox-session` cannot depend on
`aox-api`.

Recommended modules (start small; add models only as a surface needs them):

```text
aox-ui/src/
  lib.rs            UiHost, UiController, UiSnapshot, UiIntent, UiOutcome
  action.rs         ActionId, ActionDescriptor, ActionRef (bound payload)
  overlay.rs        OverlayId, OverlayKind, OverlayStack, dismiss policy
  list.rs           ListModel<T>, selection index, selection-into-view helper
  picker.rs         PickerModel query/recents/disabled reasons (no catalog copy)
  form.rs           FormModel, FieldId, validation, secret fields
  composer.rs       ComposerState, attachment chips, history, submit priority
  preferences.rs    shared recents/theme/last-default view (config-backed)
```

UI kernel modules do not define provider/model lists or command semantics. The
exact file split is provisional; the boundary is not: no rendering types, no
renderer-specific layout, no provider/model literals.

### 3.2 Ownership boundaries

| State | Owner | Notes |
|---|---|---|
| Messages, tool results, approvals, questions, goals, jobs, schedules, MCP/plugin registry | Core/session log + `aox-api` projections | Never duplicated as mutable UI state |
| Provider/model definitions and credentials | `aox-config` + `aox-credentials` | Secrets only through credential refs; views expose presence/source/mask |
| Provider catalog and selection validation | `aox-api` | Built from config/credentials/adapter registry; shared by TUI, GUI, SDK, ACP |
| Active session model selection | Session log event + projection | Durable; actual use also in `RequestHeader` |
| Overlay stack, list/picker selection index, palette filter, composer text/cursor, recents view | `aox-ui` | Transient UI state; not session content; no catalog copy |
| Active focus, hover, pressed, scroll viewport offset, layout rects, hit map, cursor placement, drawn cells | TUI or GUI renderer | Frontend-local; uses shared `FocusId`/`SelectionId` targets; must not leak into `aox-ui` |
| Configuration defaults, recents, theme, locale, mouse preference, dismissed hints | `aox-config` typed `UiPreferences` API | Versioned/atomic writes; shared by both frontends; not session message content |

`App` field migration is explicit; the end state is a renderer cache, not a
second application state:

| Current `App` field group | V3 owner |
|---|---|
| messages, tool_cards, usage, projections, pending_approval/question, goal, diagnostics, metrics | `UiSnapshot` derived from core |
| `help_open`, `settings_open`, `diagnostics_open`, `tasks_open`, `jobs_open`, `schedule_open`, `queue_open`, `plugins_open`, `mcp_open`, `discover_open`, `picker`, `palette`, `directory_picker`, `info_panel`, `error_details` | `OverlayStack`/surface models in `aox-ui` |
| `picker_filter`, palette filter, list selected indices, question answers, queue edit | shared list/picker/form models in `aox-ui` |
| `input`, `cursor`, history, kill ring, paste blocks, mention state | `ComposerState` in `aox-ui` (active cursor/IME renderer-local) |
| `scroll_top`, `follow_tail`, selection anchor/cursor, hovered element, hit map, transcript line cache | renderer-local |
| `commands` | `aox-commands` registry + `aox-ui` action descriptors |
| `diagnostics.provider/model`, theme/locale/notifications | core snapshot/catalog + shared preferences |

The `UiController` is the sole owner of `CoreHandle` and the only mutation path
for renderers. A renderer may cache drawing data but must not hold a second
mutable copy of conversation, approvals, model selection, or provider catalog.
Active focus and scroll viewport are deliberately renderer-owned; `aox-ui`
owns the logical targets, overlay stack, and item selection so the GUI can map
native egui focus to the same `FocusId`/`ActionId` vocabulary.

### 3.3 Snapshot, resync, and activity

A second frontend cannot safely rely on a raw broadcast. Add to `aox-api`:

- `CoreSnapshot { as_of_seq, conversation, projections, runtime, diagnostics,
  metrics, queue, activity, extensions, goal, recovery, capabilities,
  selection, catalog, notices }`.
- `ConversationView.as_of_seq` (or embed it in `CoreSnapshot`).
- `CoreHandle::snapshot() -> CoreSnapshot`.
- Typed projection accessors: `approvals()`, `questions()`, `permission()`,
  `working_directory()`, `request()`, `todos()`, `deliverables()`, and
  `workspace_changes()`, and `policy_audit()`. `ProjectionSnapshot` remains the
  wire form and currently exposes raw JSON values; these accessors are new
  work.
- `CapabilitiesView`: read-only, image/attachment limits, tools, skills,
  commands, permission modes, providers/models, jobs/schedules, plugins/MCP/LSP,
  subagents, compaction, goal.
- `ActivityView` (tasks/jobs/schedules/queue), `ExtensionsView` (MCP/plugins),
  and `InventoryView` (commands/skills) either in the snapshot or as typed
  projections with change events, so a GUI does not poll core getters.

Lock order for `snapshot()` must be documented and tested: take the existing
view lock, then projections, then queue/goal/status/runtime in one fixed order,
and record one watermark. Do not read conversation and projections separately
without a shared watermark.

Protocol:

1. Subscribe to `CoreEvent`.
2. Read `snapshot()` and record `applied_seq`.
3. Treat session events with `seq <= applied_seq` as already reflected.
4. Derived events (`Conversation`, `Projections`, `Status`, `QueueChanged`,
   `Stream`) are hints to refresh the corresponding typed accessor or snapshot;
   do not overwrite a newer snapshot with an unsequenced older derived event.
5. On broadcast lag, call `snapshot()` again and replace derived state. A
   `ResyncRequired` variant is not proposed until every derived event carries a
   sequence and replay semantics are defined.
6. Never treat an event receiver as the only source of state.

This matters for the TUI too: current lag handling only refreshes status/queue
(`crates/aox-tui/src/app.rs:1506-1513`), so a slow renderer can diverge today.

### 3.4 Typed intents, not renderer verbs

`aox-ui` defines semantic intents. Examples:

```rust
pub enum UiIntent {
    Submit { compose: ComposeRequest, priority: SubmitPriority },
    CancelTurn,
    Approve { id: ApprovalId, outcome: ApprovalOutcome },
    AnswerQuestion { call: ToolCallId, outcome: QuestionOutcome },
    SetPermissionMode(PermissionMode),
    SetWorkingDirectory { path: PathBuf, trust: bool },
    AddDirectory { path: PathBuf, trust: bool },
    PreviewPrune { keep: Option<SessionId> },
    ConfirmPrune { ids: Vec<SessionId>, keep: Option<SessionId> },
    SelectModel { selection: ModelSelection, scope: SelectionScope },
    SetDefaultModel { selection: ModelSelection },
    SetFallbackModel { selection: Option<ModelSelection> },
    SetEffort { effort: Option<String> },
    AddProvider { draft: ProviderDraft },
    UpdateProvider { id: String, draft: ProviderDraft },
    RemoveProvider { id: String },
    SetCredential { provider: String, secret: SecretString },
    ClearCredential { provider: String },
    TestProvider { id: String },
    ReloadConfig,
    RunCommand { id: CommandId, args: String },
    Compact,
    SetGoal(GoalCommand),
    KillJob { id: JobId },
    CancelSchedule { id: ScheduleId },
    McpAction { server: String, action: McpAction },
    PluginAction { id: PluginId, action: PluginAction },
}
```

`ComposeRequest { text, attachments: Vec<AttachmentRef>, priority }` and
`AttachmentRef` are shared types; `@path` parsing, image/file classification,
caps, and `AttachmentStore` access move into one shared builder. Native text
editing, cursor, IME, and viewport remain renderer-local.

`SelectionScope` ships `Session` and `Default` in V3. A `Turn` scope and global
model-context switch notice are deferred until the session/default flow is
proven; the durable selection event remains the audit record.

The renderer-local action enum (`TuiAction`/`GuiAction`) contains presentation
operations: `FocusNext`, `MoveCursor`, `ScrollBy`, `OpenSurface`, `ActivateHit`,
`HoverHit`, `ToggleMouseCapture`. Renderers map keys/clicks to those and
activate a `ActionRef` (ActionId + bound payload) that resolves to a
`UiIntent`.

`UiController`:

```rust
pub struct UiController { /* CoreHandle, projections, shell state */ }

impl UiController {
    pub fn snapshot(&self) -> UiSnapshot;
    pub fn dispatch(&mut self, intent: UiIntent) -> Result<UiOutcome, UiError>;
    pub fn apply_view(&mut self, action: ViewAction) -> Vec<UiEffect>;
    pub fn drain_events(&mut self) -> Vec<UiEvent>;
    pub fn resync(&mut self) -> Result<(), UiError>;
}

pub enum ViewAction {
    MoveSelection { list: ListId, delta: i32 },
    OpenOverlay { id: OverlayId },
    CloseOverlay { id: OverlayId },
    SetPickerQuery { picker: PickerId, query: String },
}
```

`UiHost` owns the session set and shared preferences; `UiController` owns one
session. `UiPreferences` includes theme, locale, mouse capture, bounded
`recent_model_routes`, `recent_providers`, and dismissed-hint ids; it is
versioned, atomically written, and read by both renderers. Per-session composer
drafts live in `UiHost`, not preferences.

```rust
pub struct UiHost {
    pub sessions: BTreeMap<SessionId, UiController>,
    pub active: Option<SessionId>,
    pub drafts: BTreeMap<SessionId, ComposerDraft>,
    pub attention: BTreeMap<SessionId, Attention>,
    pub preferences: UiPreferences,
}

pub struct SessionsView {
    pub id: SessionId,
    pub title: Option<String>,
    pub status: AgentStatus,
    pub route: Option<ModelSelection>,
    pub pending_input: usize,
    pub unread: bool,
    pub attention: Attention, // approval, question, error, completed
}
```

The TUI must not keep its own `SessionHost` parking model once `UiHost` exists;
background sessions are pumped by the controller and expose `SessionsView` to
the rail. A GUI can share the same host in-process. Per-session drafts and
scroll positions are keyed by `SessionId`, not by `App`.

`UiOutcome` reports what happened: message id, pending selection, opened
surface request, typed error, or notice. It does not carry renderer types.

### 3.5 Action and command catalog

There is one **action vocabulary** and one **command metadata registry**, with
no dependency cycle:

- `aox-commands` owns `CommandId`, titles/description keys, groups, keywords,
  aliases, availability, argument hints/schema, source, and default chord. It
  does not depend on `aox-ui` and does not contain `UiIntent`.
- `aox-ui` owns `ActionId`, `ActionDescriptor`, `ActionRef` with a bound
  payload (approval id, session id, model key, card id, job id), groups, surface
  tags, and the mapping from `ActionId`/`CommandId` to `UiIntent`.
- Non-command verbs (approve, deny, retry, copy, stop, expand card, queue
  edit/remove, model/permission chips) get descriptors in the same action
  catalog. Commands are a subset, not a second catalog.
- `HitRegion.action` is an `ActionRef`, not a bare static ID, so row-bound
  actions carry their target without renderer-specific logic.
- The palette, slash completion, footer hints, help, shortcut editor, and GUI
  menus all read the same descriptors. SDK/ACP consume command metadata from
  `aox-commands` filtered by their capabilities.

### 3.6 Capability discovery

Add `CapabilitiesView` so the TUI and GUI can hide or explain actions without
hardcoded conditionals: read-only, image input, attachment caps, tool/skill/
command counts, permission modes, provider count, model count, jobs/schedules,
MCP/LSP/plugins, subagents, compaction, goal. Emit `CapabilitiesChanged` when
config/reload changes it. ACP currently builds its mode list separately; it
should use the same capability view.

## 4. Interaction model

### 4.1 Shell and responsive layout

Wide terminals (>= 110 columns) use a four-region shell:

```text
120x40
+ AOX  ~/project  >  Anthropic / Sonnet 5.5 v  high  |  auto  |  working  42%  $0.12
+ sessions        | chat transcript                         | inspector
| > current       | user: ...                               | Plan / Context
|   yesterday     | assistant: ...                          | Usage / Diff
| + new           | [tool] read_file  done  >               |
+-----------------+-----------------------------------------+-----------------
| composer: > explain this change                                  [Send] |
| [@file] [image] [model: sonnet v] [mode: auto] [queue 0]                  |
+ context hint: Enter send | Alt+M model | Ctrl+K commands | ? help         |
```

80x24 collapses the rail and inspector into overlays/tabs; 40x12 keeps chat and
composer only:

```text
80x24                                 40x12
+ AOX  ~/project  Sonnet 5.5 v  auto  + AOX  ~/p  Sonnet v
+ chat                                + chat
| ...                                 | ...
+ composer                            + > ...
| > ...                               + Enter send
+ Enter send | Ctrl+K | ? help        + Ctrl+K  ? help
```

Segment priority for the context bar (drop from the right first): model chip,
permission chip, status, workspace, context/cost, session title. Hidden
segments remain reachable from the inspector/palette. Rail/inspector visibility
is a user preference; below 80 columns they are overlays opened from the
palette, not permanently lost. The GUI maps the same regions to panes and may
show all of them at once. Region identity comes from `aox-ui`; exact rectangles
remain renderer-local.

### 4.2 Overlay stack and focus

Replace booleans with one stack:

```rust
pub struct Overlay {
    pub id: OverlayId,
    pub kind: OverlayKind, // Modal, NonModal, Toast
    pub focus: FocusScopeId,
    pub dismiss_on_esc: bool,
    pub dismiss_on_outside: bool,
    pub restore_focus: Option<FocusId>,
    pub z: u16,
}
```

Rules:

- Exactly one modal owns input. Non-modal completion/toasts may coexist.
- Esc dismisses only the top dismissible overlay; Ctrl+C cancels the turn only
  when no modal is open, otherwise it follows the modal's cancel policy.
- Opening a modal closes incompatible overlays explicitly; no stale booleans.
- Async results carry a generation token and cannot reopen a dismissed overlay.
- Every overlay restores focus to its trigger on close.
- Render order and input order are the same stack, not two hand-written chains.

Focus model:

- `FocusId` stable per element; `FocusScope` per surface/overlay; explicit tab
  order; disabled skipping; remembered focus per scope.
- Tab/Shift+Tab cycles regions; arrows move within lists/grids; Home/End/PageUp/
  PageDown; Enter activates; Space toggles; Esc pops; Alt+1..8 jumps to primary
  surfaces; Ctrl+K opens the palette.
- Focus ring always visible, including in mono/high-contrast themes.
- Every overlay declares its initial focus; destructive approvals default to
  the safe action (deny), never a destructive default.

### 4.3 Hit map and mouse gestures

The TUI builds a versioned `HitMap` during drawing:

```rust
pub struct HitMap {
    pub frame_id: u64,
    pub layout_generation: u64,
    pub regions: Vec<HitRegion>,
}

pub struct HitRegion {
    pub rect: Rect,
    pub id: ElementId,
    pub action: ActionRef,      // ActionId + bound payload
    pub focus: Option<FocusId>,
    pub z: u16,
    pub disabled: Option<DisabledReason>,
    pub cursor: MouseCursor,
}
```

Rules:

- Rebuild the map after every draw; increment `frame_id`. If an input event
  arrives while `dirty`/resize/scroll/overlay changes make the map stale,
  force one draw before hit-testing or discard the event. Never hit-test a map
  from a different layout generation.
- Record the rect before rendering each interactive widget; clip to visible
  areas and translate through transcript/list scroll offsets.
- Hit-test topmost region first; exclude background regions under a modal.
- Click = press + release on the same region within a small movement threshold.
  Press alone never activates. Drag beyond the threshold becomes text selection.
- Double-click selects a word or activates a row action; triple-click selects a
  line (optional).
- `MouseEventKind::Moved` drives hover; hover only changes styling and wheel
  target, never semantics.
- Wheel scrolls the region under the cursor, not always the transcript.
- Right-click is not a context menu by default because terminals often paste;
  expose a keyboard/context action and an optional `Ctrl+click` menu.
- Provide a mouse-capture toggle (`/mouse off`, config) so users can retain
  native terminal selection; Shift+click may temporarily bypass capture where
  the terminal supports it.
- Every region has a keyboard path; tests assert click-center and Enter-on-focus
  produce the same `ActionRef`.

Terminal capability matrix:

| Capability | Windows Terminal / conhost | tmux / SSH | Fallback |
|---|---|---|---|
| Click/drag/wheel | SGR mouse when captured | depends on terminal/tmux `mouse on` | keyboard focus + palette; `/mouse off` |
| Hover (`Moved`) | 1003 any-event tracking | often unavailable | hover is optional; selection/focus still visible |
| Alt+M | ESC-prefixed key | usually available | F9 and `/model`; never Ctrl+M |
| Truecolor | yes | often 256-color | semantic 16-color mapping |
| OSC 52 copy | usually | terminal-dependent | visible `copy` command/action |
| Enhanced keyboard | protocol-dependent | rare | plain keys/chords; no required enhancement |

Selection fix:

- Address transcript lines by stable item/line IDs, not raw screen rows.
- Store `(scroll_top, viewport_offset)` with the selection or recompute from the
  current transcript model.
- Include live stream lines; copied text must match the highlighted range.
- Mark the app dirty on selection start/drag/end.

Tests: resize-then-click, scroll-then-click, overlay-open-then-click, and
hover-then-wheel against a stale map.

### 4.4 Input pipeline

```text
crossterm event
  -> normalize key/paste/mouse
  -> modal focus scope
  -> editor (composer/picker/form) if focused
  -> chord/keybinding resolver (context stack)
  -> global action map
  -> UiIntent or TuiAction
```

No listener-registration ordering, no duplicated modal precedence. Chords have
an explicit timeout and pending display. IME/dead keys and AltGr behavior are
tested; pure Alt inserts text where appropriate.

### 4.5 Component system and design tokens

Shared headless primitives (in `aox-ui`; start with the first four, add the rest
as a surface needs them):

- `ButtonModel`: label, shortcut, role, enabled, busy, disabled reason.
- `ListModel<T>`: items, selected index, paging, `selection_into_view(viewport)`
  helper. Viewport offset is renderer-local.
- `PickerModel`: query, grouped rows, current/recents, disabled reasons,
  empty/loading/error states.
- `FormModel`: fields, labels, values, placeholder, validation, secret,
  browse/test actions.
- `TabsModel`, `DialogModel`, `PaneModel`, `ToastModel`, `StatusLineModel`,
  `MenuModel`, `ProgressModel`, `BadgeModel`, `TooltipModel`.

TUI adapters render these with ratatui `List`, `Table`, `Tabs`, `Gauge`,
`Block`, `Paragraph`, and custom widgets; ratatui has no built-in interactive
Button/List/Tabs, so the TUI owns a small custom-widget + hit-region layer. GUI
adapters map the same models to egui widgets. Neither owns action semantics.

Component state matrix (all states must be distinguishable without color):

| Component | Default | Hover | Focus | Pressed/Selected | Disabled | Loading/Error |
|---|---|---|---|---|---|---|
| Button | `[ label ]` | background `surface_hover` | `>` marker + focus background | 100 ms reverse flash | dim + reason on focus | spinner / error glyph |
| List row | plain row | background `surface_hover` | `>` marker + focus background | reverse/selected background + check | dim + reason | spinner / `!` badge |
| Chip | bordered label | border `accent` | focus border + `>` | filled accent | dim | busy glyph |
| Tab | label | underbar | focus underbar | active bold/underbar | dim | dirty dot |
| Toast | surface + icon | border accent | focus border | action pressed | n/a | severity icon |

Semantic tokens (renderer maps names; no raw colors in feature code):

| Token | Dark baseline | Light baseline | Role |
|---|---|---|---|
| `canvas` | `#0b0e14` | `#f7f7f5` | window background |
| `surface` | `#11161f` | `#ffffff` | panels/rows |
| `surface_hover` | `#1b2430` | `#eef2f7` | hover |
| `border` | `#2a3442` | `#d0d5dd` | borders |
| `text` | `#e6edf3` | `#1f2328` | primary text |
| `muted` | `#8b949e` | `#6e7781` | secondary text |
| `accent` | `#58a6ff` | `#0969da` | interactive |
| `success` | `#3fb950` | `#1a7f37` | success |
| `warning` | `#d29922` | `#9a6700` | warning |
| `danger` | `#f85149` | `#cf222e` | error/destructive |
| `focus` | `#f0b72f` | `#9a6700` | focus ring |
| `selection` | `#1f6feb` (dim BG) | `#0969da` (dim BG) | selection |
| `match` | `#d29922` (dim BG) | `#9a6700` (dim BG) | search match |
| `diff_add` | `#238636` | `#1a7f37` | added diff |
| `diff_remove` | `#da3633` | `#cf222e` | removed diff |

Contrast targets: primary text >= 7:1 on canvas, muted >= 4.5:1, focus/border
>= 3:1 against adjacent surfaces. Mono mode uses reverse/bold/underline and
ASCII glyphs, never color-only meaning. High-contrast uses pure black/white plus
yellow focus. Spacing is a 1-cell scale (0/1/2 cells); panels use one-cell
padding and one-cell gaps. Glyphs fall back to ASCII when Unicode width is
uncertain; no Nerd Font dependency. Theme is persisted in shared preferences,
not applied by a post-render buffer remap.

## 5. Provider and model catalog

### 5.1 Current behavior to replace

- One `[provider]` route and one fallback route
  (`crates/aox-config/src/lib.rs:252-269`, `crates/aox-api/src/lib.rs:1461-1537`).
  `provider_adapter` builds adapters eagerly at open; missing credentials fail
  the open; provider kinds are a hardcoded match.
- `set_model_override` changes model and reasoning-effort strings, does not
  change the provider/route, is process-sticky, has no durable event, and is
  only reachable from prompt-command frontmatter
  (`crates/aox-api/src/lib.rs:3771-3779`,
  `crates/aox-agent/src/lib.rs:847-866`).
- Settings provider/model/API-key edits write user TOML but only mutate
  TUI-local diagnostics; the live adapter is unchanged. Permission-mode edits
  are the exception and apply live (`crates/aox-tui/src/app.rs:2313-2390`).
- Resume applies a recorded `header.profile` before the adapter is built; a
  profile can set provider/model, so the resume route can differ from current
  config even though no model route is recorded
  (`crates/aox-api/src/lib.rs:2743-2757`, `crates/aox-api/src/profiles.rs`).
  The architecture note still says provider changes wait for a new session
  (`docs/architecture.md:773-775`).
- A `RequestHeader` records the actual provider/model per request
  (`crates/aox-session/src/event.rs:273-288`), but there is no selection event,
  projection, or session-list route field. Compaction reads a model id from the
  last assistant message while using the configured provider, and does not log
  its own summary header; metrics price only from the latest request header.
- Subagents can change a model id but not a provider; cross-provider children
  are impossible. `SessionSummary` has no route field, so the session list
  cannot show a model badge.
- Project config is trusted-gated but `reject_project_widening` does not reject
  legacy provider/fallback/profile route fields; route redirection is not
  closed today (`crates/aox-config/src/lib.rs:1058-1131`).

### 5.2 Proposed configuration

Keep the legacy `[provider]` route for compatibility; add named providers and
nested model catalogs. The exact schema changes are:

- `AoxConfig.providers: BTreeMap<String, ProviderDefinition>` with
  `#[serde(default)]`.
- `ProviderConfig.default: Option<RouteSelectionConfig>` and
  `ProviderConfig.fallback: Option<RouteSelectionConfig>` (or an equivalent
  `[agent]` table; one owner must be chosen).
- `ProviderDefinition { kind, display_name, auth, credential, base_url,
  headers, request_timeout_ms, models }`.
- `ModelDefinition { model, display_name, context_window, max_output_tokens,
  image_input, reasoning_efforts, default_reasoning, price, tags }`.
- `RouteSelectionConfig { provider, model, reasoning_effort }`.

```toml
# Legacy compatibility; optional when [provider.default] is set.
[provider]
name = "anthropic"                 # legacy adapter kind
model = "claude-sonnet-5-5"        # legacy upstream model id

# New optional selection; wins over legacy name/model.
[provider.default]
provider = "anthropic"
model = "sonnet"

[provider.fallback]
provider = "local"
model = "coder"

[providers.anthropic]
kind = "anthropic"                  # adapter kind, not a display string
display_name = "Anthropic"
auth = "credential"                 # "credential" | "none"
credential = "ANTHROPIC_API_KEY"    # credential-store reference
base_url = "https://api.anthropic.com" # optional
request_timeout_ms = 120000
# headers = { ... }                 # values may use ${credential:NAME}

[providers.anthropic.models.sonnet]
model = "claude-sonnet-5-5"         # upstream model id
display_name = "Claude Sonnet 5.5"
context_window = 200000
max_output_tokens = 16000
image_input = true
reasoning_efforts = ["low", "medium", "high"]
default_reasoning = "medium"
price = { input = 3.0, output = 15.0, cache_write = 3.75, cache_read = 0.3 }
tags = ["balanced", "coding"]

[providers.local]
kind = "openai-compatible"
display_name = "Local gateway"
auth = "none"                      # keyless; never inherit OPENAI_API_KEY
base_url = "http://127.0.0.1:8000/v1"

[providers.local.models.coder]
model = "qwen3-coder"
display_name = "Qwen3 Coder"
context_window = 131072
max_output_tokens = 8192
image_input = false
reasoning_efforts = ["low", "high"]
```

Legacy-to-catalog mapping (must be implemented exactly and tested):

| Legacy field | New mapping |
|---|---|
| `[provider].name` | adapter `kind`; synthesized provider id is a stable slug of the kind (`legacy-anthropic`), not a new literal `default` |
| `[provider].model` | upstream model id; synthesized model key equals the upstream id |
| `[provider].base_url`, `headers`, `request_timeout_ms` | provider definition |
| `[provider].api_key_env` | `credential = Some(name)`; empty string preserves keyless auth |
| `[provider].context_window` | model-level context window for the synthesized route |
| `[provider].model` + `aox-types` catalog | model capabilities/prices unless overridden |
| `[agent].fallback_*` | synthesized fallback route (`provider`, `model`, `effort?`) |
| `[profiles] provider/model patches` | map to full `ModelSelection` or a documented legacy upstream-id lookup; project profiles cannot select routes |
| `reasoning_effort = "off"` | preserved as an explicit effort; model effort lists may include `off` where valid |
| `AOX_PROVIDER` / `AOX_MODEL`, launch `--provider` / `--model` | highest-precedence explicit legacy selection; must not be silently ignored when `[provider.default]` exists |

Precedence (highest first), with presence detection via `Option` fields or the
existing origin map rather than non-optional defaults:

```text
launch provider/model
environment AOX_PROVIDER/AOX_MODEL
[provider.default]
explicit legacy [provider].name/model
synthesized legacy default
built-in mock default
```

If `[providers]` exists but no default selection can be resolved, fail closed
with a config error that names the available provider/model keys. Do not
silently keep `mock`.

Rules:

- A route is `(provider_id, model_key)`; `ModelSelection` stores both.
  Provider ids and model keys are permanent identifiers used by requests,
  sessions, presets, credentials, and UI recents; display names are editable.
- `[providers]`, `[provider.default]`, and fallback selections are accepted
  only from user config or an explicit `--config`. Project config may not
  define providers or redirect any route: reject legacy `[provider]` routing
  keys, `[agent].fallback_*`, `[profiles].active`, and profile patches that
  change provider/model/base_url/credential. A rejected project route produces
  a load warning that names the key and tells the user to move it to user
  config; it is never silently ignored. Hooks, `subagent.acp.command`, and
  `lsp.servers` are separate security decisions and must be explicitly
  rejected or reviewed, not assumed safe.
- Credentials are references only. `auth = "none"` is explicit and never falls
  back to a cloud environment key; a present `credential` resolves through
  `aox-credentials`. Views expose only `configured/source/masked/writable`.
- `ModelDefinition.context_window` is required for custom/unknown models. The
  current unknown-model defaults of 200k/8192 are not conservative for small
  local models; without an explicit window, fail validation.
- Config writes use one revisioned writer with a file lock and comment
  preservation (or a generated providers file). TUI, GUI, and SDK default
  writes must not lose updates.

### 5.3 Catalog and selection views

Provider catalog and selection validation live in `aox-api`; shared selection
types live in `aox-types` and are re-exported. Do not build a second catalog in
`aox-ui`.

```rust
pub struct ModelRoute {
    pub provider_id: String,
    pub provider_kind: String,
    pub model_key: String,
    pub upstream_model: String,
    pub cost_basis: Option<ModelPrice>,
}

pub struct ModelSelection {
    pub provider: String,       // provider id
    pub model: String,          // model key within the provider
    pub reasoning_effort: Option<String>,
}

pub struct ProviderCatalogView {
    pub default: Option<ModelSelection>,
    pub fallback: Option<ModelSelection>,
    pub providers: Vec<ProviderView>,
    pub failures: Vec<CatalogFailure>,
}

pub struct ProviderView {
    pub id: String,
    pub display_name: String,
    pub kind: String,
    pub status: ProviderStatus, // Ready, CredentialMissing, UnsupportedKind, Invalid
    pub credential: CredentialInfo,
    pub models: Vec<ModelView>,
}

pub struct ModelView {
    pub key: String,
    pub model: String,
    pub display_name: String,
    pub context_window: u64,
    pub max_output_tokens: u32,
    pub image_input: bool,
    pub reasoning_efforts: Vec<String>,
    pub default_reasoning: Option<String>,
    pub price: Option<ModelPriceView>,
    pub status: ModelStatus, // Available, Unverified, Unavailable
    pub source: ModelSource, // Builtin, Config, Discovered
}
```

`SelectionView` carries `last_used`, `pending`, `effective_next`, and the actual
route from the latest `RequestHeader`. The header shows the effective next
route, not a stale diagnostics string.

`RequestHeader` must be unambiguous under named providers. Extend it with
`provider_id`, `provider_kind`, `route`/`model_key`, and keep `provider`/`model`
as the legacy kind/upstream pair for old readers. If that is too disruptive,
add a `ModelRoute` object and define a serde default that maps old logs to
`{ provider_id: provider, model_key: model }`. Record the route and cost basis
in the selection event and header so replay pricing is deterministic; derive
v3/v4 last-used from the latest `RequestHeader` during migration.

`SessionSummary` gains a route/provider/model display source (from the log or a
derived index) so the session rail can show a model badge without opening every
session.

### 5.4 Switching semantics

Supported V3 scopes: `Session` (this conversation) and `Default` (future
sessions). `SessionAndDefault` is a UI convenience that performs a session
selection plus a separate best-effort default write; a default-write failure
does not fail the session switch and produces a notice. `Turn` scope and a
model-visible switch notice are deferred; the durable event remains the audit.

State machine:

| State | Selection behavior |
|---|---|
| Idle, no turn | Append `ModelSelectionChanged`, apply immediately, next request uses it |
| Streaming | Log the selection as pending; the active stream is never mutated; apply at the next model step after it completes |
| Tool batch running | Apply at the next step preparation, including a tool continuation in the same turn |
| Queued input | Existing queued messages keep the selection in effect when their turn starts; a pending selection applies before the next step that has not started |
| Selection validation fails | No event, no pending state; typed error, focus returns to picker |
| Route removed while running | Active turn keeps its captured route; next request/selection fails closed with a recovery picker |

Rules:

- `select_model(selection, scope)` validates provider kind, credential, model,
  effort, context fit, and modality compatibility before logging.
- An idle switch appends the durable `ModelSelectionChanged { from, to,
  reason, source }` event immediately. While a turn runs, core validates the
  selection and hands it to the agent, which appends the event at the next step
  boundary when it applies the route; the active turn keeps its captured route.
  A queued selection is therefore durable once applied, and a process exit
  before that boundary drops it (V3a divergence: the running turn owns the
  single session writer). Pendingness is derived: a selection newer than the
  latest `RequestHeader` that used it is pending; a matching header clears it;
  fold only applied session changes into `last_used`. `Default` changes are a
  separate config write and do not become session history.
- Capture the selection at step preparation, before building the request;
  retries retain the captured route. Do not mutate a running stream or a request
  already handed to an adapter.
- If the turn is streaming, the UI shows `Pending: next step` and a
  `Switch now` action. `Switch now` requires confirmation, cancels the current
  turn (preserving queued input), then applies the pending selection.
- Before applying, estimate transcript tokens against the destination context
  window. V3a rejects an over-budget switch with a typed `ContextExceeded` and
  offers compaction; automatic pre-switch compaction lands with the V3a-07
  hardening pass. If images are present and the destination is text-only, block
  with a typed capability error and offer removal or another model.
- Effort is a separate control/intent (`SetEffort`) with the same pending
  semantics; do not hide it inside model selection. Validate against the
  destination model's supported efforts.
- Resume precedence: explicit launch/initialize selection > session pending >
  session last_used > `header.profile` > config `profiles.active` > config
  route/default. A missing route, missing credential, or removed profile opens
  history in a degraded state: banner, disabled send, picker, and a
  choose-another-model action; never silently switch.
- Fallback is configured-only and automatic; it never changes the session
  selection. Log the fallback route in `RequestHeader` with reason `Retry` and
  price the request by that route. Fallback is resolved from the named catalog,
  not the legacy provider kind.
- Remove the earlier "inject a non-surface model-switch notice" idea from V3.
  The durable selection event plus UI/log notice is the audit; a model-visible
  notice would change prompt bytes and cache behavior without a reference
  contract.

#### 5.4.1 Session format v5 migration

Add a durable event (the exact enum lives in `aox-types`/`aox-session`):

```rust
SessionEventData::ModelSelectionChanged {
    from: Option<ModelSelectionRecord>,
    to: ModelSelectionRecord,
    reason: SelectionReason,     // User, Profile, Resume, Migration
    source: SelectionSource,     // Tui, Gui, Sdk, Acp, Config
}

ModelSelectionRecord {
    provider_id: String,
    provider_kind: String,
    model_key: String,
    upstream_model: String,
    reasoning_effort: Option<String>,
}
```

Migration and compatibility:

- Bump `CURRENT_FORMAT_VERSION` from 4 to 5 with an adjacent identity migration;
  v1-v4 logs remain readable and migrate on a write open. Do not synthesize a
  fake user message or a fabricated historical event.
- For v3/v4 logs, derive the initial `last_used` from the latest
  `RequestHeader` (provider/model; model key defaults to the upstream id). A
  first new selection writes a normal event.
- Old readers see the rewritten v5 header and refuse the session as a future
  generation, as they already do for v4. Keep v1-v4 fixtures and a
  future-version test.
- `Default` changes are configuration preferences and never become session
  history; only `Session` selection is logged in the session event. A pending
  session selection survives restart and is distinguishable from applied use.
- Degraded open: when the recorded route or credential is missing, render a
  banner (`Model route unavailable: <provider>/<model>`), keep history
  readable, disable send with the reason, and open the picker. Choosing a new
  route logs a `ModelSelectionChanged` event; never silently switch to config.
- `SessionSummary` derives a route/model badge from the selection event or the
  latest request header; the index caches it by file stamp like the existing
  summary.

### 5.5 Adapter and router

- Introduce a resolved `ModelRoute` descriptor carrying provider id/kind,
  model key/upstream id, context/output limits, modalities, efforts, price, and
  image-target rules. Carry an immutable **per-step** snapshot into the agent.
  Replace static catalog lookups in `model_limits`, `reasoning_effort`,
  `check_modalities`, attachment resolution, and metrics pricing with this
  descriptor. Capability queries take a route or route capability value.
- Replace `adapter_for`'s hardcoded match with a provider-kind factory registry
  (`mock`, `openai`, `openai-compatible`, `anthropic` in V3; future kinds add a
  factory, not a UI branch).
- Build adapters lazily per provider route and cache them. Invalidate a cached
  adapter when its credential or config revision changes; credential rotation
  must work without restarting a session. A custom provider id must still carry
  its kind for credential defaults, image sizing, and `ImageRequestTarget`.
- Route every request by `(provider, model)`; do not assume one adapter per
  session. Keep `RoutingAdapter`/a new `CatalogAdapter` responsible only for
  dispatch, not for selection policy. Build all configured routes lazily; one
  missing provider must not prevent listing or using another.
- Agent holds an immutable per-step selection snapshot; the model router is
  shared, the selection is per session. Retries retain the captured route.
- Subagent presets and `[subagent]` accept a full `ModelSelection` within the
  configured catalog in V3b; cross-provider children are deferred until the
  session path is proven. Fork inherits the source's `last_used` route.
- Compaction uses the session's active route snapshot, logs `RequestHeader`
  with reason `Compaction` (and the fallback route when used), and prices
  `CompactionEnd.usage` by that route. Fix the current mismatch where the
  summary model comes from the last assistant message but the provider comes
  from the primary config.
- Legacy bare model surfaces (prompt/skill frontmatter `model`, `[subagent].model`,
  agent presets, built-in profile patches, SDK command dispatch) need a
  documented resolution rule: map an upstream id to the unique configured route;
  ambiguity is a typed error. Frontmatter overrides become turn-scoped and
  revert on cancel/error; built-in profiles migrate to `ModelSelection`.

### 5.6 TUI model/provider UX

- Context bar chip: `Anthropic / Sonnet 5.5 · high · auto`. Click it, press
  `/model`, or use the portable shortcut (**Alt+M**; F9 fallback). Do not bind
  Ctrl+M: terminals encode it as CR, so crossterm may report Enter and submit.
  Show the effective binding in help and allow overrides.
- Picker baseline (adopt the DSH `ui-model-selection` contract, then record
  divergences): provider-grouped catalog with default provider first; pinned
  recents; case-insensitive non-consecutive search with prefix matches first;
  focus moves to the list on open; Up/Down, PageUp/PageDown, Home/End, Enter,
  Tab/Shift+Tab, Esc; current row check; pending spinner/marker; unavailable
  rows with reasons; empty catalog ("No models available"), no-match, loading,
  and per-provider failure states; model id, context window, output cap,
  vision, reasoning levels, price, and credential availability. The picker is
  driven only by `ProviderCatalogView`; it stores no provider/model literals.
- Actions: `Enter` switches this session; the default-for-new-sessions action
  (provider-manager scope, V3a-04) is disabled until config writes land; `Esc`
  restores the recorded trigger (chip, composer, palette, or slash invocation,
  not always the chip). Alt+M and `/model` share the same picker and selection
  state.
- Effort is a separate row/control with its own `SetEffort` intent and the same
  pending semantics; unavailable efforts are disabled with a reason.
- While a turn is running, show `Pending: next step` and never mutate the
  in-flight request. `Switch now` is an explicit cancel-and-switch confirmation
  that preserves queued input; otherwise the pending selection applies at the
  next step.
- Pre-switch checks shown in the picker: estimated transcript tokens versus the
  destination context; required compaction; image/attachment capability;
  missing credential; unsupported effort. A blocked switch explains the exact
  recovery action (compact, remove attachments, choose another model, set up
  credentials).
- Provider manager (Settings > Providers) and first-run setup:
  - list providers with kind, base URL, credential status, model count, and
    last test result;
  - add/edit/remove a provider, edit its model catalog, set default and
    fallback, with validation and a destructive confirmation;
  - credential entry writes only to `aox-credentials` or references an existing
    env variable (`auth = "none"` is explicit); the secret is never echoed,
    logged, or put in config;
  - "Test connection" is explicit, cancellable, and reports a typed failure;
  - removing the selected route keeps the recorded selection but marks it
    unavailable; the next request fails closed with the picker, never a silent
    switch;
  - first-run: trust -> choose provider -> enter/reference credential -> test ->
    choose model -> first prompt, with "Configure later" and recovery for a
    missing/locked credential store.
  - legacy single-route configs synthesize a one-provider/one-model catalog, so
    the picker shows the configured route instead of an empty list until V3a-04
    adds the editor.
  - V3a-04 ships the provider list, write-only credential set/clear, an
    explicit connection test, and catalog reload without restarting the
    session. Adding, editing, and removing provider definitions plus
    default/fallback config writes stay staged until the comment-preserving
    config mutation API lands; until then those edits remain in the TOML file.
  - V3a-05 ships the context bar (model and permission chips, Send/Stop), the
    session rail model badge with click-to-open rows, and selection copy taken
    from the rows actually drawn, including scroll and live stream. Transcript
    card action bars and effort/attachment chips remain staged.
  - V3a-06 merges non-command actions into the palette, documents the model
    picker and provider manager in help, and reports user keybinding conflicts.
    Footer and help text remain curated descriptors rather than being generated
    from keybindings; the full descriptor-to-render pipeline moves with the
    V3b-01 kernel.
  - V3a-07 currently covers picker/provider-panel snapshots, a 300-row catalog
    latency budget, locale keys for the new surfaces, and a TUI scenario that
    switches model, sends through the context bar, and resumes the route.
    Pre-switch compaction, the full accessibility pass, and the complete
    surface x size snapshot matrix remain.
- Shared provider-management API (do not implement this in the TUI):
  `CoreHandle::provider_catalog()`, `mutate_provider(ProviderMutation)`,
  `test_provider(id)`, `set_credential(provider, secret)`,
  `clear_credential(provider)`, `set_default_model(selection)`,
  `set_fallback(selection)`, and `reload_catalog()`. Config mutations are
  revisioned, locked, comment-preserving, and return typed conflict/validation
  errors. UI intents mirror these operations.
- Diagnostics shows default, last used, pending, actual last request route, and
  per-provider credential status. Every switch appends a UI notice/toast and a
  durable selection event; there is no model-visible switch notice in V3.
- No provider-specific code in the TUI. The picker renders
  `ProviderCatalogView` and dispatches `UiIntent::SelectModel`; all validation
  and persistence live in core/config. The legacy four-row settings provider/
  model/API-key text editor is disabled or redirects to the provider manager
  once the new schema exists; it must not keep writing legacy fields alongside
  `[provider.default]`.

### 5.7 SDK and ACP

- SDK initialize: keep `provider`/`model` accepted for old clients and map a
  legacy kind/upstream id to the unique configured route; ambiguity is a typed
  error. Return the catalog/default selection in initialize capabilities. Open
  lazily with respect to credentials so a client can list models before
  configuring a key.
- SDK methods: `models/list`, `models/select`, `models/default/set`,
  `session/model/get`, and a `session/model/changed` notification. Responses use
  `ProviderCatalogView`/`SelectionView`; no secrets. Old clients that only send
  initialize provider/model continue to work.

| SDK method | Params | Result |
|---|---|---|
| `models/list` | `{}` | `{providers, default, fallback, failures}` |
| `models/select` | `{provider, model, effort?, scope: "session" or "default"}` | `{selection, pending}` |
| `models/default/set` | `{provider, model, effort?}` | `{default}` |
| `session/model/get` | `{sessionId}` | `SelectionView` |
| notification `session/model/changed` | event payload | `{sessionId, selection, pending}` |

- ACP: add model/reasoning config options through a real `configId` dispatch,
  not the current alias that sends every `session/set_config_option` to
  `set_session_mode`. Config ids are `model` (value `"<provider>/<model>"` or a
  structured `{provider, model, effort}` value) and `reasoning_effort` (one of
  the model's advertised values); keep the permission mode id separate. Advertise
  the ids and allowed values in `session/new`/`session/load`. If ACP v1 cannot
  express a model selection, make the extension additive and disabled unless
  negotiated; document the divergence.
- Both use the same validation, event, pending/applied, and unavailable-route
  semantics as the TUI. Typed errors include `CredentialMissing`,
  `ModelUnavailable`, `UnsupportedEffort`, `ModelSwitchCompactionFailed`, and
  `ReadOnly`.
- Read-only and multi-frontend contract: `open_local_read_only` rejects every
  mutation, so a read-only frontend is transcript-only and cannot submit,
  switch models, or answer prompts. V3 ships a single interactive frontend per
  session; a second frontend is an observer. A future multi-frontend design
  needs a prompt owner/lease, an attention projection, and typed `Locked`/
  `ReadOnly` errors before it can resolve approvals. A shared `CoreHandle` gives
  both frontends equal authority and is not an acceptable substitute.

### 5.8 Core options registry and hot reload

Exposing agent internals for observation and fine-tuning is a project tenet.
The core publishes a typed option registry instead of leaving behavior knobs
only in TOML:

- `aox-config::options` owns stable descriptors: key, group, i18n label and
  description keys, kind (bool/integer/text/enum), hot-reload class, choices,
  ranges, and whether the option is advanced. Descriptor keys are the API
  contract; UIs never invent their own list.
- `CoreHandle::settings_view()` returns the descriptors with current values;
  `CoreHandle::update_setting(key, value)` validates against the descriptor and
  the runtime and applies the change. `SettingError` is typed.
- Hot classes: `Live` means the next step or turn picks the value up; `Restart`
  means a new session or process is required. V3 currently ships live
  `agent.max_steps`, `agent.max_retries`, `agent.idle_timeout_ms`,
  `agent.system_prompt`, the four compaction knobs, and `permissions.mode`.
  Model route and effort stay on the model picker; working directories,
  credentials, catalog, jobs, schedules, MCP, and plugins already have live
  commands.
- The settings surface is registry-driven: rows come from `settings_view`, and
  Enter applies an edit through `update_setting`. The legacy provider/model/
  API-key text editor is removed; the model row opens the picker and the
  providers row opens the credential manager.
- Runtime options are interior-mutable in the agent (`max_steps`,
  `max_retries`, `idle_timeout`, compaction policy, prompt override). An
  in-flight model request keeps the values it started with; validation happens
  before any field changes.
- Persistence stays a separate step: config writes must be comment-preserving
  and revisioned (planned `toml_edit`-based writer), with runtime updates
  optionally saved to the user config. Until then, edits are runtime-only and
  a restart restores the configured values.

## 6. Surface-by-surface design

### 6.1 Context bar

One line, responsive segments with priorities and truncation: app/session,
workspace (origin -> current if moved), provider/model/effort chip, permission
chip, run state, context usage/cost, queue badge. Each chip is focusable and
clickable when TUI width allows; narrow layouts move low-priority segments to
the inspector/palette. No dense string concatenation; status is not duplicated
in the footer.

### 6.2 Transcript

- Message and tool card actions: expand/collapse, copy, retry (where safe),
  open diff, open full result, fork from here. Actions appear on hover/focus and
  remain reachable by keyboard.
- Selection: scroll-aware item/line IDs; highlight matches copied text; live
  stream lines are selectable; copy via OSC 52 with a visible fallback.
- Virtualization: cache wrapped lines by `(item id, width, theme)`; render only
  the visible window plus overscan; coalesce stream deltas; no full transcript
  rebuild per frame.
- Sticky prompt/jump-to-bottom pill; unseen-message indicator; search matches
  across transcript and tool output.

### 6.3 Composer

- Multiline grapheme-safe editing, history, kill ring, Vim mode (existing),
  slash completion and `@mention` completion from the shared action/file
  providers.
- Structured attachment chips with remove buttons and keyboard navigation;
  `@path` remains a fast path but is parsed into the same `ComposeRequest`.
- Model/effort chip, permission chip, queue count, send/stop button, and
  "later/steer" affordance. A running turn shows stop with a confirmation when
  destructive.
- Paste folding remains; images/files use the shared `ComposeRequest` and caps.
- Empty state has actionable onboarding, not one sentence.

### 6.4 Approvals and questions

- Buttons with visible shortcuts and focus ring; default safe action. Click and
  keyboard map to the same `UiIntent`.
- Details expand/collapse; command/JSON preview scrolls; rule preview and scope
  are explicit.
- Question forms support single/multi choice, custom text, skip/cancel, and
  validation; focus trap and focus restore.
- First-answer-wins remains core behavior; if multiple frontends are later
  allowed, add an explicit prompt owner/claim (see 8.3).

### 6.5 Sessions

- Session rail/list: title, cwd, last activity, message count, model/provider
  badge, running badge. Actions new/fork/rename/prune/resume from rows or
  keyboard. Prune preview shows bytes and retention; destructive actions confirm.
- Session switching no longer parks the whole `App` in the TUI-specific host;
  the shared controller owns session handles keyed by `SessionId`.

### 6.6 Model/provider manager

See 5.6. Settings tabs: General, Providers, Models, Permissions, Appearance,
Advanced. Forms validate inline, secret fields never echo values, "Test
connection" is explicit and cancellable, and apply scope is labeled
("this session" vs "new sessions").

### 6.7 Activity and Extensions

- Activity unifies Tasks, Jobs, Schedules, and Queue with tabs, progress/elapsed,
  log viewer, stop/kill/cancel, and confirmations.
- Extensions unifies MCP and Plugins/Market with searchable detail panes,
  auth state, OAuth URL actions, enable/disable, install/update/rollback, and
  digest/grant summaries. All actions are typed intents.
- Notifications/toasts: severity, localized message, action, ttl, notification
  center; terminal BEL/OSC/title are optional adapters, not the only channel.

### 6.8 Diagnostics and errors

- Diagnostics shows live default/last/pending selection, actual last request
  route, provider credential status, policy source, sandbox, disk, locale, and
  trace path. Copy/export are buttons with feedback.
- Errors render inline cards with code, localized message, redacted detail,
  copy, retry, and "open details"; F6 becomes a shortcut, not the only path.
- No error or notice string is hardcoded in the TUI; all use Fluent keys.

### 6.9 Help and onboarding

- First-run checklist: trust workspace, configure provider/credential, pick
  model, send a prompt. Empty states link to the checklist.
- Searchable help generated from the action catalog; contextual `?` per
  surface. The footer hint bar is generated from the focused scope, not fixed
  key literals.
- `aox-tui/src/keybindings.rs` contexts expand to every surface; a conflict
  detector reports duplicate/overlapping defaults; user overrides store only
  differences.

### 6.10 Surface inventory: current to target

| Current surface | Target home | Components | Primary keys/mouse | Required states |
|---|---|---|---|---|
| Header line | Context bar | Status segments, model/permission/workspace chips | Tab/click chip; Alt+M model; Alt+P permission | truncated, compact, alert |
| Plan sidebar | Inspector > Plan | Pane, todo rows, progress | Tab to pane; click row | empty, active, completed, blocked |
| Transcript | Chat | Virtual list, message cards, tool cards, action bar | arrows/PgUp/PgDn, Tab into card, click/hover actions | empty, streaming, error, unseen, selected |
| Composer | Composer | Multiline editor, attachment chips, model/effort/permission chips, send/stop | Enter/Ctrl+Enter, Alt+M, @/slash completion, click chips | focused, composing, running, read-only, queue, error |
| Footer | Contextual hint bar | Generated hints, queue/status chips | click hint, palette | default, focus scope, alert |
| Approval modal | Overlay stack > Approval | Dialog, buttons, detail expander | y/a/n/Enter/Esc, click buttons | pending, busy, denied, detail |
| Question/plan review | Overlay stack > Question/Plan | Form, choice list, plan preview, buttons | arrows/1-4/Enter/S, click rows/buttons | choice, custom text, multi, plan, error |
| Directory picker | Picker overlay | Search, breadcrumb, list | type, arrows, Enter, click row | loading, empty, error, trust needed |
| Session picker | Session rail + full picker | Session list, badges, actions | arrows, Enter, n/f/d, click actions | loading, empty, running, prune preview |
| Command palette | Palette overlay | Unified command/model/session/file source | Ctrl+K, type, arrows, Enter, click row | empty, no match, disabled reason |
| Queue panel | Activity > Queue | List, editor, priority controls | arrows, e/d/s, click actions | empty, running, edit, undo |
| Tasks/jobs/schedules | Activity tabs | Tables, detail/log pane, progress | Tab, arrows, Enter, click actions | running, done, failed, cancelled |
| MCP panel | Extensions > MCP | Table, detail pane, auth actions | arrows, r/e/b/p/o/c, click | loading, auth, error, probe |
| Plugins/market | Extensions > Plugins/Market | Table, detail, grants, install actions | arrows, e/d/u/i/a/r, click | installed, update, error, disabled |
| Settings | Settings tabs | Form, provider/model manager, theme/keybindings | Tab/arrows/Enter, click fields/buttons | edit, validation, saved, conflict |
| Diagnostics | Diagnostics pane | Sections, copy/export buttons, live route | Tab/click, r/x | healthy, warning, error, exporting |
| Error details | Inline error card / overlay | Code, detail, copy, retry | Enter/Esc, click actions | error, retrying, copied |
| Search | Transcript search overlay | Search field, matches, next/prev | Ctrl+F, Enter/n/N, Esc | empty, match, no match |
| Mention | Composer completion popup | File list, fuzzy query | @, arrows, Enter/Tab, click | loading, empty, error |
| Info panels (`context`, `cost`, `diff`, `export`, `theme`, `keybindings`, `doctor`) | Inspector tabs or action result toast | Pane, table, copy/export, theme list | Tab/click, Enter | default, loading, copied |
| Help | Help overlay generated from actions | Grouped action list, search | F1/?, type, arrows, Enter, click | full, filtered, empty |
| Trust prompt | Onboarding/trust dialog | Explanation, trust/quit buttons | Tab/Enter/Esc, click | trusted, untrusted, error |
| Goal | Goal chip + panel | Objective, phase, rounds, actions | Alt+G/click chip, Enter | active, disarmed, blocked, complete |
| Permission | Context chip + picker | Mode list, descriptions, safety notes | Alt+P/click, arrows/Enter | current, unavailable, changed |

No current surface is silently dropped. Merged surfaces (Activity, Extensions,
Settings) keep every existing row action and add a detail pane; the old panel
can remain a fast path until the merged surface reaches parity.

### 6.11 Model/effort picker specification

Wireframe at 120x40:

```text
+ Models                                             search: [            ] +
| > Anthropic (default, credential ready)                              3 models |
|   (*) Sonnet 5.5   claude-sonnet-5-5   200k/16k  vision  $3/$15  high         |
|   ( ) Haiku 5.5    claude-haiku-5-5    200k/8k   vision  $1/$5   low          |
| > Local gateway (keyless)                                             1 model |
|   ( ) Qwen3 Coder  qwen3-coder         131k/8k   text    -                     |
+ current: Anthropic / Sonnet 5.5   pending: none                                |
| [Enter switch] [Ctrl+D set default] [Alt+E effort] [Esc close]                 |
+ tab=move  enter=switch  ctrl+d=default  esc=close  type=filter                 |
```

At 80 columns, show provider header plus up to five rows and a one-line
metadata summary; at 40 columns, show one provider group at a time, model name
and context/price on a second line, and a `...` action for details. The list
scrolls with PageUp/PageDown and keeps selection in view.

Focus order: search field -> provider headers -> model rows -> effort row ->
footer actions. Tab/Shift+Tab moves regions; Up/Down moves rows; Left/Right
collapses/expands a provider; Enter switches; Ctrl+D sets default; Alt+E opens
effort; Esc closes and restores the recorded trigger. Mouse: click selects,
double-click switches, click provider chevron toggles, click footer buttons.
Hover highlights but never changes selection.

States:

| State | Visible behavior | Action |
|---|---|---|
| Loading catalog | Skeleton rows/spinner, search disabled | cancel/retry |
| Empty catalog | "No models available" + provider setup | open provider manager |
| No match | Query retained, empty result row | clear query |
| Credential missing | Row disabled with reference | open credential setup |
| Unavailable/removed | Row disabled with reason; recorded selection still shown | choose another |
| Pending | Current row check + `pending: next step` | Switch now / cancel |
| Running turn | Pending marker; no in-flight mutation | Switch now confirmation |
| Context overflow | Warning row with estimated tokens and "compact first" | compact or choose larger |
| Vision conflict | Attachment count + text-only warning | remove attachments or choose vision model |
| Provider failure | Group-level error, other groups usable | retry/expand details |

### 6.12 Provider manager and first-run specification

```text
Settings > Providers
+ Providers                                                   [Add provider] +
| > Anthropic        anthropic        credential ready  3 models  [Edit][Test] |
|   Local gateway    openai-compatible keyless         1 model   [Edit][Test] |
|   Broken gateway   openai-compatible missing key      0 models  [Edit][Remove]|
+ Provider detail: Anthropic                                                     |
| kind [anthropic v]  display [Anthropic]  auth [credential v]                    |
| base URL [https://api.anthropic.com]  credential [ANTHROPIC_API_KEY]           |
| model catalog: [Sonnet 5.5] [Haiku 5.5] [Add model]                            |
| [Test connection] [Save] [Cancel]   status: ready                              |
+ errors/warnings live below the field, focus moves to the first invalid field  |
```

First-run flow:

1. Trust workspace (existing trust dialog).
2. Provider choice: Anthropic / OpenAI-compatible / local / "Configure later".
3. Auth: store a secret in `aox-credentials` or reference an existing env var;
   `auth = "none"` for a local gateway. The secret field is write-only and never
   echoed.
4. Test connection (explicit, cancellable) with typed success/failure and a
   retry/edit path.
5. Model choice from the catalog; default selection.
6. First prompt, with an empty-state CTA and "Configure later" exit.

First-run detection: show the checklist when no provider/default route resolves,
when the selected route's credential is missing, or when the config is the
shipped mock default. Existing users with a resolvable route skip it. The
checklist is resumable, never blocks history, and "Configure later" leaves the
composer disabled with the same recovery link.

Credential states: not configured, configured in store, configured from env,
locked/unreadable store, invalid key, offline endpoint, rate limited. Each has
a recovery action; no secret appears in logs, events, diagnostics, or errors.

Provider mutations are shared API calls (`mutate_provider`, `set_credential`,
`clear_credential`, `test_provider`) with a revision token. The form reports
validation/conflict errors inline; save is disabled while invalid. Removing a
provider used by the current session marks the saved selection unavailable and
shows the recovery picker on the next request.

### 6.13 Composer, transcript action bar, and session rail

Composer rows: editor, chips/actions, hint. Focus order: editor -> attachment
chips -> model chip -> effort chip -> permission chip -> send/stop. Keys:
Enter sends, Shift+Enter/Ctrl+J newline, Tab moves focus, Alt+M model, Alt+P
permission, Ctrl+K palette, Up/Down history when the cursor is on the first/last
line. Mouse: click chip to open its picker, click attachment `x` to remove,
click send/stop. Running turns show stop with a confirmation; read-only sessions
disable send and explain why. Large paste remains folded with a removable chip.

Transcript action bar: each message/tool card has a focusable action menu
(`Tab`/context key or hover). Actions and semantics:

- Copy: copy the item text (or selected text) via OSC 52; show a toast.
- Expand/collapse: tool card detail/diff/full result; state persists per item.
- Retry: only for a failed assistant/tool item; confirm scope, create a new
  attempt, preserve the old item; never silently mutate history.
- Fork from here: fork a new session up to the selected message with a preview;
  the source session is unchanged.
- Open diff: show the changed-file diff for the turn; read-only.
- Open full result: show the untruncated tool result with copy/export.
- Queue edit/remove: Activity/Queue, undoable removal.

Keyboard users reach the action bar by Tab from the transcript, then arrows
between actions; hover is never the only way to reveal it. Destructive actions
show a confirmation with scope; copy/expand show a toast.

Session rail rows show title, cwd, last activity, message count, model/provider
badge, running/unread/attention marker. Actions: new, fork, rename (where
supported), prune/delete with preview, resume. Filter/search is available from
the rail header; at narrow widths the rail opens as an overlay. Switching
preserves the per-session draft and scroll state; the shared controller keys
drafts by `SessionId`, not by TUI `App`.

### 6.14 Notifications and the notification center

| Event | Severity | Action | Dedupe key | TTL/persistence |
|---|---|---|---|---|
| Approval requested | warning | focus approval | approval id | until resolved |
| Question/plan requested | warning | focus question | call id | until resolved |
| Model switched/applied | info | focus model chip | selection event seq | 5 s |
| Automatic fallback | warning | open diagnostics | route + turn | 10 s + center |
| Job/schedule completed | info | open Activity | job id | 5 s + center |
| Job/schedule failed | error | open Activity detail | job id | until dismissed |
| MCP auth required / failed | warning | open Extensions | server + phase | center |
| Plugin install/update | info/error | open Extensions | plugin id | center |
| Turn failed / provider error | error | inline error card | code + turn | until dismissed |
| Read-only/unsupported action | info | explain capability | action id | 5 s |

Rules: localized title/body via Fluent; severity never color-only; dedupe by
key; bounded queue; optional BEL/OSC/title adapters are off/quiet-able;
notification-center rows are focusable/clickable and open the originating
surface; critical errors persist until dismissed. One event can produce a
transcript notice, a toast, and a center entry without duplicating the
underlying state. No notification is the only place an error or recovery action
exists.

## 7. Future GUI contract

### 7.1 Dependency rule

`aox-gui` depends on `aox-ui` and `aox-api` only; it must not import
`aox-tui`, `ratatui`, or `crossterm`. `aox-tui` and `aox-gui` are sibling
renderers over the same `UiController`/`UiSnapshot`.

### 7.2 Transport choices

For a local desktop GUI:

- In-process: link `aox-ui` and `aox-api` directly; fastest and simplest.
- Out-of-process: a small host process exposes snapshots/intents over a narrow
  authenticated local protocol, modeled after DSH's host/client split. Do not
  expose raw filesystem, shell, or arbitrary package-manager bridges.

A GUI may start read-only: transcript, palette, diagnostics, and history
browsing. It cannot submit, switch models, or answer approvals/questions until
it owns the writable host; `open_local_read_only` rejects every mutation. The
SDK/ACP JSON-RPC servers are automation surfaces, not the GUI's internal
transport.

### 7.3 GUI mapping and shared view types

The headless contract must be concrete enough to write a parity fixture:

```rust
pub struct TypedProjections {
    pub usage: UsageView,
    pub todos: TodoView,
    pub request: RequestView,
    pub turn: TurnView,
    pub approvals: Vec<ApprovalView>,
    pub questions: Vec<QuestionView>,
    pub permission: PermissionView,
    pub working_directory: WorkingDirectoryView,
    pub status: StatusView,
    pub goal: Option<GoalView>,
    pub deliverables: Vec<DeliverableView>,
    pub workspace_changes: Vec<WorkspaceChangesSummary>,
    pub policy_audit: PolicyAuditView,
}

pub struct SessionView {
    pub id: SessionId,
    pub title: Option<String>,
    pub cwd: String,
    pub origin: String,
    pub route: Option<ModelSelection>,
    pub read_only: bool,
}

pub struct UiNotice {
    pub id: NoticeId,
    pub severity: NoticeSeverity,
    pub message_key: String,
    pub args: BTreeMap<String, String>,
    pub action: Option<ActionRef>,
    pub ttl: Option<Duration>,
    pub source: NoticeSource,
}

pub struct UiSnapshot {
    pub as_of_seq: u64,
    pub session: SessionView,
    pub conversation: Arc<Vec<Message>>,
    pub cards: Arc<Vec<ToolCardView>>,
    pub projections: TypedProjections,
    pub status: AgentStatus,
    pub pending_approval: Option<ApprovalView>,
    pub pending_question: Option<QuestionView>,
    pub goal: Option<GoalView>,
    pub activity: ActivityView,
    pub extensions: ExtensionsView,
    pub inventory: InventoryView,
    pub diagnostics: DiagnosticsView,
    pub metrics: MetricsView,
    pub capabilities: CapabilitiesView,
    pub selection: SelectionView,
    pub catalog: ProviderCatalogView,
    pub notices: Vec<UiNotice>,
}

pub struct SurfaceView {
    pub id: SurfaceId,
    pub title: LocalizedText,
    pub focus_scope: FocusScopeId,
    pub regions: Vec<SurfaceRegion>,
}

pub struct SurfaceRegion {
    pub id: ElementId,
    pub role: RegionRole,
    pub content: RegionContent,
    pub actions: Vec<ActionRef>,
    pub state: RegionState,
}
```

`UiSnapshot` is serializable for the out-of-process case and usable
in-process otherwise. `SurfaceView` is derived by a renderer or a small
`aox-ui` presenter; it is not a second domain store. The fixture is a JSON
snapshot plus an ordered `(ActionRef, UiIntent)` log; the TUI headless adapter
and the future GUI adapter must produce the same intents from it.

- `UiSnapshot` -> egui view tree; `UiIntent` -> controller calls.
- Native pointer/focus/hover events map to the same `ActionRef`s; hit regions
  are GUI-local.
- Same semantic tokens, i18n keys, availability rules, and disabled reasons.
- View-model parity tests consume the same `SurfaceView` fixture; neither
  renderer owns command/model logic.
- Dependency gates: `aox-gui` must not depend on `aox-tui`, `ratatui`, or
  `crossterm`; `aox-ui` must not depend on any renderer. `aox-sdk`/`aox-acp`
  stay on `aox-api`/`aox-commands` and do not depend on `aox-ui`.

### 7.4 Multi-frontend prompt ownership

V3 ships one interactive frontend per session. A second frontend is an observer:
it can view the snapshot and transcript but cannot submit, select a model, or
answer approvals/questions. A read-only handle cannot resolve prompts because
those responses are mutations. This is a deliberate contract, not a temporary
UI bug.

Before a future GUI runs interactively beside the TUI, add a core-level prompt
owner/lease with `claim`, expiry, release on disconnect, and an owner
projection; a second subscriber must receive a typed `NotPromptOwner` error.
Sharing one `CoreHandle` gives both frontends equal authority and is not an
acceptable substitute. The two-subscriber test must assert that only the owner
can resolve an approval/question and that the loser does not hang.

## 8. i18n, theme, accessibility, and performance

### 8.1 i18n

- Fluent is the only source of user-visible text; add keys for every enum label
  (goal phase, job/schedule status, MCP state, provider/model status,
  permission mode), notice, validation error, and action description.
- No string concatenation; use Fluent plural/select and argument placeholders.
- Add a pseudo-locale, key-parity test, unused-key check, and CJK-width snapshot
  matrix. Code/docs stay English; Chinese remains in `locales/zh-CN` and
  `docs/zh-CN`.

### 8.2 Theme

- Semantic tokens in `aox-ui`; TUI maps to ratatui styles, GUI to egui visuals.
- Dark/light/mono/high-contrast; persist `ui.theme`; honor `NO_COLOR`; never
  encode state in color alone.
- Remove post-render whole-buffer remapping; apply tokens at widget render time.

### 8.3 Accessibility

- Keyboard parity for every pointer action; visible focus; defined focus order.
- Plain/linear mode for screen readers and non-interactive terminals: numbered
  actions, textual focus/surface announcements, no alternate-screen-only
  affordances.
- Reduced motion for spinners/animations; minimum 40x12 with reflow; OSC 52
  copy fallback with a visible copy command; mouse-capture toggle documented.
- IME/CJK composition handled as far as crossterm allows; test wide glyphs and
  grapheme boundaries in composer, pickers, diffs, and cards.

### 8.4 Performance budgets

- Keep the existing 200 ms first frame / 50 ms keystroke p95 / 100 ms
  streaming p95 budgets for the 500-message latency test; extend the same
  budgets to the richer component layer and new surfaces.
- Hit map only for visible regions; hover redraw only when the hovered ID
  changes; focus traversal O(1) per move.
- Cache transcript lines/heights by item/width/theme; never rebuild all
  messages per stream delta; coalesce deltas at 16-33 ms.
- Model catalog views are cached and non-blocking; no network on list/open.
  Provider discovery is optional, cancellable, and isolated per provider.
- Move blocking filesystem/network/session/MCP work off the UI thread; return
  typed progress/result events.

## 9. Test and acceptance matrix

### 9.1 Unit tests

- `aox-ui`: focus graph, tab order, overlay stack/dismiss, list paging,
  selection-into-view, picker filtering/recents, form validation, composer
  grapheme/edit semantics, action catalog metadata.
- `aox-api`/config: provider catalog construction, duplicate/invalid routes,
  credential status, selection precedence, next-step switching, pending
  selection across restart, resume fallback, per-route cost, fallback logging.
- TUI: hit-region resolution, click-vs-drag threshold, hover target, wheel
  target, selection copy mapping (scrolled and live), footer/help generated from
  the registry, keybinding conflict detection.

### 9.2 Integration tests

- Switch provider/model while idle and while running; assert an active stream
  is never mutated, the next step captures the pending selection, and queued
  input starts on the selection in effect when its turn begins.
- Resume a session after a switch; assert the recorded route wins over config,
  and a removed route opens with a typed unavailable state, not a silent switch.
- Missing credential: history opens, first request/selection fails with
  `CredentialMissing`, picker shows recovery.
- Fallback: automatic fallback logs the route and prices usage correctly.
- SDK and ACP list/select/default methods; ACP config options; invalid selection
  errors are typed and redaction-safe.
- Mouse and keyboard parity: every actionable hit region has a key path; click
  and Enter produce the same intent.

### 9.3 Snapshot and contract tests

- Surface snapshot matrix: every surface x `en-US`/`zh-CN` x dark/light/mono x
  40x12/80x24/120x40.
- Hit-region assertions: center click -> expected ActionId; focus order equals
  visual order; disabled regions have reasons.
- Cross-frontend contract fixture: TUI renderer and a headless GUI adapter
  consume the same `UiSnapshot`/`SurfaceView` and produce the same intents.
- Plain-mode goldens and a fuzzed key/mouse router.

### 9.4 Daily-driver acceptance scenarios

| Scenario | Steps | Expected visible state / failure recovery |
|---|---|---|
| First run | Launch -> trust -> choose provider -> credential -> test -> model -> send | Checklist completes; no secret echo; bad key shows recovery, not a crash |
| Switch idle | Header chip -> picker -> Enter | Chip and diagnostics show new route; next request uses it |
| Switch during stream | Pick model while assistant streams | Pending marker; stream finishes on old route; next step uses new route |
| Switch during tool batch | Pick model while a tool runs | Pending applies at next step preparation; no in-flight mutation |
| Switch now | Pending -> Switch now -> confirm | Current turn cancels; queue preserved; new route applies; notice |
| Switch with context overflow | Pick smaller-context model | Preflight warning; compact succeeds or typed failure preserves old route |
| Switch with images | Pick text-only model with attachments | Blocked with remove/choose-another action; no silent image drop |
| Resume | Restart -> resume | Recorded selection wins over config; route badge, pending/actual correct |
| Missing route/credential | Remove provider, resume | Degraded banner, disabled send, picker recovery; history readable |
| Provider manager | Add/edit/test/remove provider | Validation inline; removal confirmation; selected route marked unavailable |
| Approve/question | Keyboard only and mouse only | Same outcome; default safe action; focus returns to trigger |
| Mouse/keyboard parity | Click every visible action | Each has a key path and visible focus; copy selection matches highlight |
| Read-only observer | Second frontend | Transcript/diagnostics only; no submit/switch/approve; typed ReadOnly |
| Plain/accessibility | `NO_COLOR`/plain mode | Numbered actions, textual focus, no color-only state |

Scenario runs are recorded in a V3 acceptance document with commit, host,
commands, and observations. A small usability pass (five internal users, timed
tasks, observed blockers) is recommended before declaring the daily driver
done; snapshot equality alone does not prove usability.

### 9.5 Enforcement tests

- `cargo metadata`/`cargo tree` assertion: `aox-ui` has no ratatui, crossterm,
  or egui dependency; `aox-gui` has no `aox-tui` dependency; SDK/ACP do not
  depend on `aox-ui`.
- Source scan: provider/model literals in `aox-tui`/`aox-gui` are limited to
  tests and adapter mapping; panel booleans and raw action-to-key strings are
  absent outside renderer adapters.
- Action-ID golden snapshot: every command, hit region, and visible action has
  a descriptor and a keyboard path.
- Session v1-v4 fixtures migrate to v5; old readers refuse a future generation;
  resume with a missing route opens the degraded state.
- Concurrent snapshot-vs-event test and lag/resync test assert a consistent
  watermark; stale hit-map tests cover resize/scroll/overlay.
- Every surface snapshot has a matching intent log; TUI and headless GUI
  adapters produce identical intents from the fixture.

## 10. Migration roadmap

The sequence is deliberately vertical: the first milestone must let a user
configure a provider, see the active model, switch models in a conversation,
and click the new controls. The headless kernel and GUI contract follow the
proven TUI slice; they do not precede it.

### 10.1 V3a: visible daily driver

| ID | Work package | Depends | Acceptance |
|---|---|---|---|
| V3a-01 | Provider/model catalog foundation: named config, validation, legacy mapping, credential status, `ProviderCatalogView` in `aox-api` | - | Multi-provider/multi-model config loads; legacy `[provider]`/fallback/profiles still load; project route fields rejected; catalog tests |
| V3a-02 | Session selection: `ModelSelection` in `aox-types`, durable `ModelSelectionChanged`, pending/applied state machine, router, context-fit/compaction preflight, session v5 | V3a-01 | Idle/running/tool-batch/queued switch tests; resume precedence; missing route/credential degraded open; per-route header/cost |
| V3a-03 | TUI visible model slice: context-bar chip, model/effort picker, pending state, minimal overlay stack + focus/hit map on the current App | V3a-02 | Alt+M/F9/click/`/model` open the same picker; Enter switches; pending visible; no provider literals in TUI; picker tests |
| V3a-04 | Provider manager + first-run credential setup: list/add/edit/remove, model catalog editing, write-only credential entry, test connection | V3a-01, V3a-03 | First-run flow completes; missing/locked credential recovery; destructive confirmations; config revision tests |
| V3a-05 | Clickable shell slice: composer chips (model/effort/permission/attachments), send/stop, transcript card action bar, session rail with model badge, contextual hint bar | V3a-03 | Every visible action clickable and keyboard-reachable; selection copy exact when scrolled/live; session rail actions |
| V3a-06 | Command/action registry + unified palette + slash completion + shortcut conflict detection + generated help/footer | V3a-05 | One descriptor source; palette/slash/help agree; Alt+M/F9 documented; keyboard/mouse parity |
| V3a-07 | Daily-driver hardening: scenario matrix, snapshots, latency budgets, pre-switch compaction, accessibility baseline, i18n keys for new surfaces | V3a-02..06 | Launch -> provider setup -> switch mid-turn -> send -> approve -> resume passes; measured budgets; no hardcoded strings/colors in new code |

The first user-visible milestone is **V3a-03**, not the completion of a general
UI kernel. V3a-01/V3a-02 are required because a picker without catalog and
selection semantics is misleading.

### 10.2 V3b: shared kernel, full surfaces, GUI contract

V3b-02 implementation note (overlay slice): `aox-ui` now exposes the closed
`Surface` set with stable ids and kinds, and the TUI keeps one `OverlayStack`.
Render and input both read `App::active_surface()`; pending approval and
question are re-asserted above every user surface (approval above question).
The twelve overlay boolean fields were removed; presence is stored in the stack
for fixed surfaces or derived from payload Options for pickers, palette,
directory picker, search, mention, and the info panel. This fixes the three
reachable key deadlocks (prompt over providers/info panel) and the nine
render/input disagreements without changing single-surface snapshots. The logical
`FocusManager` (scope stack, trigger restore, disabled-aware tab traversal) and
the reusable Button/Dialog/Tabs/Table/Toast models now live in `aox-ui`, the
model picker moved to `aox_ui::model_picker` with a compatibility re-export,
and the TUI hit map is versioned so a press from an older drawn layout is
dropped. Focus rings, hover/pressed state, rectangles, IME, and cursor
placement stay renderer-local.

V3b-03 implementation note: Activity merges tasks, jobs, schedules, and queue
behind one `Surface::Activity` with `ActivityTab`; Extensions merges MCP,
plugins, and the market behind `Surface::Extensions` with `ExtensionTab`.
Tabs switch with Tab/BackTab and number keys, and the tab bar is clickable
through the versioned hit map. `aox-ui::NoticeCenter` stores severity, stable
code, optional action, and TTL, deduplicates a repeated latest entry, is
bounded, and feeds bottom-right toasts plus a notification-center surface;
expired entries are pruned on the poll tick. Destructive job kill and schedule
delete open a `ConfirmModel` dialog answered with y/Enter or n/Esc and
clickable buttons. Errors also render an inline card above the composer with
the stable code and an F6 detail path. Help is generated from the UI action
catalog and visible slash commands, filterable, and executes the selected row;
the empty transcript is a first-run checklist. Remaining divergence: queue
removal stays immediate (it only discards unsent input), and a failed turn is
retried by sending again rather than by an inline retry button.

V3a-04/V3a-07 implementation note: the provider panel can add a provider with
its first model (`a`: id, kind, model key, upstream model), add or update a
model (`m`), remove a provider with confirmation (`d`), and still stores
write-only credentials and runs connection tests. Provider, model, default
route, fallback route, theme, and plain writes go through a comment-preserving
`toml_edit` writer; each core writes its own configured user config path, and
default model selection is available from the picker with Ctrl+D. A render
matrix covers every surface in en-US/zh-CN across dark/light/mono/high-contrast
at 80x24 and 120x40. Divergence: a model switch that would exceed the target
context fails closed with the typed context error and the user runs `/compact`
before switching; there is no implicit destructive compaction during a switch.
Fallback routes are written through the API but have no dedicated TUI control
yet.

V3b-06 implementation note: `aox-ui` now exposes `SurfaceView`, a serializable
renderer-neutral description of the active surface, stack, focus, unread
notices, and pending prompts, plus `HeadlessSurface`, an overlay/focus adapter
without geometry. The TUI composes the same view from its stack and focus
manager, and a parity test opens and closes surfaces through both to assert
equality. `FrontendRegistry` implements the single-interactive-frontend policy:
the first attach is interactive, later ones are observers, and a non-owner
mutation returns `Locked`. `aox-gui` depends only on `aox-api` and `aox-ui`,
with a dependency gate rejecting TUI or renderer imports. Divergence: session
parking still lives in the TUI host; adopting `UiHost` across frontends is
deferred with the GUI implementation.

V3b-05 implementation note: the SDK exposes `models/list`, `models/select`
(session or default scope), `models/default/set`, `session/model/get`, and a
`session/model/changed` notification; initialize advertises the capability and
returns the catalog, while `provider`/`model` still work and map to a unique
named route (ambiguous kinds/models are typed `MODEL_NOT_FOUND`). Default
selection writes `[provider.default]` through a comment-preserving TOML editor
and validates credentials/effort through the same catalog path as the TUI.
ACP `session/new` and `session/resume` advertise `configOptions` for `model`
(`provider/model` or `{provider, model, effort}`) and `reasoning_effort`;
`session/set_config_option` dispatches on `configId` while the old `modeId`
alias still changes the permission mode, and `session/set_mode` is unchanged.
Divergences: SDK model selection requires an open session (or exactly one), and
a selected route stays `pending` until the next request actually uses it.

V3b-04 implementation note: widget sources paint semantic `theme::token`
values only; a source gate rejects raw ANSI names outside `theme.rs`. Themes
are dark, light, mono, and high-contrast, resolved from `[ui] theme` and
`[ui] plain`, with `NO_COLOR` and `AOX_THEME` still honored for `auto`; plain
mode forces mono, and high contrast brightens muted roles. A locale-closure
test resolves every literal `.text`/`.text_args` key and every surface/tab
label key in en-US, zh-CN, and a pseudo-locale that wraps messages to expose
truncation; a CJK composer render test covers wide-character layout. The
transcript cache and the 300-row picker latency budget were already in place.
Divergence: the theme is still applied at the buffer boundary rather than at
widget construction (token names are the semantic source), and native IME
composition preview remains terminal-owned.

V3b-01 implementation note: `aox-ui` exists with renderer-free `OverlayStack`,
`ListModel`, `PickerModel`, `ComposerState`, preferences, action descriptors,
`UiSnapshot`/`UiIntent`, `UiController`, and a library-only `UiHost`.
`CoreHandle::snapshot()` now captures `CoreSnapshot` under the documented
view -> projections order, catches the registry up from the retained view, and
releases both before reading the queue. Metrics and goal remain live service
reads outside the watermark, and selection is composed from the captured
projection plus the pending/degraded runtime values. `App` no longer stores a
`CoreHandle` or event receiver; `UiController::core()` remains a documented
transitional read accessor until the remaining surfaces migrate in V3b-02/03.
`SessionHost` still parks `App`s, so `UiHost` adoption is deferred.

| ID | Work package | Depends | Acceptance |
|---|---|---|---|
| V3b-01 | Extract the renderer-free `aox-ui` kernel: `UiHost`/`UiController`, snapshot/intent protocol, overlay/list/picker/composer models; migrate V3a controls | V3a-03, V3a-05 | No ratatui/egui dependency; controller sole CoreHandle owner; existing V3a tests unchanged |
| V3b-02 | Full focus/hit/component framework: overlay stack, focus scopes, reusable Button/List/Table/Tabs/Dialog/Picker/Toast; migrate every existing surface | V3b-01 | One input/render order; hit-map version tests; no boolean overlay fields |
| V3b-03 | Activity/Extensions/session IA: tasks/jobs/schedules/queue, MCP/plugins/market, notifications/toasts, onboarding/help, inline error cards, destructive confirmations | V3b-02 | All current surfaces have a target home; no functionality silently dropped; snapshots |
| V3b-04 | Theme/i18n/accessibility/performance: tokens, dark/light/mono/high-contrast, Fluent closure, plain mode, CJK/IME, transcript caching, latency | V3b-02 | Token-only styling; key parity/pseudo-locale; focus/contrast tests; budgets |
| V3b-05 | SDK/ACP parity: model list/select/default methods, ACP config ids, notifications, legacy mapping | V3a-02 | Old initialize clients still work; ACP set_mode unchanged; typed errors |
| V3b-06 | Future-GUI contract: headless adapter, `UiSnapshot`/`SurfaceView` fixture, dependency gates, single-interactive-frontend policy | V3b-01, V3a-02 | `aox-gui` depends only on `aox-ui`/`aox-api`; parity tests; no TUI imports |
| V3b-07 | Core options registry and hot reload: descriptor metadata, `SettingsView`/`update_setting`, live agent options, prompt/compaction editing, registry-driven settings surface, comment-preserving persistence | V3b-01 | UI lists every exposed option with source/hot class; live edits apply at the next step; invalid values are rejected; restart-only options say so; saved values survive a restart |

### 10.3 Explicitly deferred

- A `Turn`-scoped selection and a model-visible switch notice. V3 ships session
  plus default selection; per-turn overrides can be added after the state
  machine is proven.
- Cross-provider subagent routes and full subagent preset migration; V3a/V3b
  keep the parent route and document the limitation.
- Out-of-process GUI host transport and a general slot/plugin UI framework.
- Multi-frontend prompt owner/lease. V3 ships one interactive frontend per
  session; observers are read-only.
- Remote model discovery and a full catalog editor beyond list/add/edit/remove.
- A full surface x locale x theme x size golden matrix; use a representative
  matrix plus targeted contract tests.

## 11. Risks and open decisions

1. **Refactor size.** `app.rs` is 3,859 lines; the `App` struct has ~119
   fields and ~20 overlay flags. A big-bang rewrite risks regressions. Migrate surface by surface
   behind the UI kernel; keep snapshot/behavior tests for every moved surface.
2. **Provider switching semantics.** Mid-turn switching changes prompt caching,
   compaction, and cost accounting. V3a-02 fixes the semantics: an idle switch
   logs immediately; a running turn hands the validated selection to the agent,
   which logs and applies it at the next step preparation (including a tool
   continuation), never mutating an in-flight stream. A selection queued when
   the process exits before that boundary is lost; the active turn keeps its
   captured route.
3. **Session format migration.** A durable selection event requires a v5
   migration. Old v3/v4 logs derive `last_used` from the latest
   `RequestHeader`; a missing route/credential opens history in a degraded
   state with a banner, disabled send, and picker, never a silent switch.
4. **Project-config security.** Named provider definitions can redirect
   endpoints and credentials. This document recommends user/explicit-config
   only; treating trusted project config as sufficient needs a security review.
5. **Mouse capture trade-off.** Enabling mouse capture already removes native
   terminal selection. Provide a toggle/Shift bypass and keep keyboard parity;
   some terminals/tmux configurations may not report hover.
6. **Multi-frontend ownership.** Simultaneous TUI+GUI prompts need a leader or
   lease. Without it, do not run both interactively; document and test the
   single-owner policy before GUI work.
7. **Scope of GUI.** V3 defines a contract and a headless adapter; it does not
   implement eframe/egui. If the user wants a GUI in V3, split it into a later
   phase with its own acceptance.
8. **Action catalog ownership.** `aox-commands` owns command metadata and
   parsing; `aox-ui` owns the action vocabulary, bound payloads, and
   `CommandId`/`ActionId` to `UiIntent` mapping. `aox-commands` must not depend
   on `aox-ui`; one descriptor source feeds palette, slash completion, help,
   footer, and GUI menus.
9. **Model discovery.** Remote provider model lists are optional and may be
   slow/unavailable. The catalog must be usable from static/config data with
   no network; discovery is a separate, cancellable refresh.
10. **No UI hardcoding enforcement.** Add CI gates: `cargo metadata`/source
    scans forbid `aox-gui` -> `aox-tui` and `aox-ui` -> ratatui/crossterm/egui;
    a provider/model literal scan has an explicit allowlist for tests and
    adapter mapping; an action-ID golden snapshot detects drift. Reviewers
    check every new surface against these gates.

## 12. Evidence and reference index

Current-state evidence:

- `crates/aox-tui/src/app.rs:161-282` (App state), `:507-612` (input
  precedence), `:851-880` (mouse gating), `:2313-2390` (settings edit),
  `:2011-2039` (builtin command handling).
- `crates/aox-tui/src/screens.rs:19-88` (render/overlay chain), `:110-163`
  (header), `:187-303` (transcript), `:784-968` (composer/footer).
- `crates/aox-tui/src/lib.rs:272-342` (event loop), `:313-328` (mouse).
- `crates/aox-tui/src/mouse.rs:1-105` (selection/OSC 52).
- `crates/aox-tui/src/keymap.rs:62-204`, `crates/aox-tui/src/keybindings.rs`.
- `crates/aox-config/src/lib.rs:9-38,252-269` (AoxConfig/ProviderConfig).
- `crates/aox-api/src/lib.rs:1461-1537` (provider adapter), `:2536-2580`
  (command enum), `:3771-3779` (model override), `:2593-2630` (CoreHandle).
- `crates/aox-agent/src/lib.rs:215-277` (AgentConfig), `:847-866` (override).
- `crates/aox-types/src/model.rs:23-72` (catalog), `:96-151` (prices).
- `crates/aox-session/src/store.rs:24-58` (SessionHeader), `event.rs:273-288`
  (RequestHeader).
- `crates/aox-gui/src/lib.rs:1-2` (skeleton).
- `docs/architecture.md:731-785` (API/TUI boundary and restart-only provider
  changes).

Reference patterns (read-only, not copied):

- `claude-code/docs/13-*.md` (terminal UI/Ink), `14-*.md` (input/keyboard),
  `19-*.md` (state architecture), `10-*.md` (slash commands).
- `claude-code/src/ink/hit-test.ts`, `focus.ts`, `events/dispatcher.ts`,
  `components/Button.tsx`; `claude-code/src/components/design-system/`
  (`Tabs`, `Dialog`, `Pane`, `FuzzyPicker`, `ListItem`, `ThemedBox/Text`).
- `deepseek-harness/docs/ui-design-review-cases.md`, `ui-radius.md`.
- `deepseek-harness/packages/client/ui-model-selection/README.md` (provider-
  grouped model/effort picker, pending state, per-session selection).
- `deepseek-harness/packages/client/ui-settings-models/README.md` (provider
  settings, write-only credentials, model catalog).
- `deepseek-harness/packages/client/ui-primitives/README.md` and
  `packages/client/shortcuts/README.md` (modal arbitration, focus restore,
  shortcut conflict rules).
- `deepseek-harness/apps/desktop` host/client split.

The reference implementations confirm the core separation: host/core owns
state and command semantics; client models are not a second source of truth;
presentation adapters consume view data and send typed actions. They also show
the failure modes AOX must avoid: duplicated input paths, unregistered modals,
focus leaks, and shortcut metadata drift.

Adopted versus diverged reference behavior:

| Reference subsystem | Adopted | Intentional divergence |
|---|---|---|
| Model picker (DSH `ui-model-selection`) | Provider grouping, search precedence, current/pending, unavailable rows, effort row, per-session selection, generation token | Terminal keys/mouse mapping; Alt+M/F9 instead of web shortcuts; no browser popover |
| Provider settings/credentials (DSH `ui-settings-models`) | Write-only secret entry via credential refs, provider/model catalog, test connection, missing-key states | TOML config file + `aox-credentials` instead of host settings document; terminal forms |
| CC hit-test/focus/components | Render-time hit regions, focus scopes, tab order, button/list/picker state contracts, dialog focus restore | No React/Ink reconciler, DOM, Yoga, or cell-diff pipeline; ratatui immediate-mode rendering |
| CC command palette/typeahead | Rich command metadata, grouped/fuzzy completion, availability/disabled reasons | One shared action catalog for commands and non-command verbs; no feature-flag JSX commands |
| DSH desktop host/client | Host owns state/ordering; client models are not business truth; narrow bridge | V3 defines an in-process kernel/headless adapter, not Electron or a GUI host protocol |
