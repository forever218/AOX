# Cross-Platform Design Contract

Date: 2026-11-28. Updated: 2026-12-01 (V2-44). Scope: the seams that must stay
platform-neutral, the accepted Unix fail-closed state, and the Unix CI and
packaging lanes. Windows remains the product baseline; Unix builds are a
compile/test target but have no confinement backend yet.

## Current platform boundaries

| Concern | Seam | Windows | Unix |
|---|---|---|---|
| Shell | `aox_tools_builtin::ShellTool` + `SandboxProvider` | PowerShell through `aox-sandbox-win`; fail closed when the helper is missing or lives inside the workspace | POSIX `sh -c`; the same `ShellPolicy` approval rules |
| Sandbox | `aox_sandbox::SandboxProvider` | restricted token + Job Object; write confinement only | `UnavailableSandbox`: every mode fails closed with `SandboxError::Unavailable` |
| Process tree | sandbox helper / MCP `taskkill /T /F` | whole-tree kill | background jobs run in their own process group and are terminated by group signal; the fail-closed sandbox never spawns |
| Paths | `PolicyEngine`/`PathPolicy` and `aox_memory`/`aox_plugin` helpers | drive letters, `\\?\` canonicalization, case-insensitive comparison, ADS/device-name rejection | case-sensitive comparison, symlink-target resolution, device-path rejection |
| Terminal | `ratatui`/`crossterm`, notification escapes | BEL/OSC/title; no ConPTY dependency | same TUI; no ConPTY dependency |
| Line endings | session JSONL and tool text | readers accept CRLF; writers use `\n` | same |
| Packaging | `scripts/package.ps1`, `scripts/package-unix.sh` | `aox.exe`, `aox-acp.exe`, `aox-sdk.exe`, `aox-sandbox-win.exe`; zip + SHA-256 | `aox`, `aox-acp`, `aox-sdk`; no helper; tar.gz + SHA-256 |

Every other crate is platform-neutral: policy decisions, tool schemas, session
events, compaction, subagents, team board, LSP/MCP framing, adapters, and the
SDK/ACP transports contain no Windows API calls.

## Unix status (V2-44)

- `aox_sandbox::default_provider()` returns `UnavailableSandbox` on non-Windows
  hosts. This is the accepted state until a seatbelt or bubblewrap backend is
  implemented: an unavailable sandbox fails closed instead of falling back to
  unconfined execution.
- The refusal covers every mode, including `danger-full-access`, and every
  surface that asks the sandbox to spawn: the shell tool, background jobs, and
  MCP stdio servers. The typed failure is `SandboxError::Unavailable` (the
  shell reports `ErrorCode::SandboxUnavailable`). There is no Unix helper path
  or environment override; `LocalSandbox` remains available only to callers
  that construct it explicitly, such as tests that exercise danger-full-access
  passthrough.
- Accepted consequence: a Unix build cannot execute shell commands, start
  background jobs, or start sandboxed stdio MCP servers under the default
  runtime. This is a deliberate fail-closed posture, not an unconfined
  fallback.
- The `cfg(unix)` test `the_unix_default_provider_fails_closed` in
  `crates/aox-sandbox/src/lib.rs` asserts that the default provider reports
  `unavailable` and refuses `confine` and `confine_stdio` in all three modes.

## POSIX shell dialect

`ShellTool` selects `sh -c <command>` on Unix and the PowerShell wrapper on
Windows; the `ShellPolicy` contract does not change. The read-only allowlist,
unsafe-flag rejection, compound-command and expansion asks, environment
override asks, protected-path handling, and additional-root checks are
identical. `shell_result` keeps the exit-code interpretation: exit 1 from
`grep`, `rg`, `find`, `diff`, `test`, or `[` is a semantic result rather than a
tool failure. The `cfg(unix)` tests cover stdout, stderr, exit codes, grep
exit 1, timeout, cancellation, and the `sh -c` argv selection.

## Paths

- Unix path comparison is case-sensitive: `PathPolicy::within` and the
  protected-name check do not fold case. On a case-insensitive volume such as
  the APFS default, the host resolves both spellings to the same file; the
  Unix test probes the volume and asserts distinct-name behavior only on a
  case-sensitive filesystem.
- Symlinks are resolved with `canonicalize` (including a missing final
  component) before protection and workspace checks, so a link that escapes
  the workspace asks and a link to `.git/config` is protected.
- Windows drive/UNC/device-name/ADS tests remain as written; the
  platform-neutral UNC/`~`/`$` rejection still runs everywhere.

## CI lanes

`.github/workflows/cross-platform.yml` adds two matrix lanes, `ubuntu-latest`
and `macos-latest`, both running `cargo fmt --all --check`,
`cargo clippy --workspace --all-targets -- -D warnings`, and
`cargo test --workspace --locked` on the pinned 1.90.0 toolchain. A second
matrix builds `scripts/package-unix.sh` on both hosts and verifies the emitted
SHA-256. `.github/workflows/ci.yml` is unchanged and keeps the Windows gates
(helper-backed tests, quality, package) plus the existing Ubuntu jobs.

## Packaging

- Windows: `scripts/package.ps1` requires `aox.exe`, `aox-acp.exe`,
  `aox-sdk.exe`, and `aox-sandbox-win.exe`, stages docs and SBOM, writes
  `BUILD-INFO.txt`, and emits a zip plus `.sha256`.
- Unix: `scripts/package-unix.sh` builds `aox`, `aox-acp`, and `aox-sdk` with
  `--locked`, stages the same docs and `BUILD-INFO.txt` (recording
  `helper: none (Unix sandbox fails closed)`), and emits
  `aox-<version>-<host>.tar.gz` plus `.sha256`. It uses `sha256sum` when
  present and `shasum -a 256` otherwise (macOS), fails when a binary is
  missing, and runs each packaged `--version` before archiving. It has no
  SBOM step; the Windows package keeps the SBOM and notices. Invoke it as
  `bash scripts/package-unix.sh`, because a Windows checkout does not preserve
  the executable bit.
- Helper resolution stays Windows-only: `WindowsSandbox::discover` checks
  `AOX_SANDBOX_WIN`, the executable directory, and its parent. There is no Unix
  helper to resolve, and the default provider never looks for one.

## Evidence limits

- A WSL run over a `/mnt/<drive>` checkout must override Cargo's `TMP`,
  `TEMP`, and `TMPDIR` to a native filesystem (`/tmp`). DrvFs reports `0777`
  for every file, so the credential store's owner-only permission tests fail
  there even though `chmod 600` works on a real Linux filesystem. See the
  verification record in `docs/evidence/v2/` for the exact command.
- The Unix lanes, Unix tests, and `scripts/package-unix.sh` were added on a
  Windows host. On 2026-12-01, `cargo test --workspace --locked
  --no-fail-fast -- --test-threads=2` passed in WSL Ubuntu with the TMP
  override above (0 failures). macOS behavior remains unverified until the CI
  lane runs; do not claim macOS test, packaging, or runtime evidence before
  that run.
- There is no Unix confinement evidence to report because no seatbelt or
  bubblewrap backend exists. The accepted evidence is the fail-closed test
  above plus the documented refusal surfaces.
- Windows evidence remains the existing Windows gates and package job.

## Adding a Unix backend

1. Implement `SandboxProvider` with seatbelt (macOS) or bubblewrap (Linux).
   Report the real enforcement level and unenforced dimensions; keep
   `UnavailableSandbox` as the default whenever the backend is missing so the
   fail-closed behavior above is preserved.
2. Extend the POSIX shell dialect only if a backend needs wrapping; keep the
   same `ShellPolicy` parsing and approval ordering.
3. Implement process-tree termination without `taskkill`; MCP already isolates
   it in the transport.
4. Keep path comparison case-sensitive on Unix; do not change `PolicyEngine`
   callers or rule syntax.
5. Add the helper to `scripts/package-unix.sh` and keep the fail-closed
   behavior when it is absent.

## Constraints

- No platform-specific type may appear in `aox-types`, `aox-tools`,
  `aox-session`, `aox-agent`, `aox-policy`, `aox-api`, or the ACP/SDK wire
  formats.
- A Unix backend may change process and sandbox mechanics, never policy
  semantics, tool schemas, session events, or approval ordering.
- The TUI remains the product surface; no CLI/headless mode is implied by a
  new backend.

F6-09 is a design contract. V2-44 implements the lanes, POSIX shell tests,
Unix path tests, and packaging; the Unix sandbox itself remains explicitly
fail-closed until a backend lands.
