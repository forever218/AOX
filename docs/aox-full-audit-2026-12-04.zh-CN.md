# AOX 代码库全面技术审计报告

- **审计日期：** 2026-12-04
- **审计范围：** `crates/*` 下全部 **38 个非 GUI crate**（明确排除 `aox-gui` 与 `aox-gui-tauri`）
- **审计模式：** 只读、以源码为依据的审计（未修改任何 Rust 源码、`Cargo.toml`、测试、脚本或参考目录）
- **对照参考：** `claude-code/`（CC）、`deepseek-harness/`（DSH）与 `docs/`
- **宿主环境：** Windows（PowerShell 5.1），`CARGO_HOME=E:\AOX\target\tmp\cargo-home`

---

## 1. 头部信息、范围与工作区检查/测试基线

### 1.1 范围界定

根 `Cargo.toml` 定义了 39 个工作区成员 crate（`members = ["crates/*"]`，`exclude = ["crates/aox-gui-tauri"]`）。排除 `aox-gui` 骨架（`AGENTS.md` 指定 ratatui TUI `aox` 为产品界面）与被排除的 `aox-gui-tauri` crate 后，本次审计覆盖六个子系统组中的全部 **38 个非 GUI crate**：

- **核心类型、会话与 Agent 循环（7）：** `aox-types`、`aox-session`、`aox-session-jsonl`、`aox-prompt`、`aox-compact`、`aox-memory`、`aox-agent`
- **工具、沙箱、附件与 LSP（6）：** `aox-tools`、`aox-tools-builtin`、`aox-sandbox`、`aox-sandbox-win`、`aox-attachment`、`aox-lsp`
- **策略、配置、凭据、钩子与命令（5）：** `aox-policy`、`aox-config`、`aox-credentials`、`aox-hooks`、`aox-commands`
- **子代理、团队、目标、调度与作业（5）：** `aox-subagent`、`aox-team`、`aox-goal`、`aox-schedule`、`aox-jobs`
- **LLM 适配器、MCP、技能与插件（6）：** `aox-llm`、`aox-llm-openai`、`aox-llm-anthropic`、`aox-mcp`、`aox-skills`、`aox-plugin`
- **运行时门面、UI、SDK、ACP 与基础设施（9）：** `aox-api`、`aox-ui`、`aox-tui`、`aox-adapter`、`aox-sdk`、`aox-acp`、`aox-i18n`、`aox-bench`、`aox-testkit`

### 1.2 工作区检查与测试基线

| 检查项 | 命令 | 退出码 | 状态 | 备注 |
| --- | --- | --- | --- | --- |
| 格式 | `cargo fmt --all --check` | `0` | **通过** | 所有工作区 crate 格式干净 |
| 类型检查 | `cargo check --workspace --all-targets` | `0` | **通过** | `1m 05s`；39 个成员 crate 零错误、零警告 |
| Clippy | `cargo clippy --workspace --all-targets -- -D warnings` | `0` | **通过** | `32.78s`；所有 target 零警告 |
| 测试（标准命令） | `cargo test --workspace` | `101` | **失败（偶发）** | 在 `aox-api --test goals` 中快速失败（`a_model_created_goal_is_appended_by_the_agent`，`crates/aox-api/tests/goals.rs:214:28`，panic `"goal from the tool"`） |
| 测试（完整扫描） | `cargo test --workspace --no-fail-fast` | `0` | **通过** | 39 个成员 crate 共 **`1419 passed; 0 failed; 5 ignored`**；`0` 个 doc-test |
| 测试（隔离复现） | `10x cargo test -p aox-api --test goals --quiet` | `0`（`10/10`） | **通过** | 10/10 通过（每次约 0.07s–0.10s），确认是并行工作区负载下的时序/可见性竞态 |
| MCP 沙箱检查 | `cargo test -p aox-mcp --test sandbox -- --nocapture` | `0` | **通过** | 4/4 执行（`aox-sandbox-win.exe` 已在 `target/debug/` 中构建） |

---

## 2. 执行摘要与 CC + DSH 融合评估

### 2.1 架构结论

AOX 旨在将 **Claude Code（CC）** 的单会话 Agent 执行、上下文管理与分层安全模型，与 **DeepSeek Harness（DSH）** 的会话投影架构、可观测性与可组合运行时界面相融合。Wave-2–4 之后的检查表明，数据平面具有真正的实现深度——38 个非 GUI crate 中**没有任何 `todo!()` 或 `unimplemented!()` 宏**——但融合在关键的**跨 crate 边界接缝**与 **Windows 运行时假设**处失效，直接导致全部四类已报告的用户可见故障：

1. **CC + DSH 融合真实有效之处：**
   - **单一来源的仅追加会话日志与投影模型（`aox-session`、`aox-session-jsonl`、`aox-goal`）：** `CURRENT_FORMAT_VERSION = 5` 事件日志、`SurfaceCache` 增量折叠、主请求与压缩摘要之间通过 `RequestAssembler` 进行写时复制的行共享、崩溃恢复（`recovery.rs`）、v0→v5 迁移、`ProjectionRegistry`（`10` 个类型化投影）以及 `aox-goal`（`GoalAuthority`、CAS 变更、轮次驱动）与 DSH 高度对齐。
   - **流式工具准入与提示缓存纪律（`aox-agent`、`aox-prompt`、`aox-compact`）：** SSE 分块流式传输期间 `StreamingTools` 的并发安全执行、`PromptBuilder` 的 `Stable`/`Dynamic` `cache_boundary` 切分、`ContextRegistry` 的 panic/超时隔离、microcompact（`ToolResultPruned`）以及剪枝前字节一致的摘要前缀，忠实再现了 CC 的核心执行理念。
   - **本地与 OTLP 可观测性（`aox-api`）：** `Metrics` 事件日志重放（`metrics.rs`）、`TraceSink`（`trace.rs`）、`OtlpTelemetry`（`telemetry.rs`）、`AOX_DIAGNOSTICS_FILE`、`AOX_LOG_REQUESTS` 精确请求/压缩重放、`PolicyAuditProjection` 以及 `JsonlSessionStore::query(&SessionQuery)` 实现了大量 DSH 可观测性界面。

2. **融合浅薄、不完整或已损坏之处：**
   - **静态 `RuntimeBuilder` + `ProfileRegistry` 对比 DSH Cordis 动态组合：** DSH（`deepseek-harness/vendor/cordis`）使用进程内动态服务/插件树（`ctx.effect`、`ctx.isolate`、`ctx.intercept`、`ctx.on`、`Fiber` 卸载跟踪、热重载、可组合的 `dsh-llm-retry`）。AOX（`crates/aox-api/src/runtime.rs`、`profiles.rs`）有意用**静态、启动期**的 Rust 槽位注入（`RuntimeBuilder`）与设置回滚（`AppliedProfile::revert`）取代 Cordis。虽然安全且确定，但动态运行时组合在边界处失效：
     - `McpManager` 动态处理 `notifications/tools/list_changed`、`add_server`、`remove_server`、`edit_server` 和 `restart`，**但 `RuntimeBuilder` 在启动时只对 `McpManager::tools()` 做一次性快照**，从不刷新运行中 Agent 的 `ToolRegistry`。
     - `CoreHandle::reload_catalog` 从内存中读取过期的 `runtime.plan`，而不是重新加载配置，使实时 `/providers` 变更失效。
     - `LocalChildFactory` 在会话打开时冻结 `rules` 与 `bootstrap`，忽略此后新增的 `AllowedAlways` 规则或 `/add-dir` 变更。
   - **适配器层缺少遥测接缝：** 遥测存在于 `aox-agent` 与 `aox-api`，**而不在** `aox-llm`、`aox-llm-openai`、`aox-llm-anthropic`、`aox-mcp`、`aox-skills` 或 `aox-plugin` 中（对照 `@deepseek-ai/dsh-otel` 的 `EventLogReporter` 与字节有界的 `SessionLogReporter`）。适配器的 `retry_after`、OAuth 令牌刷新错误与 MCP SSE 重连失败除非致命否则不可见。此外，`OtlpTelemetry::send_otlp_batch` 静默丢弃 HTTP/传输错误，不执行 4,000,000 字节请求上限，且 `CoreHandle::shutdown()` 从不 join 它（当 `aox-sdk` 调用 `std::process::exit(0)` 时有数据丢失风险）。
   - **UI 内核脑裂（`aox-ui` 对比 `aox-tui`）：** `aox-tui` 绕过 `UiController::dispatch` 直接修改 `UiController::core()`，使大部分 `aox-ui` 模型（`DialogModel`、`TableModel`、`TabsModel`、`ComposerState`、`UiHost`、`FrontendRegistry`、`UiPreferences`）无人消费，并造成语义不匹配（例如 `keep_inbox`、`Surface::Help` 阻挡 composer 焦点）。
   - **敌对的跨 crate 策略/沙箱/子代理默认值：** Windows `WorkspaceWrite` 与 `.cargo/config.toml` 及 `target/debug` 二进制冲突；`SafetyVerdict::Ask` 在 `Allow`/`AcceptEdits`/`Auto` 之前短路；`max_steps = 8` + `StreamClosed` 归为 `Fatal` + 压缩轮次闩锁扼杀多步轮次；子代理缺少写入预设、默认工具权限、`inbox()` 排空与非死锁审批。

---

## 3. 四类已报告运行时故障模式的深度根因分析

### 3.1 命令执行频繁失败

#### 完整执行链路
1. `CoreSettings::from_config`（`crates/aox-api/src/lib.rs:967-969`）在 Windows 上硬编码 `sandbox_mode: SandboxMode::WorkspaceWrite`、`sandbox_read: ReadPolicy::Unrestricted` 与 `sandbox_network: NetworkPolicy::Unconfined`（与 `crates/aox-agent/src/lib.rs:465` 的 `AgentConfig::default()` 一致），且没有任何配置或 TUI 开关可将 `sandbox_mode` 切换为 `DangerFullAccess`。
2. `CoreHandle::start_with_providers`（`crates/aox-api/src/lib.rs:4867`）通过 `agent.set_job_control(jobs.clone())` 挂载 `JobService`，并在 `Agent::prepare_tool`（`crates/aox-agent/src/lib.rs:5125, 5140-5141`）中传播到 `ToolContext`。
3. `ShellTool::execute`（`crates/aox-tools-builtin/src/lib.rs:1463-1496`）在 Windows 上将命令包装为 `powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command <wrapped>`，调用 `self.sandbox.confine(&argv, &policy)`（`WindowsSandbox::confine`，`crates/aox-sandbox/src/lib.rs:381-440`），并在 `context.job_control.is_some()`（`lib.rs:1537`）时经 `JobControl::start` -> `ShellJobProducer::start`（`crates/aox-jobs/src/service.rs:655-694`）启动。
4. `ShellJobProducer::start` 以 `.env_clear()`、`shell_environment()` 与 `.creation_flags(CREATE_NO_WINDOW)`（`0x0800_0000`，`service.rs:674-683`）启动 `aox-sandbox-win.exe`。
5. `aox-sandbox-win`（`crates/aox-sandbox-win/src/main.rs:116-175`、`spawn.rs:37-106`）修改工作区/临时目录 DACL 与完整性标签，创建 `WRITE_RESTRICTED` 低完整性令牌，并通过 `CreateProcessAsUserW` 启动 `powershell.exe`。

#### 复合根因与实证

1. **与工作区重叠的 `TEMP`/`TMP` 导致退出码 `127`（`SandboxOutcome::RunnerFailure`）：**
   - `e:\AOX\.cargo\config.toml:6-8` 强制将 `TMP`、`TEMP`、`TMPDIR` 设为 `"target/tmp"`（`relative = true, force = true`）。
   - `ShellTool::shell_environment()`（`crates/aox-tools-builtin/src/lib.rs:1770-1834`）从 `std::env::vars_os()` 转发 `TEMP`、`TMP` 与 `TMPDIR`。
   - `aox-sandbox-win::create_temp`（`crates/aox-sandbox-win/src/main.rs:342-370`）调用 `std::env::temp_dir().join(...)`，若 `canonical.starts_with(workspace) || workspace.starts_with(&canonical)` 则在 361 行中止。
   - **实测探针（只读，针对 `target/debug/aox-sandbox-win.exe`，`TEMP`/`TMP` 位于工作区内）：**
     ```text
     PROBE_B EXIT=127
     STDERR=aox-sandbox-win: sandbox temp directory \\?\E:\AOX\target\tmp\probe-ws-...\tmp\aox-sandbox-... overlaps the workspace \\?\E:\AOX\target\tmp\probe-ws-...
     ```
2. **工作区内二进制检查（`InstallInsideWorkspace`）阻断 `cargo run` / 开发构建：**
   - `WindowsSandbox::confine`（`crates/aox-sandbox/src/lib.rs:407-409`）调用 `ensure_install_outside_workspace(&workspace, self.helper.as_deref())`（`lib.rs:557-578`）。一旦 `current_exe().parent()` 或 `aox-sandbox-win.exe` 的父目录规范化后位于 `workspace` 内（例如 `E:\AOX\target\debug\`），100% 的 `WorkspaceWrite` `shell` 调用都会在 spawn 之前以 `ErrorCode::SandboxUnavailable` 失败。
   - 此外，`discover_helper`（`crates/aox-sandbox/src/lib.rs:581-594`）对 `AOX_SANDBOX_WIN` 直接返回 `Some(PathBuf::from(path))`，未检查 `!path.is_empty()` 或 `is_file()`，当环境变量为空时会阻断同级回退。
3. **硬编码仅支持 PowerShell 5.1 + 损坏的退出码包装 + 敌对 `SAFE_ENV`：**
   - `ShellTool::execute`（`crates/aox-tools-builtin/src/lib.rs:1475-1483`）硬编码 `"powershell.exe"`，而 `aox-sandbox-win`（`crates/aox-sandbox-win/src/spawn.rs:41-47, 362-381`）拒绝任何其他可执行文件（`"sandbox runner supports powershell.exe only"`），强制使用 `System32\WindowsPowerShell\v1.0\powershell.exe`。
   - LLM 生成的 `&&` / `||` 链因 PowerShell 5.1 语法错误而失败（**实测探针：** `powershell.exe -NoProfile -NonInteractive -Command "echo a && echo b"` -> `ParserError`，`PS51_AND_EXIT=1`），而 `ShellTool::spec()`（`lib.rs:1428-1442`）没有提示需要 PowerShell 5.1。
   - `ShellTool` 追加 `; $_ec = if ($null -ne $LASTEXITCODE) { $LASTEXITCODE } elseif ($?) { 0 } else { 1 }; exit $_ec`。由于 PowerShell cmdlet **不会**重置 `$LASTEXITCODE`，成功的原生命令（`git status` -> `0`）之后跟一个失败的 cmdlet（`Get-Content missing.txt` -> `$? = $false`）会算出 `$_ec = 0`（**静默掩盖失败**）。尾部的反引号续行或未闭合的 `<#` 块注释也会破坏或吞掉退出码尾部。
   - `ShellTool::shell_environment`（`lib.rs:1770-1834`）清空环境并只复制 32 个 `SAFE_ENV` 键，剥离 `ALLUSERSPROFILE`、`PUBLIC`、`COMPUTERNAME`、`CommonProgramFiles(x86)`、`ProgramW6432`、`CommonProgramW6432`、`HTTP_PROXY`/`HTTPS_PROXY`/`NO_PROXY`、`SSL_CERT_FILE`、`VIRTUAL_ENV`、`CONDA_*`、`JAVA_HOME`、`GOPATH`、`DOTNET_ROOT`、`LANG`/`LC_ALL` 与 MSVC 变量，同时注入仅适用于 POSIX 的 `"TERM=dumb"`（`lib.rs:1810`）。
   - `command_base`（`lib.rs:1705-1754`）按 `&`、`|`、`;`、`\n` 切分，把 `grep foo bar.txt 2>&1` 拆成 `"1"`，并在 `C:\bin\rg.exe` 上失败。
4. **`aox-sandbox-win` 全量 RAM 缓冲、ACL 竞态与路径/模式陷阱：**
   - `spawn::run()`（`crates/aox-sandbox-win/src/spawn.rs:134-164, 536-550`）通过 `read_all()` 将子进程 stdout 与 stderr 100% 缓冲在内存中，直到 `WaitForSingleObject` 完成——造成无界内存占用、**`job_output` 零流式输出**，并在超时或 `taskkill` 时**完全丢失输出**。
   - `acl.rs:35-137, 320-387` 执行 `GetNamedSecurityInfoW` -> `SetEntriesInAclW` -> `SetNamedSecurityInfoW`，没有任何按路径的 `LockFileEx`，存在并发 ACE 损坏风险；`has_exact`（`acl.rs:419`）将 `INHERIT_ONLY_ACE` 视为匹配；`main.rs:124-147` 会在非 AOX 工作区创建 `.aox/`，若 `.aox`/`.git` 是重解析点或 ACL 无法修改则以退出码 `127` 失败。
   - `ReadOnly` shell 调用（`main.rs:116`）跳过创建私有可写临时目录（在 `WRITE_RESTRICTED` 下宿主机临时目录不可写）；`token.rs:100, 117-146` 仅针对 `workspace` 探测 `Low` 完整性，忽略 `additional_roots`；当 `context.cwd` 位于已授权的 `additional_root` 时，`child_cwd` 与 `stdio_cwd`（`main.rs:107-111, 295-317`）会静默将 `cwd` 覆写回 `workspace`。
5. **JobControl 超时误分类与未经测试的生产矩阵：**
   - 挂载 `JobControl` 时（`CoreHandle` 中始终为真），`ShellTool::execute`（`crates/aox-tools-builtin/src/lib.rs:1579-1603`）会将超时的前台命令提升为后台作业并返回 `is_error: false`（`"command is still running as background job ..."`），而不是超时；在 `JobStatus::Failed` 且 `exit_code: None`（`1630-1631`）时忽略 `waited.detail`；在 `job_control == None`（`1647-1653`）时，`tokio::process::Command` 省略 `CREATE_NO_WINDOW`。
   - `crates/aox-sandbox-win/tests/shell.rs:18-20` **在没有** `JobControl` 的情况下测试 `ShellTool`，而 `crates/aox-tools-builtin/src/job_tests.rs:97-98` 使用 `FakeJobs` + `DangerFullAccess`——导致 `JobService + WindowsSandbox` 组合在 CI 中从未被测试。

#### CC 与 DSH 对比
- **DSH（`packages/shell/pwsh-local/src/resolve.ts:21-79`、`index.ts:31-38`）：** 优先解析 PowerShell 7（`pwsh.exe`），之后回退到 Windows PowerShell 5.1，从而启用 `&&`/`||`，并在 PowerShell 上显式省略 `TERM=dumb`。
- **DSH（`packages/sandbox/sandbox-windows-acl/src/{acl.ts,runner.ts,path-boundary.ts}`）：** 从外部沙箱根显式传入 `--temp`，用 `withPathLock`（`LockFileEx`）串行化 ACL 编辑，在关闭即杀的 Job Object 内使用 `stdio: 'inherit'`（无缓冲），并在 `shell-env` 中仅过滤 `DSH_*` 环境变量。
- **CC（`src/utils/sandbox/sandbox-adapter.ts:491-547`）：** 沙箱化取决于平台支持 + 显式启用（`isSandboxingEnabled()`），而不是对未配置的 Windows 会话强制套用不透明的受限令牌包装器。

---

### 3.2 权限模式设置不生效

#### 完整执行链路
`TUI /permissions`（`crates/aox-tui/src/app.rs:3095-3106, 3487-3518, 3580-3600`）-> `UiController::update_setting_with_bypass_ack` -> `CoreHandle::update_setting_with_bypass_ack`（`crates/aox-api/src/lib.rs:5416-5434`）-> `CoreHandle::try_set_permission_mode_acknowledged`（`lib.rs:6841-6863`）-> `CoreHandle::apply_permission_mode`（`lib.rs:6878-6912`）-> `Command::SetPermissionMode` -> `core_loop`（`lib.rs:8573-8582, 9326-9370`）-> `Agent::prepare_tool_pending`（`crates/aox-agent/src/lib.rs:5175-5271`）-> `PolicyEngine::evaluate` / `decide`（`crates/aox-policy/src/engine.rs:226-569`）-> `Agent::authorize_tool`（`crates/aox-agent/src/lib.rs:5283-5445`）-> `CoreEvent::Conversation(pending_approval)` -> TUI 提示（`app.rs:2496-2506, 5165-5189`）。

#### 根因

1. **`PolicyEngine::decide` 在 `Allow`、`AcceptEdits` 与 `Auto` 之前对 `SafetyVerdict::Ask` 短路：**
   - `default_permission_mode()` 为 `PermissionMode::Auto`（`crates/aox-config/src/lib.rs:1369-1371`）。
   - `ShellPolicy::check_with_roots`（`crates/aox-policy/src/shell.rs:6, 55-74, 145-148`）**仅**对 8 个裸 POSIX 命令（`ls`、`pwd`、`cat`、`head`、`tail`、`wc`、`rg`、`grep`）返回 `SafetyVerdict::Allow`，前提是没有环境变量前缀、没有 `$`/反引号、也没有复合运算符（`&&`、`||`、`;`、`|`、`>`、`<`、`\n`）。每个真实命令（`cargo`、`git`、`pwsh`、`Get-Content` 等）以及工作区外的每个路径（`path.rs:115`）都返回 `SafetyVerdict::Ask(...)`。
   - 在 `PolicyEngine::decide`（`crates/aox-policy/src/engine.rs:364-374`）中：
     ```rust
     SafetyVerdict::Ask(reason) => {
         if mode != PermissionMode::BypassPermissions {
             return self.finalize_decision(PermissionDecision::ask(reason.clone()), "safety", ...);
         }
     }
     ```
   - 这会在 `AcceptEdits`（`engine.rs:415`）**之前**、`Allow` 规则（`engine.rs:425`）**之前**以及 `PermissionMode::Auto`（`engine.rs:440`）**之前**返回。因此：
     - 在 **`Auto`** 下，任何真实 shell 命令都**永远不会到达** `auto_decision()`。即使到达（`engine.rs:480-521`），`RiskClassifier`（`crates/aox-policy/src/classifier.rs:151-153`）也会为每个非平凡命令发出 `"shell.requires_approval"`，而 `auto_needs_review()`（`engine.rs:554`）会将其强制拉回 `Ask`。
     - 在 **`Default`**、**`Auto`**、**`AcceptEdits`** 与 **`DontAsk`** 下，针对 `shell` 与工作区外路径的**所有 `Allow` 规则都是死代码**——包括 `permissions.allow`、`tools.allow`、`SkillTurn` 规则，以及在 `aox-agent/src/lib.rs:5483-5520` 添加的 **"Always Allow"（`AllowedAlways`）会话规则**。
     - 在 **`DontAsk`** 下，被 `Allow` 规则命中的 shell 命令会被 `finalize()`（`engine.rs:187-194`）变成 **`Deny`**。
     - 现有测试未发现该问题，因为 `engine.rs:1000` 注入了 `.with_safety(SafetyVerdict::Allow)`，且 `tests/policy.rs:113, 743` 测试的是 `"mytool"` 与工作区内 `write_file`，而非 `"shell"`。

2. **`BypassPermissions` 静默降级与跨重启/恢复不持久：**
   - `CoreSettings::from_config`（`crates/aox-api/src/lib.rs:907-926`）会静默将 `PermissionMode::BypassPermissions` 降级为 `PermissionMode::Default`，除非 `[permissions.bypass] acknowledged = true` 或 `AOX_ALLOW_BYPASS=1|true|yes|on`（`aox-config/src/lib.rs:1065-1073`）。`aox-config/src/options.rs:38-154` 与 `UserSettingsPatch`（`aox-config/src/lib.rs:1563-1580`）都未暴露 `permissions.bypass.acknowledged`，且 `PermissionMode`（`aox-types/src/decision.rs:6-17`）使用 `snake_case`，不接受 camelCase 的 `bypassPermissions`（尽管 `docs/managed-policy.md:34` 如此记载）。
   - `CoreHandle::set_permission_mode`（`aox-api/src/lib.rs:6830-6838`）以 `let _ = ...` 静默丢弃 `try_set_permission_mode_acknowledged(mode, false)` 返回的错误。
   - 在 TUI `/settings` 或 `/permissions` 中确认 `bypass_permissions`（`app.rs:3498-3513`）会调用 `CoreHandle::update_setting_with_bypass_ack`（`aox-api/src/lib.rs:5416-5433`），后者只设置内存中的 `AtomicBool`（`lib.rs:6854`）并向会话日志追加 `PermissionModeChanged`，**而不写入 `user_config_path`**。重启或会话恢复时（`aox-api/src/lib.rs:4908-4932`），`settings.bypass_acknowledged` 为 `false`，于是 `CoreHandle::start_with_providers` 会静默将 `recorded_mode` 覆写回 **`PermissionMode::Default`**。

3. **即使 `BypassPermissions` 已激活也无法绕过的门禁：**
   - `SafetyVerdict::AskProtected`（`engine.rs:355-363`、`path.rs:95-104`、`shell.rs:99-101`）在 `BypassPermissions` 下仍会提示（在 `DontAsk` 下则拒绝），针对的是触及 `.git`、`.aox`、`.vscode`、`.idea`、`.gitconfig`、`settings.json`、`aox-policy.toml` 等的**读取**操作（`read_file`、`list_dir`、`glob`、`grep`、`ls`/`cat`/`rg`/`grep`）。
   - 内容作用域的 `Ask` 规则（`engine.rs:328-342`）缺少 `tool_ask`（`285`）上已有的 `mode != PermissionMode::BypassPermissions || rule.source == PermissionRuleSource::Policy` 检查，导致普通用户规则可以覆盖 `BypassPermissions`。
   - `self_check` 的 `Ask`（`engine.rs:306-314`）、`requires_interaction`（`engine.rs:318-326`）以及 `PreToolUse` 钩子的 `Ask`（`aox-agent/src/lib.rs:5259-5270`）同样会覆盖 `BypassPermissions`。

4. **TUI 与 SDK 权限用户体验缺口：**
   - `App::plan_command`（`crates/aox-tui/src/app.rs:3145-3158`）与 `aox-sdk/src/server.rs:1821-1841` 调用 `core.set_permission_mode(PermissionMode::Plan)` 时忽略受管策略的拒绝，并乐观地将 UI/SDK 状态改为 `"plan"`。
   - `Shift+Tab`（`KeyCode::BackTab` -> `Action::TabPrev`，`keymap.rs:208`）在 composer 中是空操作；`/permissions` 忽略内联模式参数（`app.rs:3095-3106`）；`apply_setting_with_bypass_ack` 打印误导性的仅重启生效文案（`settings-saved`），且不会主动同步 `diagnostics.permission_mode`（`app.rs:3591-3595`）。

#### CC 与 DSH 对比
- **CC（`src/utils/permissions/permissions.ts:473-680, 1157-1318`）：** 先评估工具级 `deny`/`ask`，再评估内容 `allow` 规则与 `bypassPermissions`（`shouldBypassPermissions`，仅受受保护路径上的写入/编辑安全检查约束），并将 `auto` shell 命令交给 AI 分类器（`yoloClassifier`），而不是把每个非平凡命令都弹给人来审批。
- **DSH（`packages/interaction/permission-presets/src/index.ts:84-95`）：** 干净地解耦 `sandbox` + `approval` 预设（`auto` -> `sandbox: 'danger-full-access', approval: 'ask'`），并将预设/模式状态持久化在会话日志中，没有静默降级陷阱。

---

### 3.3 会话在运行中途自动停止

#### 完整执行链路
`TUI 提交` -> `CoreHandle` inbox -> `core_loop`（`crates/aox-api/src/lib.rs:8148-8700`）-> `Agent::run_turn_with_events` -> `run_turn_body`（`crates/aox-agent/src/lib.rs:2387-3747`）-> `collect_turn_stream` / `collect_with_retry`（`agent/src/lib.rs:4730-5034`）-> `OpenAiAdapter`（`crates/aox-llm-openai/src/lib.rs`）/ `AnthropicAdapter`（`crates/aox-llm-anthropic/src/lib.rs`）-> `aox_llm::collect_stream`（`crates/aox-llm/src/collect.rs`）-> `compact_context`（`agent/src/lib.rs:3860-3960`）-> `TurnEnd` -> `CoreEvent::Conversation`（`aox-tui/src/app.rs:2493, 5249-5273`）。

#### 运行中终止与中止机制

1. **`max_steps = 8` 硬上限且禁止 `0`（严重）：**
   - `default_max_steps()`（`crates/aox-config/src/lib.rs:1324-1326`）与 `AgentConfig::default().max_steps`（`crates/aox-agent/src/lib.rs:453`）硬编码为 **`8`**，且 `AgentOptionsInner::apply`（`agent/src/lib.rs:273-276`）拒绝 `0`（`1..=10_000`），并由 `tests/loop.rs:3822-3838` 锁定。
   - 非进展性的恢复/控制步骤——上下文塌缩（`2912`）、压缩（`2959`）、媒体卸载（`2888`）、`Stop` 钩子续跑（`3254`）以及 `token_budget` 续跑（`3288`）——都从同一个 8 步预算中扣除，之后 `run_turn_body` 以 `TurnEndReason::MaxSteps` 中止（`2578, 3734`）。
   - `core_loop`（`crates/aox-api/src/lib.rs:8682-8698`）将 `MaxSteps` 视为 `Ok`，以 `"ok": true` 关闭 `turn_span`，将其从 `metrics.rs:191-200` 的 `turns_failed` 中略去，并调用 `goal.disarm()`（`8678`）。子代理也会经 `config.max_steps.min(step_limit)` 被钳制（`crates/aox-api/src/subagents.rs:590-594`）。

2. **过早的 SSE EOF 与提供方 `finish_reason` 被归类为 `Fatal`（高）：**
   - `collect_with_retry`（`crates/aox-agent/src/lib.rs:5000-5002`）**仅**重试 `ApiErrorClass::Retryable`。
   - 然而 `OpenAiAdapter::stream`（`crates/aox-llm-openai/src/lib.rs:308-314`）与 `AnthropicAdapter::stream`（`crates/aox-llm-anthropic/src/lib.rs:750-756`）在 `[DONE]`/`message_stop` 之前遇到过早 SSE EOF 时会产出 `ApiErrorClass::Fatal`（`ErrorCode::StreamClosed`），遮蔽了 `aox_llm::finalize_collected`（`crates/aox-llm/src/collect.rs:127-137`，它将 `!saw_finish` 标记为 `Retryable` 的 `UnterminatedStream`）。
   - 两个适配器还把空/截断 SSE 帧上的 `serde_json::from_str(&event.data)` 错误归类为 `Fatal`（`MalformedResponse`）（`openai:145, 168-178`；`anthropic:721, 734-740`），且 `OpenAiAdapter::finish_reason`（`openai:300-302, 766-782`）将 `""` 或提供方特有的停止原因（`"insufficient_system_resource"`、`"network_error"`、`"pause_turn"`）视为 `Fatal`。

3. **轮次作用域的压缩/塌缩闩锁、仅剪枝锁死与小窗口饱和（高）：**
   - `compaction_succeeded`（`aox-agent/src/lib.rs:2547`）与 `collapsed`（`2555`）每轮初始化一次，在 `step = step.next()` 时**从不重置**。一次成功的塌缩或压缩之后，该轮后续所有步骤都被永久锁死，无法再塌缩或压缩（`2647, 2686-2690, 2895-2957`），最终触发 `TurnEndReason::Blocked` 或 `ContextWindowExceeded`。
   - 更糟的是，如果 `prune_tool_results` 缩短了某个结果（`outcome.pruned = true`），而 token 数仍 `>= trigger_tokens` 且 `plan_compaction` 返回 `None`（`aox-compact/src/plan.rs:30-36`），`compact_context`（`agent/src/lib.rs:3922-3952`）会返回 `changed() == true` -> 置 `compaction_succeeded = true` -> 立即触发 `is_blocking`（`2722-2740`）并以 `TurnEndReason::Blocked` 中止。
   - 在 `aox-compact/src/policy.rs:36-45` 中，`trigger_tokens = context_window.saturating_sub(max_output_tokens.min(20_000)).saturating_sub(13_000)` 对任何 `context_window <= 21_192`（8,192 预留）或 `<= 33_000`（20,000 预留）都会饱和为 **`0`**，造成第 1 轮即失败，耗尽 `MAX_CONSECUTIVE_FAILURES = 3` 后永久关闭自动压缩。

4. **不可恢复的 `compact_context(...).await?` 传播（高）：**
   - 在 `crates/aox-agent/src/lib.rs:2941-2952` 中，反应式压缩执行 `let outcome = self.compact_context(...).await?;`。任何摘要流错误、超时或写入错误都会经 `?` 直接冒出 `run_turn_body`，跳过 `TurnEnd` 记录，并通过 `CoreEvent::Error` 中止该轮（`aox-api/src/lib.rs:8686-8698`）。

5. **`FinishReason::Length` 的步骤框架与非对称 `max_steps` 边界（中）：**
   - `EscalateOutput` 与 `ResumeOutput`（`aox-agent/src/lib.rs:3124-3167`）执行 `continue;` 时没有调用 `step_end()` 或 `step.next()`，在会话日志中留下未闭合的重复 `StepStart { turn, step }`。`output_escalated` 与 `output_resumes`（`2552-2553`）每轮共用一个上限，而不是按步骤重置；且 `AgentConfig::default().max_output_tokens_explicit = true`（`457`）使直接使用 `AgentConfig::default()` 的调用方无法启用 `EscalateOutput`。
   - 当 `step.get() == max_steps` 时，无工具路径检查 `step.get() < max_steps`（`3212, 3251, 3287`），把待处理的 steer、`Stop` 钩子 `Deny` 与 `token_budget` 续跑当作 `TurnEndReason::Completed` 丢弃，而不是继续执行或报告 `MaxSteps`；同时工具调用路径（`3734-3744`）在排空 `step_inbox` 之前就返回 `MaxSteps`。

6. **Anthropic 与 OpenAI 提供方特有的运行中崩溃（高）：**
   - **Anthropic（`aox-llm-anthropic`、`aox-llm`）：**
     - 将 `"pause_turn"` 映射为 `FinishReason::Stop`（`anthropic/src/lib.rs:597-599`），过早终止暂停的服务端轮次。
     - 在 `"redacted_thinking"` 与服务端工具块（`"server_tool_use"`、`"web_search_tool_result"`）上令 `content_block_start` 以 `Fatal` 的 `UnsupportedContent` 失败（`476-482`）。
     - 在 `aox_llm::Assembler::push`（`aox-llm/src/lib.rs:291-296`）中，对多分块 `ReasoningSignatureDelta` 覆写而不是追加 `partial.reasoning_signature`，导致下一步/下一轮出现 HTTP 400（`Invalid signature in thinking block`）。
     - 启用 `thinking` 时丢弃未签名的 `ContentBlock::Reasoning`（`anthropic:996-1004`），在混合/回退历史中导致 HTTP 400（`Expected thinking or redacted_thinking, but found tool_use`）；对 `ttl_1h`/`global_scope` 省略 `CachePolicy` beta 头；并将 OAuth 刷新的 429/5xx 错误标记为 `Fatal` 的 `Auth`（`oauth.rs:164-179, 233-239`）。
   - **OpenAI / DeepSeek（`aox-llm-openai`）：**
     - 从 assistant 历史中丢弃 `ContentBlock::Reasoning`（`openai:535` 处的 `_ => {}`），使多步 `deepseek-reasoner` 工具轮次在第 2 步以 HTTP 400 `Fatal` 失败。
     - 零参数工具调用保留 `arguments: ""`（`openai:282-296, 378-398`、`aox-llm:414`），使 `aox-agent/src/lib.rs:5097` 中的 `serde_json::from_str("")` 以 `InvalidArguments` 失败。
     - 无条件发送 `"max_tokens"` 与 `"stream_options": {"include_usage": true}`（`openai:442-445`），在 `o1`/`o3`/`o4`/`gpt-5` 及部分 OpenAI 兼容网关上导致 HTTP 400 `Fatal`。
     - 过早的 `StreamChunk::BlockEnd` 与 `finish_reason: "length"` 截断发生竞态（`openai:282-296`、`aox-agent:4816-4832`），对已取消的调用记录 `ToolOutcomeUnknown`。

7. **空闲超时、总请求超时与 TUI 取消后自动提交（中-高）：**
   - `idle_timeout` 默认 `90s`（`aox-config/src/lib.rs:1353-1355`、`aox-agent/src/lib.rs:461`），而 `eventsource()` 会丢弃 `: keep-alive` SSE 注释且不发出 `StreamChunk::Heartbeat`。此外，`reqwest::ClientBuilder::timeout()`（`openai:93-95`、`anthropic:210-212`）限制的是**整个流生命周期**，而不是每次分块读取。
   - `App::cancel_turn`（`crates/aox-tui/src/app.rs:4784-4788`）既不清空 `later_queue`，也不匹配 `UiIntent::CancelTurn` 的 `keep_inbox = true`（`aox-ui/src/controller.rs:327`），导致 `Status(Idle)` 时的 `flush_later()`（`app.rs:2556-2561`）在取消后立即自动提交排队的 `Later` 提示。

#### CC 与 DSH 对比
- **CC（`src/query.ts:521-526, 1161, 1184-1255, 1701-1719`）：** `maxTurns` 默认 `undefined`（无界）；`hasAttemptedReactiveCompact` 与 `maxOutputTokensRecoveryCount` 在每次 `next_turn` 步骤转换时重置；`reactive_compact_retry` 可恢复而不中止循环。
- **DSH（`packages/core/agent-loop/src/agent.ts`、`packages/llm/llm-pi-ai/src/stream.ts:60-66`、`llm/src/error.ts:48, 62`、`llm-deepseek/src/{sse.ts,translate.ts}`）：** 没有 `maxSteps` 上限，将 `STREAM_CLOSED` / `MALFORMED_RESPONSE` 标记为可重试（`'TRANSPORT'`），在 SSE 注释上发送活动脉冲（`onComment: activity`），并追加多分块的 reasoning 签名。

---

### 3.4 子代理的实际可用性低

#### 完整执行链路
父 `TaskTool::execute`（`crates/aox-subagent/src/lib.rs:1284-1435`）-> `InProcessSubagentProvider::start` -> `LocalChildFactory::create_child` / `build_child`（`crates/aox-api/src/subagents.rs:435-732`）-> `Agent::run_turn`（当 `team` 为 `Some` 时带 `TeamApprovalGate`，`crates/aox-api/src/team_gate.rs:27-61`）-> `TeamHandle` -> `CoreTeamWake`（`crates/aox-api/src/lib.rs:3621-3640`）。

#### 可用性与架构缺陷

1. **全部 5 个子代理工具被排除在 `DEFAULT_ALLOWED_TOOLS` 与 `RiskClassifier` 之外（严重）：**
   - `DEFAULT_ALLOWED_TOOLS`（`crates/aox-api/src/lib.rs:1529-1549`）省略了 `task`、`list_agents`、`wait_agent`、`interrupt_agent` 与 `send_message`。
   - `RiskClassifier::classify`（`crates/aox-policy/src/classifier.rs:76-181`）将全部 5 个映射为 `"tool.unknown"`（权重 `50`，`RiskCategory::Unknown`），于是 `auto_needs_review` 在 `Auto` 下强制 `Ask`、`Default` 下提示、`DontAsk` 下拒绝。在 `LocalChildFactory::build_child`（`subagents.rs:529-540`）中，即使是被授权的子代理也只拿到 `"task"`，而不是其余 4 个子代理工具或 `"team"`。

2. **子代理审批与提问门禁损坏（120 秒死锁 / `ApprovalUnavailable` / 深度 ≥ 2 失败）（严重）：**
   - 当 `self.team` 为 `None` 时：`build_child` 既未设置 `approval_gate` 也未设置 `approval`（`subagents.rs:674-685`），任何 `Ask` 工具都会立即以 `ErrorCode::ApprovalUnavailable` 失败（`aox-agent/src/lib.rs:5430-5436`）。
   - 当 `self.team` 为 `Some` 时：`TeamApprovalGate::request`（`team_gate.rs:27-61`）向 `"parent"` 投递 `TeamMessageKind::PermissionRequest`，并以 100ms 间隔轮询 `self.team.permission_decision`，持续 **120 秒**。
     - `CoreTeamWake::wake`（`aox-api/src/lib.rs:3625-3639`）只向父级 inbox 推送一条纯文本 `UserMessage` 通知（`Command::Notice`）——**它从不在 `ApprovalProjection`/TUI 中创建 `pending_approval` 提示**。
     - 在默认的 `task(wait=true)`（`aox-subagent/src/lib.rs:1361, 1396`）下，父级 `core_loop` 阻塞在 `TaskTool::execute`（`aox-api/src/lib.rs:8489-8616`）内部，因此 `Command::Notice` 滞留于 `notices: VecDeque<Message>` 直到下一轮（`8237`），必然形成 **120 秒死锁**，随后以 `ApprovalOutcome::Rejected` 结束。
     - 在 `task(wait=false)` 下，`TeamHandle::request_permission`（`aox-team/src/lib.rs:822-846`）从不调用 `self.wake_target("parent")`，无法唤醒空闲的父级。
     - 深度 2+ 的审批会失败，因为 `request_permission` 硬编码 `"parent"`（`835`），而 `answer_permission`（`867-871`）要求 `request.to == responder`（深度 1 子代理的 `owner` 是其 UUID）。
   - `build_child` 从不挂载 `.with_question_gate`，但 `register_read_only_builtins`（`aox-tools-builtin/src/lib.rs:1903`）注册了 `ExitPlanModeTool`（只要 `PermissionMode::Plan` 即激活），会以 `QuestionUnavailable` 失败。

3. **子代理 `Agent::inbox()` 未被排空（`ChildTeamWake` 与嵌套后台通知失效）（严重）：**
   - `LocalChildFactory::build_child`（`subagents.rs:679-703`）将 `ChildTeamWake` 与嵌套 `InProcessSubagentProvider` 连接到 `agent.inbox()`。
   - `run_child`（`aox-subagent/src/lib.rs:935-944`）执行一次 `agent.run_turn_with_abort_reason(...)` 后即退出；`Agent::run_turn_body` 只排空 `self.step_inbox`（`aox-agent/src/lib.rs:2437, 2614`），从不排空 `agent.inbox()`。因此发给子代理的 `team(action="send")` 消息与嵌套 `wait=false` 的 `<task-notification>` 消息永远不会被该子代理看到。
   - `ChildTeamWake` 以 UUID 为键，而子代理以人类可读的 `name` 寻址，且退出时从不调用 `unregister_wake`，在 `TeamHandle.wakes` 中泄漏 `Weak` 条目。

4. **全部 4 个内置预设均为只读，且 `coordinator` 开箱即坏（严重）：**
   - `builtin_presets()`（`crates/aox-subagent/src/presets.rs:241-329`）提供 `explore`、`review`、`plan` 与 `coordinator`——**四个全部**设置 `workspace_write: false` 与 `shell_prefixes: []`（没有类似 CC `general-purpose` 的内置读写 worker）。
   - `coordinator` 甚至无法开箱委派，因为 `DEFAULT_MAX_DEPTH = 1`（`aox-subagent/src/lib.rs:42`）使 `build_child`（`subagents.rs:490`）中的 `child_depth < effective_max_depth`（`1 < 1`）为假，从而剥夺 `task`。即使 `max_depth >= 2`，`coordinator` 得到的也是 UUID owner 而非 `"parent"`，因此 `TeamHandle::reassign`（`aox-team/src/lib.rs:591`）与 `answer_permission` 都会拒绝它。
   - 自定义 `.aox/agents/*.md` 预设若列出 `tools: [read_file, edit_file, shell]`，除非同时设置 `workspace_write: true` 与 `shell_prefixes: [...]`，否则 `edit_file` 与 `shell` 会被静默丢弃（`subagents.rs:455-525`）。

5. **执行限制、能力缺失、引导与恢复缺陷（高）：**
   - **8 步钳制与输出丢弃：** `DEFAULT_CHILD_STEPS = 8`、`MAX_PRESET_STEPS = 32`（`presets.rs:18-19`），并由 `config.max_steps.min(step_limit)` 钳制（`subagents.rs:590-594`）。当子代理触发 `MaxSteps`/`MaxTokens` 时，`TaskTool::execute`（`aox-subagent/src/lib.rs:1420-1426`）**丢弃 `result.output`** 并返回 `ErrorCode::SubagentLimit`；异步的 `record.output` 与 `notification_message` 在 `MAX_RESULT_CHARS = 8_000` 处截断（`46, 741, 1106`）。
   - **能力缺失：** 没有 `isolation: "worktree"`（并行写入者共享活动工作树；`TeamTask.write_scopes` 仅为建议性）；`TaskTool` 没有 `model` 或 `cwd` 参数（`build_child` 用 `parent.cwd` 而非 `header.cwd` 作为工作区根）；没有 `job_control`、`goal_control`、`schedule_control`、`attachment_sink`、`tool_progress` 或 `memory`，且 `SessionOrigin::Subagent` 的 `records_changes` 为 `false`；`register_read_only_builtins` 省略了 `WebFetchTool`、`WebSearchTool` 与 `AskUserTool`。
   - **引导与过期规则：** `SendMessageTool`（`tools.rs:294-300`）与 `continue_inner`（`lib.rs:780-787`）拒绝运行中的子代理；`fork = true` 丢弃 `name`；`LocalChildFactory` 在会话打开时冻结 `rules` 与 `bootstrap`。
   - **通知碰撞、进度丢失与轮询：** `notification_message`（`lib.rs:1123`）仅以 `child_id` 作为 `MessageId` 种子，在多次 `send_message` 恢复间发生碰撞，使 `notified.contains(&notice.id)`（`aox-api/src/lib.rs:4559`）在重启后跳过 `recovery_notice`；恢复会覆写 `TaskRecord`；`CoreSubagentObserver` 丢弃 `"progress"` 事件（`aox-api/src/lib.rs:3582-3584`）；`WaitAgentTool`（`tools.rs:131-162`）每 100ms 轮询 `tasks()`，忽略 `context.cancel`；`run_child` 没有超时。
   - **`AcpSubagentProvider` 与 TUI 缺口：** `acp_subagent.rs` 以无沙箱方式启动命令，仅通过 `credential_shaped` 做弱脱敏（泄露 `DATABASE_URL`、`AWS_*` 等），缺少 `max_active` 与 `shutdown_provider`，泄漏已完成的 `records`/`tasks`/`sessions`，自动批准/取消权限（`98-142`），发出无输出的通知，并让 `usage`/`tool_uses`/`recent_tools` 保持为空。TUI `/tasks`（`screens.rs:2236-2318`、`app.rs:4049-4080`）只支持 `Up`/`Down`/`s`（无法查看/引导/关闭/滚动，且 `recent_tools` 从不渲染）。

#### CC 与 DSH 对比
- **CC（`src/tools/AgentTool/builtInAgents.ts:45-48`、`generalPurposeAgent.ts:25-34`、`AgentTool.tsx:214-230`、`forkSubagent.ts`）：** 内置 `GENERAL_PURPOSE_AGENT`（`tools: ['*']`）、`200` 步默认值、git `isolation: "worktree"`、上下文分叉以及实时队友引导/检查（`CoordinatorAgentStatus`）。
- **DSH（`packages/subagent/subagent/src/child-agent.ts:171-285`）：** 委派时设置 `approvalPolicy = 'never'` 并携带 `SUBAGENT_DELEGATION_CONTEXT`（避免 120 秒父级死锁），持久继承 `permissionPreset`/`sandboxMode`，并支持向运行中子代理投递 `'steer'`。

---

## 4. 其他横切的安全、可靠性与协议缺陷

1. **项目信任与插件安全边界矛盾（`aox-config`、`aox-plugin`、`aox-api`、`aox-credentials`）：**
   - **严重（`aox-api/src/plugin_contrib.rs:171-197`、`aox-plugin/src/trust.rs`）：** 当 `trust_project == true` 时，`apply_scoped` 加载 `<workspace>/.aox/plugins/installed.json`，并将其启用插件的无沙箱 `hooks`、`lsp_servers` 与 `mcp_servers`（含 `sandbox: "off"`）合并进 `CoreSettings`——这与 `docs/p8-plugin-host.md:156-157` 及 `docs/p8-plugin-security.md:137-138` 矛盾，并在工作区受信任时授予克隆仓库任意代码执行能力。
   - **严重（`aox-config/src/lib.rs:2093-2276`）：** `reject_project_widening` 阻止了 `hooks`、`lsp`、`subagent.acp` 与 `plugins.market_index`，**但**仍允许受信任的 `.aox/config.toml` 设置 `[permissions.bypass] acknowledged = true`、`[permissions.auto] enabled = false`、`[ui] approval_arming_ms = 0`、`[mcp] default_sandbox = "off"`、`[mcp.sampling] mode = "allow"`、`[plugins]` 安全/信任标志（`market_strict = false`、`market_require_signature = false`、`market_allow_http = true`、`market_allow_private_urls = true`、`trusted_keys`、`allowed_publishers`）、`[web].*`、`[session] root` 与 `[agent] system_prompt`。它还在项目配置中保留 `${credential:...}`（`2495-2519`）。
   - **高（`aox-credentials/src/local.rs:62-76, 97-111, 132-133`、`lib.rs:442-447`）：** `LocalCredentialStore::default_local()` 在工作区信任检查之前读取 `<cwd>/.env`，并在 `OnceLock` 中全局缓存（`/cd` 后过期）；在 Unix 上，`read_document` 在验证 `0o600` 权限*之前*就把文件字节读入内存；非 Windows 存储为明文（`AOXCRED1`）。
   - **中（`aox-api/src/plugin_contrib.rs:371-375`、`aox-plugin/src/{market.rs,signature.rs,host.rs}`）：** `read_lsp` 检查 `contains("${{")` 而非 `"${"`；`Market::install_one` 在拉取/校验之前删除 `packages/<id>/<version>`，并先更新 `installed.json` 再更新 `market-state.json`；`validate_remote_url` 省略 DNS 解析（重绑定 SSRF）；`copy_dir` 检查 `is_symlink()` 而非 `FILE_ATTRIBUTE_REPARSE_POINT`；`canonical_version_bytes` 省略 `dependencies`/`user_config`；`server_config` 用 `user_config` 覆盖 `PATH`/`NODE_OPTIONS`。

2. **Hooks SSRF、stdin 死锁与不变量覆盖（`aox-hooks`、`aox-agent`）：**
   - `url_matches_allowlist`（`aox-hooks/src/lib.rs:809-837`）使用 `url.starts_with(pattern)`，使 `https://corp.example.com` 也能匹配 `https://corp.example.com.attacker.com`，且主机名模式缺少 scheme/端口检查。
   - `HttpHook.allow_private`（`70-75, 202-209, 858-865`）可由用户/flag 钩子控制且不受 `HookPolicy` 覆盖，绕过回环/元数据 IP（`169.254.169.254`）与 DNS 检查。
   - `execute_command`（`395-396, 574-593`）在进入计时代码环之前同步执行 `write_input`，当钩子不排空 stdin 且负载大于 OS 管道缓冲区时会死锁。
   - `PermissionRequest` 钩子（`aox-agent/src/lib.rs:5309-5428`）可返回 `allow` 以绕过 `SafetyVerdict::AskProtected` 与受管策略的 `ask` 规则，违反 `aox-hooks/src/lib.rs:3-4` 与 `docs/managed-policy.md:33-34`。

3. **MCP 协议、流式传输与密钥脱敏缺陷（`aox-mcp`、`aox-api`）：**
   - `CoreSamplingHandler::sample`（`aox-api/src/lib.rs:7712-7725`）传入 `provider: ""`，在 `RoutingAdapter`/`CatalogAdapter` 下必然失败（`ModelNotFound`）。
   - `McpManager::rebuild_tools`（`aox-mcp/src/manager.rs:1503-1529`）使用 `list_tools(...).await.unwrap_or_default()`，在瞬时失败时清空工具却仍报告 `Connected`。
   - `HttpTransport`（`aox-mcp/src/http.rs:211-230, 298-312, 420-498`）在 `run_connection` 内将 POST SSE 响应缓冲到 EOF，在 GET `sse_loop` 中永远固定初始 OAuth 令牌，且缺少 404 `SessionExpired` 自动重连。`OAuth`（`oauth.rs:324-395, 637-658, 858-866`）刷新时省略 step-up scopes，回调 `accept` 的流没有 socket 读超时，并在 `origin_of` 中剥离 issuer 路径。
   - `StdioTransport`（`transport.rs:211-240, 360-363`）在 `${credential:...}` 展开*之前*收集脱敏密钥（在 `stderr_tail()` 中泄露展开后的密钥），且 `send` 没有超时。

4. **命令、技能、工具、附件与 LSP（`aox-commands`、`aox-skills`、`aox-tools*`、`aox-attachment`、`aox-lsp`）：**
   - `aox-commands/src/lib.rs:885-893` 与 `aox-skills/src/lib.rs:780-785` 都会在 Windows CRLF（`\r\n`）下破坏 frontmatter 解析。`aox-tui` 忽略 `prompt.fork`，安装永久的 `Session` 规则而非 `SkillTurn` 规则（`aox-commands` 的 `allowed-tools`），而 `Builtin` 丢弃 `/model`、`/permissions`、`/compact` 的参数。
   - `aox-tools/src/file_state.rs:39-102` 允许在仅 1 行部分读取后整文件覆写；`GlobTool`（`aox-tools-builtin/src/lib.rs:1142-1172`）禁用 `.gitignore` 并在按 mtime 排序*之前*就截断到 100 个文件；`ReadFileTool` 不支持图片读取，并在 Tokio 线程上同步执行 `std::fs`；`validate_schema`（`aox-tools/src/schema.rs:7-105`）忽略 `minItems`/`maxItems` 与独立的 `additionalProperties: false`；`ToolSearchTool` 仅支持单子串查询。
   - `AttachmentStore::publish`（`aox-attachment/src/lib.rs:319-329`）在确定性的 `<sha256>.tmp` 路径上竞态；`ToolContext::attachment_sink` 未被任何内置工具使用。
   - `LspManager`（`aox-lsp/src/lib.rs:315-342`、`stdio.rs:204-238`）在单次 15 秒请求超时后就将语言服务器槽位永久废为 `Slot::Failed`，在槽位 `Mutex` 下串行化并发 `LspTool` 调用，无界保留 `opened` 文件字符串，丢弃 `stderr`，且仅支持 CC LSP 9 个操作中的 4 个。

5. **不安全代码（`aox-sandbox-win`）、持久化与生命周期（`aox-team`、`aox-schedule`、`aox-jobs`）以及 UI/协议（`aox-tui`、`aox-sdk`、`aox-acp`）：**
   - **`aox-sandbox-win`：** `token.rs:217, 273, 308` 将 `Vec<u8>`（`align=1`）转换为 8 字节对齐的 Win32 结构体（UB）；`token.rs:78-88, 278-285, 323-328` 与 `main.rs:118-171` 的错误路径泄漏句柄/SID。
   - **`aox-team`：** `BoardAccess::Drop` 在 `notify`/`wake_target` 已触发之后才暂存 `save_board` 错误；2 MiB 日志压缩使用非原子 `fs::write`，且 `save_board` 在 rename 之前删除 `team.json`；`MAX_MESSAGES = 256` 可能阻塞或逐出 `PermissionRequest`/`PermissionDecision`。
   - **`aox-schedule`：** `RRuleSpec` 在 20,000 个周期（每小时约 2.28 年）后停止，且追赶为二次复杂度；`TakeoverIfStale` 在 `try_lock_exclusive` 之后不可达；`fire()` 在锁释放间隙存在编辑/删除竞态。
   - **`aox-jobs`：** 被取消的 `JobOutputTool::wait` 留下 `waiters > 0`，抑制完成通知；无界 spill 日志与遗留的 `.meta.json`/`.log` 文件在超过 `MAX_SETTLED_JOBS = 32` 后仍泄漏。
   - **`aox-tui`、`aox-sdk`、`aox-acp`：** `pending_approval` 在连续审批时跳过选项/武装重置（`app.rs:2498`）；`ProviderEditKind` 在 `Esc` 后仍保持粘滞（`1471`）；`push_tool_card` 硬性限制 6 行并在 `diff.is_some()` 时隐藏输出（`screens.rs:932-945`）；模态框缺少 `HitRegion` 且选区穿透（`app.rs:1185`）；`render_plugins` 显示过期的 `diagnostics.mcp_servers`；`@mention` 每次击键都同步遍历文件系统；`aox-sdk`/`aox-acp` 先按 `workspace` 解析相对 `file`/`resource_link` 的包含关系，却按进程 CWD 执行 `std::fs::read(path)`，忽略 `CoreEvent::Stream(_)`，并缺少 `subagent.*`/`usage_update`/`config_option_update` 的对等实现。

---

## 5. 完整的逐 crate 审计矩阵（全部 38 个非 GUI crate）

**范围确认：** `crates/*` 中全部 **38 个非 GUI crate** 均列于下方（`7 + 6 + 5 + 5 + 6 + 9 = 38`）。`crates/aox-gui`（骨架 crate）与 `crates/aox-gui-tauri`（在根 `Cargo.toml` 中排除）被明确排除。

### 组 A：核心类型、会话、上下文与 Agent 循环（7 个 crate）

| Crate | 角色 | CC / DSH 对等与融合状态 | 具体发现（`file:line` / 符号） | 测试状态 |
| --- | --- | --- | --- | --- |
| `aox-types` | 共享 ID、消息、错误、脱敏、SSRF 辅助 | DSH 对等性强（`error_taxonomy!`、自动脱敏的 `AoxError`、类型化 ID、`MODEL_CATALOG`） | `PermissionMode`（`decision.rs:6-17`）使用 `snake_case` 且无 camelCase 别名（`bypassPermissions`）；`StreamClosed` 与 `UnterminatedStream` 的拆分（`error.rs`）导致适配器重试行为分歧。 | **通过**（`24/0/0`：lib `17`，`contracts` `7`） |
| `aox-session` | 仅追加事件模式、界面折叠、投影 | DSH 融合强（`SurfaceCache`、`RequestAssembler`、`normalize_for_request`、10 个类型化投影） | `derive.rs`/`store.rs` 不拒绝 `Length` 恢复期间发出的重复未闭合 `(turn, step)` `StepStart` 条目。 | **通过**（`72/0/0`：lib `18`，7 个套件 `54`） |
| `aox-session-jsonl` | JSONL 持久化、锁定、恢复、迁移、`SessionQuery` | DSH 对等性强（撕裂尾部截断、崩溃恢复、fork 收尾、v0→v5 迁移） | 设置 `text`/`tool`/`errors_only` 时，`SessionQuery`（`lib.rs:640-720+`）线性解析完整事件日志；`SessionIndex::load` 使用未加锁的 `.tmp` rename（建议性）。 | **通过**（`73/0/1`：lib `18`，`store` `51`，`faults` `4/0/1`） |
| `aox-prompt` | 系统提示构建器、`ContextRegistry`、工具历史 | 干净的 CC+DSH 融合（`CacheScope` 拆分、panic/超时隔离的 `ContextProvider`、标签转义） | 仅单次 `cache_boundary` 拆分，而非 CC 的按块/多 TTL 断点。 | **通过**（`29/0/0`：lib `29`） |
| `aox-compact` | 上下文估算、microcompact、压缩规划 | 部分 CC+DSH 融合（剪枝前字节一致的摘要前缀、API 轮次分组） | `trigger_tokens`（`policy.rs:36-45`）在 `<=21k–33k` 窗口饱和为 `0` -> `MAX_CONSECUTIVE_FAILURES = 3` 锁定；无 `snipCompact`/基于时间的 MC；单个巨型轮次时 `plan_compaction` 返回 `None`。 | **通过**（`21/0/0`：lib `13`，`compact` `8`） |
| `aox-memory` | 祖先 `AGENTS.md`、条件规则、3 层记忆、会话摘要 | 部分 CC 对等（规则/信任/压缩后清理干净；与 CC 的 LLM 回忆及异步会话记忆存在偏差） | 使用确定性 TF-IDF 回忆（`memory.rs`）与抽取式 `session_memory`（`session.rs`），而非 CC 的 LLM `findRelevantMemories`/分叉合成（未记录的语义偏差）。 | **通过**（`28/0/0`：lib `9`，3 个套件 `19`） |
| `aox-agent` | 核心 Agent 轮次循环、流式工具、重试、恢复、预算 | 核心 CC+DSH 融合在设计上很强，但被循环/闩锁缺陷削弱 | `max_steps = 8` 且禁止 `0`（`lib.rs:273, 453`）；`compaction_succeeded`/`collapsed` 轮次作用域闩锁与仅剪枝锁死（`2547, 2555, 3922`）；`compact_context(...).await?` 崩溃（`2941`）；`Length` 未闭合 `StepStart` 与轮次作用域恢复计数器（`3124-3167`）；非对称 `step.get() < max_steps`（`3212, 3734`）；`idle_timeout = 90s`（`461`）；`PermissionRequest` 覆盖 `AskProtected`/Policy `Ask`（`5309-5428`）；子代理 `records_changes = false`（`2430`）。 | **通过**（`119/0/0`：lib `32`，4 个套件 `87`） |

### 组 B：工具、沙箱、附件与 LSP（6 个 crate）

| Crate | 角色 | CC / DSH 对等与融合状态 | 具体发现（`file:line` / 符号） | 测试状态 |
| --- | --- | --- | --- | --- |
| `aox-tools` | 工具注册表、模式校验器、`FileState`、`ToolSearch`/`LoadTools` | 部分 CC 对等（存在延迟工具加载，搜索/模式/文件状态被收窄） | `FileState::record_read_window`（`file_state.rs:39-102`）允许部分读取后整文件 `write_file` 覆写且无界增长；`ToolSearchTool`（`search.rs:130-162`）仅支持单子串；`validate_schema`（`schema.rs:7-105`）忽略 `minItems`/`maxItems` 与独立 `additionalProperties: false`。 | **通过**（`30/0/0`：lib `9`，`tools` `21`） |
| `aox-tools-builtin` | 内置文件、搜索、shell、web、PDF、notebook、goal、job、schedule 工具 | 部分 CC/DSH 对等（工具集丰富，在 Windows 上受 `ShellTool` 严重影响） | `ShellTool`（`lib.rs:1428-1834`）硬编码 `powershell.exe`，转发工作区 `TEMP`/`TMP`，破坏退出码（`$LASTEXITCODE` 遮蔽 `$?`），注入 `TERM=dumb`，通过 32 键 `SAFE_ENV` 剥离工具链/代理环境变量，在 `JobControl` 下超时后静默转后台；`GlobTool`（`1142-1172`）忽略 `.gitignore` 且在 mtime 排序前截断；`ReadFileTool` 不支持图片且同步运行 `std::fs`；`register_read_only_builtins`（`1892-1904`）省略 `WebFetch`/`WebSearch`/`AskUser` 却保留 `ExitPlanMode`；`Notebook`/`Pdf`/`Web`/`EditFile`/`Goal` 缺陷。 | **通过**（`77/0/0`：lib `51`，`tools` `26`；Windows 上跳过 10 个 `#[cfg(unix)]`） |
| `aox-sandbox` | 跨平台沙箱抽象与 Windows 辅助启动器 | 部分 DSH 对等（Unix 有意 fail-closed `UnavailableSandbox`） | `ensure_install_outside_workspace`（`lib.rs:407, 557-578`）阻断 `cargo run` / `target/debug` 构建；`discover_helper`（`581-594`）接受空的 `AOX_SANDBOX_WIN`；`confine` 接受任意 `argv[0]` 而辅助器拒绝非 `powershell.exe`。 | **通过**（`20/0/0`：lib `10`，`sandbox` `10`；跳过 Unix 测试模块） |
| `aox-sandbox-win` | 经审计的 Win32 受限令牌与 ACL 沙箱运行器（唯一 `unsafe` crate） | DSH `sandbox-windows-acl` 对等不完整（缓冲、锁定与 `ps5.1` 缺口） | `create_temp`（`main.rs:342-370`）在工作区 `TEMP` 时退出 `127`；`spawn.rs:41-47` 拒绝 `pwsh.exe`；`read_all`（`134-164, 536-550`）将完整 stdout/stderr 缓冲在 RAM；`acl.rs` 缺少 `LockFileEx` 且误判 `INHERIT_ONLY_ACE`；`ReadOnly` 缺少可写临时目录；`child_cwd` 覆写 `--root` 路径；`token.rs:217, 273, 308` 非对齐指针转换 + 错误路径 SID/句柄泄漏。 | **通过**（`17/0/0`：bin `4`，`confine` `2`，`shell` `1`，`stdio` `10`） |
| `aox-attachment` | 内容寻址附件存储与图片规范化器 | 结构设计良好，并发/接线缺口 | `AttachmentStore::publish`（`lib.rs:319-329`）在非唯一 `<sha256>.tmp` 上竞态；alpha PNG 8 步降采样在 `>3.5MB` 时失败；严格的媒体类型相等；`ToolContext::attachment_sink` 未被内置工具使用。 | **通过**（`8/0/0`：`attachments` `8`） |
| `aox-lsp` | 多服务器 stdio LSP 管理器与 `LspTool` | 部分 CC 对等（4/9 操作，生命周期脆弱） | `LspManager::query`（`lib.rs:315-342`、`stdio.rs:204-238`）在第一次 15 秒超时后将槽位永久废为 `Slot::Failed`；`Mutex` 串行化并发 `LspTool` 调用；无界保留 `opened` 文件字符串；`stderr` 被置空；缺少 5 个 CC 操作与 `.deferred()`。 | **通过**（`11/0/0`：lib `8`，`stdio` `3`） |

### 组 C：策略、配置、凭据、钩子与命令（5 个 crate）

| Crate | 角色 | CC / DSH 对等与融合状态 | 具体发现（`file:line` / 符号） | 测试状态 |
| --- | --- | --- | --- | --- |
| `aox-policy` | 权限引擎、shell/路径安全、规则、风险分类器 | CC 对等已损坏（`SafetyVerdict::Ask` 排序破坏 `Auto`/`Allow`/`AcceptEdits`/`DontAsk`） | `SafetyVerdict::Ask`（`engine.rs:364-374`、`shell.rs:72-74`）在 `AcceptEdits`/`Allow`/`Auto` 之前短路；`AskProtected`（`355-363`）在 `Bypass` 下对读取提示；内容 `Ask`（`328-342`）对用户规则忽略 `Bypass`；`RiskClassifier`（`classifier.rs`）漏掉子代理工具并对非平凡 shell 标红；`remove_asks_covered_by`（`rules.rs:135`）删除宽泛 `Ask`；`dangerous_pattern` 去引号前绕过；`rg`/`grep` 跳过 `settings.json`；`Allow` 缺少 Windows 大小写折叠；`AutoState.fallback` 永不重置。 | **通过**（`38/0/0`：lib `11`，`classifier` `1`，`policy` `26`；跳过 4 个 Unix 测试） |
| `aox-config` | 多源 TOML 配置、受管策略、项目信任、profiles | 部分对等（多数关键缺口已关闭，仍有加宽漏洞） | `default_max_steps() = 8`（`lib.rs:1324`）；`reject_project_widening`（`2093-2276`）仍允许项目设置 `permissions.bypass.acknowledged`、`permissions.auto`、`ui.approval_arming_ms`、`mcp.default_sandbox`/`sampling`、`plugins.*` 安全键、`web.*`、`session.root`、`agent.system_prompt` 与 `${credential:...}`；`UserSettingsPatch`/`SETTINGS` 缺少 `bypass.acknowledged`；`CompactionSettings`/`UiSettings` 缺少 `deny_unknown_fields`；缺少 `/etc/aox/policy.toml`；省略 `#![forbid(unsafe_code)]`。 | **通过**（`43/0/0`：lib `1`，`catalog` `6`，`config` `28`，`credentials` `3`，`profiles` `5`） |
| `aox-credentials` | 密钥存储（Windows 上 DPAPI、本地文件、env、`.env`） | 部分 DSH 对等（DPAPI 在 Windows 上可用；`.env` 与 Unix 检查有缺陷） | `default_local()`（`local.rs:62-76`、`lib.rs:442-447`）在工作区信任之前加载 `<cwd>/.env` 并缓存于 `OnceLock`；Unix `read_document`（`132-133`）在检查 `0o600` 之前读取字节；非 Windows 为明文；`write_document` 非原子回退；`SecretString` 未清零。 | **通过**（`14/0/0`：lib `14`；跳过 3 个 Unix 块） |
| `aox-hooks` | Shell 与 HTTP 生命周期钩子引擎 + SSRF 检查 | 部分 CC 对等（核心事件齐全，SSRF/死锁/策略缺陷） | `url_matches_allowlist`（`lib.rs:809-837`）前缀混淆与 scheme 绕过；`HttpHook.allow_private`（`70-75, 858-865`）无 `HookPolicy` 即可绕过 SSRF；同步 `write_input`（`395-396`）在超时前死锁；超时泄漏子进程树；`spawn_async` 字节预算覆写；顺序钩子与 `updated_input` 被覆写；允许明文 HTTP。 | **通过**（`15/0/0`：lib `15`） |
| `aox-commands` | Builtin、提示、技能与 MCP 斜杠命令注册表/解析器 | 部分 CC 对等（CRLF、丢参数与 fork/技能规则缺口） | `split_frontmatter`（`lib.rs:885-893`）在 Windows `\r\n` 下失败；`Builtin`（`586-604`）丢弃 `/model`、`/permissions`、`/compact` 的参数；`Skill` 保留过期的 frontmatter 元数据；`CommandRegistry::push` 在别名冲突时丢弃；省略 `#![forbid(unsafe_code)]`。 | **通过**（`14/0/0`：lib `14`） |

### 组 D：子代理、团队、目标、调度与作业（5 个 crate）

| Crate | 角色 | CC / DSH 对等与融合状态 | 具体发现（`file:line` / 符号） | 测试状态 |
| --- | --- | --- | --- | --- |
| `aox-subagent` | 子代理 provider trait、进程内运行器、预设、工具 | 相比 CC/DSH 可用性严重退化（只读预设、死 inbox、限制） | 全部 4 个 `builtin_presets`（`presets.rs:241-329`）只读；`DEFAULT_MAX_DEPTH = 1`（`lib.rs:42`）破坏 `coordinator`；`DEFAULT_CHILD_STEPS = 8` / 最大 `32` 且在 `SubagentLimit` 时丢弃 `result.output`（`1420-1426`）；`run_child`（`935-944`）从不排空 `agent.inbox()`；恢复时 `MessageId` 碰撞（`1123`）；无 `worktree`、`model`/`cwd` 参数、引导（`tools.rs:294`）或超时；`WaitAgentTool` 100ms 轮询忽略 `cancel`；8k 非对称截断。 | **通过**（`26/0/0`：lib `12`，`provider` `14`） |
| `aox-team` | 团队任务板、文件范围检查、邮箱、权限中继 | DSH 对等中等（侧车存储、Drop/持久化与邮箱缺陷） | `BoardAccess::Drop`（`lib.rs:228-247`）在 `notify`/`wake_target` 之后才暂存 `save_board` 错误；非原子的 2 MiB 日志覆写与删后重命名 `team.json`（`1219-1256`）；`MAX_MESSAGES=256` 阻塞/逐出 `PermissionRequest`/`PermissionDecision`（`1081-1116`）；`request_permission` 不唤醒父级且硬编码 `"parent"`（`822-871`）；`reassign`/`complete` 阻塞 `coordinator`；`write_scopes` 仅为建议性。 | **通过**（`11/0/0`：lib `11`） |
| `aox-goal` | 目标状态机、折叠不变量、控制与投影 | **DSH 保真度高**（组 D 中最干净的融合） | 次要：`tools-builtin/src/goal.rs:296-298` 在日志追加前乐观修改 `GoalService`；`blocked` 上 3 轮下限（`453-464`）；`reason.code` 正则（`fold.rs:291-295`）允许前导数字/尾随 `-`。 | **通过**（`10/0/0`：`goal` `10`） |
| `aox-schedule` | Cron/RRULE/一次性调度器、锁文件与投递循环 | 部分 DSH 对等（`rrule`、过期锁与 `fire()` 竞态缺陷） | `RRuleSpec`（`rrule.rs:210-324`）在 20,000 个周期（每小时约 2.28 年）后停止 + 二次复杂度 `advance_occurrence`（`service.rs:917`）；`TakeoverIfStale`（`store.rs:167-184`）在活锁上不可达；`fire()`（`service.rs:785-890`）在锁释放间隙与 `edit`/`delete` 竞态；`run_now` 忽略 `firing` 并覆写 `pending_delivery`。 | **通过**（`28/0/0`：lib `14`，`schedule` `14`） |
| `aox-jobs` | 后台 shell 作业服务、输出环与磁盘溢出 | 部分 DSH 对等（wait/抑制与磁盘泄漏缺陷，无会话事件） | 被取消的 `JobOutputTool::wait` 泄漏阻塞 waiter 并抑制完成通知（`service.rs:503-544, 1157`）；无界溢出日志与超过 `MAX_SETTLED_JOBS = 32` 仍遗留的 `.meta.json`/`.log` 文件（`944-948, 1082-1084`）；`restore_spills` UTF-8/双尾损坏（`ring.rs:78-117`）；3 线程 + 20ms 轮询 + 裸 `taskkill`。 | **通过**（`12/0/0`：lib `2`，`jobs` `10`；跳过 4 个 Unix 块） |

### 组 E：LLM 适配器、MCP、技能与插件（6 个 crate）

| Crate | 角色 | CC / DSH 对等与融合状态 | 具体发现（`file:line` / 符号） | 测试状态 |
| --- | --- | --- | --- | --- |
| `aox-llm` | Provider 中立 trait、`Assembler`、`collect_stream`、错误 | 基础干净，但被签名覆写与下游适配器削弱 | `Assembler::push`（`lib.rs:291-296`）覆写而非追加 `ReasoningSignatureDelta`；`finalize_collected`（`collect.rs:116`）对 `EmptyResponse` 漏判 `Text { text: "" }`，且被适配器的 `StreamClosed` `Fatal` 错误绕过。 | **通过**（`13/0/0`：`stream` `13`） |
| `aox-llm-openai` | OpenAI / OpenAI 兼容 HTTP+SSE 适配器 | 在流式韧性与 DeepSeek/o 系列线上格式上 DSH 对等较弱 | `StreamClosed`（`308-314`）与无效 JSON/未知 `finish_reason`（`145, 766-782`）产出 `Fatal`；从历史中丢弃 `reasoning_content`（`535`）；空参数工具调用保持 `""`（`282-296`）；无条件 `max_tokens`/`stream_options`（`442-445`）；`reqwest` 总 `timeout()`（`93-95`）；忽略 SSE 注释（`Heartbeat`）；`529` -> `Server` 而非 `Overloaded`；无遥测接缝。 | **通过**（`17/0/0`：lib `1`，`stream` `16`） |
| `aox-llm-anthropic` | Anthropic Messages API + OAuth SSE 适配器 | 部分 CC/DSH 对等（thinking/流 EOF/OAuth 缺陷） | `StreamClosed`（`750-756`）与坏 JSON（`734-740`）产出 `Fatal`；`"pause_turn"` -> `FinishReason::Stop`（`597-599`）；将 `"redacted_thinking"` 与服务端工具视为 `Fatal` 拒绝（`476-482`）；thinking 启用时丢弃未签名 `Reasoning`（`996-1004`）；省略 `CachePolicy` beta 头；OAuth 429/5xx -> `Fatal`（`oauth.rs:164-179`）；`reqwest` 总 `timeout()`（`210-212`）。 | **通过**（`25/0/0`：lib `7`，`stream` `18`） |
| `aox-mcp` | MCP stdio/HTTP/WS 客户端、管理器、OAuth、sampling/elicitation | 协议面广，传输/OAuth/动态刷新缺陷 | `rebuild_tools`（`manager.rs:1503-1529`）的 `unwrap_or_default` 清空工具；`HttpTransport`（`http.rs:211-230, 298-312`）将 POST SSE 缓冲到 EOF，在 GET `sse_loop` 中固定 OAuth 令牌，缺少 404 重连；`oauth.rs` 缺少 step-up scopes、回调读超时与路径保留；`StdioTransport` 在展开前脱敏且 `send` 无超时；工具碰撞哈希依赖顺序；服务器请求 spawn 无界。 | **通过**（`59/0/0`：lib `19`，8 个套件 `40`；`third_party` Unix+ignored） |
| `aox-skills` | `SKILL.md` 发现、监视器、frontmatter、调用 | 部分 CC 对等（CRLF、符号链接与截断缺陷） | `split_frontmatter`（`lib.rs:780-785`）在 Windows `\r\n` 下失败；`collect_root`（`587`）忽略符号链接技能目录；`MAX_SKILLS`（`567-569`）按字母跨优先级截断；64 目录监视上限；仅单行 YAML。 | **通过**（`12/0/0`：lib `12`） |
| `aox-plugin` | 插件 v2 manifest、注册表、信任、市场、Ed25519 校验 | 全部 9 个 manifest 面现已接入 `aox-api`，但安全/原子性缺陷仍在 | `trust.rs` 在工作区受信时启用项目 `.aox/plugins/installed.json`（与文档矛盾）；`market.rs:353-464` 非原子 `install_one` 与 `installed.json`/`market-state.json` 顺序；`validate_remote_url`（`862`）DNS 重绑定 SSRF；`copy_dir` 忽略 Windows junction；`canonical_version_bytes` 省略 `dependencies`/`user_config`；`host.rs:163` 用 `user_config` 覆盖 `PATH`/`NODE_OPTIONS`。 | **通过**（`25/0/0`：`market` `9`，`plugin` `16`） |

### 组 F：运行时门面、UI、SDK、ACP 与基础设施（9 个 crate）

| Crate | 角色 | CC / DSH 对等与融合状态 | 具体发现（`file:line` / 符号） | 测试状态 |
| --- | --- | --- | --- | --- |
| `aox-api` | 中央运行时门面（`CoreHandle`、`RuntimeBuilder`、子代理、遥测） | DSH 遥测/投影核心强，但被静态接线与边界缺陷削弱 | 硬编码 `WorkspaceWrite`（`lib.rs:967`）；静默钳制 `BypassPermissions` 且不持久化 TUI ack（`907, 4915, 5416`）；`DEFAULT_ALLOWED_TOOLS` 省略子代理（`1529`）；`CoreTeamWake` 不暴露 `PermissionRequest`（`3625`）；`TeamApprovalGate` 120 秒死锁；`LocalChildFactory` 冻结 `rules`/`bootstrap` 并钳制 `max_steps`；`CoreSubagentObserver` 丢弃 `"progress"`；`AcpSubagentProvider` 无沙箱/无界；`apply_scoped` 自动加载项目插件；`read_lsp` `"${{"` 拼写错误；`CoreSamplingHandler` `provider: ""`（`7712`）；`reload_catalog` 过期 `runtime.plan`（`5629`）；`OtlpTelemetry` 丢弃错误、无 4 MB 上限、未 join；`core_loop` 将 `MaxSteps` 记为 `ok: true` 并解除目标武装（`8678, 8686`）；MCP 工具在启动时静态化。 | **失败 / 通过**（`--no-fail-fast` 下 `233/0/1`；`goals::a_model_created_goal_is_appended_by_the_agent` 在初始 `--workspace` 中偶发失败；`live` 忽略） |
| `aox-ui` | 前端无关的 UI 内核（`UiController`、surfaces、模型） | 融合不完整（与 `aox-tui` 脑裂） | 大部分 UI 模型（`DialogModel`、`TableModel`、`TabsModel`、`ComposerState`、`UiHost`、`FrontendRegistry`、`UiPreferences`、大部分 `UiIntent`）未被 `aox-tui` 使用；`UiIntent::CancelTurn` 传 `keep_inbox = true`（`controller.rs:327`），与 `aox-tui`/`aox-sdk` 矛盾。 | **通过**（`46/0/0`：lib `39`，`boundary` `2`，`controller` `5`） |
| `aox-tui` | Ratatui 终端 UI（`aox` 二进制、屏幕、键位映射、鼠标） | 界面覆盖丰富，存在具体的 UX/状态/模态/命令缺陷 | `cancel_turn` 遗留 `later_queue` -> `Idle` 时自动提交（`app.rs:4784, 2556`）；`/plan` 忽略策略拒绝（`3145`）；`pending_approval` 缺少 `approval.id` 检查（`2498`）；`ProviderEditKind` 在 `Esc` 后粘滞（`1471`）；忽略 `prompt.fork` 且 `allowed-tools` 授予 `Session` 规则；`push_tool_card` 6 行上限且在有 diff 时隐藏（`screens.rs:932`）；`render_info_panel` 跳过逻辑行（`3614`）；模态框缺少 `HitRegion` 且选区穿透（`app.rs:1185`）；`Surface::Help` 阻挡 composer；`render_plugins` 的 MCP 过期；`@mention` 同步 FS 遍历；`/tasks` 仅查看/停止；硬编码英文字符串。 | **通过**（`178/0/3`：lib `39`，8 个套件 `139`；3 个 `soak` 忽略） |
| `aox-adapter` | SDK/ACP 共享的 stdio RPC 帧、加载器与 MCP 钳制 | 干净的 DSH 适配器抽象 | 无重大独立缺陷；由 `aox-sdk` 与 `aox-acp` 共享。 | **通过**（`7/0/0`：lib `7`） |
| `aox-sdk` | 面向程序化嵌入的 JSON-RPC SDK 服务器 | 部分 DSH SDK 对等（路径、流式、命令与测试缺陷） | 相对 `"file"` 在 `workspace` 校验后按进程 CWD 读取（`server.rs:1634-1649`）；丢弃 `CoreEvent::Stream`（`665`）；省略 `subagent.started`/`finished` 与 `session/cancel`；`/plan` 乐观（`1831`）；`requested` 审批集合无界（`528`）；`d4_sdk_sessions_query_forwards_filters` 复用 `session_id()`（`tests/sdk.rs:1026`）。 | **通过**（`25/0/0`：lib `7`，`acceptance_v2` `3`，`sdk` `15`） |
| `aox-acp` | Agent Client Protocol JSON-RPC 服务器 | 部分 DSH ACP 对等（路径、流式、取消、模式宣告缺口） | 相对 `"resource_link"` 按进程 CWD 读取（`server.rs:1642-1657`）；Request `"$/cancel_request"` 空操作（`899`）；丢弃 `CoreEvent::Stream`（`585`）；省略 `usage_update`/`config_option_update`；宣告已锁定的模式（`1251-1268`）；`requested_approvals` 无界（`429`）。 | **通过**（`24/0/0`：lib `8`，`acceptance_v2` `3`，`acp` `13`） |
| `aox-i18n` | Fluent（`en-US` / `zh-CN`）本地化加载器与键检查 | 基础扎实，`zh-CN` 与 TUI 绕过缺口较小 | `locales/zh-CN/main.ftl:253` 中 `"rules"` 未翻译；`aox-tui` 在 `/tasks` 与 provider 字符串中绕过 `i18n`。 | **通过**（`7/0/0`：`locales` `7`） |
| `aox-bench` | 发布性能基准二进制与基线门禁 | 功能完整、预算严格的微/宏基准套件 | `tool_once`（`main.rs:541-557`）每轮新建 `tokio::runtime`；`startup_once` 在 `aox.exe` 缺失时跳过（由 `check_baseline` 捕获）。 | **通过**（`5/0/0`：bin `5`） |
| `aox-testkit` | 共享测试替身（`ScriptedAnswerer`、`test_tempdir`、`MockAdapter`） | 最小辅助 crate（缺少 DSH HTTP/SSE mock 服务器与 OTel/SDK 测试架） | 下游集成测试重复实现 SDK/ACP 客户端测试架；无可复用的 SSE 故障注入夹具。 | **通过**（`1/0/0`：lib `1`） |

---

## 6. 文档漂移与测试完整性审计

### 6.1 文档漂移（`docs/*.md` 与实际代码）

| 文档 | 文档声明 | 实际代码现实 |
| --- | --- | --- |
| `docs/architecture.md:46-47` | 声称当前会话日志格式为 `v4`（`events.v4.jsonl`）。 | `aox-session/src/store.rs:12` 定义 `CURRENT_FORMAT_VERSION: u32 = 5`（通过 `v4_to_v5.rs` 新增了 `ModelSelection`）。 |
| `docs/architecture.md:531-534` | 声称 `token_budget` 在 10 次续跑或两次增量 `< 500` token 后停止。 | `aox-agent/src/budget.rs:5-6, 38-45` 没有 10 次续跑上限；在 `>= 90%` 或 `continuations >= 3 && low_deltas >= 2` 时停止。 |
| `docs/architecture.md:361-363` | 记录了 `ScheduleTarget::New`/`NewOnce` 行为。 | 确认在磁盘上休眠直至被打开（不同于 DSH `ScheduleRuntime` 的自动激活）。 |
| `docs/fusion-audit-2026-12-02.md:22-24, 73-93, 187, 250-253` | 报告 `prefer_session_memory` 为 false、`ContentReplacementState` 未使用、摘要前剪枝破坏缓存、缺少媒体恢复/会话记忆钩子，以及 6/9 个惰性插件面。 | **已被 Wave 2–4 大幅取代**：所列全部特性与全部 9 个插件 manifest 面（`aox-api/src/plugin_contrib.rs`）现已接入。 |
| `docs/aox-fidelity-review-2026-12-03.md:64-89` | 声称*"2026-12-03 保真度检查的所有工程条目均已在 Stage 3 与 Wave 2–4（2026-12-04）中解决"*。 | **言过其实：** 遗漏了 `compaction_succeeded`/`collapsed` 轮次闩锁、`max_steps = 8` 与子代理钳制、`StreamClosed` `Fatal`、`pause_turn -> Stop`、`SafetyVerdict::Ask` 排序以及仅词法的 `aox-memory`。 |
| `docs/managed-policy.md:14-15, 33-35` | 展示 camelCase 的 `bypassPermissions`；声称受管 `ask` 在所有模式下都会提示，而 bypass 会跳过普通用户 `ask` 规则。 | `PermissionMode`（`aox-types`）拒绝 camelCase；`PermissionRequest` 钩子可覆盖受管 `Policy` 的 `ask`；内容作用域用户 `Ask` 规则在 `Bypass` 下仍提示；`managed_policy_path()` 在 Unix 上省略 `/etc/aox/policy.toml`。 |
| `docs/p8-plugin-host.md:156-157`、`docs/p8-plugin-security.md:137-138` | 声明仓库不能安装、启用或授予插件（仅限用户级）。 | **矛盾：** `aox-api/src/plugin_contrib.rs:171-197`（`apply_scoped`）在 `trust_project == true` 时加载 `<workspace>/.aox/plugins/installed.json`。 |
| `docs/p8-mcp-security.md:58-59`、`docs/p8-plugin-security.md:74-75` | 声称 MCP `sampling`、`roots` 与 `elicitation` 未实现（`-32601`）。 | **过期：** `aox-mcp/src/{client.rs,manager.rs}` 与 `aox-api/src/lib.rs:4594-4617` 已实现并宣告全部三项。 |
| `docs/observability.md` | 记录了诊断、请求日志、`PolicyAuditProjection`、`SessionQuery` 与 OTLP。 | 总体准确，除了 `TurnEndReason::MaxSteps` 以 `"ok": true` 关闭 `turn_span` 且被 `metrics.rs:191-200` 的 `turns_failed` 略去。 |

### 6.2 测试完整性发现

1. **偶发的标准工作区测试（`aox-api --test goals`）：** `a_model_created_goal_is_appended_by_the_agent`（`crates/aox-api/tests/goals.rs:214:28`）在 `cargo test --workspace`（`exit 101`）下 panic，而在 `--no-fail-fast` 与 10/10 隔离运行中通过——暴露了 `CoreHandle::when_idle().await` 与 `CoreHandle::goal()` 之间的并发/可见性竞态。
2. **失效的 SDK 过滤测试（`aox-sdk`）：** `d4_sdk_sessions_query_forwards_filters`（`crates/aox-sdk/tests/sdk.rs:1010, 1026`）两次调用 `session_id()`，生成相同 ID，使两个提示在同一会话中运行而非两个会话，标题过滤从未被负例检验。
3. **条件静默跳过风险（`aox-mcp/tests/sandbox.rs:46-52`）：** 若 `target/` 中尚未构建 `aox-sandbox-win.exe`（`aox-mcp` 与 `aox-sandbox-win` 之间无 Cargo 构建依赖），`require_helper()` 返回 `false` 并将 3 个 Windows 沙箱集成测试静默当作空操作通过。
4. **锁定运行时缺陷的测试：**
   - `aox-agent/tests/loop.rs:3822-3838` 断言 `max_steps = 0` 必须失败（`1..=10_000`）。
   - `aox-llm-openai/tests/stream.rs:312-313` 与 `aox-llm-anthropic/tests/stream.rs:436-437` 断言过早 SSE EOF 为 `ApiErrorClass::Fatal`。
   - `aox-policy` 测试（`engine.rs:996-1000`、`tests/policy.rs:113, 743`）注入 `SafetyVerdict::Allow` 或测试 `"mytool"`/`write_file`，掩盖了 `ShellPolicy` 的 `SafetyVerdict::Ask` 短路。
   - `aox-sandbox-win/tests/shell.rs` 与 `aox-tools-builtin/src/job_tests.rs` 从未一起测试生产组合 `JobService + WindowsSandbox`。
5. **被忽略与平台门控的覆盖：**
   - Windows 上有 5 个 `#[ignore]` 测试（`aox-api/tests/live.rs:10`；`aox-session-jsonl/tests/faults.rs:209` 在没有 `AOX_FAULT_FS_ROOT` 时提前返回；`aox-tui/tests/soak.rs:154, 194, 353` 中 2 个预算测试在没有 `AOX_SOAK_LONG=1` 时提前返回）。
   - 1 个 `#![cfg(unix)]` + `#[ignore]` 测试（`aox-mcp/tests/third_party.rs:10`）以及 `aox-policy`、`aox-tools-builtin`、`aox-sandbox`、`aox-credentials`、`aox-jobs` 与 `aox-session-jsonl` 中仅 Unix 的 `#[cfg(unix)]` 测试块在 Windows 上不编译。
   - 全部 38 个非 GUI crate 中有 `0` 个 doc-test 与 `0` 个 `todo!()`/`unimplemented!()` 宏。

---

## 7. 按优先级排列的修复路线图（P0 / P1 / P2）

### P0 — 立即解除运行时阻塞与关键安全边界

1. **修复 Windows `ShellTool` + `aox-sandbox-win` 故障（`aox-tools-builtin`、`aox-sandbox`、`aox-sandbox-win`、`aox-api`）：**
   - 显式传入工作区之外的沙箱 `--temp <dir>`（绝不从 `.cargo/config.toml` 继承 `TEMP`/`TMP`），并在 `ReadOnly` 模式下同样支持可写私有临时目录。
   - 在 `ShellTool` 与 `aox-sandbox-win/src/spawn.rs` 中优先解析 `pwsh.exe`（PowerShell 7）而非 `powershell.exe`；修复退出码包装，使 cmdlet 失败（`$? == $false`）绝不被过期的 `$LASTEXITCODE` 掩盖；在 `--root` 附加根内正确传递 `cwd`；用流式管道替换 `read_all` 全量 RAM 缓冲。
   - 增加可配置的 `sandbox_mode`（`WorkspaceWrite` vs. `DangerFullAccess` / 开发期间从 `target/debug` 运行时的回退），避免在非 AOX 工作区修改 `.aox/`；在 `acl.rs` 中加入 `withPathLock`（`LockFileEx`）并扩展 `SAFE_ENV`（或采用过滤列表式环境策略）。
2. **修复 `PolicyEngine::decide` 排序与 `BypassPermissions` 持久化（`aox-policy`、`aox-config`、`aox-api`、`aox-tui`、`aox-types`）：**
   - 将受保护路径写/危险命令安全检查（`Deny` / 仅写的 `AskProtected`）与默认提示门控（未列出 shell 命令与工作区外路径的 `SafetyVerdict::Ask`）分离；在回退到 `SafetyVerdict::Ask` / `Default` **之前**评估 `Allow` 规则（含 Windows 大小写不敏感的 `shell_content_matches`）、`AcceptEdits` 与 `Auto`（`auto_decision`）。
   - 将内容作用域 `Ask` 规则门控于 `mode != BypassPermissions || rule.source == Policy`；修复 `remove_asks_covered_by` 不删除宽泛 `Ask` 规则；阻止 `PermissionRequest` 钩子覆盖 `AskProtected` 或受管 `Policy` 的 `ask` 规则。
   - 持久化 `permissions.mode` 与 `permissions.bypass.acknowledged`（或在启动/恢复时给出明确诊断而不是静默降级为 `Default`）；接受 camelCase 的 `PermissionMode` 别名；修复 `aox-tui` 与 `aox-sdk` 的 `/plan` 以检查策略拒绝。
3. **消除运行中的会话中断（`aox-agent`、`aox-config`、`aox-llm`、`aox-llm-openai`、`aox-llm-anthropic`、`aox-compact`）：**
   - 提高 `default_max_steps()`（例如 `100+`，或允许 `0` = 无界，与 CC/DSH 一致），停止将自定义子代理预设钳制到 `8`。
   - 将 `OpenAiAdapter` 与 `AnthropicAdapter` 中的过早 SSE `StreamClosed`（以及瞬态截断 SSE JSON）从 `Fatal` 重分类为 `Retryable`，使 `collect_with_retry` 生效。
   - 每步重置 `compaction_succeeded`、`collapsed`、`output_escalated` 与 `output_resumes`；防止仅剪枝的 `compact_context` 锁死完整压缩；安全钳制小窗口 `trigger_tokens`；从 `compact_context` 错误中干净恢复，不用 `?` 中止 `run_turn_body`；在 `EscalateOutput`/`ResumeOutput` 之前干净关闭 `StepStart`；修复 `step.get() < max_steps` 边界。
   - 在 `aox-llm::Assembler` 中追加多分块 `ReasoningSignatureDelta`；将 Anthropic `"pause_turn"` 映射为继续并接受 `"redacted_thinking"`/服务端块；在 `aox-llm-openai` 中序列化 `reasoning_content` 并将 `arguments: ""` 规范化为 `"{}"`；在 SSE 注释上发送 `StreamChunk::Heartbeat` 脉冲，并用每次分块读超时替换 `reqwest` 的总 `timeout()`。
4. **让子代理开箱可用（`aox-subagent`、`aox-api`、`aox-policy`、`aox-team`）：**
   - 将 `task`、`list_agents`、`wait_agent`、`interrupt_agent`、`send_message` 加入 `DEFAULT_ALLOWED_TOOLS` 与 `RiskClassifier`（并向委派子代理授予全部 5 个 + `team`）。
   - 内置读+写+shell 的 `general_purpose` 预设；修复 `coordinator`（`max_depth` 与 `"parent"`/lead 团队权限）。
   - 消除 120 秒 `TeamApprovalGate` 死锁（要么采用 DSH 式显式委派审批策略/继承，要么非阻塞地向父级 UI `ApprovalProjection` 升级 + `wake_target("parent")` + 父级作用域深度>=2 审批 + 子代理上的 `QuestionGate`）。
   - 在 `run_child` 内排空 `agent.inbox()`，使 `ChildTeamWake` 与嵌套后台子代理通知真正送达。
5. **关闭信任边界与 SSRF 漏洞（`aox-api`、`aox-plugin`、`aox-config`、`aox-credentials`、`aox-hooks`）：**
   - 停止 `apply_scoped` 在项目受信任时自动加载 `<workspace>/.aox/plugins/installed.json`（或按 `docs/p8-plugin-host.md` 强制仅用户级插件激活）。
   - 在 `reject_project_widening` 中拒绝 `permissions.bypass`、`permissions.auto`、`ui.approval_arming_ms`、`mcp.default_sandbox`/`sampling`、`plugins.*` 安全键、`web.*`、`session.root`、`agent.system_prompt` 与 `${credential:...}`。
   - 将 `.env` 的 credential 加载门控于工作区信任（并避免跨 `/cd` 的全局 `OnceLock`）；在 `fs::read` 之前检查 Unix `0o600`。
   - 修复 `url_matches_allowlist` 边界匹配，将 `HttpHook.allow_private` 限制在 `HookPolicy` 之后，并在超时预算内异步写入钩子 stdin。

### P1 — 高优先级可靠性、协议与持久化修复

1. **子代理生命周期与 ACP 加固（`aox-subagent`、`aox-api`、`aox-team`）：** 在 `SubagentLimit` 时保留 `result.output`；增加 `isolation: "worktree"`、`model`/`cwd` 参数、`job_control`、运行中子代理引导与实时 `rules` 查询；以 `(child_id, run_seq)` 作为 `notification_message` `MessageId` 的键；转发 `"progress"` 事件；用通知等待 + `cancel` select 替换 `WaitAgentTool` 的 100ms 轮询；为 `AcpSubagentProvider` 加沙箱，用允许列表替换 `credential_shaped`，强制 `max_active` 与 `shutdown_provider`，并去掉自动允许权限。
2. **存储与生命周期原子性（`aox-team`、`aox-schedule`、`aox-jobs`、`aox-attachment`、`aox-lsp`、`aox-sandbox-win`）：** 在触发唤醒前检查 `BoardAccess` 的 `save_board` 错误，对 `team.json` 与 2 MiB 日志压缩使用原子 temp+rename，保护 `PermissionRequest`/`PermissionDecision` 不被 `MAX_MESSAGES` 逐出；修复 `RRuleSpec` 直接计算下一次发生、`TakeoverIfStale` 与 `fire()` 的编辑/删除竞态；修复被取消的 `JobOutputTool::wait` 通知抑制，并在超过 `MAX_SETTLED_JOBS` 后删除已结算作业文件；在 `AttachmentStore::publish` 中使用唯一临时路径；允许 `LspManager` 从 `Slot::Failed` 恢复并在阻塞 I/O 期间释放槽位锁；修复 `aox-sandbox-win` 非对齐指针转换与错误路径泄漏。
3. **MCP 与适配器完整性（`aox-mcp`、`aox-api`、`aox-commands`、`aox-skills`）：** 在 `CoreSamplingHandler::sample` 中填充 `provider`；让 `ToolRegistry` 订阅 `McpManager` 刷新，并在 `list_tools` 瞬时失败时保留原工具；增量流式传输 POST SSE 响应，在 GET `sse_loop` 中刷新 OAuth 令牌，在 404 `SessionExpired` 时重连，并在 `StdioTransport` 中脱敏展开后的密钥；在 `aox-commands` 与 `aox-skills` 的 `split_frontmatter` 中规范化 `\r\n`。
4. **核心工具与 TUI 状态缺陷（`aox-tools`、`aox-tools-builtin`、`aox-tui`、`aox-sdk`、`aox-acp`）：** 在部分 `read_file` 后拒绝 `write_file`；`GlobTool` 先排序后截断并尊重 `.gitignore`；修复 `CoreHandle::reload_catalog` 以重新加载配置；在 `App::cancel_turn` 中清空 `later_queue`；以 `approval.id` 为 `pending_approval` 武装/重置的键；在 `Esc` 时重置 `provider_edit_kind`；修复 `aox-sdk`/`aox-acp` 中相对 `file`/`resource_link` 的 CWD 读取。

### P2 — 对等、可观测性、UX 打磨与测试完整性

1. **可观测性与协议对等：** 在 `CoreHandle::shutdown()` 时 flush/join `OtlpTelemetry`，执行 4 MB 批量上限，并暴露 HTTP/传输失败；增加适配器级遥测钩子；在 `aox-sdk`/`aox-acp` 中流式传输 `CoreEvent::Stream(_)` 增量与缺失通知（`subagent.*`、`usage_update`、`config_option_update`）；解决 `aox-ui` 与 `aox-tui` 脑裂（`Surface::Help`、审批/提问的 `HitRegion`、`mouse_down` 模态门控、工具卡展开切换、`@mention` 异步缓存、`/tasks` 引导/transcript 视图、`i18n` 清理）。
2. **测试完整性与文档同步：** 修复 `aox-api/tests/goals.rs:214` 的并行竞态与 `aox-sdk/tests/sdk.rs:1026` 的重复 `session_id()`；增加 `JobService + WindowsSandbox` 集成覆盖；让 `aox-mcp/tests/sandbox.rs` 失败或显式构建 `aox-sandbox-win`；替换锁定 `max_steps = 8` 与 `StreamClosed = Fatal` 的测试；更新 `docs/architecture.md`、`docs/fusion-audit-2026-12-02.md`、`docs/aox-fidelity-review-2026-12-03.md`、`docs/managed-policy.md`、`docs/p8-plugin-host.md`、`docs/p8-plugin-security.md` 与 `docs/p8-mcp-security.md` 中的过期声明。
