# Benchmarks

`aox-bench` is a release-only development harness. It is not shipped in the
product package. All budgets here are Windows x86_64 release budgets; Unix
lanes are not implemented (V2-44). The full policy, CI tolerance, and dedicated
runner note are in [docs/performance.md](../docs/performance.md).

```sh
cargo build --workspace --release
cargo run --release -p aox-bench -- --output benchmarks/baseline.json
cargo run --release -p aox-bench -- --check benchmarks/baseline.json
cargo run --release -p aox-bench -- --output target/bench.json --check benchmarks/baseline.json
```

## Recorded budgets

Recorded p50 values are from the 2026-11-26 to 2026-11-27 Windows x86_64 runs.
They are evidence, not a fresh measurement.

| Metric | Budget | Recorded p50 | Statistic | Enforced by |
|---|---:|---:|---|---|
| `aox --version` cold start | <= 30 ms | 8.0 ms | p50 | `aox-bench --check` |
| 10k-event full `derive_messages` | informational | 1.7 ms | p50 | not gated |
| Cached surface tail append (fold only, per event) | <= 5 ms | 0.000065 ms | p50 | `aox-bench --check` |
| Cached tail append + message materialization | <= 5 ms | 1.15 ms | p50 | `aox-bench --check` |
| 10k-event session open | <= 150 ms | 43.1 ms | p50 | `aox-bench --check` |
| 1k-event append + flush | <= 80 ms | 3.5 ms | p50 | `aox-bench --check` |
| Tool scheduling overhead | <= 1 ms | 0.003 ms | p50 | `aox-bench --check` |
| Idle TUI RSS | <= 40 MB | 10.1 MB | single gauge | `measure-rss.ps1` |
| 100k-token active TUI RSS | <= 150 MB | 13.6 MB | single gauge | `measure-rss.ps1` |
| Stripped `aox.exe` | <= 20 MB | 14.6 MiB | single byte count | `check-size.ps1` |
| TUI first frame (release) | <= 200 ms | 1.5 ms | one cold render | `aox-tui` latency test |
| TUI keystroke p95 (release) | <= 50 ms | 0.61 ms | p95 | `aox-tui` latency test |
| TUI streaming p95 (release) | <= 100 ms | 0.63 ms | p95 | `aox-tui` latency test |

The 2026-12-01 V2 release build (with `opt-level = "z"`) measured p50 startup
8.59 ms, 10k open 58.31 ms, 1k append 2.68 ms, cached materialization 1.30 ms,
request assembly 0.30 ms, and tool scheduling 0.006 ms; TUI first frame was
2.57 ms, keystroke p95 0.91 ms, and streaming p95 0.81 ms. All absolute budgets
held; `aox-bench --check` passed with the CI 2.5x relative tolerance.

The harness records the p50, p95, p99, minimum, and maximum of independent
rounds for:

- cold start to `aox --version`
- `derive_messages()` over 10,000 events
- cached surface tail append on a 10,000-event surface (fold only, averaged
  per event)
- cached tail append followed by materializing the message view
- cached context estimate after a cached tail append
- incremental request assembly after a cached tail append
- opening a 10,000-event JSONL session
- appending 1,000 small events and flushing
- one tool-scheduler dispatch

The default is nine rounds; `AOX_BENCH_ROUNDS` overrides it (1..101). With nine
rounds, p95 and p99 are the maximum sample, so they are upper-tail bounds rather
than smooth quantiles; raw values are retained in `stats.<metric>.values_ms`.
The `metrics` object keeps p50 values for baseline compatibility, and `stats`
carries the full distribution. `host` records OS name/version, CPU identifier,
logical CPU count, and the `rustc -vV` version/host pair.

`--check` fails when a budget metric exceeds its absolute ceiling or when a
gated metric is more than `AOX_BENCH_TOLERANCE` (default 1.2) above the baseline
and more than 1 ms slower. CI uses 2.5x. The absolute ceilings are hard: 30 ms
startup, 150 ms open, 80 ms append, 5 ms on each cached-tail/cached-derive
metric (including context estimate and request assembly), and 1 ms tool
scheduling. Run on an idle machine: concurrent release builds can push
wall-clock p50 values over the gates. The materialization metric approximates
the observer's snapshot for a view-changing event; tool-card cloning and
broadcast copies are excluded, and log-only events publish no conversation
snapshot.

TUI first-frame, keystroke, and streaming budgets are measured by
`cargo test --release -p aox-tui --test latency`. The test reports one cold
first-frame sample and p95 for 100 keystrokes and 100 streaming deltas; raw
samples and p50/p99 are not exported yet.

Run the consolidated gate with:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/perf-report.ps1 `
    -Tolerance 1.0 -TrustWorkspace
```

It runs the release bench, TUI latency test, RSS, native-console smoke, and size
checks, records host/CPU/OS/toolchain, and emits a PASS/FAIL table plus
`target/perf-report.json` and `target/perf-report.md`.

## Memory (RSS)

`scripts/measure-rss.ps1` starts the release TUI in a hidden console, waits for
the first frames, and reads the process working set. It measures an idle TUI
and a seeded session with a 100,000-token context, then fails above the 40 MB
and 150 MB budgets. The workspace must already be trusted (the default is
`target\debug`); otherwise the TUI stops at the trust prompt.

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/measure-rss.ps1 -OutputPath benchmarks/rss.json
```

The seeded session lives under `target\tmp\rss-sessions` and is not shipped.
Recorded on 2026-11-27 with the P8 binary: idle 10.1 MB, active 13.6 MB with a
100,000-token context; both are below the 40 MB and 150 MB budgets. The raw
measurement is in [rss.json](rss.json).

## Binary size

The release binary is the size gate (20 MB for `aox`, stripped). `check-size.ps1`
also keeps 20 MB ceilings on `aox-acp.exe` and `aox-sdk.exe` and a 5 MB ceiling
on the sandbox helper. The `cargo bloat` and `cargo llvm-lines` snapshots in
[size.md](size.md) use a release build with debug information in
`target/analysis`; they explain what occupies the binary and are not the shipped
artifact. Rebuild with:

```powershell
$env:CARGO_HOME = 'E:\AOX\target\tmp\cargo-home'
$env:CARGO_TARGET_DIR = 'E:\AOX\target\analysis'
$env:CARGO_PROFILE_RELEASE_STRIP = 'false'
$env:CARGO_PROFILE_RELEASE_DEBUG = '1'
cargo bloat --release -p aox-tui --bin aox --crates -n 30
cargo llvm-lines --release -p aox-tui --bin aox
```
