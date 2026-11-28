# ADR-006: One core, TUI first, native GUI second

## Decision

The primary product binary is `aox`, which opens the ratatui TUI. P6 adds
`aox-gui`, a separate eframe/egui binary. Both consume `aox-api` in-process and
contain no business logic.

## Consequences

One event and view-model contract serves both frontends. v1 requires no web
runtime, TypeScript bridge, or WebSocket server. The TUI lands features first.

## Rejected

A CLI subcommand product, Tauri/React GUI, or a GUI that requires a server.
