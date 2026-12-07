# Quality Gates

Date: 2026-12-01. Status: local gates are unchanged; V2-42 adds a measured
coverage ratchet, ten fuzz entry points, fault-injection tests, and budget
soaks. V2-42 remains PARTIAL because the original 85% per-crate / 90%
high-risk targets and the 8h headless soak are not met; the measured baseline
below is the shipped gate. The numbers those gates report are CI evidence, not
claims in this document.

## Required local gates

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
```

Run with `CARGO_HOME` and temporary directories under the project `target/tmp`
(see `AGENTS.md`). `cargo-deny` checks advisories, licenses, sources, and
duplicate versions through `deny.toml`. The unmaintained `paste` advisory
inherited from ratatui is documented as an ignore with no safe upgrade.

## Coverage policy

`scripts/check-coverage.sh` parses `cargo-llvm-cov --json` output and fails on
every threshold below. It discovers library crates from `crates/*/Cargo.toml`
and fails a crate with no coverage data. Binary-only crates are not checked;
the `aox-gui` P6 skeleton is reported as an explicit skip.

| Scope | Lines | Branches |
|---|---|---:|---:|
| Every library crate floor | 60% | 75% (advisory) |
| `aox-policy`, `aox-session-jsonl`, `aox-sandbox` | 85% | 75% (advisory) |
| `crates/aox-session-jsonl/src/recovery.rs` | 90% | 75% (advisory) |
| `approval*.rs` in `aox-policy`, `aox-api`, and `aox-mcp` | 80% | 75% (advisory) |
| Whole workspace | 75% | 75% (advisory) |

A crate between its floor and the original 85% target prints a `target`
warning but does not fail. The first measured V2 run on 2026-12-01 (Linux,
stable, all tests) reported 79.59% workspace line coverage; per-crate values
ranged from 64.79% (`aox-tui`) to 96.63% (`aox-prompt`); `aox-policy` was
87.37%, `aox-session-jsonl` 89.23%, `aox-sandbox` 86.26%, `recovery.rs` 96.69%,
and `aox-mcp/src/approval.rs` 84.00%. The original V2 target of 85% per crate
and 90% for all high-risk surfaces is therefore not met; raising the baseline
is tracked by V2-42 and is not claimed as done.

Coverage includes test sources because cargo-llvm-cov reports them by default;
the per-crate numbers therefore measure each crate as built, tests included.
The workspace line floor is 75%. `AOX_COVERAGE_WARN_ONLY=1` downgrades every
violation to a report for local triage; the stable Linux and Windows coverage
jobs enforce the line floors.

Branch coverage requires nightly `cargo llvm-cov --branch`, so it runs in the
dedicated `coverage-branch` job with `AOX_COVERAGE_REQUIRE_BRANCH=1`. That job
also sets `AOX_COVERAGE_WARN_ONLY=1`: it records branch data without failing
until a branch baseline exists. A stable run used in its place therefore
produces a reported violation, not a failed job.

## CI matrix

`.github/workflows/ci.yml` runs on Linux and Windows:

| Job | Evidence |
|---|---|
| `gates` | format, clippy, tests, docs, cargo-deny |
| `coverage` | stable Linux line coverage JSON, per-crate policy, `lcov.info` artifact |
| `coverage-branch` | advisory nightly `--branch` JSON; no branch baseline yet |
| `fuzz` | deterministic mutation runner, 200,000 iterations per target |
| `asan` | nightly AddressSanitizer tests for session JSONL, policy, and sandbox |
| `windows-gates` | Windows helper tests, docs, ignored render soak |
| `windows-coverage` | stable Windows line coverage JSON, per-crate policy |
| `windows-quality` | release benchmark gate, TUI latency, idle/active RSS, console smoke, binary size |
| `windows-package` | locked package build, SHA-256, ZIP startup smoke |
| `soak-headless` | scheduled 8h headless soak (self-hosted `aox-soak` runner) |
| `soak-tui` | scheduled 1h TUI soak |

`windows-checks-passed` depends on the Windows gate, coverage, quality, and
package jobs. The soak jobs run only for the weekly schedule and
`workflow_dispatch`. The 8h headless budget exceeds the six-hour cap of
GitHub-hosted runners, so that job requires a self-hosted Windows runner with
the `aox-soak` label; the 1h TUI soak runs on `windows-latest`.

The full matrix passed in
[CI run 46147575926](https://github.com/forever218/AOX/actions/runs/46147575926) at commit `602b5c7` and again in
[run 46253345286](https://github.com/forever218/AOX/actions/runs/46253345286) at commit `80e29ad`: gates, coverage, fuzz,
third-party MCP, and all Windows jobs. Tag `v0.1.0` then passed the release
workflow in [run 46163626890](https://github.com/forever218/AOX/actions/runs/46163626890);
see [release.md](release.md). Those runs predate the V2-42 lanes.

## Benchmarks, memory, and size

- `crates/aox-bench` records medians for startup, 10k-event derive/open/cached
  append, 1k append, context estimate, and tool scheduling. `--check
  benchmarks/baseline.json` fails a metric more than 20% slower and at least
  1 ms above baseline (CI uses a 2.5x tolerance); cached-derive metrics also
  have a 5 ms absolute budget.
- `scripts/terminal-smoke.ps1` starts the real TUI in a new native Windows
  console, requires it to survive three seconds, asserts a session was created,
  and fails above 60 MB idle RSS. Local result: 11.0 MB.
- `scripts/measure-rss.ps1` measures idle and 100k-token active RSS with
  budgets of 40/150 MB; it needs a trusted workspace and a release `aox-bench`.
- `scripts/check-size.ps1` enforces 20 MB for each shipped executable and 5 MB
  for the sandbox helper. `benchmarks/size.md` keeps the historical snapshot.

## Property, fuzz, and recovery

`generated_event_sequences_keep_contiguous_identity_and_message_count`
generates seeded event sequences, round-trips them through JSONL, checks
contiguous sequence ids, and compares derived message counts.

`fuzz/` now has ten entry points, all wired into `fuzz/src/lib.rs`, the
libFuzzer targets, and the deterministic mutation runner:

| Target | Surface |
|---|---|
| `jsonl_event` | `SessionEvent` JSON parsing |
| `jsonl_recovery` | interruption and fork closers over parsed event sequences |
| `policy_rule` | permission-rule parsing |
| `policy_evaluate` | Auto-mode engine decisions for shell, edit, read, and MCP inputs |
| `plugin_manifest` | plugin manifest schema parsing and round-trip |
| `mcp_framing` | MCP line-message parsing |
| `lsp_framing` | LSP `Content-Length` framing |
| `shell_policy` | `ShellPolicy` command classification |
| `markdown_render` | transcript markdown rendering |
| `cwd_path` | `PathPolicy` read/write checks for cwd and path inputs |

MCP, LSP, and JSONL recovery parsing is crate-private in the owning crates;
`fuzz/src/lib.rs` compiles those exact source files with `#[path]` so the
targets still exercise production parsers. Plugin manifests are parsed through
the public `aox_plugin::PluginManifest` deserializer; disk-backed manifest
validation and digest binding stay covered by `aox-plugin` tests. Markdown
fuzzing covers text rendering, not full-frame layout, which the soak covers.
`fuzz` is a separate workspace and uses `--locked`, so dependency changes
require `cargo generate-lockfile --manifest-path fuzz/Cargo.toml`.

Fault injection lives in `crates/aox-session-jsonl/tests/faults.rs`:

- a kill after a partial buffered batch (`a_kill_mid_batch_closes_only_the_unfinished_call`)
  checks torn-tail truncation, one closed unfinished tool call, and an
  interrupted turn;
- concurrent fork and prune
  (`prune_racing_forks_keeps_the_source_and_children_readable`) keeps the
  retained source and every surviving child readable;
- disk-full and fsync failure
  (`disk_full_and_fsync_failure_poison_the_handle`) is marked ignored and runs
  only when `AOX_FAULT_FS_ROOT` points at a directory on a full or faulting
  filesystem, because the store has no portable failure-injection hook;
- torn-tail recovery is already covered by `torn_tail_is_truncated_before_append`,
  `an_ignorable_row_without_a_newline_is_repaired_before_append`, and
  `recovery_reports_the_discarded_byte_count` in `tests/store.rs`;
- chaos and cross-subsystem fault injection live in
  `crates/aox-api/tests/fault_matrix.rs` (unwritable team journals, corrupt
  schedule stores, orphan temp files, corrupt job metadata, and mid-tool crash
  recovery on reopen).

## Soak budgets

`crates/aox-tui/tests/soak.rs` keeps the 2,000-frame render smoke that CI runs
with `--ignored`. Two long soaks are ignored by default and skip unless
`AOX_SOAK_LONG=1`:

| Test | Default duration | Exercises |
|---|---|---|
| `headless_soak_stays_within_budget` | 8h (`AOX_SOAK_HEADLESS_SECS`) | JSONL append/flush, reopen, fork, prune, session rotation |
| `tui_soak_stays_within_budget` | 1h (`AOX_SOAK_TUI_SECS`) | streaming deltas, markdown transcript, frame rendering |

Both sample RSS, disk, and fd/handle counts and assert p95 latency. Defaults,
all overridable by environment: RSS 150 MiB (`AOX_SOAK_MAX_RSS_MB`), disk
256 MiB (`AOX_SOAK_MAX_DISK_MB`), fds/handles 1024 (`AOX_SOAK_MAX_FDS`),
p95 50 ms headless and 100 ms TUI (`AOX_SOAK_P95_MS`), iteration interval
20 ms headless and 5 ms TUI (`AOX_SOAK_INTERVAL_MS`), sample interval 60 s
(`AOX_SOAK_SAMPLE_SECS`). RSS and fd sampling fail open with a printed warning
on hosts where neither `/proc`, `ps`, nor PowerShell is available; Windows,
Linux, and macOS have a sampler.

For a short real run:

```sh
AOX_SOAK_LONG=1 AOX_SOAK_HEADLESS_SECS=5 AOX_SOAK_TUI_SECS=5 \
  cargo test -p aox-tui --test soak -- --ignored --nocapture
```

## Limits

- Branch coverage is nightly-only and advisory in V2: the nightly job reports
  branch data without failing, because no branch baseline has been measured.
  Windows coverage is line-only on stable. The branch lane follows the moving
  nightly toolchain, so its numbers can move independently of an AOX change.
- The ASan lane is nightly-only, runs on Linux, and covers `aox-session-jsonl`,
  `aox-policy`, and `aox-sandbox` with `-Zbuild-std`; LeakSanitizer is disabled
  because test harnesses keep process-wide state.
- Per-crate coverage counts test sources, so a crate's number includes its own
  test files. The 85% per-crate and 90% high-risk targets remain unmet; the
  shipped floors are a measured ratchet.
- `aox-api` has no approval-named source file, so its approval handling is
  covered by the crate's 85% target; only `aox-policy/src/approval.rs` gets the
  per-file 90% rule.
- The 8h headless soak needs a self-hosted runner; GitHub-hosted jobs cannot
  exceed six hours. Until such a runner is registered, the scheduled
  `soak-headless` job stays queued and its budget is not CI-verified.
- Disk-full and fsync fault injection has no portable hook; it is exercised
  only on a host that provides a faulting filesystem through `AOX_FAULT_FS_ROOT`.
- The console smoke starts a real native Windows console, but does not drive
  keyboard input or assert screen contents. A scripted ConPTY transcript test
  remains future work.
- Active-context RSS is measured locally, not in CI; CI gates idle RSS.
- Live provider, third-party MCP/plugin, and external audit evidence belong to
  F6-07 and are not replaced by these harnesses.
