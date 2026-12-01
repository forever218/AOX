# Performance Budgets

Date: 2026-12-01. Scope: Windows x86_64 release builds.

All published budgets are Windows-only. `scripts/perf-report.ps1` refuses to
run on other platforms. Unix and macOS lanes, and their budgets, belong to
V2-44; no Unix performance claim is made here. The console checks require a
real native Windows console, and the RSS checks use Windows process APIs.

## Published budgets

| Budget | Target | Compared statistic | Enforced by |
|---|---:|---|---|
| `aox --version` cold start | <= 30 ms | p50 | `aox-bench --check` |
| 10k-event session open | <= 150 ms | p50 | `aox-bench --check` |
| 1k-event append + flush | <= 80 ms | p50 | `aox-bench --check` |
| Cached surface tail append (fold only, per event) | <= 5 ms | p50 | `aox-bench --check` |
| Cached tail append + message materialization | <= 5 ms | p50 | `aox-bench --check` |
| Cached context estimate / request assembly | <= 5 ms | p50 | `aox-bench --check` |
| Tool scheduler overhead | <= 1 ms | p50 | `aox-bench --check` |
| TUI first frame (release, 500-message transcript) | <= 200 ms | one cold render | `cargo test --release -p aox-tui --test latency` |
| TUI keystroke-to-render | <= 50 ms | p95 | same latency test |
| TUI streaming delta-to-render | <= 100 ms | p95 | same latency test |
| Idle TUI RSS | <= 40 MB | one gauge | `scripts/measure-rss.ps1` |
| Active TUI RSS (100k-token context) | <= 150 MB | one gauge | `scripts/measure-rss.ps1` |
| Native-console smoke idle RSS | <= 60 MB | one gauge | `scripts/terminal-smoke.ps1` |
| Stripped `aox.exe` | <= 20 MB | one byte count | `scripts/check-size.ps1` |
| `aox-acp.exe`, `aox-sdk.exe` | <= 20 MB each | one byte count | `scripts/check-size.ps1` |
| `aox-sandbox-win.exe` | <= 5 MB | one byte count | `scripts/check-size.ps1` |

`aox-gui` is an unimplemented skeleton (P6 is skipped) and has no budget.
`derive_messages()` over 10k events remains informational; it is recorded but
not gated because it is an internal primitive with no published user-facing
budget.

The recorded p50 reference values from the last full run are in
[benchmarks/README.md](../benchmarks/README.md). They were captured on
2026-11-26 to 2026-11-27 and did not include a host fingerprint; the next
dedicated-runner report becomes the reference for host-specific comparisons.

## Percentiles and host fingerprint

`aox-bench` now records both the p50 compatibility view and full order
statistics:

- `metrics` keeps the p50 for every metric so existing `--check` baselines and
  relative-regression comparisons keep working.
- `stats` adds `p50_ms`, `p95_ms`, `p99_ms`, `min_ms`, `max_ms`, `samples`, and
  the raw `values_ms` for every metric.
- `host` records `os`, `arch`, `os_family`, `os_version`, `cpu`,
  `logical_cpus`, and the `rustc -vV` version/host pair.

Percentiles use the nearest-rank method over independent rounds. The default is
nine rounds (`AOX_BENCH_ROUNDS`, clamped to 1..101). With nine rounds, p95 and
p99 are the maximum sample; they are upper-tail bounds, not smooth quantiles.
At 101 rounds p99 becomes the second-highest sample. Raw values are retained so
a reviewer can recompute any quantile. Raising rounds trades gate time for tail
resolution.

The checked-in `benchmarks/baseline.json` predates the percentile fields and was
recorded with the earlier five-round default; `--check` still compares p50
values against it. Regenerate it only from a dedicated-runner run.

`scripts/perf-report.ps1` enriches the report with Windows CIM data: OS caption,
version and build, CPU name, logical processors, and physical memory, plus
`rustc -vV`. That host block is written to both the JSON and Markdown report.

The TUI latency test exports only the values it already prints: one cold
first-frame sample and p95 for keystrokes and streaming. It does not export the
100 raw samples, so p50/p99 for those two metrics are not available from this
harness, and `crates/aox-tui/tests/latency.rs` is outside this task's file
ownership. RSS and binary size are single gauges by nature. Extending the
latency test to emit raw samples is a follow-up; until then the JSON report
leaves the unavailable p50/p99 fields null rather than inventing values.

## Enforcement

Run the complete Windows gate from the repository root:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/perf-report.ps1 `
    -Tolerance 1.0 -TrustWorkspace
```

The script builds the release binaries unless `-SkipBuild` is passed, then:

1. runs `aox-bench --output target/perf-bench.json --check benchmarks/baseline.json`;
2. runs the release TUI latency test with `--nocapture` and parses its printed line;
3. runs `scripts/measure-rss.ps1` against a trusted workspace;
4. runs `scripts/terminal-smoke.ps1` in a native console;
5. runs `scripts/check-size.ps1`.

It writes `target/perf-report.json`, `target/perf-report.md`, and a PASS/FAIL
console table. Every row carries its measured value, budget, per-row tolerance,
effective limit, and status. A `FAIL` exits 1. `SKIP` rows are explicit and are
only produced by `-SkipBuild`, `-SkipRss`, or `-SkipTuiLatency`. CI may pass
`-SkipBuild` only when its preceding step built the same release binaries; it
must not skip RSS or the TUI latency test. `-TrustWorkspace` grants trust to the
throwaway `target\debug` workspace used by the RSS check and should not be used
for a user workspace.

`aox-bench --check` also keeps the existing relative-regression guard: a metric
more than `AOX_BENCH_TOLERANCE` (default 1.2, clamped 1.0..10.0) above baseline
and more than 1 ms slower fails. The absolute budgets are checked against p50;
they are hard limits independent of that relative tolerance.

## CI tolerance

Hosted `windows-latest` runners are shared and noisier than the recorded
desktop. The documented tolerance is therefore:

| Check | Dedicated runner | Hosted CI | Mechanism |
|---|---:|---:|---|
| Benchmark relative regression | 1.2x | 2.5x | `AOX_BENCH_TOLERANCE` |
| Idle/active/console-smoke RSS | 1.0x | 1.25x | `perf-report.ps1 -Tolerance` |
| Startup/open/append/cached budgets | 1.0x | 1.0x | hard in `aox-bench --check` |
| TUI first frame/keystroke/streaming | 1.0x | 1.0x | hard in the latency test |
| Binary size | 1.0x | 1.0x | hard in `check-size.ps1` |

Only RSS is scaled. Memory varies most with the runner image, antivirus, and
console host. The other hard budgets have more than 3x headroom on the recorded
runner (startup 8/30 ms, open 43/150 ms, append 3.5/80 ms, cached 1.15/5 ms,
TUI under 2 ms against 200/50/100 ms), and scaling them would hide real
regressions. `-Tolerance` never tightens a budget below its published value
and is bounded to 1.0..3.0.

## Dedicated runner note

The reference environment is a dedicated Windows 11 Pro x86_64 desktop on AC
power with a high-performance power plan, no concurrent builds, and the pinned
`rustc 1.90.0` toolchain from `rust-toolchain.toml`. Every new report records
CPU, OS version/build, memory, and toolchain so a result can be attributed to a
host. A different CPU generation or Windows build requires a fresh baseline
before relative comparisons are meaningful. The repository does not currently
configure a self-hosted runner; until one exists, `windows-latest` is the
enforced CI lane and the local desktop report is the reference.

## CI job

`.github/workflows/ci.yml` runs these budgets in `windows-quality`: it builds
the release product and benchmark once, then invokes
`scripts/perf-report.ps1 -SkipBuild -Tolerance 1.25 -TrustWorkspace`. That
single report enforces the benchmark gate, TUI first-frame/keystroke/streaming
latency, idle and active RSS, the native-console smoke, and binary size. The
JSON/Markdown reports and per-check outputs are uploaded as
`windows-quality-artifacts`. The job uses `windows-latest` until a self-hosted
runner is available; the report always records the host fingerprint.

## Limits

- Hosted `windows-latest` is Windows Server, not a desktop; console and RSS
  behavior differ from the reference host.
- The RSS and native-console checks need an interactive console. In a
  non-interactive agent or service session, `aox` exits with
  `TERMINAL_UNAVAILABLE` before creating a session, so `perf-report.ps1` fails
  those rows locally. The benchmark, TUI latency, and size rows still run; CI's
  `windows-quality` job is the enforcement lane for the console/RSS rows.
- RSS is sampled once per configuration after warmup, not as a distribution.
- Benchmark p95/p99 resolution is limited by the round count (see above).
- TUI keystroke/streaming p50/p99 and raw samples are not exported yet.
- The `aox-gui` skeleton is not measured.
- Provider, MCP, plugin, and soak latency/RSS behavior are outside this table.
