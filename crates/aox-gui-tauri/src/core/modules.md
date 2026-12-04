# AOX GUI modules

The Tauri shell renders named slots. Features contribute to slots through
`src/core/modules.tsx`; the shell itself never imports a feature directly.

## Contract

```ts
import { registry } from '../core/modules'

registry.register({
  id: 'pet',
  title: 'Pet',
  slots: {
    'app.overlay': [PetOverlay],          // floats above the app, pointer-events-none
    'composer.leading': [PetComposerBadge],
  },
  settings: [
    {
      id: 'pet',
      group: 'Customize',
      title: 'Pet',
      icon: PawPrint,
      Component: PetSettings,
    },
  ],
  commands: [
    { id: 'pet.feed', title: 'Feed the pet', run: () => feed() },
  ],
  init: (ctx) => {
    // Optional. Return a cleanup function.
  },
})
```

Built-in modules register in `src/modules/index.ts`. Register that file once in
`src/main.tsx` before rendering the app:

```ts
import './modules'
```

## Slots

| Slot | Where it renders | Notes |
| --- | --- | --- |
| `titlebar.left` / `titlebar.right` | Custom titlebar clusters | Keep controls 28px (`--icon-btn`) |
| `sidebar.actions` | Under New/Search/Routines/Customize | |
| `sidebar.sections` | Between pinned and project groups | |
| `sidebar.footer` | Left of the settings gear | |
| `main.overlay` | Above the transcript, below composer | |
| `composer.leading` / `composer.actions` | Inside the composer box | |
| `statusbar.left` / `statusbar.right` | Status bar clusters | |
| `settings.sections` | Settings modal nav + page | `group` creates a nav group |
| `workspace.panes` | Pane definitions for the dock | Register a `PaneModel` |
| `app.overlay` | Topmost layer over the whole window | Pets, toasts, effects |

## Theme tokens

Components must use CSS variables (`var(--bg-raised)`, `var(--gap-block)`,
`var(--font-prose)`, …). Never hardcode a color, font size, padding, radius, or
sidebar width. The theme engine writes every token from the persisted
`ThemeConfig`; a module that follows this rule automatically respects user
customization and light/dark mode.

## Rust modules

`src-tauri/src/modules/` has one file per backend area (session, files, git,
pty). Register a new module's commands in the `generate_handler!` list in
`src-tauri/src/lib.rs`; state lives in `AppState`. A pet backend module would
add `modules/pet.rs` and one line to the handler list.
