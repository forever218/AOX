# Quality Gates

Date: 2026-11-29. Status: local gates pass and the full GitHub Actions matrix
and tag release have executed successfully.

## Required local gates

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
```

Run with `CARGO_HOME` and temporary directories under the project `target/tmp`
(see `AGENTS.md`). `cargo-deny` checks advisories, licenses, sources, and
duplicate versions through `deny.toml`. Local result: `advisories ok, bans ok,
licenses ok, sources ok`; the unmaintained `paste` advisory inherited from
ratatui is documented as an ignore with no safe upgrade.

## CI matrix

`.github/workflows/ci.yml` runs on Linux and Windows:

| Job | Evidence |
|---|---|
| `gates` | format, clippy, tests, docs, cargo-deny |
| `coverage` | `cargo llvm-cov --fail-under-lines 60`, `lcov.info` artifact |
| `fuzz` | deterministic mutation runner, 200,000 iterations |
| `windows-gates` | Windows helper tests, docs, ignored soak render loop |
| `windows-quality` | release benchmark regression, idle RSS, binary size budgets |
| `windows-package` | locked package build, SHA-256, ZIP startup smoke |

`windows-checks-passed` depends on the Windows jobs. The full matrix passed in
[CI run 46147575926](https://github.com/forever218/AOX/actions/runs/46147575926) at commit `602b5c7` and again in
[run 46166615153](https://github.com/forever218/AOX/actions/runs/46166615153) at commit `1fbaf95`: gates, coverage, fuzz,
third-party MCP, and all Windows jobs. Tag `v0.1.0` then passed the release
workflow in [run 46163626890](https://github.com/forever218/AOX/actions/runs/46163626890);
see [release.md](release.md).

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

## Property, fuzz, and soak

- `generated_event_sequences_keep_contiguous_identity_and_message_count`
  generates seeded event sequences, round-trips them through JSONL, checks
  contiguous sequence ids, and compares derived message counts.
- Local Linux evidence: WSL clippy/tests pass (667 tests; Windows-only tests
  are cfg-gated); `cargo llvm-cov` reports 77.64% line coverage against the 60%
  threshold. The Windows suite is 696 tests.
- `fuzz/` contains libFuzzer targets for `SessionEvent` JSON and policy rules,
  plus a stable deterministic mutation runner used by CI. The runner is
  reproducible from a seed and fails on a caught panic. `fuzz/Cargo.lock` is
  refreshed for `--locked`.
- `crates/aox-tui/tests/soak.rs` is an ignored 2,000-frame render loop with a
  120-message transcript, markdown, and streaming deltas; CI runs it explicitly.

## Limits

- Coverage is line coverage on Linux; Windows-only branches are exercised by
  the Windows test job, not the coverage threshold.
- The console smoke starts a real native Windows console, but does not drive
  keyboard input or assert screen contents. A scripted ConPTY transcript test
  remains future work.
- Active-context RSS is measured locally, not in CI; CI gates idle RSS.
- Live provider, third-party MCP/plugin, and external audit evidence belong to
  F6-07 and are not replaced by these harnesses.
