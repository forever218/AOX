# Benchmarks

`aox-bench` is a release-only development harness. It is not shipped in the
product package.

```sh
cargo build --workspace --release
cargo run --release -p aox-bench -- --output benchmarks/baseline.json
cargo run --release -p aox-bench -- --check benchmarks/baseline.json
```

Measured budgets (Windows x86_64; Rust bench 2026-11-27, RSS/size/TUI rows
2026-11-26):

| Metric | Target | Measured |
|---|---:|---:|
| `aox --version` cold start | <= 30 ms | 8.0 ms |
| 10k-event full `derive_messages` | informational | 1.7 ms |
| Cached surface tail append (fold only, per event) | <= 5 ms | 0.000065 ms |
| Cached tail append + message materialization | <= 5 ms | 1.15 ms |
| 10k-event session open | <= 150 ms | 43.1 ms |
| 1k-event append + flush | <= 80 ms | 1.6 ms |
| Tool scheduling overhead | <= 1 ms | 0.003 ms |
| Idle TUI RSS | <= 40 MB | 10.1 MB |
| 100k-token active TUI RSS | <= 150 MB | 13.6 MB |
| Stripped `aox.exe` | <= 20 MB | 11.7 MiB |
| TUI first frame (release) | <= 200 ms | 1.5 ms |
| TUI keystroke p95 (release) | <= 50 ms | 0.61 ms |
| TUI streaming p95 (release) | <= 100 ms | 0.63 ms |

The harness records the median of five rounds for:

- cold start to `aox --version`
- `derive_messages()` over 10,000 events
- cached surface tail append on a 10,000-event surface (fold only, averaged
  per event)
- cached tail append followed by materializing the message view
- opening a 10,000-event JSONL session
- appending 1,000 small events and flushing
- one tool-scheduler dispatch

The materialization metric approximates the observer's snapshot for a
view-changing event; tool-card cloning and broadcast copies are excluded, and
log-only events publish no conversation snapshot. `--check` fails when a metric
is more than 20% slower than the recorded baseline or when either cached-tail
metric exceeds the 5 ms ceiling. Run it on an idle machine: concurrent release
builds can push wall-clock medians over the threshold. TUI first-frame,
keystroke, and streaming budgets are measured by
`cargo test --release -p aox-tui --test latency`.

## Memory (RSS)

`scripts/measure-rss.ps1` starts the release TUI in a hidden console, waits
for the first frames, and reads the process working set. It measures an idle
TUI and a seeded session with a 100,000-token context, then fails above the
40 MB and 150 MB budgets. The workspace must already be trusted (the default
is `target\debug`); otherwise the TUI stops at the trust prompt.

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/measure-rss.ps1 -OutputPath benchmarks/rss.json
```

The seeded session lives under `target\tmp\rss-sessions` and is not shipped.
Recorded on 2026-11-27 with the P8 binary: idle 10.1 MB, active 13.6 MB with a
100,000-token context; both are below the 40 MB and 150 MB budgets. The raw
measurement is in [rss.json](rss.json).

## Binary size

The release binary is the size gate (20 MB for `aox`, stripped). The
`cargo bloat` and `cargo llvm-lines` snapshots in [size.md](size.md) use a
release build with debug information in `target/analysis`; they explain what
occupies the binary and are not the shipped artifact. Rebuild with:

```powershell
$env:CARGO_HOME = 'E:\AOX\target\tmp\cargo-home'
$env:CARGO_TARGET_DIR = 'E:\AOX\target\analysis'
$env:CARGO_PROFILE_RELEASE_STRIP = 'false'
$env:CARGO_PROFILE_RELEASE_DEBUG = '1'
cargo bloat --release -p aox-tui --bin aox --crates -n 30
cargo llvm-lines --release -p aox-tui --bin aox
```

