# AOX Codebase Full Technical Audit Report

- **Audit Date:** 2026-12-04
- **Audit Scope:** All **38 non-GUI crates** under `crates/*` (explicitly excluding `aox-gui` and `aox-gui-tauri`)
- **Audit Mode:** Read-only, source-grounded audit (no Rust source, `Cargo.toml`, tests, scripts, or reference directories modified)
- **References Compared:** `claude-code/` (CC), `deepseek-harness/` (DSH), and `docs/`
- **Host Environment:** Windows (PowerShell 5.1), `CARGO_HOME=E:\AOX\target\tmp\cargo-home`

---

## 1. Header, Scope & Workspace Check/Test Baseline

### 1.1 Scope Definition

Root `Cargo.toml` defines 39 workspace member crates (`members = ["crates/*"]`, `exclude = ["crates/aox-gui-tauri"]`). Excluding the `aox-gui` skeleton (`AGENTS.md` designates the ratatui TUI `aox` as the product surface) and the excluded `aox-gui-tauri` crate, this audit covers all **38 non-GUI crates** across six subsystem groups:

- **Core Types, Session & Agent Loop (7):** `aox-types`, `aox-session`, `aox-session-jsonl`, `aox-prompt`, `aox-compact`, `aox-memory`, `aox-agent`
- **Tools, Sandboxing, Attachments & LSP (6):** `aox-tools`, `aox-tools-builtin`, `aox-sandbox`, `aox-sandbox-win`, `aox-attachment`, `aox-lsp`
- **Policy, Config, Credentials, Hooks & Commands (5):** `aox-policy`, `aox-config`, `aox-credentials`, `aox-hooks`, `aox-commands`
- **Subagents, Team, Goals, Schedules & Jobs (5):** `aox-subagent`, `aox-team`, `aox-goal`, `aox-schedule`, `aox-jobs`
- **LLM Adapters, MCP, Skills & Plugins (6):** `aox-llm`, `aox-llm-openai`, `aox-llm-anthropic`, `aox-mcp`, `aox-skills`, `aox-plugin`
- **Runtime Facade, UI, SDK, ACP & Infrastructure (9):** `aox-api`, `aox-ui`, `aox-tui`, `aox-adapter`, `aox-sdk`, `aox-acp`, `aox-i18n`, `aox-bench`, `aox-testkit`

### 1.2 Workspace Check & Test Baseline

| Check | Command | Exit Code | Status | Notes |
| --- | --- | --- | --- | --- |
| Format | `cargo fmt --all --check` | `0` | **PASS** | Clean formatting across all workspace crates |
| Typecheck | `cargo check --workspace --all-targets` | `0` | **PASS** | `1m 05s`; 0 errors, 0 warnings across 39 member crates |
| Clippy | `cargo clippy --workspace --all-targets -- -D warnings` | `0` | **PASS** | `32.78s`; 0 warnings across all targets |
| Tests (canonical) | `cargo test --workspace` | `101` | **FAIL (flaky)** | Failed fast in `aox-api --test goals` (`a_model_created_goal_is_appended_by_the_agent`, `crates/aox-api/tests/goals.rs:214:28`, panic `"goal from the tool"`) |
| Tests (full sweep) | `cargo test --workspace --no-fail-fast` | `0` | **PASS** | **`1419 passed; 0 failed; 5 ignored`** across 39 member crates; `0` doc-tests |
| Tests (isolated repro) | `10x cargo test -p aox-api --test goals --quiet` | `0` (`10/10`) | **PASS** | Passed 10/10 (~0.07s–0.10s each), confirming a timing/visibility race under parallel workspace load |
| MCP sandbox check | `cargo test -p aox-mcp --test sandbox -- --nocapture` | `0` | **PASS** | 4/4 executed (`aox-sandbox-win.exe` already built in `target/debug/`) |

---

## 2. Executive Summary & CC + DSH Fusion Assessment

### 2.1 Architectural Verdict

AOX aims to fuse **Claude Code's (CC)** single-session agent execution, context management, and layered safety model with **DeepSeek Harness's (DSH)** session-projection architecture, observability, and composable runtime surfaces. Post-Wave-2–4 inspection shows genuine implementation depth across the data plane—there are **zero `todo!()` or `unimplemented!()` macros** in the 38 non-GUI crates—yet the fusion breaks down at critical **cross-crate boundary seams** and **Windows runtime assumptions**, directly causing all four reported user-facing failures:

1. **Where CC + DSH Fusion Is Genuine:**
   - **Single-source append-only session log & projection model (`aox-session`, `aox-session-jsonl`, `aox-goal`):** `CURRENT_FORMAT_VERSION = 5` event logs, `SurfaceCache` incremental folding, `RequestAssembler` copy-on-write row sharing between main requests and compaction summaries, crash recovery (`recovery.rs`), v0→v5 migrations, `ProjectionRegistry` (`10` typed projections), and `aox-goal` (`GoalAuthority`, CAS mutations, round driver) achieve high parity with DSH.
   - **Streaming tool admission & prompt-cache discipline (`aox-agent`, `aox-prompt`, `aox-compact`):** `StreamingTools` concurrency-safe execution while SSE chunks stream, `PromptBuilder` `Stable`/`Dynamic` `cache_boundary` splitting, `ContextRegistry` panic/timeout isolation, microcompact (`ToolResultPruned`), and pre-prune byte-identical summary prefixes faithfully capture CC's core execution ideas.
   - **Local & OTLP observability (`aox-api`):** `Metrics` event-log replay (`metrics.rs`), `TraceSink` (`trace.rs`), `OtlpTelemetry` (`telemetry.rs`), `AOX_DIAGNOSTICS_FILE`, `AOX_LOG_REQUESTS` exact request/compaction replay, `PolicyAuditProjection`, and `JsonlSessionStore::query(&SessionQuery)` implement substantial DSH observability surfaces.

2. **Where Fusion Is Shallow, Incomplete, or Broken:**
   - **Static `RuntimeBuilder` + `ProfileRegistry` vs. DSH Cordis Dynamic Composition:** DSH (`deepseek-harness/vendor/cordis`) uses a dynamic in-process service/plugin tree (`ctx.effect`, `ctx.isolate`, `ctx.intercept`, `ctx.on`, `Fiber` unload tracking, hot reload, composable `dsh-llm-retry`). AOX (`crates/aox-api/src/runtime.rs`, `profiles.rs`) intentionally replaces Cordis with **static, startup-time** Rust slot injection (`RuntimeBuilder`) and settings reversal (`AppliedProfile::revert`). While safe and deterministic, dynamic runtime composability is broken across boundaries:
     - `McpManager` handles `notifications/tools/list_changed`, `add_server`, `remove_server`, `edit_server`, and `restart` dynamically, **but `RuntimeBuilder` snapshots `McpManager::tools()` once at startup**, never refreshing the running agent's `ToolRegistry`.
     - `CoreHandle::reload_catalog` reads stale `runtime.plan` from memory instead of reloading config, breaking live `/providers` mutations.
     - `LocalChildFactory` freezes `rules` and `bootstrap` at session open, ignoring subsequent `AllowedAlways` rules or `/add-dir` changes.
   - **Missing Adapter-Level Telemetry Seams:** Telemetry exists in `aox-agent` and `aox-api`, **not** in `aox-llm`, `aox-llm-openai`, `aox-llm-anthropic`, `aox-mcp`, `aox-skills`, or `aox-plugin` (contrast `@deepseek-ai/dsh-otel`'s `EventLogReporter` and byte-bounded `SessionLogReporter`). Adapter `retry_after`, OAuth token refresh errors, and MCP SSE reconnect failures are invisible unless fatal. Furthermore, `OtlpTelemetry::send_otlp_batch` drops HTTP/transport errors silently, enforces no 4,000,000-byte request cap, and is never joined on `CoreHandle::shutdown()` (risking data loss when `aox-sdk` calls `std::process::exit(0)`).
   - **UI Kernel Split-Brain (`aox-ui` vs. `aox-tui`):** `aox-tui` bypasses `UiController::dispatch` and mutates `UiController::core()` directly, leaving most `aox-ui` models (`DialogModel`, `TableModel`, `TabsModel`, `ComposerState`, `UiHost`, `FrontendRegistry`, `UiPreferences`) unconsumed and creating semantic mismatches (e.g., `keep_inbox`, `Surface::Help` blocking composer focus).
   - **Hostile Cross-Crate Policy/Sandbox/Subagent Defaults:** Windows `WorkspaceWrite` collides with `.cargo/config.toml` and `target/debug` binaries; `SafetyVerdict::Ask` short-circuits before `Allow`/`AcceptEdits`/`Auto`; `max_steps = 8` + `StreamClosed` `Fatal` + compaction turn latches kill multi-step turns; and subagents lack write presets, default tool permissions, `inbox()` draining, and non-deadlocking approvals.

---

## 3. Deep Root-Cause Analysis of the 4 Reported Runtime Failure Modes

### 3.1 Frequent Command Execution Failures

#### Full Execution Chain
1. `CoreSettings::from_config` (`crates/aox-api/src/lib.rs:967-969`) hardcodes `sandbox_mode: SandboxMode::WorkspaceWrite`, `sandbox_read: ReadPolicy::Unrestricted`, and `sandbox_network: NetworkPolicy::Unconfined` on Windows (matching `AgentConfig::default()` at `crates/aox-agent/src/lib.rs:465`), with no config or TUI knob to switch `sandbox_mode` to `DangerFullAccess`.
2. `CoreHandle::start_with_providers` (`crates/aox-api/src/lib.rs:4867`) attaches `JobService` via `agent.set_job_control(jobs.clone())`, propagated to `ToolContext` in `Agent::prepare_tool` (`crates/aox-agent/src/lib.rs:5125, 5140-5141`).
3. `ShellTool::execute` (`crates/aox-tools-builtin/src/lib.rs:1463-1496`) wraps the command on Windows in `powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command <wrapped>`, invokes `self.sandbox.confine(&argv, &policy)` (`WindowsSandbox::confine` at `crates/aox-sandbox/src/lib.rs:381-440`), and when `context.job_control.is_some()` (`lib.rs:1537`), launches via `JobControl::start` -> `ShellJobProducer::start` (`crates/aox-jobs/src/service.rs:655-694`).
4. `ShellJobProducer::start` spawns `aox-sandbox-win.exe` with `.env_clear()`, `shell_environment()`, and `.creation_flags(CREATE_NO_WINDOW)` (`0x0800_0000`, `service.rs:674-683`).
5. `aox-sandbox-win` (`crates/aox-sandbox-win/src/main.rs:116-175`, `spawn.rs:37-106`) mutates workspace/temp DACLs and integrity labels, creates a `WRITE_RESTRICTED` Low-integrity token, and launches `powershell.exe` via `CreateProcessAsUserW`.

#### Compounding Root Causes & Empirical Evidence

1. **Workspace-Overlapping `TEMP`/`TMP` Causes Exit `127` (`SandboxOutcome::RunnerFailure`):**
   - `e:\AOX\.cargo\config.toml:6-8` forces `TMP`, `TEMP`, and `TMPDIR` to `"target/tmp"` (`relative = true, force = true`).
   - `ShellTool::shell_environment()` (`crates/aox-tools-builtin/src/lib.rs:1770-1834`) forwards `TEMP`, `TMP`, and `TMPDIR` from `std::env::vars_os()`.
   - `aox-sandbox-win::create_temp` (`crates/aox-sandbox-win/src/main.rs:342-370`) calls `std::env::temp_dir().join(...)` and aborts at line 361 if `canonical.starts_with(workspace) || workspace.starts_with(&canonical)`.
   - **Empirical probe (read-only against `target/debug/aox-sandbox-win.exe` with `TEMP`/`TMP` inside workspace):**
     ```text
     PROBE_B EXIT=127
     STDERR=aox-sandbox-win: sandbox temp directory \\?\E:\AOX\target\tmp\probe-ws-...\tmp\aox-sandbox-... overlaps the workspace \\?\E:\AOX\target\tmp\probe-ws-...
     ```
2. **In-Workspace Binary Check (`InstallInsideWorkspace`) Blocks `cargo run` / Dev Builds:**
   - `WindowsSandbox::confine` (`crates/aox-sandbox/src/lib.rs:407-409`) calls `ensure_install_outside_workspace(&workspace, self.helper.as_deref())` (`lib.rs:557-578`). Whenever `current_exe().parent()` or `aox-sandbox-win.exe`'s parent canonicalizes inside `workspace` (e.g., `E:\AOX\target\debug\`), 100% of `WorkspaceWrite` `shell` calls fail pre-spawn with `ErrorCode::SandboxUnavailable`.
   - Additionally, `discover_helper` (`crates/aox-sandbox/src/lib.rs:581-594`) returns `Some(PathBuf::from(path))` for `AOX_SANDBOX_WIN` without checking `!path.is_empty()` or `is_file()`, blocking sibling fallback if an empty env var is set.
3. **Hardcoded PowerShell 5.1 Only + Broken Exit-Code Wrapper + Hostile `SAFE_ENV`:**
   - `ShellTool::execute` (`crates/aox-tools-builtin/src/lib.rs:1475-1483`) hardcodes `"powershell.exe"`, and `aox-sandbox-win` (`crates/aox-sandbox-win/src/spawn.rs:41-47, 362-381`) rejects any other executable (`"sandbox runner supports powershell.exe only"`), forcing `System32\WindowsPowerShell\v1.0\powershell.exe`.
   - LLM-generated `&&` / `||` chains fail with a PowerShell 5.1 syntax error (**empirical probe:** `powershell.exe -NoProfile -NonInteractive -Command "echo a && echo b"` -> `ParserError`, `PS51_AND_EXIT=1`), while `ShellTool::spec()` (`lib.rs:1428-1442`) gives no hint that PowerShell 5.1 is required.
   - `ShellTool` appends `; $_ec = if ($null -ne $LASTEXITCODE) { $LASTEXITCODE } elseif ($?) { 0 } else { 1 }; exit $_ec`. Because PowerShell cmdlets do **not** reset `$LASTEXITCODE`, a successful native command (`git status` -> `0`) followed by a failing cmdlet (`Get-Content missing.txt` -> `$? = $false`) evaluates `$_ec = 0` (**silently masking failure**). Trailing `` ` `` line continuations or unclosed `<#` block comments also corrupt or swallow the exit-code footer.
   - `ShellTool::shell_environment` (`lib.rs:1770-1834`) clears the environment and copies only 32 `SAFE_ENV` keys, stripping `ALLUSERSPROFILE`, `PUBLIC`, `COMPUTERNAME`, `CommonProgramFiles(x86)`, `ProgramW6432`, `CommonProgramW6432`, `HTTP_PROXY`/`HTTPS_PROXY`/`NO_PROXY`, `SSL_CERT_FILE`, `VIRTUAL_ENV`, `CONDA_*`, `JAVA_HOME`, `GOPATH`, `DOTNET_ROOT`, `LANG`/`LC_ALL`, and MSVC variables, while injecting POSIX-only `"TERM=dumb"` (`lib.rs:1810`).
   - `command_base` (`lib.rs:1705-1754`) splits on `&`, `|`, `;`, `\n`, turning `grep foo bar.txt 2>&1` into `"1"` and failing on `C:\bin\rg.exe`.
4. **`aox-sandbox-win` Full RAM Buffering, ACL Races, and Path/Mode Traps:**
   - `spawn::run()` (`crates/aox-sandbox-win/src/spawn.rs:134-164, 536-550`) buffers 100% of child stdout and stderr via `read_all()` in memory until `WaitForSingleObject` completes—causing unbounded memory usage, **zero streaming output for `job_output`**, and **total loss of output on timeout or `taskkill`**.
   - `acl.rs:35-137, 320-387` performs `GetNamedSecurityInfoW` -> `SetEntriesInAclW` -> `SetNamedSecurityInfoW` without any per-path `LockFileEx`, risking concurrent ACE corruption; `has_exact` (`acl.rs:419`) treats `INHERIT_ONLY_ACE` as matching; `main.rs:124-147` creates `.aox/` in non-AOX workspaces and fails with exit `127` if `.aox`/`.git` is a reparse point or ACLs cannot be mutated.
   - `ReadOnly` shell calls (`main.rs:116`) skip creating a private writable temp dir (leaving host temp unwritable under `WRITE_RESTRICTED`); `token.rs:100, 117-146` probes `Low` integrity against `workspace` only, ignoring `additional_roots`; `child_cwd` and `stdio_cwd` (`main.rs:107-111, 295-317`) silently override `cwd` back to `workspace` when `context.cwd` is in an authorized `additional_root`.
5. **JobControl Timeout Misclassification & Untested Production Matrix:**
   - With `JobControl` attached (always true in `CoreHandle`), `ShellTool::execute` (`crates/aox-tools-builtin/src/lib.rs:1579-1603`) promotes timed-out foreground commands to background jobs and returns `is_error: false` (`"command is still running as background job ..."`) instead of timing out; on `JobStatus::Failed` with `exit_code: None` (`1630-1631`), `waited.detail` is ignored; on `job_control == None` (`1647-1653`), `tokio::process::Command` omits `CREATE_NO_WINDOW`.
   - `crates/aox-sandbox-win/tests/shell.rs:18-20` tests `ShellTool` *without* `JobControl`, while `crates/aox-tools-builtin/src/job_tests.rs:97-98` uses `FakeJobs` + `DangerFullAccess`—leaving `JobService + WindowsSandbox` untested in CI.

#### CC & DSH Comparison
- **DSH (`packages/shell/pwsh-local/src/resolve.ts:21-79`, `index.ts:31-38`):** Resolves PowerShell 7 (`pwsh.exe`) before falling back to Windows PowerShell 5.1, enabling `&&`/`||`, and explicitly omits `TERM=dumb` on PowerShell.
- **DSH (`packages/sandbox/sandbox-windows-acl/src/{acl.ts,runner.ts,path-boundary.ts}`):** Passes `--temp` explicitly from an external sandbox root, serializes ACL edits with `withPathLock` (`LockFileEx`), uses `stdio: 'inherit'` inside a kill-on-close Job Object (no buffering), and filters only `DSH_*` env vars in `shell-env`.
- **CC (`src/utils/sandbox/sandbox-adapter.ts:491-547`):** Gates sandboxing on platform support + explicit opt-in (`isSandboxingEnabled()`), rather than forcing an opaque restricted-token wrapper on unconfigured Windows sessions.

---

### 3.2 Permission Mode Settings Not Taking Effect

#### Full Execution Chain
`TUI /permissions` (`crates/aox-tui/src/app.rs:3095-3106, 3487-3518, 3580-3600`) -> `UiController::update_setting_with_bypass_ack` -> `CoreHandle::update_setting_with_bypass_ack` (`crates/aox-api/src/lib.rs:5416-5434`) -> `CoreHandle::try_set_permission_mode_acknowledged` (`lib.rs:6841-6863`) -> `CoreHandle::apply_permission_mode` (`lib.rs:6878-6912`) -> `Command::SetPermissionMode` -> `core_loop` (`lib.rs:8573-8582, 9326-9370`) -> `Agent::prepare_tool_pending` (`crates/aox-agent/src/lib.rs:5175-5271`) -> `PolicyEngine::evaluate` / `decide` (`crates/aox-policy/src/engine.rs:226-569`) -> `Agent::authorize_tool` (`crates/aox-agent/src/lib.rs:5283-5445`) -> `CoreEvent::Conversation(pending_approval)` -> TUI prompt (`app.rs:2496-2506, 5165-5189`).

#### Root Causes

1. **`PolicyEngine::decide` Short-Circuits on `SafetyVerdict::Ask` Before `Allow`, `AcceptEdits`, and `Auto`:**
   - `default_permission_mode()` is `PermissionMode::Auto` (`crates/aox-config/src/lib.rs:1369-1371`).
   - `ShellPolicy::check_with_roots` (`crates/aox-policy/src/shell.rs:6, 55-74, 145-148`) returns `SafetyVerdict::Allow` **only** for 8 bare POSIX commands (`ls`, `pwd`, `cat`, `head`, `tail`, `wc`, `rg`, `grep`) with no env prefixes, no `$`/backticks, and no compound operators (`&&`, `||`, `;`, `|`, `>`, `<`, `\n`). Every real command (`cargo`, `git`, `pwsh`, `Get-Content`, etc.) and every path outside the workspace (`path.rs:115`) returns `SafetyVerdict::Ask(...)`.
   - In `PolicyEngine::decide` (`crates/aox-policy/src/engine.rs:364-374`):
     ```rust
     SafetyVerdict::Ask(reason) => {
         if mode != PermissionMode::BypassPermissions {
             return self.finalize_decision(PermissionDecision::ask(reason.clone()), "safety", ...);
         }
     }
     ```
   - This returns **before** `AcceptEdits` (`engine.rs:415`), **before** `Allow` rules (`engine.rs:425`), and **before** `PermissionMode::Auto` (`engine.rs:440`). Consequently:
     - In **`Auto`**, `auto_decision()` is **never reached** for any real shell command. Even if reached (`engine.rs:480-521`), `RiskClassifier` (`crates/aox-policy/src/classifier.rs:151-153`) emits `"shell.requires_approval"` for every non-trivial command, which `auto_needs_review()` (`engine.rs:554`) forces back to `Ask`.
     - In **`Default`**, **`Auto`**, **`AcceptEdits`**, and **`DontAsk`**, **all `Allow` rules for `shell` and outside-workspace paths are dead**—including `permissions.allow`, `tools.allow`, `SkillTurn` rules, and **"Always Allow" (`AllowedAlways`) session rules** added at `aox-agent/src/lib.rs:5483-5520`.
     - In **`DontAsk`**, `Allow`-ruled shell commands are turned into **`Deny`** by `finalize()` (`engine.rs:187-194`).
     - Existing tests missed this because `engine.rs:1000` injects `.with_safety(SafetyVerdict::Allow)` and `tests/policy.rs:113, 743` test `"mytool"` and in-workspace `write_file`, not `"shell"`.

2. **Silent `BypassPermissions` Downgrade & Non-Persistence Across Restart/Resume:**
   - `CoreSettings::from_config` (`crates/aox-api/src/lib.rs:907-926`) silently downgrades `PermissionMode::BypassPermissions` to `PermissionMode::Default` unless `[permissions.bypass] acknowledged = true` or `AOX_ALLOW_BYPASS=1|true|yes|on` (`aox-config/src/lib.rs:1065-1073`). Neither `aox-config/src/options.rs:38-154` nor `UserSettingsPatch` (`aox-config/src/lib.rs:1563-1580`) exposes `permissions.bypass.acknowledged`, and `PermissionMode` (`aox-types/src/decision.rs:6-17`) uses `snake_case` without accepting camelCase `bypassPermissions` (despite `docs/managed-policy.md:34`).
   - `CoreHandle::set_permission_mode` (`aox-api/src/lib.rs:6830-6838`) silently drops (`let _ = ...`) the error from `try_set_permission_mode_acknowledged(mode, false)`.
   - Confirming `bypass_permissions` in TUI `/settings` or `/permissions` (`app.rs:3498-3513`) calls `CoreHandle::update_setting_with_bypass_ack` (`aox-api/src/lib.rs:5416-5433`), which sets only an in-memory `AtomicBool` (`lib.rs:6854`) and appends `PermissionModeChanged` to the session log **without writing `user_config_path`**. On restart or session resume (`aox-api/src/lib.rs:4908-4932`), `settings.bypass_acknowledged` is `false`, so `CoreHandle::start_with_providers` silently overwrites `recorded_mode` back to **`PermissionMode::Default`**.

3. **Bypass-Immune Gates Even When `BypassPermissions` Is Active:**
   - `SafetyVerdict::AskProtected` (`engine.rs:355-363`, `path.rs:95-104`, `shell.rs:99-101`) prompts even in `BypassPermissions` (and denies in `DontAsk`) on **reads** (`read_file`, `list_dir`, `glob`, `grep`, `ls`/`cat`/`rg`/`grep`) touching `.git`, `.aox`, `.vscode`, `.idea`, `.gitconfig`, `settings.json`, `aox-policy.toml`, etc.
   - Content-scoped `Ask` rules (`engine.rs:328-342`) lack the `mode != PermissionMode::BypassPermissions || rule.source == PermissionRuleSource::Policy` check present on `tool_ask` (`285`), overriding `BypassPermissions` for ordinary user rules.
   - `self_check` `Ask` (`engine.rs:306-314`), `requires_interaction` (`engine.rs:318-326`), and `PreToolUse` hook `Ask` (`aox-agent/src/lib.rs:5259-5270`) also override `BypassPermissions`.

4. **TUI & SDK Permission UX Gaps:**
   - `App::plan_command` (`crates/aox-tui/src/app.rs:3145-3158`) and `aox-sdk/src/server.rs:1821-1841` call `core.set_permission_mode(PermissionMode::Plan)` ignoring managed-policy refusal and mutating UI/SDK state optimistically to `"plan"`.
   - `Shift+Tab` (`KeyCode::BackTab` -> `Action::TabPrev` at `keymap.rs:208`) is a no-op in the composer; `/permissions` ignores inline mode arguments (`app.rs:3095-3106`); `apply_setting_with_bypass_ack` prints misleading restart-only copy (`settings-saved`) and does not eagerly sync `diagnostics.permission_mode` (`app.rs:3591-3595`).

#### CC & DSH Comparison
- **CC (`src/utils/permissions/permissions.ts:473-680, 1157-1318`):** Evaluates tool-level `deny`/`ask`, then content `allow` rules and `bypassPermissions` (`shouldBypassPermissions`, gated only by write/edit safety checks on protected paths), and routes `auto` shell commands to an AI classifier (`yoloClassifier`) rather than bouncing every non-trivial command to a human prompt.
- **DSH (`packages/interaction/permission-presets/src/index.ts:84-95`):** Decouples `sandbox` + `approval` presets cleanly (`auto` -> `sandbox: 'danger-full-access', approval: 'ask'`) and persists preset/mode state durably in the session log without silent downgrade traps.

---

### 3.3 Conversations Stopping Automatically Mid-Run

#### Full Execution Chain
`TUI submit` -> `CoreHandle` inbox -> `core_loop` (`crates/aox-api/src/lib.rs:8148-8700`) -> `Agent::run_turn_with_events` -> `run_turn_body` (`crates/aox-agent/src/lib.rs:2387-3747`) -> `collect_turn_stream` / `collect_with_retry` (`agent/src/lib.rs:4730-5034`) -> `OpenAiAdapter` (`crates/aox-llm-openai/src/lib.rs`) / `AnthropicAdapter` (`crates/aox-llm-anthropic/src/lib.rs`) -> `aox_llm::collect_stream` (`crates/aox-llm/src/collect.rs`) -> `compact_context` (`agent/src/lib.rs:3860-3960`) -> `TurnEnd` -> `CoreEvent::Conversation` (`aox-tui/src/app.rs:2493, 5249-5273`).

#### Mid-Run Termination & Abort Mechanisms

1. **`max_steps = 8` Hard Cap & Disallowed `0` (CRITICAL):**
   - `default_max_steps()` (`crates/aox-config/src/lib.rs:1324-1326`) and `AgentConfig::default().max_steps` (`crates/aox-agent/src/lib.rs:453`) hardcode **`8`**, and `AgentOptionsInner::apply` (`agent/src/lib.rs:273-276`) rejects `0` (`1..=10_000`), locked in by `tests/loop.rs:3822-3838`.
   - Non-progress recovery/control steps—context collapse (`2912`), compaction (`2959`), media offload (`2888`), `Stop`-hook continuations (`3254`), and `token_budget` continuations (`3288`)—consume from the same 8-step budget before `run_turn_body` aborts with `TurnEndReason::MaxSteps` (`2578, 3734`).
   - `core_loop` (`crates/aox-api/src/lib.rs:8682-8698`) treats `MaxSteps` as `Ok`, closes `turn_span` with `"ok": true`, omits it from `metrics.rs:191-200` `turns_failed`, and calls `goal.disarm()` (`8678`). Child subagents are also clamped via `config.max_steps.min(step_limit)` (`crates/aox-api/src/subagents.rs:590-594`).

2. **Premature SSE EOF & Provider `finish_reason` Classified as `Fatal` (HIGH):**
   - `collect_with_retry` (`crates/aox-agent/src/lib.rs:5000-5002`) retries **only** `ApiErrorClass::Retryable`.
   - Yet `OpenAiAdapter::stream` (`crates/aox-llm-openai/src/lib.rs:308-314`) and `AnthropicAdapter::stream` (`crates/aox-llm-anthropic/src/lib.rs:750-756`) yield `ApiErrorClass::Fatal` (`ErrorCode::StreamClosed`) on premature SSE EOF before `[DONE]`/`message_stop`, shadowing `aox_llm::finalize_collected` (`crates/aox-llm/src/collect.rs:127-137`, which marks `!saw_finish` as `Retryable` `UnterminatedStream`).
   - Both adapters also classify `serde_json::from_str(&event.data)` errors on empty/truncated SSE frames as `Fatal` (`MalformedResponse`) (`openai:145, 168-178`; `anthropic:721, 734-740`), and `OpenAiAdapter::finish_reason` (`openai:300-302, 766-782`) rejects `""` or provider-specific stop reasons (`"insufficient_system_resource"`, `"network_error"`, `"pause_turn"`) as `Fatal`.

3. **Turn-Scoped Compaction/Collapse Latches, Prune-Only Lockout & Small-Window Saturation (HIGH):**
   - `compaction_succeeded` (`aox-agent/src/lib.rs:2547`) and `collapsed` (`2555`) are initialized once per turn and **never reset** when `step = step.next()`. After a single successful collapse or compaction, all later steps in that turn are permanently locked out of collapsing or compacting (`2647, 2686-2690, 2895-2957`), hitting `TurnEndReason::Blocked` or `ContextWindowExceeded`.
   - Worse, if `prune_tool_results` shortens one result (`outcome.pruned = true`) while tokens stay `>= trigger_tokens` and `plan_compaction` returns `None` (`aox-compact/src/plan.rs:30-36`), `compact_context` (`agent/src/lib.rs:3922-3952`) returns `changed() == true` -> sets `compaction_succeeded = true` -> immediately triggers `is_blocking` (`2722-2740`) and aborts with `TurnEndReason::Blocked`.
   - In `aox-compact/src/policy.rs:36-45`, `trigger_tokens = context_window.saturating_sub(max_output_tokens.min(20_000)).saturating_sub(13_000)` saturates to **`0`** for any `context_window <= 21_192` (8,192 reserve) or `<= 33_000` (20,000 reserve), causing Turn-1 failures that exhaust `MAX_CONSECUTIVE_FAILURES = 3` and permanently disable auto-compaction.

4. **Unrecoverable `compact_context(...).await?` Propagation (HIGH):**
   - In `crates/aox-agent/src/lib.rs:2941-2952`, reactive compaction executes `let outcome = self.compact_context(...).await?;`. Any summary-stream error, timeout, or write error propagates via `?` straight out of `run_turn_body`, skipping `TurnEnd` recording and aborting the turn via `CoreEvent::Error` (`aox-api/src/lib.rs:8686-8698`).

5. **`FinishReason::Length` Step Framing & Asymmetric `max_steps` Boundaries (MEDIUM):**
   - `EscalateOutput` and `ResumeOutput` (`aox-agent/src/lib.rs:3124-3167`) execute `continue;` without `step_end()` or `step.next()`, leaving an unclosed duplicate `StepStart { turn, step }` in the session log. `output_escalated` and `output_resumes` (`2552-2553`) share one cap per turn instead of resetting per step, and `AgentConfig::default().max_output_tokens_explicit = true` (`457`) disables `EscalateOutput` for direct `AgentConfig::default()` callers.
   - At `step.get() == max_steps`, the no-tool path checks `step.get() < max_steps` (`3212, 3251, 3287`), dropping pending steers, `Stop`-hook `Deny`, and `token_budget` continuations as `TurnEndReason::Completed` instead of continuing or reporting `MaxSteps`; meanwhile the tool-calls path (`3734-3744`) returns `MaxSteps` before draining `step_inbox`.

6. **Anthropic & OpenAI Provider-Specific Mid-Run Crashes (HIGH):**
   - **Anthropic (`aox-llm-anthropic`, `aox-llm`):**
     - Maps `"pause_turn"` to `FinishReason::Stop` (`anthropic/src/lib.rs:597-599`), terminating paused server turns early.
     - Fails `content_block_start` on `"redacted_thinking"` and server tool blocks (`"server_tool_use"`, `"web_search_tool_result"`) with `Fatal` `UnsupportedContent` (`476-482`).
     - Overwrites instead of appends `partial.reasoning_signature` in `aox_llm::Assembler::push` (`aox-llm/src/lib.rs:291-296`) on multi-chunk `ReasoningSignatureDelta`, causing HTTP 400 (`Invalid signature in thinking block`) on the next step/turn.
     - Drops unsigned `ContentBlock::Reasoning` when `thinking` is enabled (`anthropic:996-1004`), causing HTTP 400 (`Expected thinking or redacted_thinking, but found tool_use`) on mixed/fallback histories; omits `CachePolicy` beta headers for `ttl_1h`/`global_scope`; and marks OAuth refresh 429/5xx errors as `Fatal` `Auth` (`oauth.rs:164-179, 233-239`).
   - **OpenAI / DeepSeek (`aox-llm-openai`):**
     - Drops `ContentBlock::Reasoning` (`_ => {}` at `openai:535`) from assistant history, breaking multi-step `deepseek-reasoner` tool turns with HTTP 400 `Fatal` on step 2.
     - Leaves zero-argument tool calls with `arguments: ""` (`openai:282-296, 378-398`, `aox-llm:414`), failing `serde_json::from_str("")` in `aox-agent/src/lib.rs:5097` with `InvalidArguments`.
     - Unconditionally sends `"max_tokens"` and `"stream_options": {"include_usage": true}` (`openai:442-445`), causing HTTP 400 `Fatal` on `o1`/`o3`/`o4`/`gpt-5` and some OpenAI-compatible gateways.
     - Races early `StreamChunk::BlockEnd` against `finish_reason: "length"` truncation (`openai:282-296`, `aox-agent:4816-4832`), logging `ToolOutcomeUnknown` for cancelled calls.

7. **Idle Timeout, Total Request Timeout & TUI Cancel Auto-Submit (MEDIUM-HIGH):**
   - `idle_timeout` defaults to `90s` (`aox-config/src/lib.rs:1353-1355`, `aox-agent/src/lib.rs:461`), while `eventsource()` drops `: keep-alive` SSE comments without emitting `StreamChunk::Heartbeat`. Furthermore, `reqwest::ClientBuilder::timeout()` (`openai:93-95`, `anthropic:210-212`) caps the **entire stream lifetime** instead of per-chunk reads.
   - `App::cancel_turn` (`crates/aox-tui/src/app.rs:4784-4788`) clears neither `later_queue` nor matches `UiIntent::CancelTurn`'s `keep_inbox = true` (`aox-ui/src/controller.rs:327`), causing `flush_later()` on `Status(Idle)` (`app.rs:2556-2561`) to auto-submit queued `Later` prompts right after cancellation.

#### CC & DSH Comparison
- **CC (`src/query.ts:521-526, 1161, 1184-1255, 1701-1719`):** `maxTurns` is `undefined` (unbounded) by default; `hasAttemptedReactiveCompact` and `maxOutputTokensRecoveryCount` reset on every `next_turn` step transition; `reactive_compact_retry` recovers without aborting the loop.
- **DSH (`packages/core/agent-loop/src/agent.ts`, `packages/llm/llm-pi-ai/src/stream.ts:60-66`, `llm/src/error.ts:48, 62`, `llm-deepseek/src/{sse.ts,translate.ts}`):** Has no `maxSteps` cap, marks `STREAM_CLOSED` / `MALFORMED_RESPONSE` as retryable (`'TRANSPORT'`), pulses activity on SSE comments (`onComment: activity`), and appends multi-chunk reasoning signatures.

---

### 3.4 Low Practical Usability of Subagents

#### Full Execution Chain
Parent `TaskTool::execute` (`crates/aox-subagent/src/lib.rs:1284-1435`) -> `InProcessSubagentProvider::start` -> `LocalChildFactory::create_child` / `build_child` (`crates/aox-api/src/subagents.rs:435-732`) -> `Agent::run_turn` (with `TeamApprovalGate` at `crates/aox-api/src/team_gate.rs:27-61` when `team` is `Some`) -> `TeamHandle` -> `CoreTeamWake` (`crates/aox-api/src/lib.rs:3621-3640`).

#### Usability & Architectural Defects

1. **All 5 Subagent Tools Omitted from `DEFAULT_ALLOWED_TOOLS` & `RiskClassifier` (CRITICAL):**
   - `DEFAULT_ALLOWED_TOOLS` (`crates/aox-api/src/lib.rs:1529-1549`) omits `task`, `list_agents`, `wait_agent`, `interrupt_agent`, and `send_message`.
   - `RiskClassifier::classify` (`crates/aox-policy/src/classifier.rs:76-181`) maps all 5 to `"tool.unknown"` (weight `50`, `RiskCategory::Unknown`), so `auto_needs_review` forces `Ask` in `Auto`, `Default` asks, and `DontAsk` denies. In `LocalChildFactory::build_child` (`subagents.rs:529-540`), even delegating children only get `"task"`, not the other 4 subagent tools or `"team"`.

2. **Broken Subagent Approval & Question Gates (120s Deadlock / `ApprovalUnavailable` / Depth >= 2 Failure) (CRITICAL):**
   - When `self.team` is `None`: `build_child` sets neither `approval_gate` nor `approval` (`subagents.rs:674-685`), causing any `Ask` tool to fail immediately with `ErrorCode::ApprovalUnavailable` (`aox-agent/src/lib.rs:5430-5436`).
   - When `self.team` is `Some`: `TeamApprovalGate::request` (`team_gate.rs:27-61`) posts `TeamMessageKind::PermissionRequest` to `"parent"` and polls `self.team.permission_decision` every 100ms for **120 seconds**.
     - `CoreTeamWake::wake` (`aox-api/src/lib.rs:3625-3639`) only pushes a plain-text `UserMessage` notice (`Command::Notice`) into the parent inbox—**it never creates a `pending_approval` prompt in `ApprovalProjection`/TUI**.
     - Under default `task(wait=true)` (`aox-subagent/src/lib.rs:1361, 1396`), the parent's `core_loop` is blocked inside `TaskTool::execute` (`aox-api/src/lib.rs:8489-8616`), so `Command::Notice` sits unconsumed in `notices: VecDeque<Message>` until the next turn (`8237`), guaranteeing a **120-second deadlock** followed by `ApprovalOutcome::Rejected`.
     - Under `task(wait=false)`, `TeamHandle::request_permission` (`aox-team/src/lib.rs:822-846`) never calls `self.wake_target("parent")`, failing to wake an idle parent.
     - Depth-2+ approvals fail because `request_permission` hardcodes `"parent"` (`835`) while `answer_permission` (`867-871`) requires `request.to == responder` (`owner` of depth-1 child is its UUID).
   - `build_child` never attaches `.with_question_gate`, yet `register_read_only_builtins` (`aox-tools-builtin/src/lib.rs:1903`) registers `ExitPlanModeTool` (active whenever `PermissionMode::Plan`), failing with `QuestionUnavailable`.

3. **Undrained Child `Agent::inbox()` (`ChildTeamWake` & Nested Background Notices Dead) (CRITICAL):**
   - `LocalChildFactory::build_child` (`subagents.rs:679-703`) wires `ChildTeamWake` and nested `InProcessSubagentProvider` to `agent.inbox()`.
   - `run_child` (`aox-subagent/src/lib.rs:935-944`) executes a single `agent.run_turn_with_abort_reason(...)` and exits; `Agent::run_turn_body` only drains `self.step_inbox` (`aox-agent/src/lib.rs:2437, 2614`), never `agent.inbox()`. Thus `team(action="send")` to a child and nested `wait=false` `<task-notification>` messages are never seen by the child.
   - `ChildTeamWake` keys by UUID while subagents are addressed by human `name`, and `unregister_wake` is never called on exit, leaking `Weak` entries in `TeamHandle.wakes`.

4. **All 4 Built-In Presets Are Read-Only & `coordinator` Is Broken Out of the Box (CRITICAL):**
   - `builtin_presets()` (`crates/aox-subagent/src/presets.rs:241-329`) provides `explore`, `review`, `plan`, and `coordinator`—**all four** set `workspace_write: false` and `shell_prefixes: []` (there is no built-in read+write worker like CC's `general-purpose`).
   - `coordinator` cannot even delegate out of the box because `DEFAULT_MAX_DEPTH = 1` (`aox-subagent/src/lib.rs:42`) makes `child_depth < effective_max_depth` (`1 < 1`) false in `build_child` (`subagents.rs:490`), stripping `task`. Even with `max_depth >= 2`, `coordinator` gets a UUID owner instead of `"parent"`, so `TeamHandle::reassign` (`aox-team/src/lib.rs:591`) and `answer_permission` reject it.
   - Custom `.aox/agents/*.md` presets listing `tools: [read_file, edit_file, shell]` silently drop `edit_file` and `shell` unless `workspace_write: true` and `shell_prefixes: [...]` are also set (`subagents.rs:455-525`).

5. **Execution Limits, Missing Capabilities, Steering & Recovery Bugs (HIGH):**
   - **8-step clamp & discarded output:** `DEFAULT_CHILD_STEPS = 8`, `MAX_PRESET_STEPS = 32` (`presets.rs:18-19`), clamped by `config.max_steps.min(step_limit)` (`subagents.rs:590-594`). When a child hits `MaxSteps`/`MaxTokens`, `TaskTool::execute` (`aox-subagent/src/lib.rs:1420-1426`) **discards `result.output`** and returns `ErrorCode::SubagentLimit`; asynchronous `record.output` and `notification_message` truncate at `MAX_RESULT_CHARS = 8_000` (`46, 741, 1106`).
   - **Missing capabilities:** No `isolation: "worktree"` (parallel writers share the live tree; `TeamTask.write_scopes` is advisory only); no `model` or `cwd` parameter on `TaskTool` (`build_child` uses `parent.cwd` instead of `header.cwd` as workspace root); no `job_control`, `goal_control`, `schedule_control`, `attachment_sink`, `tool_progress`, or `memory`, and `records_changes` is `false` for `SessionOrigin::Subagent`; `register_read_only_builtins` omits `WebFetchTool`, `WebSearchTool`, and `AskUserTool`.
   - **Steering & stale rules:** `SendMessageTool` (`tools.rs:294-300`) and `continue_inner` (`lib.rs:780-787`) refuse running children; `fork = true` discards `name`; `LocalChildFactory` freezes `rules` and `bootstrap` at session open.
   - **Notice collision, dropped progress & polling:** `notification_message` (`lib.rs:1123`) seeds `MessageId` solely from `child_id`, colliding across `send_message` resumes so `notified.contains(&notice.id)` (`aox-api/src/lib.rs:4559`) skips `recovery_notice` after restart; resume overwrites `TaskRecord`; `CoreSubagentObserver` drops `"progress"` events (`aox-api/src/lib.rs:3582-3584`); `WaitAgentTool` (`tools.rs:131-162`) polls `tasks()` every 100ms ignoring `context.cancel`; `run_child` has no timeout.
   - **`AcpSubagentProvider` & TUI gaps:** `acp_subagent.rs` spawns unsandboxed commands, weakly scrubs env via `credential_shaped` (leaking `DATABASE_URL`, `AWS_*`, etc.), lacks `max_active` and `shutdown_provider`, leaks finished `records`/`tasks`/`sessions`, auto-approves/cancels permissions (`98-142`), emits output-less notices, and leaves `usage`/`tool_uses`/`recent_tools` empty. TUI `/tasks` (`screens.rs:2236-2318`, `app.rs:4049-4080`) only supports `Up`/`Down`/`s` (no inspect/steer/dismiss/scroll, and `recent_tools` is never rendered).

#### CC & DSH Comparison
- **CC (`src/tools/AgentTool/builtInAgents.ts:45-48`, `generalPurposeAgent.ts:25-34`, `AgentTool.tsx:214-230`, `forkSubagent.ts`):** Ships `GENERAL_PURPOSE_AGENT` (`tools: ['*']`), `200`-step defaults, git `isolation: "worktree"`, context forking, and live teammate steering/inspection (`CoordinatorAgentStatus`).
- **DSH (`packages/subagent/subagent/src/child-agent.ts:171-285`):** Sets `approvalPolicy = 'never'` on delegation with `SUBAGENT_DELEGATION_CONTEXT` (preventing 120s parent deadlocks), durably inherits `permissionPreset`/`sandboxMode`, and supports `'steer'` delivery to running children.

---

## 4. Additional Cross-Cutting Security, Reliability, and Protocol Bugs

1. **Project-Trust & Plugin Security Boundary Contradictions (`aox-config`, `aox-plugin`, `aox-api`, `aox-credentials`):**
   - **CRITICAL (`aox-api/src/plugin_contrib.rs:171-197`, `aox-plugin/src/trust.rs`):** When `trust_project == true`, `apply_scoped` loads `<workspace>/.aox/plugins/installed.json` and merges its enabled plugins' unsandboxed `hooks`, `lsp_servers`, and `mcp_servers` (including `sandbox: "off"`) into `CoreSettings`—contradicting `docs/p8-plugin-host.md:156-157` & `docs/p8-plugin-security.md:137-138` and granting arbitrary code execution to a cloned repo on workspace trust.
   - **CRITICAL (`aox-config/src/lib.rs:2093-2276`):** `reject_project_widening` blocks `hooks`, `lsp`, `subagent.acp`, and `plugins.market_index`, **but** still allows a trusted `.aox/config.toml` to set `[permissions.bypass] acknowledged = true`, `[permissions.auto] enabled = false`, `[ui] approval_arming_ms = 0`, `[mcp] default_sandbox = "off"`, `[mcp.sampling] mode = "allow"`, `[plugins]` security/trust flags (`market_strict = false`, `market_require_signature = false`, `market_allow_http = true`, `market_allow_private_urls = true`, `trusted_keys`, `allowed_publishers`), `[web].*`, `[session] root`, and `[agent] system_prompt`. It also preserves `${credential:...}` in project config (`2495-2519`).
   - **HIGH (`aox-credentials/src/local.rs:62-76, 97-111, 132-133`, `lib.rs:442-447`):** `LocalCredentialStore::default_local()` reads `<cwd>/.env` before workspace trust is checked and caches it globally in a `OnceLock` (stale on `/cd`); on Unix, `read_document` reads file bytes into memory *before* verifying `0o600` permissions; non-Windows storage is plaintext (`AOXCRED1`).
   - **MEDIUM (`aox-api/src/plugin_contrib.rs:371-375`, `aox-plugin/src/{market.rs,signature.rs,host.rs}`):** `read_lsp` checks `contains("${{")` instead of `"${"`; `Market::install_one` deletes `packages/<id>/<version>` before fetch/verify and updates `installed.json` before `market-state.json`; `validate_remote_url` omits DNS resolution (rebinding SSRF); `copy_dir` checks `is_symlink()` instead of `FILE_ATTRIBUTE_REPARSE_POINT`; `canonical_version_bytes` omits `dependencies`/`user_config`; `server_config` merges `user_config` over `PATH`/`NODE_OPTIONS`.

2. **Hooks SSRF, Stdin Deadlock & Invariant Override (`aox-hooks`, `aox-agent`):**
   - `url_matches_allowlist` (`aox-hooks/src/lib.rs:809-837`) uses `url.starts_with(pattern)`, letting `https://corp.example.com` match `https://corp.example.com.attacker.com`, and omits scheme/port checks on host patterns.
   - `HttpHook.allow_private` (`70-75, 202-209, 858-865`) is controllable by user/flag hooks with no `HookPolicy` override, bypassing loopback/metadata IP (`169.254.169.254`) & DNS checks.
   - `execute_command` (`395-396, 574-593`) runs synchronous `write_input` before entering the timed loop, deadlocking on payloads > OS pipe buffer when hooks don't drain stdin.
   - `PermissionRequest` hooks (`aox-agent/src/lib.rs:5309-5428`) can return `allow` to bypass `SafetyVerdict::AskProtected` and Managed Policy `ask` rules, violating `aox-hooks/src/lib.rs:3-4` and `docs/managed-policy.md:33-34`.

3. **MCP Protocol, Streaming & Secret Redaction Bugs (`aox-mcp`, `aox-api`):**
   - `CoreSamplingHandler::sample` (`aox-api/src/lib.rs:7712-7725`) passes `provider: ""`, unconditionally failing under `RoutingAdapter`/`CatalogAdapter` (`ModelNotFound`).
   - `McpManager::rebuild_tools` (`aox-mcp/src/manager.rs:1503-1529`) uses `list_tools(...).await.unwrap_or_default()`, wiping tools while reporting `Connected` on transient failure.
   - `HttpTransport` (`aox-mcp/src/http.rs:211-230, 298-312, 420-498`) buffers POST SSE responses to EOF inside `run_connection`, pins initial OAuth tokens forever in GET `sse_loop`, and lacks 404 `SessionExpired` auto-reconnect. `OAuth` (`oauth.rs:324-395, 637-658, 858-866`) omits step-up scopes on refresh, lacks socket read timeouts on callback `accept`ed streams, and strips issuer paths in `origin_of`.
   - `StdioTransport` (`transport.rs:211-240, 360-363`) collects redaction secrets *before* `${credential:...}` expansion (leaking expanded secrets in `stderr_tail()`) and has an untimed `send`.

4. **Commands, Skills, Tools, Attachments & LSP (`aox-commands`, `aox-skills`, `aox-tools*`, `aox-attachment`, `aox-lsp`):**
   - Both `aox-commands/src/lib.rs:885-893` and `aox-skills/src/lib.rs:780-785` break frontmatter parsing on Windows CRLF (`\r\n`). `aox-tui` ignores `prompt.fork` and installs permanent `Session` rules instead of `SkillTurn` rules (`aox-commands` `allowed-tools`), while `Builtin` drops args for `/model`, `/permissions`, `/compact`.
   - `aox-tools/src/file_state.rs:39-102` allows full-file overwrite after a 1-line partial read; `GlobTool` (`aox-tools-builtin/src/lib.rs:1142-1172`) disables `.gitignore` and truncates to 100 files *before* mtime sorting; `ReadFileTool` lacks image reading and runs synchronous `std::fs` on Tokio threads; `validate_schema` (`aox-tools/src/schema.rs:7-105`) ignores `minItems`/`maxItems` and standalone `additionalProperties: false`; `ToolSearchTool` supports single-substring queries only.
   - `AttachmentStore::publish` (`aox-attachment/src/lib.rs:319-329`) races on a deterministic `<sha256>.tmp` path; `ToolContext::attachment_sink` is unused by builtins.
   - `LspManager` (`aox-lsp/src/lib.rs:315-342`, `stdio.rs:204-238`) permanently bricks a language server slot into `Slot::Failed` after a single 15s request timeout, serializes concurrent `LspTool` calls under a slot `Mutex`, retains unbounded `opened` file strings, discards `stderr`, and supports only 4 of 9 CC LSP operations.

5. **Unsafe Code (`aox-sandbox-win`), Persistence & Lifecycle (`aox-team`, `aox-schedule`, `aox-jobs`), & UI/Protocol (`aox-tui`, `aox-sdk`, `aox-acp`):**
   - **`aox-sandbox-win`:** `token.rs:217, 273, 308` cast `Vec<u8>` (`align=1`) to 8-byte-aligned Win32 structs (UB); error paths in `token.rs:78-88, 278-285, 323-328` and `main.rs:118-171` leak handles/SIDs.
   - **`aox-team`:** `BoardAccess::Drop` stashes `save_board` errors after `notify`/`wake_target` already fired; 2 MiB journal compaction uses non-atomic `fs::write` and `save_board` deletes `team.json` before rename; `MAX_MESSAGES = 256` can block or evict `PermissionRequest`/`PermissionDecision`.
   - **`aox-schedule`:** `RRuleSpec` stops after 20,000 periods (~2.28 yrs hourly) with quadratic catch-up; `TakeoverIfStale` is unreachable after `try_lock_exclusive`; `fire()` has an edit/delete race across lock release.
   - **`aox-jobs`:** Cancelled `JobOutputTool::wait` leaves `waiters > 0`, suppressing completion notices; unbounded spill logs and orphaned `.meta.json`/`.log` files leak past `MAX_SETTLED_JOBS = 32`.
   - **`aox-tui`, `aox-sdk`, `aox-acp`:** `pending_approval` skips choice/arming reset on sequential approvals (`app.rs:2498`); `ProviderEditKind` stays sticky after `Esc` (`1471`); `push_tool_card` hard-caps at 6 lines and hides output when `diff.is_some()` (`screens.rs:932-945`); modals lack `HitRegion`s and bleed selection (`app.rs:1185`); `render_plugins` shows stale `diagnostics.mcp_servers`; `@mention` walks FS synchronously per keystroke; `aox-sdk`/`aox-acp` resolve relative `file`/`resource_link` containment against `workspace` then `std::fs::read(path)` against process CWD, ignore `CoreEvent::Stream(_)`, and omit `subagent.*`/`usage_update`/`config_option_update` parity.

---

## 5. Complete Crate-by-Crate Audit Matrix (All 38 Non-GUI Crates)

**Scope Confirmation:** Every one of the **38 non-GUI crates** in `crates/*` appears below (`7 + 6 + 5 + 5 + 6 + 9 = 38`). `crates/aox-gui` (skeleton crate) and `crates/aox-gui-tauri` (excluded in root `Cargo.toml`) are explicitly excluded.

### Group A: Core Types, Session, Context & Agent Loop (7 Crates)

| Crate | Role | CC / DSH Parity & Fusion Status | Concrete Findings (`file:line` / symbol) | Test Status |
| --- | --- | --- | --- | --- |
| `aox-types` | Shared IDs, messages, errors, redaction, SSRF helpers | Strong DSH parity (`error_taxonomy!`, auto-redacting `AoxError`, typed IDs, `MODEL_CATALOG`) | `PermissionMode` (`decision.rs:6-17`) uses `snake_case` without camelCase aliases (`bypassPermissions`); `StreamClosed` vs `UnterminatedStream` split (`error.rs`) enables adapter retry divergence. | **PASS** (`24/0/0`: lib `17`, `contracts` `7`) |
| `aox-session` | Append-only event schema, surface folding, projections | Strong DSH fusion (`SurfaceCache`, `RequestAssembler`, `normalize_for_request`, 10 typed projections) | `derive.rs`/`store.rs` do not reject duplicate unclosed `(turn, step)` `StepStart` entries emitted during `Length` recovery. | **PASS** (`72/0/0`: lib `18`, 7 suites `54`) |
| `aox-session-jsonl` | JSONL persistence, locking, recovery, migrations, `SessionQuery` | Strong DSH parity (torn-tail truncation, crash recovery, fork closers, v0→v5 migrations) | `SessionQuery` (`lib.rs:640-720+`) linearly parses full event logs when `text`/`tool`/`errors_only` is set; `SessionIndex::load` uses unlocked `.tmp` rename (advisory). | **PASS** (`73/0/1`: lib `18`, `store` `51`, `faults` `4/0/1`) |
| `aox-prompt` | System prompt builder, `ContextRegistry`, tool history | Clean CC+DSH fusion (`CacheScope` split, panic/timeout-isolated `ContextProvider`s, tag escaping) | Single `cache_boundary` split rather than CC per-block/multi-TTL breakpoints. | **PASS** (`29/0/0`: lib `29`) |
| `aox-compact` | Context estimation, microcompact, compaction planning | Partial CC+DSH fusion (byte-identical pre-prune summary prefix, API-round grouping) | `trigger_tokens` (`policy.rs:36-45`) saturates to `0` on `<=21k–33k` windows -> `MAX_CONSECUTIVE_FAILURES = 3` lockout; no `snipCompact`/time-based MC; `plan_compaction` returns `None` on single giant round. | **PASS** (`21/0/0`: lib `13`, `compact` `8`) |
| `aox-memory` | Ancestor `AGENTS.md`, conditional rules, 3-tier memory, session digest | Partial CC parity (rules/trust/post-compact clean; diverges from CC LLM recall & async session memory) | Uses deterministic TF-IDF recall (`memory.rs`) & extractive `session_memory` (`session.rs`) instead of CC's LLM `findRelevantMemories`/forked synthesis (undocumented semantic divergence). | **PASS** (`28/0/0`: lib `9`, 3 suites `19`) |
| `aox-agent` | Core agent turn loop, streaming tools, retries, recovery, budget | Core CC+DSH fusion strong in design, undermined by loop/latch bugs | `max_steps = 8` & `0` forbidden (`lib.rs:273, 453`); `compaction_succeeded`/`collapsed` turn-scoped latches & prune-only lockout (`2547, 2555, 3922`); `compact_context(...).await?` crash (`2941`); `Length` unclosed `StepStart` & turn-scoped resume counters (`3124-3167`); asymmetric `step.get() < max_steps` (`3212, 3734`); `idle_timeout = 90s` (`461`); `PermissionRequest` overrides `AskProtected`/Policy `Ask` (`5309-5428`); `records_changes = false` for subagents (`2430`). | **PASS** (`119/0/0`: lib `32`, 4 suites `87`) |

### Group B: Tools, Sandboxing, Attachments & LSP (6 Crates)

| Crate | Role | CC / DSH Parity & Fusion Status | Concrete Findings (`file:line` / symbol) | Test Status |
| --- | --- | --- | --- | --- |
| `aox-tools` | Tool registry, schema validator, `FileState`, `ToolSearch`/`LoadTools` | Partial CC parity (deferred tool loading present, narrowed search/schema/file-state) | `FileState::record_read_window` (`file_state.rs:39-102`) permits whole-file `write_file` overwrite after partial read & grows unboundedly; `ToolSearchTool` (`search.rs:130-162`) supports single-substring only; `validate_schema` (`schema.rs:7-105`) ignores `minItems`/`maxItems` and standalone `additionalProperties: false`. | **PASS** (`30/0/0`: lib `9`, `tools` `21`) |
| `aox-tools-builtin` | Built-in file, search, shell, web, PDF, notebook, goal, job, schedule tools | Partial CC/DSH parity (rich tool set, severely impacted on Windows by `ShellTool`) | `ShellTool` (`lib.rs:1428-1834`) hardcodes `powershell.exe`, forwards workspace `TEMP`/`TMP`, breaks exit codes (`$LASTEXITCODE` shadows `$?`), injects `TERM=dumb`, strips toolchain/proxy env via 32-key `SAFE_ENV`, silently backgrounds on timeout with `JobControl`; `GlobTool` (`1142-1172`) ignores `.gitignore` & truncates before mtime sort; `ReadFileTool` lacks images & runs sync `std::fs`; `register_read_only_builtins` (`1892-1904`) omits `WebFetch`/`WebSearch`/`AskUser` while keeping `ExitPlanMode`; `Notebook`/`Pdf`/`Web`/`EditFile`/`Goal` bugs. | **PASS** (`77/0/0`: lib `51`, `tools` `26`; 10 `#[cfg(unix)]` skipped on Win) |
| `aox-sandbox` | Cross-platform sandbox abstraction & Windows helper launcher | Partial DSH parity (Unix intentionally fail-closed `UnavailableSandbox`) | `ensure_install_outside_workspace` (`lib.rs:407, 557-578`) blocks `cargo run` / `target/debug` builds; `discover_helper` (`581-594`) accepts empty `AOX_SANDBOX_WIN`; `confine` accepts any `argv[0]` while helper rejects non-`powershell.exe`. | **PASS** (`20/0/0`: lib `10`, `sandbox` `10`; Unix test mod skipped) |
| `aox-sandbox-win` | Audited Win32 restricted-token & ACL sandbox runner (only `unsafe` crate) | Incomplete DSH `sandbox-windows-acl` parity (buffering, locking, and `ps5.1` gaps) | `create_temp` (`main.rs:342-370`) exits `127` on workspace `TEMP`; `spawn.rs:41-47` rejects `pwsh.exe`; `read_all` (`134-164, 536-550`) buffers full stdout/stderr in RAM; `acl.rs` lacks `LockFileEx` & mischecks `INHERIT_ONLY_ACE`; `ReadOnly` lacks writable temp; `child_cwd` overrides `--root` paths; `token.rs:217, 273, 308` unaligned pointer casts + error-path SID/handle leaks. | **PASS** (`17/0/0`: bin `4`, `confine` `2`, `shell` `1`, `stdio` `10`) |
| `aox-attachment` | Content-addressed attachment store & image normalizer | Good structural design, concurrency/wiring gaps | `AttachmentStore::publish` (`lib.rs:319-329`) races on non-unique `<sha256>.tmp`; alpha PNG 8-step downscale fails `>3.5MB`; strict media-type equality; `ToolContext::attachment_sink` unused by builtins. | **PASS** (`8/0/0`: `attachments` `8`) |
| `aox-lsp` | Multi-server stdio LSP manager & `LspTool` | Partial CC parity (4/9 operations, fragile lifecycle) | `LspManager::query` (`lib.rs:315-342`, `stdio.rs:204-238`) permanently bricks slot to `Slot::Failed` on 1st 15s timeout; `Mutex` serializes concurrent `LspTool` calls; unbounded `opened` cache; `stderr` nullified; missing 5 CC operations & `.deferred()`. | **PASS** (`11/0/0`: lib `8`, `stdio` `3`) |

### Group C: Policy, Config, Credentials, Hooks & Commands (5 Crates)

| Crate | Role | CC / DSH Parity & Fusion Status | Concrete Findings (`file:line` / symbol) | Test Status |
| --- | --- | --- | --- | --- |
| `aox-policy` | Permission engine, shell/path safety, rules, risk classifier | Broken CC parity (`SafetyVerdict::Ask` ordering breaks `Auto`/`Allow`/`AcceptEdits`/`DontAsk`) | `SafetyVerdict::Ask` (`engine.rs:364-374`, `shell.rs:72-74`) short-circuits before `AcceptEdits`/`Allow`/`Auto`; `AskProtected` (`355-363`) prompts on reads in `Bypass`; content `Ask` (`328-342`) ignores `Bypass` for user rules; `RiskClassifier` (`classifier.rs`) misses subagent tools & flags non-trivial shell; `remove_asks_covered_by` (`rules.rs:135`) deletes broad `Ask`; `dangerous_pattern` pre-unquote bypass; `rg`/`grep` skips `settings.json`; `Allow` lacks Windows case folding; `AutoState.fallback` never resets. | **PASS** (`38/0/0`: lib `11`, `classifier` `1`, `policy` `26`; 4 Unix tests skipped) |
| `aox-config` | Multi-source TOML config, managed policy, project trust, profiles | Partial parity (most critical gaps closed, residual widening holes remain) | `default_max_steps() = 8` (`lib.rs:1324`); `reject_project_widening` (`2093-2276`) still allows project `permissions.bypass.acknowledged`, `permissions.auto`, `ui.approval_arming_ms`, `mcp.default_sandbox`/`sampling`, `plugins.*` security keys, `web.*`, `session.root`, `agent.system_prompt`, & `${credential:...}`; `UserSettingsPatch`/`SETTINGS` omit `bypass.acknowledged`; `CompactionSettings`/`UiSettings` lack `deny_unknown_fields`; missing `/etc/aox/policy.toml`; omits `#![forbid(unsafe_code)]`. | **PASS** (`43/0/0`: lib `1`, `catalog` `6`, `config` `28`, `credentials` `3`, `profiles` `5`) |
| `aox-credentials` | Secret store (DPAPI on Win, local file, env, `.env`) | Partial DSH parity (DPAPI works on Win; `.env` & Unix checks flawed) | `default_local()` (`local.rs:62-76`, `lib.rs:442-447`) loads `<cwd>/.env` before workspace trust & caches in `OnceLock`; Unix `read_document` (`132-133`) reads bytes before `0o600` check; non-Win plaintext; `write_document` non-atomic fallback; `SecretString` not zeroized. | **PASS** (`14/0/0`: lib `14`; 3 Unix blocks skipped) |
| `aox-hooks` | Shell & HTTP lifecycle hooks engine + SSRF checks | Partial CC parity (core events present, SSRF/deadlock/policy bugs) | `url_matches_allowlist` (`lib.rs:809-837`) prefix-confusion & scheme bypass; `HttpHook.allow_private` (`70-75, 858-865`) bypasses SSRF without `HookPolicy`; synchronous `write_input` (`395-396`) deadlocks before timeout; timeout leaks child trees; `spawn_async` byte-budget overwrite; sequential hooks & overwritten `updated_input`; plaintext HTTP allowed. | **PASS** (`15/0/0`: lib `15`) |
| `aox-commands` | Builtin, prompt, skill & MCP slash-command registry/parser | Partial CC parity (CRLF, arg-dropping, and fork/skill-rule gaps) | `split_frontmatter` (`lib.rs:885-893`) fails on Windows `\r\n`; `Builtin` (`586-604`) drops args for `/model`, `/permissions`, `/compact`; `Skill` keeps stale frontmatter metadata; `CommandRegistry::push` drops on alias collision; omits `#![forbid(unsafe_code)]`. | **PASS** (`14/0/0`: lib `14`) |

### Group D: Subagents, Team, Goals, Schedules & Jobs (5 Crates)

| Crate | Role | CC / DSH Parity & Fusion Status | Concrete Findings (`file:line` / symbol) | Test Status |
| --- | --- | --- | --- | --- |
| `aox-subagent` | Subagent provider trait, in-process runner, presets, tools | Severely degraded usability vs CC/DSH (read-only presets, dead inbox, limits) | All 4 `builtin_presets` (`presets.rs:241-329`) read-only; `DEFAULT_MAX_DEPTH = 1` (`lib.rs:42`) breaks `coordinator`; `DEFAULT_CHILD_STEPS = 8` / max `32` & discards `result.output` on `SubagentLimit` (`1420-1426`); `run_child` (`935-944`) never drains `agent.inbox()`; `MessageId` collision on resume (`1123`); no `worktree`, `model`/`cwd` params, steering (`tools.rs:294`), or timeout; `WaitAgentTool` 100ms polling ignores `cancel`; 8k asymmetric truncation. | **PASS** (`26/0/0`: lib `12`, `provider` `14`) |
| `aox-team` | Team task board, file-scope checks, mailbox, permission relay | Moderate DSH parity (sidecar store, drop/persistence & mailbox bugs) | `BoardAccess::Drop` (`lib.rs:228-247`) stashes `save_board` errors after `notify`/`wake_target`; non-atomic 2 MiB journal overwrite & delete-before-rename `team.json` (`1219-1256`); `MAX_MESSAGES=256` blocks/evicts `PermissionRequest`/`PermissionDecision` (`1081-1116`); `request_permission` doesn't wake parent & hardcodes `"parent"` (`822-871`); `reassign`/`complete` block `coordinator`; `write_scopes` advisory only. | **PASS** (`11/0/0`: lib `11`) |
| `aox-goal` | Goal state machine, fold invariants, control & projection | **High DSH fidelity** (cleanest fusion in Group D) | Minor: optimistic `GoalService` mutation in `tools-builtin/src/goal.rs:296-298` before log append; 3-round floor on `blocked` (`453-464`); `reason.code` regex (`fold.rs:291-295`) allows leading digit/trailing `-`. | **PASS** (`10/0/0`: `goal` `10`) |
| `aox-schedule` | Cron/RRULE/one-shot scheduler, lockfile & delivery loop | Partial DSH parity (`rrule`, stale lock, and `fire()` race bugs) | `RRuleSpec` (`rrule.rs:210-324`) stops at 20,000 periods (~2.28 yrs hourly) + quadratic `advance_occurrence` (`service.rs:917`); `TakeoverIfStale` (`store.rs:167-184`) unreachable on live lock; `fire()` (`service.rs:785-890`) races `edit`/`delete` across lock release; `run_now` ignores `firing` & overwrites `pending_delivery`. | **PASS** (`28/0/0`: lib `14`, `schedule` `14`) |
| `aox-jobs` | Background shell job service, output ring & disk spill | Partial DSH parity (wait/suppression & disk-leak bugs, no session events) | Cancelled `JobOutputTool::wait` leaks blocking waiter & suppresses completion notice (`service.rs:503-544, 1157`); unbounded spill logs & leaked `.meta.json`/`.log` files past `MAX_SETTLED_JOBS = 32` (`944-948, 1082-1084`); `restore_spills` UTF-8/dual-tail corruption (`ring.rs:78-117`); 3 threads + 20ms poll + bare `taskkill`. | **PASS** (`12/0/0`: lib `2`, `jobs` `10`; 4 Unix blocks skipped) |

### Group E: LLM Adapters, MCP, Skills & Plugins (6 Crates)

| Crate | Role | CC / DSH Parity & Fusion Status | Concrete Findings (`file:line` / symbol) | Test Status |
| --- | --- | --- | --- | --- |
| `aox-llm` | Provider-neutral traits, `Assembler`, `collect_stream`, errors | Clean foundation, undermined by signature overwrite & downstream adapters | `Assembler::push` (`lib.rs:291-296`) overwrites instead of appending `ReasoningSignatureDelta`; `finalize_collected` (`collect.rs:116`) misses `Text { text: "" }` for `EmptyResponse` and is bypassed by adapter `StreamClosed` `Fatal` errors. | **PASS** (`13/0/0`: `stream` `13`) |
| `aox-llm-openai` | OpenAI / OpenAI-compatible HTTP+SSE adapter | Weak DSH parity on stream resilience & DeepSeek/o-series wire format | `StreamClosed` (`308-314`) & invalid JSON/unknown `finish_reason` (`145, 766-782`) yield `Fatal`; drops `reasoning_content` from history (`535`); empty-arg tool calls stay `""` (`282-296`); unconditional `max_tokens`/`stream_options` (`442-445`); total `reqwest` `timeout()` (`93-95`); ignores SSE comments (`Heartbeat`); `529` -> `Server` instead of `Overloaded`; no telemetry seam. | **PASS** (`17/0/0`: lib `1`, `stream` `16`) |
| `aox-llm-anthropic` | Anthropic Messages API + OAuth SSE adapter | Partial CC/DSH parity (thinking/stream-EOF/OAuth bugs) | `StreamClosed` (`750-756`) & bad JSON (`734-740`) yield `Fatal`; `"pause_turn"` -> `FinishReason::Stop` (`597-599`); rejects `"redacted_thinking"` & server tools as `Fatal` (`476-482`); drops unsigned `Reasoning` when thinking enabled (`996-1004`); omits `CachePolicy` beta headers; OAuth 429/5xx -> `Fatal` (`oauth.rs:164-179`); total `reqwest` `timeout()` (`210-212`). | **PASS** (`25/0/0`: lib `7`, `stream` `18`) |
| `aox-mcp` | MCP stdio/HTTP/WS client, manager, OAuth, sampling/elicitation | Good protocol breadth, transport/OAuth/dynamic-refresh bugs | `rebuild_tools` (`manager.rs:1503-1529`) `unwrap_or_default` wipes tools; `HttpTransport` (`http.rs:211-230, 298-312`) buffers POST SSE to EOF, pins OAuth token in GET `sse_loop`, lacks 404 reconnect; `oauth.rs` lacks step-up scopes, callback read timeout, & path preservation; `StdioTransport` redacts pre-expansion & untimed `send`; order-dependent tool collision hash; unbounded server-request spawns. | **PASS** (`59/0/0`: lib `19`, 8 suites `40`; `third_party` Unix+ignored) |
| `aox-skills` | `SKILL.md` discovery, watcher, frontmatter, invocation | Partial CC parity (CRLF, symlink, and truncation bugs) | `split_frontmatter` (`lib.rs:780-785`) fails on Windows `\r\n`; `collect_root` (`587`) ignores symlinked skill dirs; `MAX_SKILLS` (`567-569`) truncates alphabetically across precedence; 64-dir watch cap; single-line YAML only. | **PASS** (`12/0/0`: lib `12`) |
| `aox-plugin` | Plugin v2 manifest, registry, trust, marketplace, Ed25519 verify | All 9 manifest surfaces now wired in `aox-api`, but security/atomicity flaws remain | `trust.rs` enables project `.aox/plugins/installed.json` upon trust (contradicting docs); `market.rs:353-464` non-atomic `install_one` & `installed.json`/`market-state.json` order; `validate_remote_url` (`862`) DNS-rebinding SSRF; `copy_dir` ignores Windows junctions; `canonical_version_bytes` omits `dependencies`/`user_config`; `host.rs:163` merges `user_config` over `PATH`/`NODE_OPTIONS`. | **PASS** (`25/0/0`: `market` `9`, `plugin` `16`) |

### Group F: Runtime Facade, UI, SDK, ACP & Infrastructure (9 Crates)

| Crate | Role | CC / DSH Parity & Fusion Status | Concrete Findings (`file:line` / symbol) | Test Status |
| --- | --- | --- | --- | --- |
| `aox-api` | Central runtime facade (`CoreHandle`, `RuntimeBuilder`, subagents, telemetry) | Strong DSH telemetry/projection core, weakened by static wiring & boundary bugs | Hardcodes `WorkspaceWrite` (`lib.rs:967`); silently clamps `BypassPermissions` & doesn't persist TUI ack (`907, 4915, 5416`); `DEFAULT_ALLOWED_TOOLS` omits subagents (`1529`); `CoreTeamWake` doesn't surface `PermissionRequest` (`3625`); `TeamApprovalGate` 120s deadlock; `LocalChildFactory` freezes `rules`/`bootstrap` & clamps `max_steps`; `CoreSubagentObserver` drops `"progress"`; `AcpSubagentProvider` unsandboxed/unbounded; `apply_scoped` auto-loads project plugins; `read_lsp` `"${{"` typo; `CoreSamplingHandler` `provider: ""` (`7712`); `reload_catalog` stale `runtime.plan` (`5629`); `OtlpTelemetry` drops errors, no 4 MB cap, unjoined; `core_loop` logs `MaxSteps` as `ok: true` & disarms goals (`8678, 8686`); MCP tools static at startup. | **FAIL / PASS** (`233/0/1` in `--no-fail-fast`; flaky `goals::a_model_created_goal_is_appended_by_the_agent` failed initial `--workspace`; `live` ignored) |
| `aox-ui` | Frontend-agnostic UI kernel (`UiController`, surfaces, models) | Incomplete fusion (split-brain with `aox-tui`) | Most UI models (`DialogModel`, `TableModel`, `TabsModel`, `ComposerState`, `UiHost`, `FrontendRegistry`, `UiPreferences`, most `UiIntent`s) unused by `aox-tui`; `UiIntent::CancelTurn` passes `keep_inbox = true` (`controller.rs:327`) contradicting `aox-tui`/`aox-sdk`. | **PASS** (`46/0/0`: lib `39`, `boundary` `2`, `controller` `5`) |
| `aox-tui` | Ratatui terminal UI (`aox` binary, screens, keymap, mouse) | Rich surface coverage, concrete UX/state/modal/command bugs | `cancel_turn` leaves `later_queue` -> auto-submit on `Idle` (`app.rs:4784, 2556`); `/plan` ignores policy refusal (`3145`); `pending_approval` lacks `approval.id` check (`2498`); `ProviderEditKind` sticky on `Esc` (`1471`); `prompt.fork` ignored & `allowed-tools` grants `Session` rules; `push_tool_card` 6-line cap & hides with diff (`screens.rs:932`); `render_info_panel` skips logical lines (`3614`); modals lack `HitRegion`s & bleed selection (`app.rs:1185`); `Surface::Help` blocks composer; `render_plugins` stale MCP; `@mention` sync FS walk; `/tasks` view/stop-only; hardcoded English strings. | **PASS** (`178/0/3`: lib `39`, 8 suites `139`; 3 `soak` ignored) |
| `aox-adapter` | Shared stdio RPC framing, loader & MCP clamping for SDK/ACP | Clean DSH adapter abstraction | No major standalone defects; shared by `aox-sdk` and `aox-acp`. | **PASS** (`7/0/0`: lib `7`) |
| `aox-sdk` | JSON-RPC SDK server for programmatic embedding | Partial DSH SDK parity (path, streaming, command, and test bugs) | Relative `"file"` reads process CWD after `workspace` validation (`server.rs:1634-1649`); discards `CoreEvent::Stream` (`665`); omits `subagent.started`/`finished` & `session/cancel`; `/plan` optimistic (`1831`); `requested` approval set unbounded (`528`); `d4_sdk_sessions_query_forwards_filters` reuses `session_id()` (`tests/sdk.rs:1026`). | **PASS** (`25/0/0`: lib `7`, `acceptance_v2` `3`, `sdk` `15`) |
| `aox-acp` | Agent Client Protocol JSON-RPC server | Partial DSH ACP parity (path, streaming, cancel, mode-advertisement gaps) | Relative `"resource_link"` reads process CWD (`server.rs:1642-1657`); Request `"$/cancel_request"` no-op (`899`); discards `CoreEvent::Stream` (`585`); omits `usage_update`/`config_option_update`; advertises locked modes (`1251-1268`); `requested_approvals` unbounded (`429`). | **PASS** (`24/0/0`: lib `8`, `acceptance_v2` `3`, `acp` `13`) |
| `aox-i18n` | Fluent (`en-US` / `zh-CN`) localization loader & key checks | Solid foundation, minor `zh-CN` & TUI bypass gaps | `locales/zh-CN/main.ftl:253` leaves `"rules"` untranslated; `aox-tui` bypasses `i18n` in `/tasks` & provider strings. | **PASS** (`7/0/0`: `locales` `7`) |
| `aox-bench` | Release performance benchmark binary & baseline gate | Functional micro/macro benchmark suite with tight budgets | `tool_once` (`main.rs:541-557`) creates a new `tokio::runtime` per round; `startup_once` skips if `aox.exe` missing (caught by `check_baseline`). | **PASS** (`5/0/0`: bin `5`) |
| `aox-testkit` | Shared test doubles (`ScriptedAnswerer`, `test_tempdir`, `MockAdapter`) | Minimal helper crate (lacks DSH HTTP/SSE mock server & OTel/SDK harnesses) | Duplicates SDK/ACP client harnesses across downstream integration tests; no reusable SSE fault-injection fixture. | **PASS** (`1/0/0`: lib `1`) |

---

## 6. Documentation Drift & Test Integrity Audit

### 6.1 Documentation Drift (`docs/*.md` vs. Actual Code)

| Document | Documented Claim | Actual Code Reality |
| --- | --- | --- |
| `docs/architecture.md:46-47` | Claims current session log format is `v4` (`events.v4.jsonl`). | `aox-session/src/store.rs:12` defines `CURRENT_FORMAT_VERSION: u32 = 5` (added `ModelSelection` via `v4_to_v5.rs`). |
| `docs/architecture.md:531-534` | Claims `token_budget` stops after 10 continuations or two deltas `< 500` tokens. | `aox-agent/src/budget.rs:5-6, 38-45` has no 10-continuation cap; stops at `>= 90%` or `continuations >= 3 && low_deltas >= 2`. |
| `docs/architecture.md:361-363` | Documents `ScheduleTarget::New`/`NewOnce` behavior. | Confirmed dormant on disk until opened (unlike DSH `ScheduleRuntime` auto-activation). |
| `docs/fusion-audit-2026-12-02.md:22-24, 73-93, 187, 250-253` | Reports `prefer_session_memory` false, `ContentReplacementState` unused, cache-breaking pre-summary prune, missing media recovery/session-memory hooks, and 6/9 inert plugin surfaces. | **Heavily superseded** by Waves 2–4: all listed features and all 9 plugin manifest surfaces (`aox-api/src/plugin_contrib.rs`) are now wired. |
| `docs/aox-fidelity-review-2026-12-03.md:64-89` | Claims *"All engineering items from the 2026-12-03 fidelity pass were resolved in Stage 3 and Waves 2–4 (2026-12-04)"*. | **Overstated:** Missed `compaction_succeeded`/`collapsed` turn latches, `max_steps = 8` & child clamp, `StreamClosed` `Fatal`, `pause_turn -> Stop`, `SafetyVerdict::Ask` ordering, and lexical-only `aox-memory`. |
| `docs/managed-policy.md:14-15, 33-35` | Shows camelCase `bypassPermissions`; claims managed `ask` prompts in every mode while bypass skips ordinary user `ask` rules. | `PermissionMode` (`aox-types`) rejects camelCase; `PermissionRequest` hooks can override managed `Policy` `ask`; content-scoped user `Ask` rules still prompt in `Bypass`; `managed_policy_path()` omits `/etc/aox/policy.toml` on Unix. |
| `docs/p8-plugin-host.md:156-157`, `docs/p8-plugin-security.md:137-138` | States a repository cannot install, enable, or grant a plugin (user-level only). | **Contradicted:** `aox-api/src/plugin_contrib.rs:171-197` (`apply_scoped`) loads `<workspace>/.aox/plugins/installed.json` whenever `trust_project == true`. |
| `docs/p8-mcp-security.md:58-59`, `docs/p8-plugin-security.md:74-75` | Claims MCP `sampling`, `roots`, and `elicitation` are unimplemented (`-32601`). | **Stale:** `aox-mcp/src/{client.rs,manager.rs}` and `aox-api/src/lib.rs:4594-4617` implement and advertise all three. |
| `docs/observability.md` | Documents diagnostics, request logs, `PolicyAuditProjection`, `SessionQuery`, and OTLP. | Accurate overall, except `TurnEndReason::MaxSteps` closes `turn_span` with `"ok": true` and is omitted from `turns_failed` in `metrics.rs:191-200`. |

### 6.2 Test Integrity Findings

1. **Flaky Canonical Workspace Test (`aox-api --test goals`):** `a_model_created_goal_is_appended_by_the_agent` (`crates/aox-api/tests/goals.rs:214:28`) panicked under `cargo test --workspace` (`exit 101`), while passing under `--no-fail-fast` and `10/10` isolated runs—exposing a concurrency/visibility race between `CoreHandle::when_idle().await` and `CoreHandle::goal()`.
2. **Invalidated SDK Filter Test (`aox-sdk`):** `d4_sdk_sessions_query_forwards_filters` (`crates/aox-sdk/tests/sdk.rs:1010, 1026`) calls `session_id()` twice, generating identical IDs so both prompts run in 1 session instead of 2 and title filtering is never exercised against a negative case.
3. **Conditional Silent Skip Risk (`aox-mcp/tests/sandbox.rs:46-52`):** `require_helper()` returns `false` and silently passes 3 Windows sandbox integration tests as no-ops if `aox-sandbox-win.exe` is not already built in `target/` (no Cargo build dependency between `aox-mcp` and `aox-sandbox-win`).
4. **Tests Locking In Runtime Defects:**
   - `aox-agent/tests/loop.rs:3822-3838` asserts `max_steps = 0` must fail (`1..=10_000`).
   - `aox-llm-openai/tests/stream.rs:312-313` and `aox-llm-anthropic/tests/stream.rs:436-437` assert premature SSE EOF is `ApiErrorClass::Fatal`.
   - `aox-policy` tests (`engine.rs:996-1000`, `tests/policy.rs:113, 743`) inject `SafetyVerdict::Allow` or test `"mytool"`/`write_file`, masking `ShellPolicy`'s `SafetyVerdict::Ask` short-circuit.
   - `aox-sandbox-win/tests/shell.rs` and `aox-tools-builtin/src/job_tests.rs` never test the production `JobService + WindowsSandbox` combination together.
5. **Ignored & Platform-Gated Coverage:**
   - 5 `#[ignore]` tests on Windows (`aox-api/tests/live.rs:10`, `aox-session-jsonl/tests/faults.rs:209` which returns early without `AOX_FAULT_FS_ROOT`, and 3 in `aox-tui/tests/soak.rs:154, 194, 353` where the 2 budget tests return early without `AOX_SOAK_LONG=1`).
   - 1 `#![cfg(unix)]` + `#[ignore]` test (`aox-mcp/tests/third_party.rs:10`) and Unix-only `#[cfg(unix)]` test blocks in `aox-policy`, `aox-tools-builtin`, `aox-sandbox`, `aox-credentials`, `aox-jobs`, and `aox-session-jsonl` are not compiled on Windows.
   - `0` doc-tests and `0` `todo!()`/`unimplemented!()` macros across all 38 non-GUI crates.

---

## 7. Prioritized Remediation Roadmap (P0 / P1 / P2)

### P0 — Immediate Runtime Unblockers & Critical Security Boundaries

1. **Fix Windows `ShellTool` + `aox-sandbox-win` Failures (`aox-tools-builtin`, `aox-sandbox`, `aox-sandbox-win`, `aox-api`):**
   - Pass an explicit external sandbox `--temp <dir>` outside the workspace (never inheriting `TEMP`/`TMP` from `.cargo/config.toml`) and support a writable private temp dir in `ReadOnly` mode too.
   - Resolve `pwsh.exe` (PowerShell 7) before `powershell.exe` in `ShellTool` and `aox-sandbox-win/src/spawn.rs`; fix the exit-code wrapper so cmdlet failures (`$? == $false`) are never masked by stale `$LASTEXITCODE`; pass `cwd` cleanly inside `--root` additional roots; replace `read_all` full-RAM buffering with streaming pipes.
   - Add a configurable `sandbox_mode` (`WorkspaceWrite` vs. `DangerFullAccess` / fallback when running from `target/debug` during development) and avoid mutating `.aox/` in non-AOX workspaces; add `withPathLock` (`LockFileEx`) in `acl.rs` and expand `SAFE_ENV` (or adopt filter-list env policy).
2. **Fix `PolicyEngine::decide` Ordering & `BypassPermissions` Persistence (`aox-policy`, `aox-config`, `aox-api`, `aox-tui`, `aox-types`):**
   - Separate protected-path write/dangerous-command safety (`Deny` / write-only `AskProtected`) from default-ask gating (`SafetyVerdict::Ask` for unlisted shell commands and outside-workspace paths); evaluate `Allow` rules (with Windows case-insensitive `shell_content_matches`), `AcceptEdits`, and `Auto` (`auto_decision`) **before** falling back to `SafetyVerdict::Ask` / `Default`.
   - Gate content-scoped `Ask` rules on `mode != BypassPermissions || rule.source == Policy`; fix `remove_asks_covered_by` not to delete broad `Ask` rules; prevent `PermissionRequest` hooks from overriding `AskProtected` or managed `Policy` `ask` rules.
   - Persist `permissions.mode` and `permissions.bypass.acknowledged` (or surface explicit diagnostics instead of silently downgrading to `Default` on startup/resume); accept camelCase `PermissionMode` aliases; fix `/plan` in `aox-tui` and `aox-sdk` to check policy refusal.
3. **Eliminate Mid-Run Conversation Drops (`aox-agent`, `aox-config`, `aox-llm`, `aox-llm-openai`, `aox-llm-anthropic`, `aox-compact`):**
   - Raise `default_max_steps()` (e.g., `100+` or allow `0` = unlimited, matching CC/DSH) and stop clamping custom child presets to `8`.
   - Reclassify premature SSE `StreamClosed` (and transient truncated SSE JSON) in `OpenAiAdapter` and `AnthropicAdapter` from `Fatal` to `Retryable` so `collect_with_retry` works.
   - Reset `compaction_succeeded`, `collapsed`, `output_escalated`, and `output_resumes` per step; prevent prune-only `compact_context` from locking out full compaction; clamp small-window `trigger_tokens` safely; recover cleanly from `compact_context` errors without `?`-aborting `run_turn_body`; close `StepStart` cleanly before `EscalateOutput`/`ResumeOutput`; fix `step.get() < max_steps` boundaries.
   - Append multi-chunk `ReasoningSignatureDelta` in `aox-llm::Assembler`; map Anthropic `"pause_turn"` to continuation and accept `"redacted_thinking"`/server blocks; serialize `reasoning_content` and normalize `arguments: ""` -> `"{}"` in `aox-llm-openai`; pulse `StreamChunk::Heartbeat` on SSE comments and replace total `reqwest` `timeout()` with per-chunk read timeouts.
4. **Make Subagents Functional Out of the Box (`aox-subagent`, `aox-api`, `aox-policy`, `aox-team`):**
   - Add `task`, `list_agents`, `wait_agent`, `interrupt_agent`, `send_message` to `DEFAULT_ALLOWED_TOOLS` and `RiskClassifier` (and grant all 5 + `team` to delegating children).
   - Ship a built-in read+write+shell `general_purpose` preset; fix `coordinator` (`max_depth` and `"parent"`/lead team authority).
   - Eliminate the 120s `TeamApprovalGate` deadlock (either DSH-style explicit delegation approval policy/inheritance or non-blocking parent UI `ApprovalProjection` escalation + `wake_target("parent")` + parent-scoped depth>=2 approvals + `QuestionGate` on children).
   - Drain `agent.inbox()` inside `run_child` so `ChildTeamWake` and nested background subagent notices actually deliver.
5. **Close Trust-Boundary & SSRF Vulnerabilities (`aox-api`, `aox-plugin`, `aox-config`, `aox-credentials`, `aox-hooks`):**
   - Stop `apply_scoped` from auto-loading `<workspace>/.aox/plugins/installed.json` on project trust (or enforce user-only plugin activation per `docs/p8-plugin-host.md`).
   - Reject `permissions.bypass`, `permissions.auto`, `ui.approval_arming_ms`, `mcp.default_sandbox`/`sampling`, `plugins.*` security keys, `web.*`, `session.root`, `agent.system_prompt`, and `${credential:...}` in `reject_project_widening`.
   - Gate `.env` credential loading on workspace trust (and avoid global `OnceLock` across `/cd`); check Unix `0o600` before `fs::read`.
   - Fix `url_matches_allowlist` boundary matching, restrict `HttpHook.allow_private` behind `HookPolicy`, and write hook stdin asynchronously inside the timeout budget.

### P1 — High-Priority Reliability, Protocol & Persistence Fixes

1. **Subagent Lifecycle & ACP Hardening (`aox-subagent`, `aox-api`, `aox-team`):** Preserve `result.output` on `SubagentLimit`; add `isolation: "worktree"`, `model`/`cwd` params, `job_control`, running-child steering, and live `rules` lookup; key `notification_message` `MessageId` by `(child_id, run_seq)`; forward `"progress"` events; replace `WaitAgentTool` 100ms polling with notification await + `cancel` select; sandbox `AcpSubagentProvider`, replace `credential_shaped` with allowlist, enforce `max_active` and `shutdown_provider`, and drop auto-allow permissions.
2. **Storage & Lifecycle Atomicity (`aox-team`, `aox-schedule`, `aox-jobs`, `aox-attachment`, `aox-lsp`, `aox-sandbox-win`):** Check `BoardAccess` `save_board` errors before firing wakes, use atomic temp+rename for `team.json` and 2 MiB journal compaction, and protect `PermissionRequest`/`PermissionDecision` from `MAX_MESSAGES` eviction; fix `RRuleSpec` direct next-occurrence math, `TakeoverIfStale`, and `fire()` edit/delete races; fix cancelled `JobOutputTool::wait` notice suppression and delete settled job files past `MAX_SETTLED_JOBS`; use unique temp paths in `AttachmentStore::publish`; allow `LspManager` recovery from `Slot::Failed` and release slot locks across blocking I/O; fix `aox-sandbox-win` unaligned pointer casts and error-path leaks.
3. **MCP & Adapter Integrity (`aox-mcp`, `aox-api`, `aox-commands`, `aox-skills`):** Populate `provider` in `CoreSamplingHandler::sample`; subscribe `ToolRegistry` to `McpManager` refreshes and preserve prior tools on transient `list_tools` failure; stream POST SSE responses incrementally, refresh OAuth tokens in GET `sse_loop`, reconnect on 404 `SessionExpired`, and redact expanded secrets in `StdioTransport`; normalize `\r\n` in `split_frontmatter` across `aox-commands` and `aox-skills`.
4. **Core Tool & TUI State Bugs (`aox-tools`, `aox-tools-builtin`, `aox-tui`, `aox-sdk`, `aox-acp`):** Reject `write_file` after partial `read_file`; sort `GlobTool` before truncating and respect `.gitignore`; fix `CoreHandle::reload_catalog` to reload config; clear `later_queue` on `App::cancel_turn`; key `pending_approval` arming/reset on `approval.id`; reset `provider_edit_kind` on `Esc`; fix relative `file`/`resource_link` CWD reads in `aox-sdk`/`aox-acp`.

### P2 — Parity, Observability, UX Polish & Test Integrity

1. **Observability & Protocol Parity:** Flush/join `OtlpTelemetry` on `CoreHandle::shutdown()`, enforce 4 MB batch caps, and surface HTTP/transport failures; add adapter-level telemetry hooks; stream `CoreEvent::Stream(_)` deltas and missing notifications (`subagent.*`, `usage_update`, `config_option_update`) in `aox-sdk`/`aox-acp`; resolve `aox-ui` vs `aox-tui` split-brain (`Surface::Help`, `HitRegion`s for approval/question, `mouse_down` modal gating, tool card expand toggle, `@mention` async cache, `/tasks` steering/transcript view, `i18n` cleanup).
2. **Test Integrity & Documentation Sync:** Fix the parallel race in `aox-api/tests/goals.rs:214` and duplicate `session_id()` in `aox-sdk/tests/sdk.rs:1026`; add `JobService + WindowsSandbox` integration coverage; make `aox-mcp/tests/sandbox.rs` fail or explicitly build `aox-sandbox-win`; replace tests locking in `max_steps = 8` and `StreamClosed = Fatal`; update stale claims in `docs/architecture.md`, `docs/fusion-audit-2026-12-02.md`, `docs/aox-fidelity-review-2026-12-03.md`, `docs/managed-policy.md`, `docs/p8-plugin-host.md`, `docs/p8-plugin-security.md`, and `docs/p8-mcp-security.md`.
