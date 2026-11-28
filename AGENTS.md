# AOX Agent Instructions

- English only in source, tests, comments, logs, errors, and English docs.
  Chinese belongs in `locales/zh-CN` and `docs/zh-CN`.
- Keep comments minimal: only non-obvious constraints, invariants, and reasons.
- Never edit `claude-code/` or `deepseek-harness/`; they are read-only references.
- Before implementing any feature, read the relevant `claude-code/` and
  `deepseek-harness/` implementations first. Treat each subsystem as a
  reference block: preserve its internal behavior and semantics; only
  composition, interfaces, and Rust implementation may differ. Do not copy
  reference source or port incidental implementation details. Record
  intentional behavioral divergences and the reason.
- Keep the session log as the source of truth. Do not add a second mutable
  message store.
- `crates/aox-sandbox-win` is the only crate allowed to use `unsafe`; it is the
  audited Win32 restricted-token runner. Every other crate keeps
  `#![forbid(unsafe_code)]`.
- Run these gates before reporting a change:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

- Keep build caches and temporary files off `C:`. The project `.cargo/config.toml`
  forces `TMP`, `TEMP`, and `TMPDIR` under `E:\AOX\target\tmp`; also run Cargo
  with `CARGO_HOME=E:\AOX\target\tmp\cargo-home` so registry caches stay on `E:`.
- Keep `target` bounded. Incremental compilation is disabled in
  `.cargo/config.toml`. Run `scripts/clean-caches.ps1` (or remove
  `target/debug/incremental`, `target/doc`, `target/release`, `target/package`,
  and stale `target/tmp/.tmp*`) at phase boundaries and whenever free space on
  `E:` drops below about 20 GB. Do not let a build tree fill the disk.

- The product surface is the ratatui TUI (`aox`). P6 eframe/egui is skipped; the
  `aox-gui` skeleton remains. No CLI subcommands and no Tauri/React/TypeScript.
