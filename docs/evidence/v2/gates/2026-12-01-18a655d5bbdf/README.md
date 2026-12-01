# V2 Local Gate Record

Date: 2026-12-01 (UTC). Commit: `18a655d5bbdfa06882278d98c2b63e1b617231f9`
(`18a655d`). Status: local Windows gates green; Linux WSL suite green with the
documented TMP override; coverage and performance harnesses measured. This is
not a release record and does not replace the external evidence in V2-46.

## Host

- Windows 11 Pro x86_64 (`x86_64-pc-windows-msvc`), 12th Gen Intel Core
  i7-12700, `rustc 1.90.0 (1159e78c4 2025-09-14)`.
- Linux checks: WSL Ubuntu, `rustc 1.90.0`, `cargo-llvm-cov 0.9.2`.
- Caches and temporary files were kept under `E:\AOX\target`; the WSL run
  overrode `TMP`/`TEMP`/`TMPDIR` to `/tmp` because DrvFs reports `0777` for
  every file. The override is required for the credential-store permission
  tests; it is not needed on a native Linux filesystem.

## Windows gates

All commands ran from `E:\AOX` with `CARGO_HOME=E:\AOX\target\tmp\cargo-home`
and `CARGO_BUILD_JOBS=2`:

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace -- --test-threads=2
$env:RUSTDOCFLAGS = "-D warnings"; cargo doc --workspace --no-deps
cargo deny check
```

Observed: all exit 0; tests include the V2-47 acceptance matrix; rustdoc
finished for 40 crates; `cargo deny` reported `advisories ok, bans ok, licenses
ok, sources ok`.

## Linux gates

```sh
cargo test --workspace --locked --no-fail-fast -- --test-threads=2
```

with `TMP`, `TEMP`, and `TMPDIR` pointing at `/tmp`. Observed: exit 0, 0
failed test binaries. `cargo clippy --workspace --all-targets -- -D warnings`
also exited 0 on the same WSL toolchain. A first run over `/mnt/e` without the override failed
only the credential-store owner-only permission tests and one job-kill race;
the credential failure is a DrvFs chmod limitation, and the job race was fixed
by giving each job its own process group and sweeping it after exit. Both were
re-run green with the fix and override.

## Coverage

```sh
cargo llvm-cov --workspace --locked --json --output-path target/coverage.json -- --test-threads=2
bash scripts/check-coverage.sh target/coverage.json
```

Observed: exit 0 for the policy with the measured ratchet. Workspace line
coverage 79.59% (50,625/63,610). Per-crate range 64.79% (`aox-tui`) to 96.63%
(`aox-prompt`). `aox-policy` 87.37%, `aox-session-jsonl` 89.23%,
`aox-sandbox` 86.26%, `aox-session-jsonl/src/recovery.rs` 96.69%,
`aox-mcp/src/approval.rs` 84.00%. Branch data was not measured; the nightly
branch job is advisory in V2. The original 85% per-crate / 90% high-risk
targets are not met; see V2-42 in `docs/v2-task-list.md`.

## Fuzz

```sh
cargo run --release --manifest-path fuzz/Cargo.toml --bin mutation_runner -- --iterations 200
```

Observed on 2026-12-01: 10 targets, 0 crashes. CI runs 200,000 iterations per
target. This short run is a smoke check, not a substitute for the CI job.

## Performance and size

```powershell
.\target\release\aox-bench.exe --check benchmarks\baseline.json  # AOX_BENCH_TOLERANCE=2.5
cargo test --release --locked -p aox-tui --test latency -- --nocapture
.\scripts\check-size.ps1
```

Observed: benchmark gate exit 0; p50 startup 8.59 ms, 10k open 58.31 ms, 1k
append 2.68 ms, request assembly 0.30 ms, cached materialization 1.30 ms; TUI
first frame 2.57 ms, keystroke p95 0.91 ms, streaming p95 0.81 ms. Size gate
exit 0 after `opt-level = "z"`: `aox.exe` 15,343,104 bytes, `aox-acp.exe`
14,440,960, `aox-sdk.exe` 14,587,904, helper 305,152. Idle/active RSS and the
native-console smoke could not run in this non-interactive agent session:
`aox` exits with `TERMINAL_UNAVAILABLE`. They are enforced by the
`windows-quality` CI job; no local RSS value is claimed here.

## Documentation truth

```powershell
.\scripts\check-doc-claims.ps1
```

Observed: 47 checks passed.

## Not executed

- 8h headless and 1h TUI soaks; CI/self-hosted jobs are configured but no run
  is recorded here.
- macOS CI lane and `scripts/package-unix.sh` execution; Linux compilation and
  tests are recorded above, not macOS or Unix packaging.
- External human audit, external-author plugin install, hosted provider run,
  and V2 re-run on a frozen release commit (V2-46, BLOCKED).
- Version bump, tag, and publication (V2-48, BLOCKED; workspace remains
  0.1.1).
