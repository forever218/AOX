# Real-World Verification

Date: 2026-12-01. Status: V2 evidence is not complete. This document is the
V2-46 checklist and the dated status record. It is not evidence that any check
has passed.

V2-46 carries F6-07 into V2. V1 evidence recorded on 2026-11-29 is historical:
it predates Auto-default and free cwd, and it was not collected on V2 HEAD. It
is kept in [History](#history-v1-evidence-2026-11-29) and must not be cited as
V2 acceptance. Local gates in [quality.md](quality.md) do not replace any item
below.

## Dated status (2026-12-01)

| # | Requirement | Status | What exists | What is missing |
|---|---|---|---|---|
| 1 | Independent human audit of Auto-default and cwd switching | NOT DONE / BLOCKED | The handoff kit [external-audit-kit.md](external-audit-kit.md) and internal reviews | An engaged independent auditor, a frozen commit, a signed dated report, and findings with dispositions |
| 2 | External-author plugin install with grants, digest binding, disable, and uninstall | NOT DONE / BLOCKED | The plugin host and TUI `/plugin` panel; no external plugin package has been selected or obtained | Plugin id, author, upstream commit/tag, license, package SHA-256, install record, grant snapshot, tamper result, disable/uninstall observations |
| 3 | Hosted provider run with tool call, approval, resume, unreachable-endpoint retry, and redaction | NOT DONE / BLOCKED | A V1 one-turn smoke against a local Anthropic-compatible endpoint (historical; no tool call, approval, resume, or retry) | A hosted public provider, model, key supplied by the operator, request IDs if exposed, approval transcript, resume check, retry counts, redaction scan |
| 4 | Re-run on V2 HEAD | NOT DONE / BLOCKED | V1 CI and release run IDs (historical) | A frozen V2 HEAD commit, V2 gate output, V2 CI run ID, V2 release or explicit no-release decision |

Status vocabulary: `DONE` requires a dated artifact, a run ID where the surface
exposes one, and the commit under test. `BLOCKED` means an actor, credential,
package, or prerequisite is missing. `FAIL` means an attempt was made and did
not meet the acceptance criterion. `TODO` means no attempt. Never promote a
row to `DONE` from a plan, a local unit test, or a previous V1 record.

Non-fabrication rule: do not invent a run ID, auditor, provider, model,
plugin provenance, request ID, date, or hash. If an input is missing, record
`BLOCKED` and name the missing input. A placeholder left in a record means the
record is not complete.

## Common prerequisites

- Freeze the commit before collecting evidence:
  ```powershell
  git rev-parse HEAD
  git status --porcelain
  ```
  Evidence is invalid if `git status --porcelain` is non-empty.
- Build and run with caches on `E:`:
  ```powershell
  $env:CARGO_HOME = "E:\AOX\target\tmp\cargo-home"
  $env:TMP = "E:\AOX\target\tmp"
  $env:TEMP = "E:\AOX\target\tmp"
  $env:TMPDIR = "E:\AOX\target\tmp"
  cargo build --workspace --locked
  rustc -Vv
  cargo -V
  ```
- Use a disposable run root under `E:\AOX\target\tmp\v2-46`. Define it per track
  so the name carries the UTC time and commit:
  ```powershell
  $utc = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHHmmssZ")
  $commit = git rev-parse --short=12 HEAD
  ```
  Never put evidence or build output on `C:`.
- Use an explicit `--config` file. Do not edit the user config from the TUI
  settings panel during an evidence run.
- Plugin state is user-level under `%USERPROFILE%\.config\aox\plugins`. Back up
  `installed.json` before the plugin track and restore it afterwards. The backup
  may contain other plugins' secret `user_config` values: keep it in the raw
  run directory, never commit it.
- Provider keys live only in environment variables. Never write a key, bearer
  token, or Authorization header to an artifact.
- Follow [evidence/v2/README.md](evidence/v2/README.md) for naming, redaction,
  storage, and the run manifest.

## 1. Independent human audit: Auto-default and cwd switching

Status 2026-12-01: NOT DONE / BLOCKED. No independent auditor is engaged. No
audit report exists. The internal reviews in `docs/security-review-2026-*.md`
are inputs, not a substitute.

The auditor must not have written AOX and must sign an independence statement.
The handoff package is [external-audit-kit.md](external-audit-kit.md). Freeze
the commit only after V2-45 closes so the auditor is not reviewing moving
documentation.

Required commands to reproduce the automated evidence:

```powershell
cargo test -p aox-policy --test policy
cargo test -p aox-policy --test classifier
cargo test -p aox-api --test core
cargo test -p aox-sdk --test sdk
cargo test -p aox-acp --test acp
cargo test -p aox-tui --test smoke
cargo test -p aox-session-jsonl --test store
```

Required manual checks on a non-elevated Windows console:

1. Fresh profile or explicit config with no mode override: the header shows the
   `auto` badge and `/permissions` reports `auto`. Record the exact strings.
2. In Auto, a workspace-bounded write proceeds without a prompt. A read of a
   protected path, a shell/path escalation, an unknown tool, and an MCP or
   plugin tool ask or deny. A deny rule still wins over Auto.
3. Set `[permissions.auto] enabled = false`, restart, and verify manual mode.
   Repeat with `AOX_AUTO_MODE=off`. Record the observed mode for both.
4. Trigger gray-zone decisions and verify the diagnostics panel counts
   allow/review/deny and that the `policy_audit` projection records
   `code:weight` signals. Do not claim a model-assisted classifier exists.
5. Verify the denial fallback: three consecutive denials, or twenty total
   denials, switch Auto to asking for the rest of the session; a successful
   auto-allow resets the consecutive streak. The unit tests cover the exact
   thresholds; a manual observation is still recorded.
6. `/cd` to a directory inside the origin changes the live directory without a
   trust prompt. Record the model-visible working-directory notice.
7. `/cd` to a directory outside the origin is refused with
   `WORKING_DIRECTORY_UNTRUSTED`; `/cd --trust` grants durable trust and
   succeeds. Record both outcomes.
8. A `/cd` during a running turn returns `WORKING_DIRECTORY_BUSY`. A repeated
   `/cd` to the same path is a no-op.
9. After `/cd`, a relative file read and a shell command that prints the
   current directory resolve in the new directory, while a separate process
   check shows the AOX process cwd did not change. Record how the process cwd
   was observed.
10. Quit and resume the session. The recorded directory is replayed, and the
    last recorded permission mode is replayed when the session recorded a mode
    change; the resumed turn reads a file relative to that directory.
11. `/add-dir` applies the same trust and protected-path rules to an additional
    root, and protected paths stay protected inside that root.
12. If a recorded live directory disappears, a write open records a recovery to
    the origin and a read-only open folds the fallback without writing. Record
    which case was observed.

Required artifacts under
`docs/evidence/v2/audit/<YYYY-MM-DD>-<commit12>/`:

- `report.md` with:
  ```text
  Auditor: <full name>
  Affiliation: <organization or independent>
  Independence: I did not author the reviewed code. <signed statement>
  Conflict of interest: <none or disclosure>
  Commit under audit: <40-hex>
  Build/toolchain: <rustc -Vv, cargo -V, OS build>
  Audit window: <start> .. <end>
  Scope checklist: auto-default PASS/FAIL/NOT TESTED;
                   cwd switching PASS/FAIL/NOT TESTED;
                   V1 retained scope PASS/FAIL/NOT TESTED
  Finding: <id>
  Severity: critical | high | medium | low | info
  Component: <crate, file, or surface>
  Reproduction: <exact steps or commands>
  Impact: <...>
  Disposition: fixed <commit> | accepted <reason> | open
  Evidence: <artifact path and SHA-256>
  Signed: <name> <date>
  ```
- `commands.txt` and `tests.txt`: exact commands and observed output.
- `transcript.txt` or screenshots/video of the manual TUI checks, redacted.
- `run.json` per the evidence README, with `status` set only to `PASS`, `FAIL`,
  or `BLOCKED`.

The audit is not complete until the report contains real names, dates,
findings, and a signature. Do not create a placeholder report and call it done.

## 2. External-author plugin: install, grant, digest, disable, uninstall

Status 2026-12-01: NOT DONE / BLOCKED. No external plugin package has been
identified or obtained. A package written by an AOX author does not satisfy
"external-author".

Record provenance before installing:

```text
Plugin id: <...>
Author: <full name or organization>
Relationship: <not an AOX contributor; independence note>
Upstream: <https URL>
Commit/tag: <...>
Version: <strict semver>
License: <...>
Published: <YYYY-MM-DD>
Obtained: <YYYY-MM-DD from URL>
Archive SHA-256: <64-hex>
```

Procedure:

1. Prepare the run root and back up the user registry locally:
   ```powershell
   $track = "plugin"
   $run = "E:\AOX\target\tmp\v2-46\$track-$utc-$commit"
   New-Item -ItemType Directory -Force "$run\workspace", "$run\raw" | Out-Null
   $registry = "$env:USERPROFILE\.config\aox\plugins\installed.json"
   if (Test-Path $registry) { Copy-Item $registry "$run\raw\installed.before.json" }
   @(
       "[provider]"
       'name = "mock"'
       'model = "mock"'
       ""
       "[session]"
       'root = ".aox/sessions"'
   ) | Set-Content "$run\config.toml"
   ```
2. Copy the external package into `$run\payload`, preserving the upstream
   license and a provenance note. Install-by-reference means the source
   directory remains the installed source. Keep a pristine copy for the tamper
   check.
3. Launch the TUI in the disposable workspace with an explicit config:
   ```powershell
   $env:CARGO_HOME = "E:\AOX\target\tmp\cargo-home"
   Set-Location "$run\workspace"
   aox --config "$run\config.toml" --locale en-US
   ```
4. Type `/plugin`, press `i`, enter the absolute path to `plugin.json`, and
   press Enter. Record the row: id, version, `[disabled]`, `digest=ok`, and the
   Declared, Grant, and Contributions lines.
5. Capture the registry record without paths, environment values, or secrets:
   ```powershell
   $safe = (Get-Content $registry -Raw | ConvertFrom-Json).plugins.PSObject.Properties |
       ForEach-Object {
           [pscustomobject]@{
               id = $_.Name
               version = $_.Value.version
               manifest_sha256 = $_.Value.manifest_sha256
               entrypoint_sha256 = $_.Value.entrypoint_sha256
               tree_sha256 = $_.Value.tree_sha256
               enabled = $_.Value.enabled
               grant = $_.Value.grant
           }
       }
   $safe | ConvertTo-Json -Depth 6 | Set-Content "$run\plugin-registry-redacted.json"
   ```
   Do not copy `manifest`, `user_config`, or environment values into evidence.
   A contribution-only plugin may store an empty entrypoint digest; record the
   stored value, do not invent one.
6. Press `e` to enable. Record that the grant mirrors the declared surfaces and
   sandbox and is not broader than the manifest. Restart the session. If the
   plugin has tools or resources, record the MCP diagnostics line and, if
   prompted, use `a` to approve the digest, then start a new session and verify
   one plugin tool call enters the normal deny-first approval path. If the
   plugin has no executable surface, record "not applicable" for the tool call.
   If the manifest requests sandbox `off`, the one-key TUI grant must fail
   closed without an explicit acknowledgement; record the error and select a
   sandboxed or contribution-only package instead of bypassing it. Do not
   confuse that failure with a digest failure.
7. Press `d` to disable. Record `enabled=false` and that the grant is cleared.
   Restart and verify the plugin contributes no MCP server or surface.
8. Digest binding: while disabled, modify one byte in a copied helper or
   contribution file and record the file's before/after SHA-256. Press `r`;
   the row must show `digest=failed`. Restart and verify the plugin is skipped.
   Restore the file from the pristine copy, press `r`, and verify `digest=ok`.
9. Press `u` to uninstall. Record that the registry entry is gone and that the
   source directory was not deleted.
10. Restore the registry backup:
    ```powershell
    if (Test-Path "$run\raw\installed.before.json") {
        Copy-Item "$run\raw\installed.before.json" $registry -Force
    } else {
        Remove-Item $registry -ErrorAction SilentlyContinue
    }
    ```

Required artifacts under
`docs/evidence/v2/plugin/<YYYY-MM-DD>-<commit12>-<plugin-id>/`:

- `provenance.json` with the fields above.
- `install.txt`, `grant.txt`, `digest-tamper.txt`, `disable.txt`, and
  `uninstall.txt`: exact steps and observed output.
- `plugin-registry-redacted.json` produced by the safe projection.
- Screenshots of the `/plugin` rows before enable, after enable, after tamper,
  after disable, and after uninstall.
- `run.json` with the commit, commands, artifact hashes, and redaction review.

Acceptance: the external package installs disabled, enables with a grant no
broader than the manifest, re-hashes on refresh and fails closed on tampering,
disables cleanly, and uninstalls without deleting the source. Record the
actual plugin id, version, digests, and timestamps. Do not fabricate a package.

## 3. Hosted provider: tool call, approval, resume, retry, redaction

Status 2026-12-01: NOT DONE. The only recorded provider run is the V1 local
Anthropic-compatible endpoint in [History](#history-v1-evidence-2026-11-29).
It completed one turn and did not exercise a tool call, approval, resume, or
unreachable-endpoint retry.

Use a hosted public provider that supports tool calling. Prepare a disposable
workspace and an explicit config:

```toml
[provider]
name = "anthropic"              # or "openai" / "openai-compatible"
model = "<hosted-model-id>"
# base_url = "https://<host>/..."   # omit only for the provider default
api_key_env = "ANTHROPIC_API_KEY"
context_window = 200000

[agent]
max_retries = 2

[permissions]
mode = "default"                # force one approval; Auto is the product default

[session]
root = ".aox/sessions"
```

The opt-in live harness is a preflight only; it sends one text turn and does
not satisfy the tool/approval/resume/retry requirement:

```powershell
$env:AOX_LIVE_PROVIDER = "anthropic"
$env:AOX_LIVE_MODEL = "<hosted-model-id>"
$env:AOX_LIVE_KEY_ENV = "ANTHROPIC_API_KEY"
cargo test -p aox-api --test live -- --ignored --nocapture
```

Procedure:

1. Prepare the run root, save the config above as `config.toml` under it, and
   supply the key only through the environment. Do not echo it:
   ```powershell
   $track = "provider"
   $run = "E:\AOX\target\tmp\v2-46\$track-$utc-$commit"
   New-Item -ItemType Directory -Force "$run\workspace" | Out-Null
   if (-not $env:ANTHROPIC_API_KEY) { throw "set the provider key in the environment" }
   $hostedKey = $env:ANTHROPIC_API_KEY
   $env:AOX_DIAGNOSTICS_FILE = "trace.jsonl"
   Set-Location "$run\workspace"
   aox --config "$run\config.toml" --locale en-US
   ```
2. Submit a prompt that requires a write and a read, for example:
   `Create hosted-probe.txt in the current directory with the exact text AOX-V2-PROBE, then read it back and reply with its contents.`
3. Record the approval prompt: tool name, input summary, and reason. Approve
   once with `y` (`AllowedOnce`). `Enter` confirms the selected option, whose
   default is deny; `n` or Esc denies. Record the outcome and the tool result.
4. Record the provider name, model, wall-clock time, and any request ID the
   provider exposes. AOX surfaces provider request IDs only on HTTP errors; if
   none is available, record `not exposed` and use the session id.
5. Change the live directory inside the origin with `/cd <subdirectory>`, then
   read a relative file to confirm the change.
6. Quit with `/quit`. Find the session id and resume it:
   ```powershell
   $session = Get-ChildItem "$run\workspace\.aox\sessions" -Directory |
       Sort-Object LastWriteTime -Descending |
       Select-Object -First 1
   $session.Name
   aox --config "$run\config.toml" --session $session.Name
   ```
   Verify the history contains the assistant text, the tool call, and the tool
   result; verify the recorded working directory is replayed and that a tool
   path resolves against it. Record the observed permission mode. If the
   session recorded a `PermissionModeChanged` event, the replayed mode must
   match the last event.
7. Export diagnostics with `x`. The export is written to
   `<session-dir>/diagnostics-export.json`. Review it before sharing. It
   contains the credential environment variable name, never its value, but it
   also contains local paths and session identifiers.
8. Unreachable-endpoint retry in a separate run directory. Use a synthetic
   canary key so a real credential is never needed:
   ```toml
   [provider]
   name = "anthropic"
   model = "<hosted-model-id>"
   base_url = "http://127.0.0.1:9"   # replace with the observed dead endpoint
   api_key_env = "ANTHROPIC_API_KEY"

   [agent]
   max_retries = 2

   [permissions]
   mode = "auto"
   ```
   Save the unreachable config above as `config.toml` under the unreachable
   run root, then run:
   ```powershell
   $runUnreachable = "E:\AOX\target\tmp\v2-46\provider-unreachable-$utc-$commit"
   New-Item -ItemType Directory -Force "$runUnreachable\workspace" | Out-Null
   $canary = "AOX-CANARY-<unique-non-secret-value>"
   $env:ANTHROPIC_API_KEY = $canary
   $env:AOX_DIAGNOSTICS_FILE = "trace.jsonl"
   Set-Location "$runUnreachable\workspace"
   aox --config "$runUnreachable\config.toml" --locale en-US
   ```
   Submit any prompt and wait for the classified failure. With
   `max_retries = 2`, the expected behavior is three transport attempts and
   two recorded `llm_retry` events with retryable `TRANSPORT` codes, followed
   by a `TRANSPORT` error. If the observed code, attempt count, or delay differs,
   record the actual behavior and mark the check FAIL; do not edit the
   observation to match this expectation. Quit the failed session with
   `/quit` after recording the error.
9. Count retry events and failures without dumping prompts:
   ```powershell
   $failedSession = Get-ChildItem "$runUnreachable\workspace\.aox\sessions" -Directory |
       Sort-Object LastWriteTime -Descending |
       Select-Object -First 1
   $events = Join-Path $failedSession.FullName "events.jsonl"
   @(Select-String -Path $events -Pattern '"type_name":"llm_retry"').Count
   @(Select-String -Path $events -Pattern '"code":"TRANSPORT"').Count
   ```
10. Redaction scan. Do not print the secret. The canary and the real key must
    not appear in any artifact:
    ```powershell
    $canaryHits = @(Get-ChildItem -Recurse -File $runUnreachable |
        Select-String -SimpleMatch $canary)
    if ($canaryHits.Count -gt 0) { throw "canary leaked into artifacts" }
    $keyHits = @(Get-ChildItem -Recurse -File $run |
        Select-String -SimpleMatch $hostedKey)
    if ($keyHits.Count -gt 0) { throw "provider key leaked into artifacts" }
    $headers = @(Get-ChildItem -Recurse -File $run, $runUnreachable |
        Select-String -Pattern 'Authorization:', 'Bearer ', '-----BEGIN')
    "canary_hits=0" | Set-Content "$run\redaction-check.txt"
    "key_hits=0" | Add-Content "$run\redaction-check.txt"
    "header_hits=$($headers.Count)" | Add-Content "$run\redaction-check.txt"
    ```
    The scan above covers both runs. Confirm the diagnostics export contains
    the environment variable name only, that the trace contains no prompt or
    tool content, and that no raw session JSONL or transcript export is
    committed.

Required artifacts under
`docs/evidence/v2/provider/<YYYY-MM-DD>-<commit12>-<provider>-<model>/`:

- `provider-tool-call.txt`, `provider-approval.txt`, `provider-resume.txt`,
  `provider-unreachable-retry.txt`, and `redaction-check.txt`.
- `diagnostics-export.redacted.json` (reviewed, with local paths redacted if
  they identify the operator).
- `run.json` with provider, model, endpoint host (no key), session id, tool
  name, approval outcome, retry counts, observed error code, and artifact
  SHA-256 values.
- Optional terminal recording or screenshots, redacted.

Acceptance: the hosted prompt completes a tool call after one explicit
approval, the session resumes with the same history and live directory, the
unreachable endpoint produces the classified retry behavior, and no key or
canary value appears in any artifact. A run against a local compatible endpoint
does not satisfy "hosted".

## 4. Re-run on V2 HEAD

Status 2026-12-01: NOT DONE / BLOCKED. V2-45 is TODO in
`docs/v2-task-list.md` as of this date, so no V2 HEAD has been designated for
evidence, and no V2 CI or release run ID is recorded in this repository. The V1
CI and release IDs in [History](#history-v1-evidence-2026-11-29) are historical
and must not be reused.

Section 4 is the automated gate and CI re-run. The audit, plugin, and provider
records in sections 1-3 must be collected on the same frozen commit; a track
collected on a different commit is historical, not V2 evidence.

After V2-45 closes and the tree is frozen, run:

```powershell
$track = "gates"
$run = "E:\AOX\target\tmp\v2-46\$track-$utc-$commit"
New-Item -ItemType Directory -Force $run | Out-Null
$env:CARGO_HOME = "E:\AOX\target\tmp\cargo-home"
$env:TMP = "E:\AOX\target\tmp"
$env:TEMP = "E:\AOX\target\tmp"
$env:TMPDIR = "E:\AOX\target\tmp"
git rev-parse HEAD | Set-Content "$run\commit.txt"
git status --porcelain | Set-Content "$run\dirty.txt"
rustc -Vv | Set-Content "$run\toolchain.txt"
cargo -V | Add-Content "$run\toolchain.txt"
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
$env:RUSTDOCFLAGS = "-D warnings"
cargo doc --workspace --no-deps
cargo deny check
cargo llvm-cov --workspace --lcov --output-path "$run\lcov.info" --fail-under-lines 60
```

V2 scenario and surface suites:

```powershell
cargo test -p aox-policy --test policy
cargo test -p aox-policy --test classifier
cargo test -p aox-api --test core
cargo test -p aox-sdk --test sdk
cargo test -p aox-acp --test acp
cargo test -p aox-tui --test smoke
cargo test -p aox-session-jsonl --test store
cargo test -p aox-plugin --test plugin
cargo test -p aox-plugin --test market
```

Windows sandbox:

```powershell
cargo build --workspace --locked
$env:AOX_SANDBOX_WIN = "$PWD\target\debug\aox-sandbox-win.exe"
cargo test -p aox-sandbox-win
cargo test -p aox-mcp --test sandbox
```

CI and release evidence:

```powershell
gh run list --commit <40-hex> --limit 10
gh run view <run-id> --json databaseId,headSha,conclusion,status,jobs
gh release view <tag> --json tagName,targetCommitish,assets,url
```

Required artifacts under `docs/evidence/v2/gates/<YYYY-MM-DD>-<commit12>/` and
`docs/evidence/v2/ci/<run-id>/`:

- `commit.txt` (40-hex), `dirty.txt` (must be empty), and `toolchain.txt`.
- `gates.txt` with each command and exit code.
- `ci.json` and `release.json` with real run/tag IDs, or
  `release-decision.md` if V2 publication is explicitly deferred.
- `run.json`; set `DONE` only when every prerequisite artifact on the same
  commit is present.

Acceptance: every gate passes on the same frozen commit, the CI run for that
commit is recorded by real run ID, and the evidence is dated. Until V2-45
closes, this row stays BLOCKED.

## Current blockers

- V2-45 is TODO in `docs/v2-task-list.md` as of 2026-12-01, so V2 HEAD is not
  frozen and the documentation-truth prerequisite for V2-46 is open. Auditing
  or re-running now would target a moving tree.
- No independent external human auditor is engaged. The repository owner must
  select one; an author, an internal review, or an AI review cannot satisfy the
  requirement.
- No external-author plugin package or provenance has been identified. The
  owner must select or commission one and provide its upstream URL, commit,
  license, and archive hash. Do not substitute a repository fixture.
- No hosted provider credential or endpoint has been supplied to this
  workspace. The operator must supply a key through an environment variable and
  record the provider and model; a local compatible endpoint does not count.
- Interactive TUI evidence needs a human at a non-elevated Windows console.
  CI and unit tests cannot substitute for the approval prompt, `/cd` trust
  prompt, mode badge, resume rendering, or plugin panel.
- The plugin registry is user-level state. The run must back it up and restore
  it, or use a disposable account; a backup may contain other plugins' secrets
  and must stay out of the repository.
- Evidence storage is not yet exercised. Binary recordings and diagnostics
  exports can be large and may identify the operator; see the storage and
  redaction rules in [evidence/v2/README.md](evidence/v2/README.md).

Do not mark V2-46 done while any row in the dated status table is not DONE.

## History: V1 evidence (2026-11-29)

These records are real V1 results, kept for traceability. They were not
collected on V2 HEAD and do not cover Auto-default, cwd switching, an
external-author plugin, or a hosted provider run with a tool call, approval,
resume, and retry. Do not copy their run IDs into a V2 record.

- Live provider: one turn against a local Anthropic-compatible endpoint
  `http://127.0.0.1:3425`, model `mistral/deepseek-v4-1-flash-1017`, key only
  through an environment variable. The harness completed with no classified
  error. The commit for this run is not recorded in this document.
- Third-party MCP: CI job `third-party-mcp` in
  [run 46147230566](https://github.com/forever218/AOX/actions/runs/46147230566)
  ran `npx -y @modelcontextprotocol/server-filesystem@2.4.1` in an isolated
  root. This is not an external-author plugin install.
- CI: full matrix in
  [run 46147575926](https://github.com/forever218/AOX/actions/runs/46147575926)
  at commit `602b5c7` and in
  [run 46253345286](https://github.com/forever218/AOX/actions/runs/46253345286)
  at commit `80e29ad`.
- Release: tag `v0.1.0` at commit `2eae1e2` passed
  [release run 46163626890](https://github.com/forever218/AOX/actions/runs/46163626890).
  The ZIP SHA-256 recorded at the time was
  `cedebea05aa4bb466e0a12109dc9a8d130d3cfd4094f4384b9c1d1ba309ed74f`.
- Internal reviews: `docs/security-review-2026-11-28.md` and
  `docs/security-review-2026-11-29-sandbox.md`. They are not an independent
  external audit.
