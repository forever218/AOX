# aox-gui-tauri

Experimental Tauri 2 desktop shell for AOX. The ratatui TUI remains the
product surface; this crate is workspace-excluded and must not become a
required build target or a second session store.

## Layout

```text
crates/aox-gui-tauri/
  src/                 React frontend (Vite, TypeScript strict)
    core/              theme engine + module registry (shell extension points)
    backend/           AgentBackend interface, Tauri adapter, mock fixtures
    features/          titlebar, sidebar, transcript, composer, workspace, settings
    modules/           built-in module registrations (see core/modules.md)
    stores/            Zustand caches derived from backend snapshots
    styles/            tokens.css (defaults), base.css (utility classes)
  src-tauri/           Tauri app, workspace-excluded Rust crate
    src/state.rs       session registry, bootstrap, commands facade
    src/session.rs     one actor thread per session owning UiController
    src/pty.rs         portable-pty terminal bridge
    src/modules/       files, git, session command surfaces
```

The GUI links `aox-api` and `aox-ui` in-process. Every open session gets one
actor thread that owns the `CoreHandle` and its subscription; commands are
dispatched through shared `UiIntent`s and the resulting snapshot plus
`StreamDelta` batches travel to the webview over one ordered
`tauri::ipc::Channel`. The session JSONL log remains the only message store;
React state is a render cache derived from snapshots.

## Run

Prerequisites: Rust 1.90, Node 22+, WebView2, and a Tauri 2 CLI.

```powershell
cd crates/aox-gui-tauri
npm install
npm run tauri dev
```

For a standalone debug executable with the frontend embedded:

```powershell
npm run tauri build -- --debug --no-bundle
```

Keep Cargo caches on `E:`:

```powershell
$env:CARGO_HOME = "E:\AOX\target\tmp\cargo-home"
$env:CARGO_TARGET_DIR = "E:\AOX\target\aox-gui-tauri"
```

The Rust app resolves the session root from AOX config: absolute
`session.root` values are used as-is; relative values (`.aox/sessions`) resolve
against each project folder. Project config is loaded only for trusted
projects. The GUI passes `SelectionSource::Gui` for model selections.

## Customization

Every visual value comes from the persisted `ThemeConfig` and is written to
the root element as CSS variables. Components read `var(--…)` only; there are
no literal colors, font sizes, or spacing values in feature code. Settings →
Appearance edits palette (dark and light separately), UI/prose/mono families,
sizes, density, radius, titlebar height, sidebar width, composer width/height,
and chat minimum width live, with reset and theme JSON export/import.

## Modules

The shell renders named slots; features register through
`src/core/modules.tsx`. A pet system, for example, is one module:

```tsx
registry.register({
  id: 'pet',
  slots: { 'app.overlay': [PetOverlay] },
  settings: [{ id: 'pet', group: 'Customize', title: 'Pet', Component: PetSettings }],
})
```

See `src/core/modules.md` for the slot table and the Rust module convention.

## Known limitations

- Rewind is not exposed by `aox-api`; the title menu offers fork instead.
- Per-category context usage is not exposed; the Context popover shows measured
  token totals and the model window only.
- Browser page embedding is deferred; the pane ships its shell and empty state.
- Routines (jobs/schedules) are not exposed in this shell yet; the module
  registry is the seam for adding them.
- The transcript currently renders its items in a plain scroll container with
  follow-tail behavior. Windowed virtualization for very long sessions is a
  follow-up; the current build prioritizes correct rendering over scale.
- Project paths are normalized (`\\?\` stripping, case-insensitive keys) before
  they reach the frontend. The Rust side still canonicalizes for every file
  operation.
- The window clamps its configured 1706×959 logical size to the current
  monitor so a 150% scaled work area never hides the composer behind the
  taskbar.
