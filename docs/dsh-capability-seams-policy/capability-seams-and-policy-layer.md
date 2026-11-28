# DeepSeek Harness 能力接缝与策略层研究报告

> 研究对象：DeepSeek Harness（dsh）v0.2.3-alpha.2，TypeScript monorepo，位于 `E:/AOX/deepseek-harness`。
> 版本核实：根 `package.json` 的 `version` 为 `0.2.3-alpha.2`；调研基线提交 `4b399c39a6d1479cd84ca591b4d7c88e24d38a96`（2026-11-22）。
> 调研范围：能力接缝（capability seams）与策略层——sandbox/审批/权限、fs/shell/subprocess/ssh、skills/compaction/subagent、jobs/schedule/workflow、web/lsp/terminal、attachment、interaction 等。
> 证据纪律：只读调研，未修改被研究对象；下文以【源码】表示已直接阅读源码核实，以【文档】表示来自文档或生成目录的声称，以【文档/源码一致】表示两者相互印证。行号以调研基线为准，后续提交可能漂移。
> 输出语言：中文；技术名词保留英文原词。

---

## 0. 一页结论

1. **DSH 的策略层不是"一个权限模块"，而是"执行世界 + 逐调用策略 + 一次性审批 + 单调守卫"四件套的组合。** `ctx.fs` 与 `ctx.subprocess` 共同定义一个 execution world；`ctx.sandboxPolicy` 在每次 capability call 上解析出文件效应策略；`ctx.sandbox` 只负责把 argv 包成可强制执行的 `ConfinedArgv`；`ctx.approval` 只负责一次性决策；`tools` 的 pre-execute / guard / post-execute 管线把它们串起来。四者解耦，任何一方缺席都按 fail-closed 语义降级。

2. **一个 provider 家族可以整体改变产品形态。** 因为 Bash（`dsh-bash-local`）、PTY（`dsh-terminal-bash`）、LSP（`dsh-lsp-stdio`）、PTC（`dsh-ptc-runtime-node`）都只依赖 `ctx.fs`/`ctx.subprocess`（PTY 另加 `ctx.sandbox`/`ctx.sandboxPolicy`），把 `fs`、`subprocess`、`sandbox` 三个 provider 一起换成 SSH 家族（`fs-ssh`、`subprocess-ssh`、`sandbox-ssh`），文件工具、Bash、终端、LSP、Node 程序就一起迁移到远端 execution world，模型看到的工具 schema 不变。【源码 + 文档】

3. **默认是安全的，但"安全"的定义是"边界失败即拒绝"，不是"所有操作都要审批"。** 沙箱没有可用 backend 时抛 `SANDBOX_UNAVAILABLE`，绝不静默无约束执行；审批没有 answerer 时返回 `unavailable`；`never` 策略在所有 answerer 之前就拒绝；工具 guard 只能 deny 不能 allow；Web provider 多候选且未配置 id 时直接 `WEB_PROVIDER_AMBIGUOUS`。真正"逐工具 allowlist"式的策略并不存在，策略由 pre-execute 监听器（hooks、experimental auto-review）和 per-tool escalation 组合而成——这是有意的取舍。

4. **事件溯源是策略状态的唯一事实来源。** `sandbox/mode`、`approval/policy`、`permission/preset`、`plan/mode`、`goal/change`、`compaction/*`、`job/registered|settled`、`approval/asked|decided` 都写在 Session log 里，而且大多是 log-only：可回放、可审计，但不进入模型 transcript。模型看到的只是派生出来的 runtime-context snapshot 或工具结果。

5. **对 AOX 最重要的启示：把"接缝三元组"作为 Rust trait + 组合根（composition root）的一等公民，把"执行世界"作为 `Fs + Process` 的成对契约，把策略状态放进 append-only 事件日志，把审批做成 TUI/GUI 都可插拔的 answerer，把"拒绝"做进类型系统（闭集 + 结构化错误码）。**

---

## 1. 方法与证据分级

- 先读 `docs/capability-seams.md`（831 行，生成式目录，列出 100+ 个 `ctx.*` 服务的 role/owner/implementations/consumers）与 25 篇 `docs/subsystems/*.md`，先精读 12 篇最承重的（sandbox、approval、permission-presets、filesystem、shell、subprocess、ssh、subagent、skills、compaction、jobs、workflow、ptc-runtime、web 等），其余按主题归纳。
- 再按包 README 定位，读源码：`packages/sandbox`、`fs`、`shell`、`subprocess`、`ssh`、`mcp`、`skill`、`compaction`、`subagent`、`team`、`plan`、`goal`、`jobs`、`schedule`、`workflow`、`ptc-runtime`、`web`、`lsp`、`terminal`、`attachment`、`interaction`、`core/tools`。
- 承重结论尽量给出 `path:line`；仅文档支持的结论明确标注【文档】。
- 未运行测试或构建；结论均为静态阅读，详见"核验缺口"。

---

## 2. 定位：这一层在 DSH 整体架构中的位置

DSH 自述"一切皆插件"，构建在 Cordis 插件框架上。`docs/capability-seams.md` 把服务分为 core spine、swappable capability seam、bundle/composition point、standalone service 四类。本子系统覆盖的主要是 **swappable capability seam** 及其策略消费者：

- **执行与文件**：`ctx.fs`、`ctx.subprocess`、`ctx.sandbox`、`ctx.sandboxPolicy`、`ctx.shell`、`ctx.terminals`、`ctx.lsp`、`ctx.ptcRuntime`、`ctx.ssh`。
- **策略与交互**：`ctx.approval`、`ctx.permissionPresets`、`ctx.userQuestions`、`ctx.planMode`、`ctx.goals`、`ctx.commands`。
- **编排与后台**：`ctx.subagents`、`ctx.agentTeams`、`ctx.jobs`、`ctx.schedule`、`ctx.workflowEngine`、`ctx.skills`、`ctx.compaction`、`ctx.attachments`、`ctx.fileUploads`。
- **能力注册表**：`ctx.web`、`ctx.mcpManager`、`ctx.mcpResources`、`ctx.mcpClientHost`、`ctx.workspaceChanges`、`ctx.sessionTitle`。

依赖方向（按源码 import 与 `inject` 归纳）：

```
tool-* (model-facing Consumer)
   -> policy/seam services (ctx.approval / ctx.sandboxPolicy / ctx.tools / ctx.skills ...)
   -> execution seams (ctx.fs / ctx.subprocess / ctx.sandbox / ctx.shell / ctx.terminals / ctx.lsp / ctx.ptcRuntime)
   -> providers (fs-local / fs-sandbox / fs-ssh; subprocess-local / subprocess-ssh; sandbox-local / sandbox-ssh; bash-local / bash-sandbox)

agent-loop / session (core spine)
   <- policy state lives in Session events (sandbox/mode, approval/policy, permission/preset, plan/mode, goal/change, compaction/*)
```

关键点是：**工具层不认识 provider，provider 也不认识工具层**；工具只消费 seam 的抽象服务，provider 只实现 seam 的抽象方法。`docs/capability-seams.md:782` 对 `ctx.tools` 的描述是"Native and PTC providers own descriptions and complete raw call batches; their optional shared pipeline handles tool policy and dispatch"。

---

## 3. 组件总览

| 组件（包组） | 角色 | 关键文件 |
|---|---|---|
| `sandbox` / `sandbox-local` / `sandbox-policy` / `sandbox-ssh` | Process-sandbox seam（Definition / Local Provider / Policy home / Remote Provider） | `packages/sandbox/sandbox/src/index.ts`；`packages/sandbox/sandbox-policy/src/index.ts`；`packages/sandbox/sandbox-local/src/index.ts` |
| `user-approval` / `permission-presets` / `user-questions` / `commands` | 审批、权限预设、人类问答、斜杠命令 | `packages/interaction/user-approval/src/index.ts`；`packages/interaction/permission-presets/src/index.ts`；`packages/interaction/user-questions/src/index.ts` |
| `core/tools` + `core/tool-executor-ptc` | 工具注册表、scoped executor、共享调用管线、单调 guard、PTC 执行器 | `packages/core/tools/src/pipeline.ts`；`packages/core/tools/src/events.ts`；`packages/core/tools/src/contracts.ts` |
| `fs` / `fs-local` / `fs-sandbox` / `fs-ssh` / `fs-observation-policy` / `tool-fs` | 文件系统 seam + 本地/沙箱/远端 provider + 读写观察策略 + 模型工具 | `packages/fs/fs/src/index.ts`；`packages/fs/fs-sandbox/src/index.ts`；`packages/fs/fs-observation-policy/src/index.ts` |
| `subprocess` / `subprocess-local` / `subprocess-ssh` | 子进程 seam：executable lookup、spawn、PTY 原语、managed range | `packages/subprocess/subprocess/src/index.ts`；`packages/subprocess/subprocess-local/src/index.ts` |
| `shell` / `bash-local` / `bash-sandbox` / `pwsh-*` / `tool-bash` / `tool-pwsh` | Bash/PowerShell 执行 seam 与模型工具 | `packages/shell/shell/src/index.ts`；`packages/shell/bash-sandbox/src/index.ts`；`packages/shell/tool-bash/src/index.ts` |
| `terminal` / `terminal-bash` / `tool-terminal` | 持久 PTY 会话注册表与 backend | `packages/terminal/terminal/src/index.ts`；`packages/terminal/terminal-bash/src/index.ts` |
| `lsp` / `lsp-stdio` / `tool-lsp` | 语义代码导航 seam（四种操作） | `packages/lsp/lsp/src/index.ts`；`packages/lsp/lsp-stdio/src/index.ts` |
| `mcp-client` / `mcp-manager` / `mcp-resources` / `mcp-account` | MCP 服务器客户端、管理面、共享资源工具 | `packages/mcp/mcp-client/src/host.ts`；`packages/mcp/mcp-manager/src/index.ts`；`packages/mcp/mcp-resources/src/index.ts` |
| `skill` / `skill-filesystem` / `skill-office` / `skill-badge` / `tool-skill` | 技能注册表、发现 provider、会话 catalog、加载工具 | `packages/skill/skill/src/index.ts`；`packages/skill/skill-filesystem/src/index.ts`；`packages/skill/tool-skill/src/index.ts` |
| `compaction` / `compaction-basic` / `compaction-tool-result-pruner` / `command-compact` | 压缩 seam、基础引擎、工具结果剪枝 | `packages/compaction/compaction/src/index.ts`；`packages/compaction/compaction-basic/src/index.ts` |
| `subagent` / `subagent-spawn-in-process` / `subagent-fork-in-process` / `subagent-acp|codex|claude-code|dsh-sdk` / `tool-subagent` / `tool-subagent-control` | 子代理 seam、命名 provider 注册表、委派/控制工具 | `packages/subagent/subagent/src/index.ts`；`packages/subagent/subagent/src/types.ts`；`packages/subagent/tool-subagent/src/index.ts` |
| `team/agent-team` / `tool-agent-team` | Agent Teams 共享任务 DAG | `packages/team/agent-team/src/task-board.ts`；`packages/team/agent-team/src/task-graph.ts` |
| `jobs` / `jobs-local` / `tool-jobs` | 后台作业注册表与模型控制工具 | `packages/jobs/jobs/src/index.ts`；`packages/jobs/jobs-local/src/index.ts` |
| `schedule` | Host 级持久定时任务与消息投递 | `packages/schedule/schedule/src/index.ts` |
| `workflow` / `workflow-ptc` / `tool-workflow` / `tool-ralph` | 工作流脚本 seam 与 PTC 实现 | `packages/workflow/workflow/src/index.ts`；`packages/workflow/workflow-ptc/src/index.ts` |
| `ptc-runtime` / `ptc-runtime-node` | 通用程序执行 seam（TypeScript）与 Node provider | `packages/ptc-runtime/ptc-runtime/src/index.ts`；`packages/ptc-runtime/ptc-runtime-node/src/index.ts` |
| `web` / `web-search-deepseek` / `web-deepseek-api` / `web-fetch-http` / `tool-web` | Search/Fetch 双操作 web seam | `packages/web/web/src/index.ts` |
| `attachment` / `attachment-local` / `client/file-upload` | 不可变二进制附件 seam 与上传服务 | `packages/attachment/attachment/src/index.ts`；`packages/attachment/attachment-local/src/index.ts` |
| `deliverables` / `workspace-changes` / `tool-present` | 回合产物声明与变更摘要 | `packages/deliverables/workspace-changes/src/types.ts`；`packages/deliverables/tool-present/src/types.ts` |
| `plan/plan-mode` / `goal/goal` / `session/session-title` | 计划协作状态、同会话目标、会话标题 | `packages/plan/plan-mode/src/index.ts`；`packages/goal/goal/src/index.ts`；`packages/session/session-title/src/index.ts` |
| `ssh` / `ssh-helper-runtime` | 远程 execution world 的连接与 helper | `packages/ssh/ssh/src/index.ts`；`packages/ssh/README.md` |

---

## 4. 核心机制

### 4.1 seam 三元组的代码落地

`docs/capability-seams.md` 的表格是生成式目录，但 ADR 给出了规范定义：`.agents/notes/implemented/architecture/2026-06-13-capability-seams.md` 明确 seam 三元组是

1. **Service Definition**：拥有 `ctx.<key>` 的 Cordis `Service` 与词汇类型，**不能是 TypeScript interface**；
2. **Service Provider**：注册或实现该服务的插件；
3. **Consumer**：模型或其他插件编程所对的工具/调用方，只注入 service key，不 import provider 类型。

代码落地的统一模板是"抽象 class 继承 Cordis `Service`，构造时 `super(ctx, '<key>')`"：

- `packages/fs/fs/src/index.ts:104`：`export abstract class FileSystem extends Service`，`:106` `super(ctx, 'fs')`。
- `packages/subprocess/subprocess/src/index.ts:124`：`export abstract class SubprocessRuntime extends Service`，`:126` `super(ctx, 'subprocess')`。
- `packages/shell/shell/src/index.ts:64`：`export abstract class ShellExecutor extends Service`，`:66` `super(ctx, 'shell')`。
- `packages/sandbox/sandbox/src/index.ts:207`：`export abstract class SandboxProvider extends Service`，`super(ctx, 'sandbox')`。
- `packages/jobs/jobs/src/index.ts:89`：`export abstract class JobRegistry extends Service`。
- `packages/workflow/workflow/src/index.ts:163`：`export abstract class WorkflowEngine extends Service`。
- `packages/ptc-runtime/ptc-runtime/src/index.ts:86`：`export abstract class PtcRuntime extends Service`。
- `packages/compaction/compaction/src/index.ts:119`：`export abstract class CompactionEngine extends Service`。
- `packages/attachment/attachment/src/index.ts:77`：`export abstract class AttachmentStore extends Service`。

Provider 以子类形式注册为同一 service key：

- `packages/fs/fs-local/src/index.ts:75` `LocalFileSystem extends FileSystem`；`packages/fs/fs-sandbox/src/index.ts:55` `SandboxedFileSystem extends LocalFileSystem`；`packages/ssh/fs-ssh/src/index.ts:16` `SshFileSystem extends FileSystem`。
- `packages/subprocess/subprocess-local/src/index.ts:77` `LocalSubprocessRuntime extends SubprocessRuntime`；`packages/ssh/subprocess-ssh/src/index.ts:229` `SshSubprocessRuntime extends SubprocessRuntime`。
- `packages/sandbox/sandbox-local/src/index.ts:270` `LocalSandboxProvider extends SandboxProvider`；`packages/ssh/sandbox-ssh/src/index.ts:10` `SshSandboxProvider extends SandboxProvider`。
- `packages/shell/bash-local/src/index.ts:97` `LocalBashExecutor extends ShellExecutor`；`packages/shell/bash-sandbox/src/index.ts:45` `SandboxBashExecutor extends LocalBashExecutor`（覆盖 `execute`，把 argv 交给 `ctx.sandbox.confine`）。
- `packages/jobs/jobs-local/src/index.ts:140` `LocalJobRegistry extends JobRegistry`；`packages/ptc-runtime/ptc-runtime-node/src/index.ts:24` `NodePtcRuntime extends PtcRuntime`；`packages/compaction/compaction-basic/src/index.ts:119` `BasicCompactionEngine extends CompactionEngine`。

Consumer 通过 `static inject`/`ctx.inject` 声明依赖，只使用抽象方法：

- `packages/shell/bash-local/src/index.ts:98` `static inject = ['subprocess']`，`:259` 调 `this.ctx.subprocess.spawn(...)`。
- `packages/terminal/terminal-bash/src/index.ts:28` `inject = ['terminals', 'sandboxPolicy', 'subprocess', 'workingDirectory']`，`:195` 调 `ctx.subprocess.spawnTerminal`，`:207` 用 `sandboxPolicy.resolve({ session })`。
- `packages/lsp/lsp-stdio/src/index.ts:36` `inject = ['fs', 'lsp', 'subprocess']`，`:162` `ctx.subprocess.resolveExecutable`，`:173` `ctx.subprocess.spawn`。
- `packages/ptc-runtime/ptc-runtime-node/src/index.ts:25` `inject = ['fs', 'subprocess', 'sandbox', 'sandboxPolicy']`。
- `packages/workflow/workflow-ptc/src/index.ts:106` `inject = ['subagents', 'ptcRuntime', 'sandboxPolicy', 'workingDirectory']`。

命名注册表式的 seam 则提供 `registerProvider(...)`，例如 `ctx.subagents`（`packages/subagent/subagent/src/index.ts:538`）、`ctx.skills`（`packages/skill/skill/src/index.ts:359` 起的 registry）、`ctx.web`（`packages/web/web/src/index.ts:135/146`）、`ctx.lsp`（`packages/lsp/lsp/src/index.ts:101`）。**选择抽象 class 还是 registry 取决于是否允许多个 provider 同时存在**：执行世界（fs/subprocess/sandbox/shell/compaction/workflow）一个 context 只允许一个实现（重复加载会因 Cordis duplicate-service 抛错），多来源能力（skills/web/lsp/subagent/fs provider）用命名 registry。

### 4.2 执行世界：一个 provider 家族如何整体改变产品

这是 DSH 最值得 AOX 借鉴的机制。ADR `2026-07-28-portable-execution-world-consumers.md` 明确：

> `ctx.fs` and `ctx.subprocess` together define one execution world. Providers mounted together must describe the same path namespace, executables, processes, and terminal sessions; higher capabilities consume those two interfaces rather than name the provider.

具体链路：

1. **Bash**：`dsh-bash-local` 只把 Bash 语义映射到 `ctx.subprocess.spawn()`（`packages/shell/bash-local/src/index.ts:259`）。
2. **PTY**：`dsh-terminal-bash` 把持久 shell 语义映射到 `ctx.subprocess.spawnTerminal()`（`packages/terminal/terminal-bash/src/index.ts:195`）；`node-pty` 与平台进程检查被下沉到 `dsh-subprocess-local`，因此换 subprocess provider 就换掉了 PTY 机制；confined 模式还要求同世界的 `ctx.sandbox`（`:108` 无 sandbox provider 时 `NO_SANDBOX`）。
3. **LSP**：`dsh-lsp-stdio` 通过 `ctx.fs` 读源码/containment，通过 `ctx.subprocess` 启动 language server，并通过 provider-owned `file:` URI 表达 workspace（`packages/lsp/lsp-stdio/src/index.ts:36/162/173`）。
4. **PTC/Workflow**：Node PTC provider 通过 `ctx.fs`/`ctx.subprocess`/`ctx.sandbox` 启动程序进程并施加文件策略（`packages/ptc-runtime/ptc-runtime-node/src/index.ts:25`）。
5. **SSH 家族**：`fs-ssh`、`subprocess-ssh`、`sandbox-ssh` 共用 `ctx.ssh` 的单个 OpenSSH 连接与已安装 helper；`SshFileSystem.processPath()` 返回远程路径（`packages/ssh/fs-ssh/src/index.ts:25`），`SshSubprocessRuntime` 实现 spawn/spawnTerminal（`packages/ssh/subprocess-ssh/src/index.ts:229/284`），`SshSandboxProvider` 在远端解析同一 policy。【源码 + 文档】

因此，替换 `fs`、`subprocess`、`sandbox` 三个 provider 之后，**文件工具、Bash、PowerShell、终端、LSP、Node 程序、workflow 子代理**都自动跑在远端，而模型工具 schema 不变。这是"seam 换 provider = 换产品形态"的最完整例证。

但文档也明确边界：`docs/subsystems/ssh.md:27` 指出"Web workspace views that assume host filesystem access need separate integration; replacing providers alone does not make those views remote-aware"；`processPathFromHostPath()` 对 SSH 不可用（`docs/subsystems/ssh.md:11`），PTC 需要远端已验证的 launch 配置（script bootstrap 或 helper executable 的内嵌 worker）。这说明**"执行世界"是 consumer 侧的契约，宿主侧 UI/工作区视图仍是独立集成点**。

### 4.3 沙箱（sandbox）

#### 模式与执行语义

`SandboxMode` 只有三个值，且**只管文件效应**：`read-only` / `workspace-write` / `danger-full-access`。网络与进程可见性不在该词汇内（`packages/sandbox/sandbox/src/index.ts:38`；`docs/subsystems/sandbox.md:11`）。`SandboxPolicy` 在 seam 上只携带 `ConfinedSandboxMode`（前两个），因为 `danger-full-access` 的 consumer 直接 spawn 原 argv、不调用 `ctx.sandbox`（`packages/sandbox/sandbox/src/index.ts:86-89`；`docs/subsystems/sandbox.md:23`）。

`SandboxExecutionPolicy` 是"完整、逐调用"的策略：`mode` + 绝对 `workspaceRoot` + 可选 `additionalWritableRoots` + 可选 `sessionId`。根即使在不消费它的模式下也携带，以便 caller 只解析一次再决定路径（`packages/sandbox/sandbox/src/index.ts:48-69`）。

`SandboxPolicyService`（`packages/sandbox/sandbox-policy/src/index.ts:137`）是策略的唯一 home：

- 配置默认 `mode` 是 `read-only`（schema default，`:140`），`workspaceRoot` 缺省为 `process.cwd()`（`:166`）；
- `resolve({ session?, mode? })` 的优先级是：**approved explicit mode > session 的最后一条 `sandbox/mode` 事件 > deployment default**（`:212-224`）；
- workspace root：优先 `ctx.workingDirectory.get(session)`，否则 `session.header.cwd`，否则配置根（`:230-238`）；Session 被 Host 移动时边界随之移动；
- `registerWritableRoot(session, dir)` 注册 runtime-only、effect-scoped 的额外可写目录，resume/fork 后必须重新注册（`:252-269`）；
- 每次解析都把配置额外根与当前注册快照合并；已有操作和进程保持旧策略。

`setSandboxMode` 是唯一写路径，只 append 一条 `sandbox/mode` log-only 事件（`packages/sandbox/sandbox-policy/src/session-mode.ts:53`）；`sandboxMode` projection 折叠出 override。这样"重启后仍生效、两个 Session 永不串味、没有外部配置存储"。

#### ConfinedArgv 与失败分类

`ctx.sandbox.confine(argv, policy, signal)` 返回 `ConfinedArgv`：`argv`（runner + profile + separator + caller argv）、`enforcement: 'full' | 'partial'`、`denialSignatures`、`runnerFailureRules`（`packages/sandbox/sandbox/src/index.ts:112-133/225`）。两类 stderr 分类是正交的：

- `denialSignatures`：confined 命令被策略挡住（沙箱正常工作）；每种 backend 的方言不同（bwrap 的 EROFS 文本、Landlock 的 EACCES、Seatbelt 的 EPERM），consumer 只匹配所选 backend 的方言，不用跨 backend 并集。
- `runnerFailureRules`：sandbox runner 自身在命令执行前失败（`allowedExitCodes` + `fatalSignatures`，先剔除 `informationalLines`）。consumer 先判 runner failure，再判 denial；**runner failure 意味着命令根本没跑**（`docs/subsystems/sandbox.md:108-128`）。

失败是 fail-closed 的：无可用 backend → `SandboxUnavailableError`（code `SANDBOX_UNAVAILABLE`）；无法准备 host state → `SandboxPreparationError`（`SANDBOX_PREPARATION_FAILED` / `SANDBOX_INVALID_TEMP_ROOT`）。"Silent unconfined passthrough is never legal for a confined policy"（`packages/sandbox/sandbox/src/index.ts:201-206`；`docs/subsystems/sandbox.md:164`）。

provider 选择属于 `sandbox-local`：Linux `bwrap` → Landlock，macOS Seatbelt，Windows ACL restricted-token；同平台多候选才做 functional probe，单一候选直接选中，其自身拒绝即 fail-closed 终点（`packages/sandbox/sandbox-local/src/index.ts` 顶部注释与 probe 函数；`packages/sandbox/sandbox-local/README.md#runner-selection`）。enforcement 是"报告的事实"：`partial` 时要求绝对边界的 consumer 必须拒绝或明示（Windows ACL 的 hard-link/unconfined-read/AppContainer 边界、旧 Landlock ABI）。

#### 工具层如何消费

Bash 工具在加载时读取 `ctx.shell.sandboxMode` 能力事实；如果 executor 声明 confine 但 `ctx.sandboxPolicy` 缺失，插件加载直接抛错（`packages/shell/tool-bash/src/index.ts:253-257`）。每次调用 `sandboxPolicy.resolve({ session })`（`:258-260`），把完整 policy 放进 `ShellExecRequest.sandboxPolicy`。`bash-sandbox` 对 `danger-full-access` 直接走本地执行；其他模式调用 `ctx.sandbox.confine(['bash','-c',command], policy, signal)`（`packages/shell/bash-sandbox/src/index.ts:89-133/188`），把 `ConfinedArgv` 交给本地 subprocess；结果上标 `sandbox: { mode, denied, enforcement, runnerFailed? }`。

文件侧 `fs-sandbox` 同样读取 `ctx.sandboxPolicy`，在每个 mutation（write/edit/patch/delete/move）前做 containment 检查，拒绝时抛 `FS_SANDBOX_DENIED`（`packages/fs/fs-sandbox/src/index.ts:56/156-175`）。因为 bash 与 fs 读同一个 policy service，**两者不可能 confine 到不同的根**（`docs/capability-seams.md:805`）。

#### 提权（escalation）

`packages/sandbox/sandbox/src/escalation.ts` 是 bash 与 fs 共用的提权编排：

- `WIDER_MODES` 定义严格更宽阶梯：`read-only → workspace-write|danger-full-access`，`workspace-write → danger-full-access`（`:44`）。
- 参数必须成对：`sandbox_permissions` 与 `justification` 同时出现，justification 非空（`validateEscalationArgs`）。
- `approveEscalation` 在**任何执行之前**判断：目标等于当前 mode 直接放行；不是严格更宽 → `SANDBOX_ESCALATION_INVALID_ARGUMENT`；无 approval service/agent → `SANDBOX_ESCALATION_UNAVAILABLE`；然后 `approval.request(...)`，只有 `allowed-once` 返回目标 mode，`rejected`/`cancelled`/`unavailable` 分别抛 `SANDBOX_ESCALATION_REJECTED|CANCELLED|UNAVAILABLE`（`:214-263`）。

提权是**一次性**的：grant 只属于发起的那一次调用（`docs/subsystems/shell.md:169`）。`approval/asked` 的 reason 里包含目标 mode，审计可追溯。

### 4.4 审批（approval）

#### 闭集与一次性

`ApprovalOutcome = 'allowed-once' | 'rejected' | 'cancelled' | 'unavailable'`（`packages/interaction/user-approval/src/types.ts:32`）。唯一授权值是 `allowed-once`；调用方必须在 `rejected`/`cancelled`/`unavailable` 上 fail closed（`docs/subsystems/approval.md:21`）。没有"always allow" outcome：持久授权不在这个 seam 里，`danger-full-access` 是通过 approval policy `never` 表达的"根本不问"。

#### per-session policy

`ApprovalPolicy = 'ask' | 'never'`（`packages/interaction/user-approval/src/index.ts:69`）。生效值 = Session log 最后一条 `approval/policy` 事件，否则 service config，否则 `ask`（`:271-273`）。`setApprovalPolicy` 是唯一写路径（`:118-123`），append log-only 事件；`approvalState` projection 同时折叠 policy 与 turnOpen（`:90-110`）。

`never` 在 service 内部、**任何 answerer 之前**判定（`:294-302`）：即便一个 `prepend: true` 的 answerer 后注册，也无法绕过。`ask` 在没有 answerer 时落到 `'unavailable'`；抛出异常的 answerer 也被归一为 `'unavailable'`；非闭集返回值同样归一（`:307-319`）。

#### 请求与审计

`ApprovalRequest` 携带 `agent`、`toolName`、可选 `callId`、`reason`、`displayReason`、`signal`；它**故意不携带工具参数**，answerer 通过 `callId` 关联已经流式展示的 tool call，避免第二份参数漂移（`packages/interaction/user-approval/src/index.ts:129-150`；`docs/subsystems/approval.md:53`）。

`request(req)` 要求 session 处于 open turn；否则直接抛错，因为 `approval/asked` + `approval/decided` 审计对必须被 durable log 的 commit/replay 边界包住。流程是：append `approval/asked` → `decide()` → append `approval/decided` → 返回 outcome（`:243-262`）。两个事件都是 log-only，不进模型 transcript；模型看到的是工具结果与 runtime-context snapshot（`docs/subsystems/approval.md:86-88`）。

`approval/request` 是 scope-filtered waterfall（`packages/interaction/user-approval/src/types.ts:78-93`）：agent-scoped listener 只收到自己 agent 的请求；返回 outcome 即认领，`next()` 委托下一位。

### 4.5 Permission presets 与 plan mode

#### Permission presets

`PermissionPresetService`（`packages/interaction/permission-presets/src/index.ts:182`）把两个独立 enforcement 旋钮（sandbox mode 与 approval policy）打包成用户可见的预设：

- schema 默认表只有两个：`workspace-write`（workspace-write + ask）与 `danger-full-access`（danger-full-access + never）（`:190-199`）；shipped base bundle 额外配置 `read-only`（read-only + ask）（`packages/bundle/base/cordis.patch.yml:271-283`）。【文档与源码的差异说明】`docs/subsystems/permission-presets.md:11` 说"默认配置表 ships workspace-write 和 danger-full-access"，指的是 service 的 schema default；base 部署又显式加了 read-only，两者并不矛盾，但读文档时需注意"服务默认"与"随包部署"的区别。
- `custom` 与 `auto` 是保留名：`custom` 是派生状态（当前旋钮不匹配任何预设），永远不是可切换目标或事件 payload；`auto` 只由 experimental Auto review 通过 `registerAuto(admit)` 注册，固定 `danger-full-access + ask`（`:91-94/378`）。
- `permission/preset` 是 log-only 的用户意图记录；`set()` 先记录选择，再仅在旋钮有效值变化时分别调用 `setSandboxMode` 与 `setApprovalPolicy`（`:470-490`）；重复选择当前预设不写事件。
- `current(session)` 从 `permissions` projection 折叠出的 `sandbox`/`approval`/`preset` 派生：仍然匹配的选择优先，否则第一个匹配的配置项，否则 `custom`（`:415-433`）。
- 服务要求 `ctx.shell` 声明 `sandboxMode`（即 confining executor），且 `ctx.approval` 存在，否则插件加载抛错（`:223-225`）。

#### Plan mode

`ctx.planMode` 是**软约束**：它只贡献 `plan:policy` prompt section 与 `exit_plan_mode` 工具，不读写 sandbox/approval（`docs/subsystems/plan.md:5`；`packages/plan/plan-mode/src/index.ts:196`）。`plan/mode` 是 log-only、whole-value-replace 的 Session 事件，客户端只看到 `{ active, pending }`。

选择在 turn 内是 pending 的，只能在下一个被接受的 in-turn pre-step 前 append；不能强制 continuation。进程在 append 前退出会丢选择（`docs/subsystems/plan.md:17`）。`exit_plan_mode` 通过 user-questions seam 展示计划：批准返回 `{ approved: true }` 并记录 silent pending exit；继续规划抛 `PLAN_REVISION_REQUESTED` 并把用户反馈带回模型；非 plan 模式调用抛 `PLAN_NOT_ACTIVE`（`packages/plan/plan-mode/src/index.ts:325/381`）。

设计含义：**计划模式不承担安全边界**；安全由 sandbox + approval 独立负责。AOX 若把 plan mode 与权限耦合，会重蹈"模式切换即权限变更"的模糊语义。

### 4.6 工具执行守卫链

#### 管线顺序

`docs/tool-execution-pipeline.md:6` 与 `packages/core/tools/src/pipeline.ts` 的代码一致：

1. 模型消息中的 tool-call block → `tool/call` Session event（执行前记录）→ UI pending card；
2. **`tools/pre-execute` waterfall**：hooks、permission、sandbox 等 policy 监听器决定 `allow | deny | cancel | ask`；`next()` 默认 allow（`pipeline.ts:200-203`）；
3. 若 decision 是 `ask`，**先**调用 `ctx.approval.request(...)`（`pipeline.ts:204-206/453-494`）；`allowed-once` 才继续，其他 outcome 变成带 `ApprovalError` 的 deny；
4. **monotonic guards**：`tools.checkGuards(exec)` 在 pre-execute 与 approval 之后运行；guard 只能返回 deny 或 abstain，没有 allow，因此 listener 顺序无法把拒绝翻回允许（`packages/core/tools/src/index.ts:380-402`；`contracts.ts:402-418`）；
5. **`tools/execute` waterfall**：around-dispatch，timeout/retry/metrics 等包装；
6. tool body 执行；tool-fs 的 mutation 还走 `fs/write-intent`/`fs/edit-intent`/`fs/delete-intent` 单槽 decision waterfall 与 `fs/observed` 记录事件（`docs/subsystems/filesystem.md:287-302`）；
7. `ToolDefinition.projectContent` 安装 execution-prepared content；
8. **`tools/post-execute` waterfall**：accept / replace / block / add context（`pipeline.ts:507`）；
9. `ToolDefinition.finalizeContent` 做最后的内容不变量；
10. **`tools/result`** 同步通知观察者冻结后的 outcome（`pipeline.ts:420-439`）。

`tool/result` 之后，active batch 的 `additionalContexts` 按 FIFO 作为 `user/message` 注入到已记录的工具结果之后（`docs/tool-execution-pipeline.md:26`）。

PTC 模式下，reserved `run_code` 与它的 ordered sub-calls 都走同一条管线；sub-call 带 parent token，记录 `tool/ptc-dispatch`，denial 变成 binding rejection，并省略 `additionalContexts` 以保持 call/result 相邻（`docs/tool-execution-pipeline.md:64`）。

#### 哪些默认是拒绝的

DSH 没有一个"所有工具默认 deny、逐条 allow"的中央策略；默认拒绝体现在各 seam 的 fail-closed 分支。可核实的拒绝默认至少包括：

| 场景 | 默认行为 | 证据 |
|---|---|---|
| `ask` 但没有 approval service / agent | deny，`APPROVAL_UNAVAILABLE` | `packages/core/tools/src/pipeline.ts:457-468` |
| approval policy = `never` | 所有 ask 确定性 `rejected` | `packages/interaction/user-approval/src/index.ts:294-302` |
| approval answerer 缺失/抛错/返回异常值 | `unavailable`，调用方必须拒绝 | `packages/interaction/user-approval/src/index.ts:307-319` |
| monotonic guard 返回 reason | deny，且无法被后续 listener 翻回 | `packages/core/tools/src/contracts.ts:402-410` |
| confined mode 无可用 sandbox backend | `SANDBOX_UNAVAILABLE`，绝不无约束执行 | `packages/sandbox/sandbox/src/index.ts:143-206` |
| `sandbox_permissions` 无 justification 或非严格更宽 | `SANDBOX_ESCALATION_INVALID_ARGUMENT` | `packages/sandbox/sandbox/src/escalation.ts:44/99-120/214-263` |
| `fs-observation-policy` 开启时，未见过的 edit/delete | `FS_NOT_OBSERVED` | `packages/fs/fs-observation-policy/src/index.ts:62-91` |
| fs mutation 越过沙箱边界 | `FS_SANDBOX_DENIED` | `packages/fs/fs-sandbox/src/index.ts:156-175` |
| LSP 无 provider 匹配扩展名 | `LSP_UNAVAILABLE` | `packages/lsp/lsp/src/index.ts:157` |
| Web 无可用 provider / 多候选未指定 | `WEB_PROVIDER_UNAVAILABLE` / `WEB_PROVIDER_AMBIGUOUS` | `packages/web/web/src/index.ts:229-239`；`docs/subsystems/web.md:166-174` |
| 后台作业 owner 没有 attached controller | start 直接拒绝 | `packages/jobs/jobs-local/src/index.ts:218-222` |
| subagent provider 不支持请求的 start-time capability | `UNSUPPORTED_CAPABILITY`，在启动前拒绝 | `packages/subagent/subagent/src/index.ts:596-616` |
| 终端 confined 模式但无 sandbox provider | `NO_SANDBOX`，spawn 前失败 | `packages/terminal/terminal-bash/src/index.ts:108` |
| PTC 需要 confinement 但无法建立 | `PtcRunFailure.kind = 'sandbox-unavailable'` | `docs/subsystems/ptc-runtime.md:248-253` |
| MCP 资源调用指向调用方不可见的 server | 失败且不发网络请求 | `docs/subsystems/mcp.md:65` |
| Workflow 非 `completed` 的 stopReason | 映射为 `isError` 工具结果 | `docs/subsystems/workflow.md:65` |

注意：**`fs-observation-policy` 在 shipped base 中 `disabled: true`**（`packages/bundle/base/cordis.patch.yml:298-300`）。也就是说默认组合下 `write` 是无条件 create-or-overwrite、`edit` 是无条件字面替换；需要 read-before-write/edit 的部署必须显式启用该行（`docs/subsystems/filesystem.md:7`）。这是一个容易误读的点：文档描述了完整能力，但默认部署并不启用它。

### 4.7 Filesystem

`FileSystem`（`packages/fs/fs/src/index.ts:104`）是 provider 契约：`resolve`、`processPath`、`processPathFromHostPath`、`fileUrl`、`contains`、`stat`、`lstat`、`readText`、`streamText`、`readBytes`、`readByteRange`、`listDir`、`writeText`、`editText`、`patchText`、`deleteFile`、`moveFile`、`watch`。关键设计：

- **target identity 不透明**：`FsTargetKey` 是 branded opaque string，consumer 不得解析或假设它是本地绝对路径；跨能力坐标通过 `processPath()` / `fileUrl()` / `contains()` 提供（`docs/subsystems/filesystem.md:11-55`）。
- **版本 guard**：`FsVersion` 是 backend 拥有的 freshness token；`FsWriteIntent` 是 `createIfAbsent | replaceIfVersion` 的闭集，省略 intent 表示无条件写（`docs/subsystems/filesystem.md:217-234`）。
- **mutation 的原子性**：`editText` 在一个 critical section 内完成 stale check、literal match、行尾保持、原子替换（`docs/subsystems/filesystem.md:257`）。
- **读观察策略**：`fs-observation-policy` 不注册 service，只通过 `fs/write-intent|edit-intent|delete-intent` 单槽 waterfall 决策、通过 `fs/observed` 记录 observed state（`WeakMap<owner, Map<targetKey, FsObservation>>`）。write 对 unseen/absent 用 `createIfAbsent`，present 用 `replaceIfVersion`；edit/delete 对 unseen → `FS_NOT_OBSERVED`、absent → `FS_NOT_FOUND`、present → version guard（`docs/subsystems/filesystem.md:348`；`packages/fs/fs-observation-policy/src/index.ts:62-91/125-130`）。
- **错误分类稳定**：`FS_PATCH_MISMATCH`、`FS_SAME_TARGET`、`FS_NOT_OBSERVED`、`FS_STALE_VERSION`、`FS_SANDBOX_DENIED`（policy refusal）与 `FS_PERMISSION_DENIED`（kernel refusal）严格区分（`docs/subsystems/filesystem.md:363-378`）。
- **无 timeout**：文件 IO 不 arm deadline，因为本地 syscall 最多 best-effort abort，timeout 是 seam 无法强制的承诺（`docs/subsystems/filesystem.md:380-382`）。

### 4.8 Shell / Subprocess / Terminal

#### Shell：request → resolve → spec

`ShellExecutor`（`packages/shell/shell/src/index.ts:64`）把"调用方 REQUEST"与"executor 已解析的 SPEC"分开：`ShellExecRequest` 的 `workdir`/`timeoutMs`/`stdoutMaxBytes` 可选，`resolve()` 填充 config 默认与 cap；`ShellExecSpec` 的字段必填（`docs/subsystems/shell.md:13-107`）。这是仓库"explicit > implicit at package boundaries"规则的体现。

`ShellRunResult` 把 `exitCode`、`signal`、`timedOut`、`aborted` 报告为**正交事实**，且 `timedOut` 与 `aborted` 互斥（谁先切断谁负责），避免把被截短的结果读成干净成功（`docs/subsystems/shell.md:109-143`）。

`ShellProcess`（background handle）没有 id/owner；`dsh-tool-bash` 把它适配成 `ctx.jobs.start()` 的 hooks，由通用 job runtime 拥有 identity/lifecycle（`docs/subsystems/shell.md:171-173`；`packages/shell/tool-bash/src/index.ts:300-340`）。`readOutput()` 是 consuming cursor，`observed` 是非 consuming offset readers，二者不互相偷字节（`docs/subsystems/shell.md:197-231`）。

#### Subprocess：完全显式、无默认

`SubprocessRuntime`（`packages/subprocess/subprocess/src/index.ts:124`）的 `SubprocessSpawnSpec` **不应用任何默认**：`argv`、`cwd`、`stdio`、`graceMs`、`signal`、`env` 全部显式；`argv` 从不经 shell 解释（`docs/subsystems/subprocess.md:91-133`）。stdio 每个流显式选择 `'ignore' | 'pipe' | { data }` 与 `'pipe' | 'inherit' | SubprocessCollect`；collect 模式有 in-memory cap 与可选 spill file，溢出保留 TAIL（`docs/subsystems/subprocess.md:39-89`）。

`SubprocessHandle` 暴露 `stdin/stdout/stderr/control`、`collected` offset readers、`done`、`terminate()`、`waitForExit()`（`docs/subsystems/subprocess.md:135-176`）。`done` 只报告 exit facts，不分类 timeout/cancel——cause 由 caller 读取自己拥有的 deadline signal 决定。`spawnTerminal` 是唯一的非 pipe 原语：PTY allocation、UTF-8 text transport、foreground process group inspection/signalling、TERM→KILL 的单个 awaited terminate、quiescence（`docs/subsystems/subprocess.md:243-255`）。

#### Terminal：持久 PTY 会话

`TerminalSessionService`（`packages/terminal/terminal/src/index.ts:87`）是进程内 registry：`registerBackend(type)`、`spawn(owner, request)`、`startSend`、`read`、`signal`、`kill`、`list`。`TerminalBackend` 只负责"如何启动并检测 readiness"，`TerminalSessionService` 在 setup 成功后 publish，并负责 id authorization 与 cleanup；`TerminalBackendSession` 负责 terminal state 与 captured-resource quiescence（`docs/subsystems/terminal.md:25-56`）。一个 live session 同时只接受一个 active send；send 的 `done` 在 readiness/timeout/cancellation/top-level exit 时 settle；`TerminalReadResult` 单独分页 scrollback（`docs/subsystems/terminal.md:59-87`）。PTY 状态与原始字节保持 process-local，模型输入与有界输出通过既有 `tool/call`、`tool/result` 路径持久化（`docs/subsystems/terminal.md:89-91`）。

### 4.9 Subagent

#### 命名 provider 注册表

`SubagentRuntime`（`packages/subagent/subagent/src/index.ts:196`）是 named provider registry：

- `registerProvider(provider)`：name 唯一；必须实现 `start` 或 `prepareContinuable` 至少一个，否则 `UNSUPPORTED_CAPABILITY`；注册是 effect-scoped、HMR-safe；移除 provider 只阻止新 start，不撤销已返回给 holder 的 run（`index.ts:530-557`）。
- 已注册的 provider：`spawn`、`fork`（in-process）、`acp`、`codex`、`claude-code`、`dsh-sdk`（`docs/capability-seams.md:811`）。
- `startActivation(spec)`：先 `expectProvider`，再对 reserved childId 要求 local backend，校验 `maxDepth`，`assertCapabilities`，要求 parent 是 exact live agent，然后交给 manager 的 `startLocal`（provider 有 `prepareContinuable`）或 `startExternal`（provider 有 `start`）（`index.ts:274-299`）。

#### StartRequest 与 Run

`SubagentStartRequest`（`packages/subagent/subagent/src/types.ts:152-199`）是**任务与可选能力**：`cwd?`、`agentPreset?`、`label?`、`prompt: ContentBlock[]`、`parent: Agent`、`signal: AbortSignal`、`agentOptions?`、`outputSchema?`、`maxDepth?`。`SubagentActivationSpec` 在其上增加 `provider`、`label`、`name?`、`childId?`、`signal`、`delivery: 'parent' | 'caller'`（`:37-58`）。

`SubagentProvider`（`:330` 起）声明 `name`、`capabilities: SubagentCapabilities`、`inheritsParentContext`、可选 `agentRouteDefaults`、可选 `start(request): Promise<SubagentRun>`、可选 `prepareContinuable(request): Promise<ContinuableCreateSpec>`。`SubagentRun`（`:304`）只有 `id`、`result: Promise<SubagentResult>`、`dispose()`；`result` 对 child-level failure（模型/传输）resolve 为 `stopReason`，只有基础设施故障才 reject。

#### 启动时 vs 运行时能力切分

- **启动时**：`SubagentCapabilities { agentOptions, agentPreset, outputSchema, depthLimit }` 是 provider 声明的支持位；manager 在创建任何资源之前逐项校验请求，不支持就 `UNSUPPORTED_CAPABILITY`（`index.ts:596-616`）。`agentPreset` 还额外要求 provider 不继承 parent context（`:597`）。
- **运行时**：`prepareContinuable` 的存在与否把 provider 分成两路。存在 → **local continuable child**：manager 预留 durable Session identity 与 capacity，provider 只贡献 detached `ContinuableCreateSpec`（是否用 parent 已完成 turn 的 prefix 做 seed），之后身份、composition、prompt admission、cold resume、ownership、disposal 全部由 manager 拥有；provider 永远看不到 child 的 Agent/handle/turns/teardown（`types.ts:207-242`；`docs/subsystems/subagent.md:351-407`）。不存在 → **external one-shot execution**：provider 的 `start()` 返回一个 `SubagentRun`，不实现多轮、inbox、follow-up。

这正是"启动时能力协商 + 运行时所有权集中"的切分：能力在 start 前失败，生命周期在 manager 内统一。

其他关键语义：

- `SubagentResult.stopReason` 是 merge-extensible 的 `completed | aborted | error | max-tokens | refusal`（可被 backend 扩展），tool 层把非 `completed` 映射为 `isError`（`types.ts:244-301`）。
- agent names 只是 model-facing reference；`SessionId` 是唯一 execution identity。root 叫 `lead`，descendant 是 slash-separated path；`resolveName` 对 slash 路径未命中抛 `AGENT_NAME_NOT_FOUND`，单 token 未命中原样当 SessionId 返回（`index.ts:332-359`）。
- `sendMessage` 要求 exact live sender 且 target 在同一 root tree；running target 收 Steer，idle target 起 turn，冷 target 在 runtime root 下 resume；external execution 拒绝 follow-up（`docs/subsystems/subagent.md:207-209`）。
- `subagent/start`/`subagent/end` 是 scope-filtered emit，carrier 是 subagent tree root；catalog `subagentCatalog` 是 parent-owned projection，递归 `listDescendants()` 按 stable pre-order 读取（`docs/subsystems/subagent.md:410-428`）。

### 4.10 Agent Teams：任务 DAG 与所有权

`TeamService`（`packages/team/agent-team/src/index.ts:46`） backed by the exact live Lead Session log。核心类型 `TeamTaskSnapshot`（`packages/team/agent-team/src/types.ts:64`）：`id`（`task-<n>`）、`revision`（CAS 值，每次 mutation +1）、`subject`、`description`、`status`（`pending | in_progress | completed | deleted`）、`ownerId?: SessionId`、`ownerName?`、`blockedBy: TeamTaskId[]`、`writeScopes: string[]`。

- **DAG 校验**：`assertTaskGraphCandidate` 在每次 mutation 后校验完整 active graph：blocker 必须存在且非 deleted、不能重复、不能自指、不能成环（`packages/team/agent-team/src/task-graph.ts:26-69`）。
- **所有权与授权**：claim 要求任务 `pending` 且依赖已 ready，且未被他人拥有；`release`/`edit`/`set_dependencies`/`complete`/`reopen`/`delete` 要求 caller 是 owner 或 Lead；`reassign` 只允许 Lead，且目标必须是 root 的 continuable descendant（`packages/team/agent-team/src/task-board.ts:118-242`）。
- **CAS**：`expectedRevision` 不匹配 → `TEAM_TASK_STALE_REVISION`；每次 mutation append 一个完整快照事件，`revision + 1`（`:129-134/222-231`）。
- **writeScopes 是 advisory**：只是规范化路径前缀，用于冲突提示，不是锁（`docs/subsystems/agent-team.md:56`；`task-board.ts:266-268`）。
- **模式**：`agentTeam.enabled` 是新 Session 默认 false 的保存选择；只有 root 能 `setEnabled`，descendants 共享；`team/mode` 记录显式选择；历史任务隐含 enabled 直到显式选择（`docs/subsystems/agent-team.md:80`）。任务视图通过 root Session 的 `agentTeam` projection 发布，`failure` 报告持久化失败。
- **删除 tombstone**：deleted 任务保留为 tombstone；仍有 dependent 时拒绝删除（`task-board.ts:208-217`）。

Agent Teams 与 subagent 的分工：subagent runtime 拥有树、发现与消息；Team 只拥有共享任务板与 task policy（`docs/subsystems/subagent.md:5`）。任务变化不会结束 inbox wait、不会发消息、不会唤醒 idle agent（`docs/subsystems/agent-team.md:26`）。

### 4.11 Skills

#### 分层注册表

`SkillRegistry`（`packages/skill/skill/src/index.ts:359`）是 host + per-scope layered registry（与 tools registry 同形）：注册落进调用 context 的 scope layer；host rows 与 repository plugins 进 global layer，agent preset 的 standing composition 进该 preset 的 layer；provider 名字只在 layer 内唯一。读取时合并 global layer 与 viewing scope 的 chain：**最近的 layer 直接赢同名 skill**，rank 只在同一 layer 内决定重复。discovery cache 按 resolved scope chain 键，scope 重挂（blank-session recompose）对下一次读取可见（`docs/subsystems/skills.md:13`）。

#### 发现优先级

`skill-filesystem` 按 rank 扫描根（`packages/skill/skill-filesystem/src/index.ts:36-40/257-269`；`docs/subsystems/skills.md:66-77`）：

| Rank | Source | Root |
|---|---|---|
| 100 | `project-dsh` | `<projectRoot>/.dsh/skills` |
| 200 | `project-agents` | `<projectRoot>/.agents/skills` |
| 300 | `custom` | `Config.customSkillDirs` |
| 400 | `user-dsh` | `<dshHome>/skills`（跳过 `.system` 子目录） |
| 500 | `user-agents` | `<agentsHome>/skills` |
| 600 | `bundled` | `Config.bundledSkillDir` |

project root 是最近的含 `.git` 祖先；无 `.git` 时用 cwd。`ctx.fs` 可用时 git-root 探测走 filesystem service，因此 remote/sandbox workspace 不会退回 host 边界。skill 名是 kebab-case；支持目录 bundle `<name>/SKILL.md` 与扁平 `<name>.md`，不支持递归 `**/SKILL.md`。Chokidar 观察已存在根的直接新增/删除与直接 skill-entry 变更；模型侧 `write`/`edit` 命中 catalog-relevant target 时同步 invalidate。

#### 会话前缀目录（session-prefix catalog）

`tool-skill` 在每次 `agent/pre-step` 读取 snapshot，并在**会话前缀**注入一条 durable user-role `<system-reminder>` catalog message：只含排序后的 `name` 与 XML-escaped `description`，不含 body/path/source/provider/routing hint（`packages/skill/tool-skill/src/index.ts:226-296`；`docs/subsystems/skills.md:229-233`）。后续 step 若 catalog 变化，则替换/追加更新消息；删光 skill 时 append 显式空 replacement；compaction 隐藏历史 catalog 后下一次观察会重新建立。catalog 是 session history，不是 World State。

`skill({ name })` 工具：校验 kebab-case → 在 invocation-neutral catalog 中找 summary → 若 `isModelInvocable` 不允许则拒绝加载 → 重新读取完整 definition（按 calling agent cwd）→ 再次检查 policy → 返回 `<skill_content>`/`<skill_resources>`/`<skill_instructions>`。body-only 变更不需要改写 catalog message（`docs/subsystems/skills.md:233`）。

### 4.12 Compaction

`CompactionEngine`（`packages/compaction/compaction/src/index.ts:119`）是 optional seam，定义三个动词：

- `compactIfNeeded(agent, trigger, signal)`：`trigger = 'pressure' | 'context-overflow'`；按最新 durable routed request 的 pressure 策略，或 provider confirmed overflow 强制做一次 balanced reduction；返回 `null` 表示没有安全范围。
- `compactNow(agent, signal, sourceCommandId?)`：显式压缩 idle session，即便低于阈值；同步先启动 idle task，再选择范围（无操作不写），然后 append standalone `compaction/start`（`turn: null`）作为锁，summary 完成后 `compaction/end`。
- `compactRegion(start, end, agent, signal?)`：按**surface position**（不是 seq 数值序）压缩一个 inclusive balanced range；两端必须 tool-call/result pairing balanced；初始 system node 在范围外。

事件（`packages/compaction/compaction/src/types.ts:17-90`）：

- `compaction/start { compactionId, sourceCommandId?, turn: number | null }`：log-only，获取锁直到 `compaction/end`。
- `compaction/summary { compactionId, summary, shadowedRange, shadowedSeqs, shadowedTokenCount, provider, model, maxTokens?, usage?, rawOutput?, llmStreamCall? }`：log-only，记录摘要、被 shadow 的 surface 边界/节点、token 估计、总结调用信封；`rawOutput` 的可重建性标记。
- `compaction/end { compactionId, turn, error? }`：释放锁；`error` 记录失败尝试。
- `compaction/prune`：model-free prune 替换的 shadow price；与紧随其后的 surface `replace` 事件配对。

锁的语义是"整个操作 bracketed"：`start` 先写，summarize、`summary`、replacement `user/message` 都落地，最后 `end`。崩溃在中间留下 orphaned lock（有 start 无 end），而不是假装完成（`docs/subsystems/compaction.md:19-21`）。summary 本身不直接改 surface：它记录在事件里，真正的替换由紧随其后的 `user/message` 携带 `surfaceOp: { op: 'replace', startSeq, endSeq }` 完成（`docs/subsystems/compaction.md:11`）。

`compaction-basic` 在 pressure/overflow 时先调用可选的 `ctx.toolResultPruner`（确定性 head/middle/tail 剪枝），再重新测量、再选范围；失败请求恢复走 `agent/request-error`，只有 surface replacement generation 前进才 retry（`docs/subsystems/compaction.md:101`）。`ctx.toolResultPruner` 的 `pruneSession` 为每个替换节点前置 `compaction/prune` 事件定价，纯 consumer 无需 per-node state（`docs/subsystems/compaction.md:236-248`）。

### 4.13 Jobs / Schedule / Workflow 三者的分工，以及 PTC 的定位

#### 三者分工

| 维度 | `ctx.jobs`（jobs） | `ctx.schedule`（schedule） | `ctx.workflowEngine`（workflow） |
|---|---|---|---|
| 解决的问题 | 当前进程内"正在跑的后台工作"的生命周期与输出 | Host 级持久定时任务，把消息投递到 Session | 模型编写的 orchestration script，启动/等待子代理 |
| 持久性 | process-local registry；只在 owner Session 写 log-only `job/registered`/`job/settled` 记录 | durable task store（`storageDomain`），跨进程/重启；任务独立于 Session activation | run 本身不持久；`tool-workflow` 把展示事实写入 parent Session（`tool-workflow/run-start|run-end`） |
| 时间语义 | 无调度；producer 自己运行，registry 管 id/owner/ring/kill | 七种 timing kind：`after`、`at`、`every`、`daily`、`weekly`、`cron`、`rrule`；Host timer 驱动 | 无整体 elapsed deadline；PTC 进程被 cancel 即停 |
| 主要接口 | `JobRegistry.start/list/get/read/readAt/kill/wait/remove/attachController` | `ScheduleService.create/list/catalog/view/history/edit/deleteInactive/run/deliveryLimits` | `WorkflowEngine.start(request) -> WorkflowRun` |
| 典型 producer/consumer | bash/pwsh 后台命令、PTY send、`tool-jobs` | UI/命令创建提醒；`schedule/resolve-agent` 恢复目标 Session | `tool-workflow`、`tool-ralph`；脚本内 `agent()` fan-out 到 `ctx.subagents` |
| 关键限制 | job 记录 `job/settled` 可能缺失；registry 不跨进程恢复 | 需要 Host 运行；inbox 先写、receipt 后写，崩溃可能重复投递 | workflow 是 optional capability；一个 context 只有一个 engine，无 named registry |

证据：`packages/jobs/jobs/src/index.ts:89`；`packages/jobs/jobs-local/src/index.ts:34-44/218-222`；`docs/subsystems/jobs.md:21-31/238-240/392-394`；`packages/schedule/schedule/src/index.ts:218-225`；`docs/subsystems/schedule.md:5/78-84/124-131`；`packages/workflow/workflow/src/index.ts:163-174`；`packages/workflow/workflow-ptc/src/index.ts:106-169`；`docs/subsystems/workflow.md:5-11/119-125`。

Jobs 的 producer 契约：`JobSpec`（kind、label、owner?、toolCall?、outputLimitBytes?、output sources?、run(job)）→ `JobHandle`（append、updateProgress）→ `JobHooks`（cancel、done）。`done` 在 producer 释放资源后 resolve，不仅仅是工作完成；registry 拥有 identity、access、lifecycle、output ring。输出 ring 有 live retention 与 settled retention，`JobView.output` 暴露 `total/earliest/spillPaths`；model 的 consuming cursor 与 observers 的 absolute offsets 读同一批字节且互不干扰（`docs/subsystems/jobs.md:69-151/238-321`）。

Jobs 默认值（源码核实）：`maxConcurrentJobsPerOwner = 10`、`retainBytes = 262144`、`settledRetainBytes = 16384`、`pumpPollMs = 150`（`packages/jobs/jobs-local/src/index.ts:34-44`）。

Schedule 的特别之处：target 有三种——`session`（已有 Session）、`new_once`（先 reserve Session id，首次投递时创建并复用）、`new`（每次投递创建 Session）；每次投递有 60 秒 floor；`newSessionIntervalSeconds` 可提高 `new` 的间隔；reused-Session task 会占住执行 slot 直到目标 Agent idle，期间发生的 occurrence coalesce（`docs/subsystems/schedule.md:78-84/124-131`）。`schedule/resolve-agent` 是 waterfall，embedding 拥有 activation，Web controller 是 fallback（`packages/schedule/schedule/src/index.ts:72`）。

#### PTC 的定位

PTC（Programmatic Tool Calling）不是"另一个工具"，而是**通用程序执行 seam**：

- `PtcRuntime`（`packages/ptc-runtime/ptc-runtime/src/index.ts:86`）定义 `language`（Node provider 为 `'typescript'`）、`resolve(request) -> spec`、`run(spec) -> result`、`release(owner)`、`registerEnvironmentInitializer(program)`；bindings 是 host-provided async functions，按 namespace 暴露为 program global；参数与返回值必须是 lossless JSON，`PtcImage` / `PtcInspectableValue` 是受控扩展。
- `PtcRunResult` 的失败分类是**正交**的：`exception | timeout | abort | worker-exit | invalid-output | output-limit | protocol | sandbox-unavailable`；program 失败是 result 字段，不是 `run()` reject（`docs/subsystems/ptc-runtime.md:231-253`）。
- `NodePtcRuntime`（`packages/ptc-runtime/ptc-runtime-node/src/index.ts:24`）在启动进程时施加 `sandboxPolicy`，支持 `persistent-in-memory`（per-Agent retained REPL）、`per-call`（fresh process）、`vm-script`（top-level await + optional script persistence）三种模式；`replScoped`、heap/output/control limits 均 config 化（`packages/ptc-runtime/ptc-runtime-node/README.md#configuration`）。
- 两个消费者：`tool-executor-ptc` 提供 reserved `run_code` 传输与 TypeScript SDK，子调用走同一 tool pipeline；`workflow-ptc` 用同一个 Node PTC 进程运行时执行 workflow VM 与 helpers，脚本 `agent()` 通过 `ctx.subagents.startActivation` 扇出（`packages/workflow/workflow-ptc/src/host.ts:218`；`packages/workflow/workflow-ptc/src/index.ts:120/136/169`）。

定位一句话：**PTC 是"程序作为工具调用的载体"的通用执行后端；workflow 是建立在 PTC 与 subagent 之上的一等 orchestration consumer；jobs 是可被任何长任务使用的通用后台运行时。**

### 4.14 Web / LSP / MCP / Attachment / User questions / Deliverables / Session title

#### Web

一个 `ctx.web` 服务承载**两个操作**（search、fetch），因为二者共享 provider 选择策略、abort/error 词汇与产品配置 API；模型侧 schema/prompt/presentation 全在单一 `dsh-tool-web` consumer（`docs/subsystems/web.md:9-11`）。

- `WebSearchRequest` 每请求一个 `query`；consumer 接受 `queries[]` 并 fan-out；`maxResults` 由 consumer 拥有、seam 在返回时强制截断并置 `truncated`（`docs/subsystems/web.md:13-58`）。
- `WebFetchRequest` 刻意省略 timeout/format/prompt；HTTP 非 2xx 是**结果**而不是异常，`WebError` 只用于"无法安全获取或表示资源"（`docs/subsystems/web.md:80-113`）。
- provider 可用性：`available(): boolean` 是廉价 LOCAL 检查（凭证存在、配置可解析），**不得发网络请求**；`ready(llmProvider): Promise<boolean>` 是配置级认证检查，也不得发网络请求。`searchReady`/`fetchReady` 只问会被选中的 provider；选择失败时回答 true，因为操作本身会以结构化 `WebError` 报告（`docs/subsystems/web.md:130-134`）。
- 选择规则（源码 `packages/web/web/src/index.ts:229-272`；文档 `docs/subsystems/web.md:166-174`）：配置 id 且已注册可用 → 它；配置 id 未注册 → `WEB_PROVIDER_CONFIGURED_MISSING`；已注册但不可用 → `WEB_PROVIDER_CONFIGURED_UNAVAILABLE`；未配置 search id 时按模型 route 的固定偏好（`deepseek-official`/`deepseek-account` → `deepseek-official`，其他 route → `deepseek-search-api`）；未配置且恰好一个可用 → 它；多个可用 → `WEB_PROVIDER_AMBIGUOUS`；没有可用 → `WEB_PROVIDER_UNAVAILABLE`。选择在每次操作时解析，因此设置改动下一次即生效。
- 错误分类分 owner：seam-neutral codes（`WEB_PROVIDER_UNAVAILABLE`、`...CONFIGURED_MISSING`、`...CONFIGURED_UNAVAILABLE`、`...AMBIGUOUS`、`WEB_DUPLICATE_PROVIDER`、`WEB_ABORTED`、`WEB_PROVIDER_ERROR`）由 `WebRuntime` 合同定义；fetch transport codes（`WEB_INVALID_URL`、`WEB_BLOCKED_URL`、`WEB_REDIRECT_BLOCKED`、`WEB_FETCH_TOO_LARGE`、`WEB_FETCH_TIMEOUT`、`WEB_UNSUPPORTED_CONTENT_TYPE` 及 DNS/connection/TLS 等）由 `web-fetch-http` 拥有，换 backend 不必沿用（`docs/subsystems/web.md:144-146`）。
- 网络策略：shipped presets 在所有 sandbox/approval 模式下都暴露 `web_fetch`，不加 per-call confirmation；file sandbox 不治理 Web 网络访问；HTTP provider 不限制目标地址（loopback/private/cloud metadata 均可），需要网络限制的部署必须用 network confinement、`tools/pre-execute` policy 或禁用 fetch（`docs/subsystems/web.md:138-142`）。

#### LSP

`ctx.lsp` 只暴露四种语义查询：`goToDefinition`、`findReferences`、`goToImplementation`、`hover`；是闭集，新增操作是编译期强制变更。位置/范围是 zero-based UTF-16（与协议一致），模型工具的 one-based 光标由 tool 层转换（`docs/subsystems/lsp.md:9-20`）。provider 拥有 stable branded id 与独占的小写 leading-dot 扩展名映射；`registerProvider` 原子保留 id 与全部扩展名，冲突/非法输入不发布任何东西；每 query 按扩展名选择，无匹配抛 `LSP_UNAVAILABLE`；seam 不暴露 protocol 类型、process/document 控制或 JSON-RPC escape hatch（`docs/subsystems/lsp.md:114-116`；`packages/lsp/lsp/src/index.ts:101/157`）。`lsp-stdio` 通过 `ctx.fs` 读源码/containment，通过 `ctx.subprocess` 启动 server（`packages/lsp/lsp-stdio/src/index.ts:36/162/173`）。

#### MCP

MCP 不发布共享 `ctx.mcp` 服务：每个 server 是一个 per-server connection plugin（`dsh-mcp-client`），manager 发布 `ctx.mcpManager` 管理 Settings 配置与插件注册的 server fleet，`ctx.mcpResources` 提供 scoped 的共享 resource tools，`ctx.mcpClientHost` 是 manager 用来 validate/mount/probe/authorize 的 host 服务（`packages/mcp/mcp-client/src/host.ts:56`；`packages/mcp/mcp-manager/src/index.ts:171`；`packages/mcp/mcp-resources/src/index.ts:58`；`docs/subsystems/mcp.md:41-47`）。发现的 MCP tools 被适配成普通 harness tools，具备 cancellation、permission checks、recorded results 与 supported image output；server `isError`/请求失败抛 `McpToolError`（`MCP_TOOL_ERROR`、`MCP_CONNECTION_CLOSED`、`MCP_TIMEOUT` 等）并区分"outcome 是否已知"（`docs/subsystems/mcp.md:53-58`；`packages/mcp/mcp-client/src/diagnostic.ts:52-86`）。不支持：prompt templates、human-input elicitation、task-based execution、resource subscriptions（`docs/subsystems/mcp.md:100-105`）。

#### Attachment

`AttachmentStore`（`packages/attachment/attachment/src/index.ts:77`）是不可变二进制 seam：producer 把 bytes 交给 `ctx.attachments`，只有对象 durable 后 service 才发布 content-addressed reference；Session events 与 model-visible attachment blocks 只携带 reference + metadata，绝不携带 browser object URL、host temp path、provider URL 或 base64（`docs/subsystems/attachment.md:5`）。本地 provider 的存储根是 `<DSH_HOME>/attachments/v1`（`packages/attachment/attachment-local/src/index.ts:192`）。`ctx.fileUploads` 独立负责 browser 文件传输与 staged receipt，绑定到接收 Agent 的 exact Session（`docs/subsystems/attachment.md:5`；`docs/subsystems/attachment.md:313-381`）。接收 user message 时，image 在 user event append 之前就移到 durable store；结构化 model image output 遵循同一 persist-before-event 规则。

#### User questions

`ctx.userQuestions` 是 provider-neutral 的人类问答 vocabulary + scoped answerer waterfall。`ask(request)` 对一个或多个 question 收集结构化答案；没有 answerer 时以 `NO_PROVIDER` 拒绝（`packages/interaction/user-questions/src/index.ts:364-367`）。带 agent 的 ask 只对 exact live ordinary Session 有效；delegated subagent caller 被 `DELEGATED_CALLER` 拒绝（`:142-148`）；非 HarnessError 的 answerer 失败归一为 `PROVIDER_ERROR`（`:377-386`）。

定时问题（timed `ask_user_question`）有一个 bounded foreground window；窗口内回答则返回答案，否则返回 `{ pending: true, callId }`。`userQuestions` projection 折叠 `open`/`continued`/`settled`，只跟踪 header 中声明了 timed schema 的调用；late reply 通过 `answer` Remote 以 `user-question-reply` user message 进入新 turn（`docs/subsystems/user-questions.md:123-208`）。plan review 与 CUA approvals 不带 `wait`/`timeout`，因此永远不进入 `continued`，避免被 share viewer 回答（`docs/subsystems/user-questions.md:236-270` 的注释是重要安全理由）。

#### Deliverables 与 Session title

`deliverables` 由两个 log-only 事件组成：`deliverables/presented`（`present` 工具声明的文件）与 `workspace/changes`（每个 top-level turn 停止时，基于 git 工作树 turn-start/turn-end 快照与 file-tool edit 的 whole-file capture 生成变更摘要）。摘要本身不在 log 里，而是 `workspaceChanges.summary(sessionId, seq)` 在 Session live 期间提供；Host 重启后旧 turn 没有 changed-files card（`docs/subsystems/deliverables.md:138-140`）。两者都不进模型。

`sessionTitle` 是 log-backed latest-wins 状态：`session/title` log-only 事件携带 title、message seqs、source（`fallback | provider | user`）；service 拥有 deterministic fallback、latest-title fold、唯一可选异步 provider 注册；用户显式 rename 会 pin title 并停止自动生成（`docs/subsystems/session-title.md:9-63/166-208`）。

---

## 5. 主流程数据流

### 5.1 一次模型工具调用的完整路径

1. 模型消息包含 tool-call block；executor（native 或 PTC）解析 raw batch；`tool/call` Session event 在**执行前**记录；UI 显示 pending card。
2. 管线 `prepare()`：快照参数为 lossless JSON，分配 correlation token；检查 caller cancellation。
3. `tools/pre-execute` waterfall（scope-filtered by agent）：hooks、permission policy、sandbox policy 监听器依次决定 `allow/deny/cancel/ask`。
4. 若 `ask`：`ctx.approval.request` 读取 session 的 approval policy（`never` 在 dispatch 前拒绝），append `approval/asked`，运行 `approval/request` answerer waterfall（CLI/GUI/ACP），append `approval/decided`，返回闭集 outcome；非 `allowed-once` 变成带 `ApprovalError` 的 deny。
5. 若 decision 为 allow：`tools.checkGuards(exec)` 运行单调 guard（任何 denial 立即终止，不能翻回）。
6. `tools/execute` waterfall 包裹 dispatch；tool body 执行。
7. 工具内部按需调用 seam：`ctx.fs` 的 mutation 先 dispatch `fs/write-intent|edit-intent|delete-intent`，成功后 emit `fs/observed`；`ctx.shell.resolve(request)` 得到 spec，`ctx.shell.execute` 内部经 `ctx.sandboxPolicy.resolve({session})` → `ctx.sandbox.confine(argv, policy)` → `ctx.subprocess.spawn`；后台进程注册为 `ctx.jobs.start(...)`。
8. `projectContent` 安装 execution-prepared content；`tools/post-execute` waterfall 可 accept/replace/block/add context。
9. `finalizeContent` 执行最后的 content-only invariant；`tools/result` 同步通知观察者（deep-frozen outcome）。
10. `tool/result` Session event 记录唯一 model-facing outcome；active batch 的 additionalContexts 在结果之后以 `user/message` 注入。

### 5.2 一次子代理委派

1. `tool-subagent` 选择 provider name（`spawn`/`fork`/`acp`/`codex`/`claude-code`/`dsh-sdk`），构造 `SubagentActivationSpec`；`ctx.subagents.startActivation` 校验 exact live parent、reserved childId 与 start-time capabilities。
2. Manager 预留 sibling name 与 tree capacity，解析 cwd（相对 parent cwd 解析，缺省在 admission 时捕获 parent 当前目录）。
3. 若 provider 有 `prepareContinuable`：`startLocal` 预留 durable child Session identity，provider 返回 `ContinuableCreateSpec`（可选 parent log prefix seed），manager 创建 child Agent、投递 initial prompt 到 inbox，后续 input admission/cold resume/dispose 全由 manager 拥有。
4. 若 provider 只有 `start`：`startExternal` 调 `provider.start(resolvedRequest)` 得到 `SubagentRun`，manager 保留 handle，result 走 `run.result`。
5. `subagent/start` emit；child 完成后 `subagent/end` emit；parent-delivery 的 child 进入 `subagentCatalog` projection；`SubagentActivation.result` 在 teardown 与通知结束后 settle。
6. `sendMessage` 在 root tree 内可向 running/idle/cold continuable member 投递；`interrupt` 需要 trusted user 或 exact live ancestor；`drainDescendants` 关闭 admission 并等待整棵树 teardown。

### 5.3 一次 compaction

1. 触发：`agent/pre-step` 对已提交 request header 的 pressure 检查，或 `agent/request` 对变更 destination 的检查，或 `agent/request-error` 的失败恢复；也可由 `/compact` 手动触发 `compactNow`。
2. `compaction-basic` 在 pressure/overflow 合格后先调用 `ctx.toolResultPruner.pruneSession`，再通过 `ctx.tokenMeter` 重新测量。
3. 选择 balanced range；append `compaction/start`（自动时带 turn number，手动时 `turn: null`）作为锁。
4. 通过 `ctx.llm.stream()` 或配置的 summarizer 生成 summary；append `compaction/summary`（含 shadowed range/seqs/token count、provider/model、可选 rawOutput/usage）。
5. append 一条 `user/message`，`surfaceOp: { op: 'replace', startSeq, endSeq }`，内容是 summary；这是 surface 的实际替换点。
6. append `compaction/end`；失败也写 `end`（带 `error`）。

### 5.4 一次 schedule 投递

1. Host timer 到期；runtime 与 management writes 共享一个 FIFO。
2. 目标 `session` 或 `new_once` 通过 `schedule/resolve-agent` waterfall 解析为 live Agent（embedding 拥有 activation，Web controller fallback）；`new` 则创建新 Session。
3. 检查 archived/delivery floor（每 task 至少 60 秒；`new` 的 `newSessionIntervalSeconds` 可更高）。
4. Session inbox 持久化（durable inbox write）先于 task receipt 写；receipt 记录 `scheduledAt`、`deliveredAt`、`messageId`、`targetSessionId`。
5. 成功后 commit task 的下一次 occurrence 与 delivery history；崩溃在两次存储之间可能重复一次投递（`docs/subsystems/schedule.md:131`）。

---

## 6. 契约与类型（精简签名）

以下为承重契约的精简签名；完整 JSDoc 在源码，`docs/subsystems/*.md` 的 `type-equiv` 块与之对齐。

### 6.1 SandboxPolicy / SandboxExecutionPolicy

```ts
type SandboxMode = 'read-only' | 'workspace-write' | 'danger-full-access'
type ConfinedSandboxMode = Exclude<SandboxMode, 'danger-full-access'>
type SandboxEnforcement = 'full' | 'partial'

interface SandboxExecutionPolicy {
  mode: SandboxMode
  workspaceRoot: string
  additionalWritableRoots?: readonly string[]
  sessionId?: SessionId
}

interface SandboxPolicy extends SandboxExecutionPolicy {
  mode: ConfinedSandboxMode
}

interface ConfinedArgv {
  argv: string[]
  enforcement: SandboxEnforcement
  denialSignatures: readonly string[]
  runnerFailureRules: readonly RunnerFailureRule[]
}

abstract class SandboxProvider extends Service {
  abstract confine(argv: readonly string[], policy: SandboxPolicy, signal?: AbortSignal): Promise<ConfinedArgv>
}

class SandboxPolicyService extends Service {
  readonly defaultMode: SandboxMode
  resolve(request?: { session?: Session; mode?: SandboxMode }): SandboxExecutionPolicy
  registerWritableRoot(session: Session, directory: string): () => void
  overrideOf(session: Session): SandboxMode | undefined
}
```

证据：`packages/sandbox/sandbox/src/index.ts:38-133/207-225`；`packages/sandbox/sandbox-policy/src/index.ts:212-278`。

### 6.2 ApprovalOutcome / ApprovalService

```ts
type ApprovalRequestId = Branded<'ApprovalRequestId'>
type ApprovalOutcome = 'allowed-once' | 'rejected' | 'cancelled' | 'unavailable'
type ApprovalPolicy = 'ask' | 'never'

interface ApprovalRequest {
  readonly agent: Agent
  readonly toolName: string
  readonly callId?: ToolCallId
  readonly reason?: string
  readonly displayReason?: { readonly en: string; readonly [locale: string]: string }
  readonly signal?: AbortSignal
}

class ApprovalService extends Service {
  setPolicy(agent: Agent, policy: ApprovalPolicy): void
  request(req: ApprovalRequest): Promise<ApprovalOutcome>
  overrideOf(session: Session): ApprovalPolicy | undefined
}

// session events (log-only audit)
'approval/asked':   { id: ApprovalRequestId; toolName: string; callId?: ToolCallId; reason?: string }
'approval/decided': { id: ApprovalRequestId; outcome: ApprovalOutcome }
'approval/policy':  { policy: ApprovalPolicy; source?: 'delegation' }

// answerer waterfall
'approval/request'(req: ApprovalRequestEvent, next: () => Promise<ApprovalOutcome>): Promise<ApprovalOutcome>
```

证据：`packages/interaction/user-approval/src/types.ts:32-93`；`packages/interaction/user-approval/src/index.ts:118-334`。

### 6.3 SubagentStartRequest / SubagentProvider / SubagentRun

```ts
interface SubagentCapabilities {
  readonly agentOptions: boolean
  readonly agentPreset: boolean
  readonly outputSchema: boolean
  readonly depthLimit: boolean
}

interface SubagentStartRequest {
  readonly cwd?: string
  readonly agentPreset?: string
  readonly label?: string
  readonly prompt: ContentBlock[]
  readonly parent: Agent
  readonly signal: AbortSignal
  readonly agentOptions?: AgentOptions
  readonly outputSchema?: ObjectJsonSchema
  readonly maxDepth?: number
}

interface SubagentActivationSpec extends Omit<SubagentStartRequest, 'label' | 'signal'> {
  readonly provider: string
  readonly label: string
  readonly name?: string
  readonly childId?: SessionId
  readonly signal: AbortSignal
  readonly delivery: 'parent' | 'caller'
}

interface SubagentProvider {
  readonly name: string
  readonly capabilities: SubagentCapabilities
  readonly inheritsParentContext: boolean
  readonly agentRouteDefaults?: Readonly<{ provider: string; model: string }>
  start?(request: ResolvedSubagentStartRequest): Promise<SubagentRun>
  prepareContinuable?(request: ContinuableCreateRequest): Promise<ContinuableCreateSpec>
}

interface SubagentRun {
  readonly id: SessionId
  readonly result: Promise<SubagentResult>
  dispose(): Promise<void>
}

class SubagentRuntime {
  registerProvider(provider: SubagentProvider): () => void
  getProvider(name: string): SubagentProvider | undefined
  startActivation(spec: SubagentActivationSpec): Promise<SubagentActivation>
  // + rootOf/capacityOf/namesOf/resolveName/sendMessage/interrupt/drainDescendants/listDescendants
}
```

证据：`packages/subagent/subagent/src/types.ts:140-242/304-373`；`packages/subagent/subagent/src/index.ts:259-299/538-616`。

### 6.4 CompactionEngine

```ts
type CompactionTrigger = 'pressure' | 'context-overflow'

abstract class CompactionEngine extends Service {
  abstract compactIfNeeded(agent: CompactionAgentContext, trigger: CompactionTrigger, signal: AbortSignal): Promise<CompactionResult | null>
  abstract compactNow(agent: ManualCompactAgentContext, signal: AbortSignal, sourceCommandId?: CommandId): Promise<CompactionResult | null>
  abstract compactRegion(start: SessionSeq, end: SessionSeq, agent: CompactionAgentContext, signal?: AbortSignal): Promise<CompactionResult>
}

interface CompactionResult {
  compactionId: CompactionId
  sourceCommandId?: CommandId
  startSeq: SessionSeq
  summarySeq: SessionSeq
  endSeq: SessionSeq
  summary: ContentBlock[]
  shadowedRange: { start: SessionSeq; end: SessionSeq }
  shadowedSeqs: SessionSeq[]
  shadowedTokenCount: number
}
```

证据：`packages/compaction/compaction/src/index.ts:119-194`；`packages/compaction/compaction/src/types.ts:93-120`。

### 6.5 工具守卫与 decision

```ts
type PreToolDecision =
  | { kind: 'allow' }
  | { kind: 'deny'; reason: string; info?: ToolErrorInfo }
  | { kind: 'cancel' }
  | { kind: 'ask'; reason?: string; displayReason?: { readonly en: string; readonly [locale: string]: string } }

type PostToolDecision =
  | { kind: 'accept'; content?: ContentBlock[]; value?: never; additionalContexts?: UserMessage[] }
  | { kind: 'accept'; value: JsonValue; content?: never; additionalContexts?: UserMessage[] }
  | { kind: 'block'; feedback: ContentBlock[]; info?: ToolErrorInfo; additionalContexts?: UserMessage[] }

type ToolGuard = (execution: Readonly<ToolExecution>) => string | ToolGuardDenial | undefined

abstract class ToolsService {
  guard(guard: ToolGuard): () => void
  checkGuards(exec: ToolExecution): ToolGuardDenial | undefined
  execute(input: ToolBatchInput): Promise<ToolBatchResult>
}
```

证据：`packages/core/tools/src/contracts.ts:366-418`；`packages/core/tools/src/index.ts:376-402`；`packages/core/tools/src/events.ts:8-56`。

### 6.6 其他关键契约（摘要）

- `SubprocessSpawnSpec`：`argv`、`cwd`、`stdio`（`stdin: 'ignore'|'pipe'|{data}`；`stdout/stderr: 'pipe'|'inherit'|SubprocessCollect`）、`graceMs`、`signal?`、`env?`；**无默认**（`docs/subsystems/subprocess.md:91-133`）。
- `ShellExecRequest` / `ShellExecSpec`：request 可选字段由 `resolve()` 补全；spec 必填（`docs/subsystems/shell.md:13-107`）。
- `JobSpec` / `JobHandle` / `JobHooks`：producer 声明 identity/owner/output sources/starter；runtime 拥有 id/lifecycle/ring（`docs/subsystems/jobs.md:69-197`）。
- `WorkflowStartRequest` / `WorkflowRun`：`script`、`meta`、`args?`、`subagentProvider?`、`maxTotalAgents?`、`parent`、`signal?`；run 有 `meta/result/cancel/dispose`（`packages/workflow/workflow/src/runtime-types.ts:19/40`）。
- `PtcRunRequest` / `PtcRunSpec`：`program`、`bindings`、`cwd?`、`timeoutMs? | null`、`sandboxPolicy?`、`stateOwner?`、`signal?`；spec 保证 cwd 与 timeout 已解析（`docs/subsystems/ptc-runtime.md:9-65`）。
- `LspQueryRequest` / `LspQueryResult`：四种 operation，zero-based UTF-16，closed result union（`docs/subsystems/lsp.md:40-112`）。
- `TerminalBackend` / `TerminalBackendSession` / `TerminalSendResult`：backend 只负责 spawn，service 负责 publish/授权/cleanup（`docs/subsystems/terminal.md:25-87`）。

---

## 7. 设计取舍

1. **逐调用策略（per-call policy）而不是 provider 状态。** `SandboxPolicy` 每次调用携带，允许同一 provider 同时服务不同 policy（bash read-only、child agent 的 state dir writable、获批提权的一次性更宽 policy）。代价是每次 resolution/validation 的开销与调用方必须传对 policy；收益是并发正确性与提权语义清晰（`packages/sandbox/sandbox/src/index.ts:78-89`）。

2. **策略解析集中在 `ctx.sandboxPolicy`，enforcement 方言留在 provider。** bash 与 fs 不会 confine 到不同根；每个 backend 保留自己的 denial/runner-failure 方言。代价是 policy service 成为强依赖（缺失时插件加载失败）；收益是"一个根、两种执行"的一致性（`docs/capability-seams.md:805`；`packages/shell/tool-bash/src/index.ts:253-257`）。

3. **抽象的 Service Definition 用抽象 class，而不是 TS interface。** 这样 service key、生命周期、Cordis 注入、duplicate-service 检测都是运行时事实；代价是 Definition 包必须依赖 Cordis。ADR 明确"a definition may be an abstract class or a concrete registry service; it is never a TypeScript interface"（`2026-06-13-capability-seams.md`）。

4. **单实现 vs 命名 registry。** 执行世界（fs/subprocess/sandbox/shell/compaction/workflow）一个 context 只允许一个实现；多来源能力（skills/web/lsp/subagent）允许多 provider 并存。判断标准是"同一时刻是否需要多个实现同时服务"；单实现换来确定性，registry 换来可组合性。

5. **审批闭集 + fail-closed，而不是布尔。** `allowed-once` 是唯一授权；缺失 answerer 是 `unavailable` 而不是 false/true 二义；`never` 在 service 内部先于 answerer。代价是无持久 grant（需要用户重复批准），收益是不可绕过的安全默认。

6. **审计事件 log-only，不进模型 transcript。** `approval/asked|decided`、`sandbox/mode`、`permission/preset`、`plan/mode`、`compaction/*` 都不进 surface；模型只看到派生的 runtime-context snapshot 与工具结果。代价是模型无法直接引用完整决策历史；收益是 cache 稳定、隐私边界清晰、回放可重建。

7. **Plan mode 软约束，安全策略硬约束，两者不耦合。** 计划模式只贡献 prompt section 与 exit tool；sandbox/approval 独立生效。代价是用户可能误以为"plan mode 就安全"；收益是模式语义单一、不会因模式切换产生隐蔽权限变化。

8. **单调 guard 只能 deny。** guard 在 pre-execute 之后运行，返回 reason 即拒绝；没有 allow 结果，因此 listener 顺序不能把 deny 翻回 permit。这是防"策略插件互相覆盖"的关键设计（`packages/core/tools/src/contracts.ts:402-410`）。

9. **可选策略插件（如 fs-observation-policy）默认不启用。** 完整能力存在，但 shipped base 把 `fs-observation-policy` 设为 disabled；部署显式开启才有 read-before-write/edit。代价是默认行为比文档描述更宽松；收益是保持"裸 provider + 可选 policy"的可组合性，并避免对不需要的部署强加开销。

10. **Jobs / Schedule / Workflow 严格分层。** jobs 是进程内后台工作注册表，schedule 是 durable host timer，workflow 是脚本编排。代价是用户/模型要理解三个概念；收益是每个关注点独立演化，不会把"定时器"塞进进程 registry，也不会把"运行中的进程"塞进 durable store。

11. **PTC 做成通用程序运行时，而不是某个工具的实现细节。** `run_code` 与 workflow 共用同一个 Node PTC provider；bindings 是 lossless JSON，错误分类正交。代价是 provider 必须处理 hostile program、输出/控制预算、sandbox、retained state；收益是一个执行后端服务多个上层能力。

12. **SSH 用一个 helper 提供 fs/subprocess/sandbox 三个 provider，而不是为每个能力写远程适配器。** 代价是接口更宽（fs/subprocess 必须约定同一 execution world），helper 协议复杂（独立 SSH channel、TLS-PSK、lease、digest 校验）；收益是 Bash/PTY/LSP/PTC 零改动迁移，远程行为与本地语义一致。

13. **Web 两个操作一个服务。** search 与 fetch 不共享 request schema，但共享 provider 选择、abort/error 词汇、产品配置 API；代价是 `searchX`/`fetchX` 并行方法对；收益是"一个产品问题（如何上网）一个 owner"。

14. **Skills 用分层 registry + rank，而不是单一全局目录。** 最近的 scope layer 赢同名，rank 只在 layer 内决定重复；代价是缓存与失效逻辑复杂；收益是 preset/agent 可以拥有自己的 skill 集，repository 插件与 host 不互相污染。

---

## 8. 优势

1. **Fail-closed 是结构性的，不是文档口号。** 沙箱、审批、fs 观察、web 选择、jobs controller、subagent capability 都有明确的"不可用时拒绝"分支与结构化错误码。
2. **执行世界可移植。** `fs + subprocess` 成对契约让 Bash/PTY/LSP/PTC 一起迁移；SSH 家族证明了这个设计不是纸上谈兵。
3. **策略状态事件溯源。** sandbox mode、approval policy、permission preset、plan mode、goal、compaction 全部可从 Session log 回放；审计与恢复共用一套机制。
4. **enforcement 与 policy 解耦。** `SandboxPolicy` 解析与 `ConfinedArgv` 执行分离；provider 报告 `full/partial`，consumer 自行决定是否接受 partial。
5. **审批一次性 + 审计对。** `allowed-once` + `approval/asked|decided` 让每次授权可追溯；`never` 先于 answerer 判定，防注册顺序绕过。
6. **工具管线可扩展且不可提权。** pre-execute/post-execute waterfall 允许 hooks/policy 组合；monotonic guard 保证拒绝不可被后续插件翻回。
7. **错误分类细且稳定。** `SANDBOX_*`、`FS_*`、`APPROVAL_*`、`WEB_*`、`MCP_*`、`LSP_*` 都可在不解析 message 的情况下路由。
8. **多来源能力有 registry，执行能力有单例。** 该组合的地方组合（skills/web/lsp/subagent），该确定的地方确定（fs/subprocess/sandbox/shell/compaction/workflow）。
9. **Model-facing 契约稳定。** 换 provider 不改工具 schema/prompt；模型不需要知道本地/远程/沙箱差异。
10. **文档与生成式目录降低了漂移。** `capability-seams.md`、`tool-catalog.md`、`config-catalog.md`、`persistence-catalog.md` 由脚本生成并有 freshness gate；子系统页有 `type-equiv` 抽取校验。即便如此，仍需以源码为准（见下一节）。

---

## 9. 局限与风险

1. **沙箱词汇只覆盖文件效应。** 网络、进程可见性、设备、IPC 均不在 `SandboxMode` 内；`web_fetch` 在所有 sandbox 模式下都可用，且 HTTP provider 不限制 loopback/private/cloud metadata 目标（`docs/subsystems/sandbox.md:11`；`docs/subsystems/web.md:138-142`）。需要网络隔离的部署必须另加 network confinement 或 `tools/pre-execute` 策略。
2. **Windows 强制不完整。** Windows ACL backend 对 extra writable roots 不检查；对 hard-link、unconfined read、AppContainer ACL 有已知边界；`enforcement: 'partial'` 时要求绝对边界的 consumer 必须自行拒绝（`docs/subsystems/sandbox.md:11/30`；`packages/sandbox/sandbox-local/README.md`）。
3. **没有中央逐工具 allow/deny 策略引擎。** 默认 `workspace-write + ask` 并不意味着每个 bash 命令都会弹审批；审批由 hooks、experimental auto-review、per-tool escalation 触发。希望"所有写操作必须逐次批准"的部署需要自己写 `tools/pre-execute` 策略或启用 auto-review（后者本身是 experimental，可能放行不安全操作或拒绝有用工作）。
4. **`fs-observation-policy` 默认关闭。** 默认部署下 `edit` 不需要先读、`write` 无条件覆盖；read-before-write/edit 只是可选能力（`packages/bundle/base/cordis.patch.yml:298-300`）。
5. **Jobs 是 process-local。** `job/settled` 可能缺失（teardown 先关闭 writer/信号退出/硬进程丢失）；registry 不跨进程恢复；`done` 的完成不代表资源已释放（`docs/subsystems/jobs.md:27-31`）。
6. **Schedule 依赖 Host 运行，且崩溃可能重复投递。** inbox 持久化先于 receipt 写；两次存储之间崩溃会重复一次投递；archive stop 会删除 active tasks（`docs/subsystems/schedule.md:124-131`）。
7. **Workflow/PTC 的 sandbox 只限文件。** workflow 明确"Network access is not restricted by the file policy"；VM 不是安全边界，代码能到 Node 就受 runtime 的文件策略约束（`packages/workflow/workflow-ptc/README.md#file-policy-and-cancellation`）。
8. **Plan mode 是软约束，且 pending selection 可能丢。** turn 最终 pre-step 之后的选择是 process-local；进程退出会丢（`docs/subsystems/plan.md:17`）。
9. **Approval 没有持久 "always allow"。** 每次敏感操作都要重新批准（除非把 policy 切到 `never`/full access）；对交互体验是负担，但这是安全取舍。
10. **Subagent external execution 不支持 follow-up。** ACP/Codex/Claude Code/DSH SDK 是一次性执行；只有 local continuable child 能收消息、冷恢复、被 interrupt（`docs/subsystems/subagent.md:207-209`）。
11. **Skills 发现限制。** 不支持递归 `**/SKILL.md`；一个 failed root 不贡献候选，低优先级同名 skill 可能接管 catalog/body 直到恢复；watcher 失败会让 observation incomplete（`docs/subsystems/skills.md:77-81`）。
12. **MCP 功能缺口。** prompt templates、elicitation、task-based execution、resource subscriptions 不支持；resource tools 需要调用方 scope 内可见的 configured server（`docs/subsystems/mcp.md:100-105`）。
13. **SSH 不重连、不 replay。** 连接丢失使 pending operations invalid；客户端不会对可能已执行的动作重放；Web workspace 视图需要单独集成（`docs/subsystems/ssh.md:17-27`）。
14. **文档与部署配置的差异容易被误读。** 例如 permission presets 的 schema default 只有两个 preset，而 base bundle 配置了三个；`fs-observation-policy` 文档描述完整能力但 base 默认 disabled。生成式目录降低了漂移，但"文档说的默认"与"随包部署的默认"仍需分开读。
15. **强依赖 Cordis 的运行时语义。** Service Definition 是抽象 class、注册是 effect-scoped、duplicate service 会抛错；这带来可组合性，也把框架耦合进每个 Definition 包。AOX 若不用 Cordis，需要自己实现等价的 service registry/effect 生命周期。

---

## 10. 对 AOX 的具体架构启示（Rust 核心 + TUI/GUI 双原生前端）

以下不是"照搬 DSH"，而是把这个子系统验证过的机制映射到 AOX 的技术栈。

### 10.1 用 Rust trait + 组合根落地 seam 三元组

- 为每个可替换能力定义 **Definition crate**（只含 trait、词汇类型、结构化错误码），**Provider crates**（实现 trait），**Consumer crates**（工具/前端只依赖 Definition）。
- trait 设计成 dyn-safe：避免泛型方法；用 `async_trait` 或 Rust 2024 的 async fn in trait（注意 dyn 兼容性）；所有跨边界值用 owned/serde 类型。
- 组合根（`AppBuilder`）负责选择 provider 并注入 `Arc<dyn Fs>`、`Arc<dyn ProcessRuntime>`、`Arc<dyn SandboxProvider>`、`Arc<dyn ApprovalService>`。TUI 与 GUI 共享同一个 core composition，只是替换 frontend answerer 与 presentation。
- 对"一个 context 只允许一个实现"的能力（fs/subprocess/sandbox/shell/compaction/workflow），在组合根做启动期 duplicate 检测并 fail loud；对多来源能力（skills/web/lsp/subagent），用 `HashMap<String, Arc<dyn Provider>>` + 注册/注销生命周期。

### 10.2 把"执行世界"作为一等契约

- 定义 `ExecutionWorld` 组合约束：`Fs` 与 `ProcessRuntime` 必须共享 path namespace/executable/process/terminal 语义。组合根在启动时校验 provider family 的 `world_id` 或 capabilities；不允许"本地 fs + 远程 process"这种半迁移。
- 把 PTY 作为 `ProcessRuntime::spawn_terminal` 的深原语（allocation、text I/O、foreground group、signal、TERM→KILL、quiescence）；LSP 只依赖 `Fs + ProcessRuntime::spawn`；Bash 只依赖 `ProcessRuntime::spawn`；PTC 依赖 `Fs + ProcessRuntime + Sandbox`。这样未来加 SSH/容器/远程沙箱时，Bash/PTY/LSP/PTC 零改动。
- 文件 target 用 opaque `TargetKey` + `process_path()/file_url()/contains()`，不要让 consumer 解析路径；版本 guard（`create_if_absent | replace_if_version`）放进 provider trait，保证 stale check 与原子替换在一个 critical section。

### 10.3 策略层：逐调用 policy + 单一 policy home + fail-closed

- 定义 `SandboxMode`（文件效应）与 `SandboxPolicy`（mode + workspace_root + extra_roots + session_id），每次 capability call 携带；`SandboxPolicyService::resolve(session, approved_mode)` 的优先级固定为 approved > session event > deployment default。
- `SandboxProvider::confine(argv, policy) -> Result<ConfinedArgv, SandboxError>`：返回 `argv + enforcement + denial_signatures + runner_failure_rules`；**禁止 silent unconfined passthrough**；无 backend 返回 `SANDBOX_UNAVAILABLE`。
- 把 denial 与 runner failure 分成两个正交分类器；runner failure 优先，因为"命令没跑"与"命令被挡"是不同产品事实。
- 文件侧 `FsSandbox` provider 与 Bash sandbox 读同一个 policy service，确保 root 一致；Windows 额外根只对文件工具生效这一事实要在 capability 描述里显式暴露。

### 10.4 审批：闭集 + 一次性 + 审计 + 双前端 answerer

- `enum ApprovalOutcome { AllowedOnce, Rejected, Cancelled, Unavailable }`；任何非 `AllowedOnce` 都必须 fail closed。
- `ApprovalService::request` 要求 open turn，append `approval/asked` 与 `approval/decided` 到 session log；事件 log-only，不进模型 transcript。
- `ApprovalPolicy { Ask, Never }` 作为 session 级事件；`Never` 在 service 内部、answerer 之前判定，防插件顺序绕过。
- TUI answerer：终端事件循环；GUI answerer：进程内 view models；两者都实现同一个 `Answerer` trait。ACP/自动化 bridge 只回答自己拥有的 agent。
- 提权（sandbox escalation）复用同一审批通道：严格更宽阶梯、`justification` 必填、`allowed_once` 只作用于该次调用。不要提供 "always allow" outcome；持久放权用 policy 切换表达。

### 10.5 工具管线：阶段化 + 单调 guard

- 在 core 定义固定阶段：`pre_execute`（可组合 policy/hook waterfall）→ `approval`（若 ask）→ `monotonic_guards` → `execute`（around wrapper）→ `post_execute` → `finalize_content` → `result_notify`。
- `Guard = fn(&ToolExecution) -> Option<Denial>`，**没有 Allow 返回值**；guard 只能拒绝或弃权，保证权限单调不升。
- `PreToolDecision` / `PostToolDecision` 用 Rust enum 表达 allow/deny/cancel/ask 与 accept/replace/block；不要让插件返回 `bool`。
- 为 PTC/程序化调用保留同一管线：子调用带 parent token，denial 变成 binding rejection；保证 call/result 相邻（若 AOX 未来支持程序化工具调用）。
- 把"默认拒绝"写进类型与错误码：未知工具、无审批通道、escalation 无 justification、sandbox 不可用、fs 未观察 edit、LSP 无 provider、web 多候选、jobs 无 controller、subagent capability 不匹配。

### 10.6 状态与事件：策略状态进 append-only log

- AOX 若采用事件溯源会话模型，把 `sandbox/mode`、`approval/policy`、`permission/preset`、`plan/mode`、`goal/change`、`compaction/*`、`job/registered|settled`、`approval/asked|decided` 都设计成 log-only 事件 + projection fold；模型可见的只是派生的 runtime-context snapshot。
- 每个 fold 要有 state version 与 schema；事件必须可重放；不把"当前 sandbox mode"存在外部 config store，否则重启/分叉会漂移。
- compaction 用 `start/summary/end` 括号锁：start 先写、end 最后写；崩溃留下 orphaned lock 而不是假完成。surface 替换用独立的 replacement message，不要直接改写历史事件。

### 10.7 权限预设：正交旋钮 + 派生状态

- `PermissionPreset { sandbox: SandboxMode, approval: ApprovalPolicy, name?, description? }`；预设只是两个旋钮的命名 bundle，不是 enforcement 本身。
- `custom` 作为派生状态（当前旋钮不匹配任何预设），永远不是可切换目标；`auto` 之类实验模式通过固定 hook 注册，不能由用户配置表伪造。
- 切换预设时先 append `permission/preset` 意图，再按需写 `sandbox/mode` / `approval/policy`；重复选择不写事件。

### 10.8 Subagent：命名 provider + 启动时能力协商 + manager 集中所有权

- `SubagentProvider` trait：`name`、`capabilities`（agentOptions/agentPreset/outputSchema/depthLimit）、`inherits_parent_context`、`start` / `prepare_continuable`。
- 本地 continuable child：manager 预留 child id 与 capacity，provider 只贡献 seed 决策（是否复制 parent 已完成 turn 的 prefix）；manager 拥有 prompt admission、cold resume、messaging、interrupt、teardown。
- 外部 one-shot：provider 返回 `SubagentRun { id, result, dispose }`；不支持 follow-up。能力不匹配在 start 前 `UNSUPPORTED_CAPABILITY`，不要运行时才发现。
- agent name 只做 model-facing reference；`SessionId` 是唯一 authority。root 叫 `lead`，路径用 `/` 分隔；解析名字不授予任何权限。

### 10.9 Agent Teams：事件溯源任务 DAG

- 任务快照存 Lead session log；每次 mutation append 完整快照 + `revision + 1`；`blocked_by` 做完整 DAG 校验（missing/duplicate/self/cycle）。
- owner 用 `SessionId`，不用名字；claim 要求 pending + 依赖 ready；release/edit/complete 要求 owner 或 Lead；reassign 只允许 Lead 且目标是 root 的 continuable descendant。
- `write_scopes` 只做 advisory 冲突提示，不做锁；任务板是协作工具，不是调度器。

### 10.10 Skills / Compaction / Web / Jobs / Schedule / Workflow

- **Skills**：分层 registry（global + per-scope）+ 每层 rank；项目根优先级 `.dsh/skills` > `.agents/skills` > custom > user > bundled；catalog 作为会话前缀的 durable system-reminder 注入，只含 name/description；加载 body 时重新校验 invocation policy。
- **Compaction**：optional engine trait（`compact_if_needed` / `compact_now` / `compact_region`）；log-only 事件；先 tool-result prune 再 summary；balanced range 保护 tool-call/result 配对；失败尝试也要留 log。
- **Web**：一个 service 两个 operation；provider `available()` 只做本地检查、`ready(route)` 只做配置检查；选择规则显式（configured id → missing/unavailable 错误；未配置时固定偏好或唯一可用；多候选 `AMBIGUOUS`）；fetch 非 2xx 是结果不是异常；seam-neutral 与 transport-specific 错误码分开。
- **Jobs**：process-local registry + owner fence + output ring + consuming cursor/non-consuming observers；start 前校验 owner 有 attached controller；`done` 表示资源释放而非工作完成。
- **Schedule**：durable task store 独立于 Session activation；七种 timing kind；三种 target；delivery floor；inbox 先写 receipt 后写（接受重复风险，换取不丢消息）；Host 不在时任务不投递。
- **Workflow**：一个 context 一个 engine；script + meta（JSON data，不执行脚本文本取 meta）；`agent()` 经 subagent seam 扇出；fatal error 必须杀死脚本而不是变成 `null`；观察事件只带数据快照，不带 live run handle。

### 10.11 TUI/GUI 双原生前端的特别考虑

- `ApprovalService` 与 `UserQuestionService` 的 answerer 是 frontend plugin：TUI 走终端事件循环，GUI 走进程内 view models；core 只依赖 trait。不要把 prompt 渲染放进 core。
- `PermissionPresetService` 的 `catalog()` / `current()` 是 Remote/前端可读的只读投影；GUI 的 Permissions selector 只做 `set`，不直接写 knob 事件。
- `TerminalSessionService` 与 `jobs` 的所有权按 exact Agent/Session 授权；GUI 展示列表时必须带 owner fence，不能凭 id 猜测。
- GUI 的 plan review、ask_user_question、approval 卡片共享同一个 question/answer 协议；plan review 与 approval 永远不带 timed wait，避免被只读 share viewer 回答。
- 在无界面测试或 answerer 缺席时，approval 与 user-questions 必须 fail closed（`unavailable` / `NO_PROVIDER`），不能默认放行。

### 10.12 建议的最小落地顺序（AOX）

1. 先定 `Fs` + `ProcessRuntime` 两个 trait 与 execution world 约束；实现 local provider。
2. 定 `SandboxPolicy` + `SandboxProvider` + `ConfinedArgv`；实现本地 backend（Linux bwrap/Landlock、macOS Seatbelt、Windows ACL 或先只做 fail-closed stub）。
3. 定 `ApprovalService` + session policy 事件 + TUI answerer；再接 GUI answerer。
4. 定 tool pipeline 阶段与 `Guard`；把 bash/fs 工具接上。
5. 加 `PermissionPreset` 与 plan mode（软约束）。
6. 加 jobs（后台进程）与 terminal（PTY）。
7. 加 skills（先 filesystem provider + catalog 注入）与 compaction（先 basic engine）。
8. 加 subagent（先 in-process spawn/fork）+ Agent Teams 任务板。
9. 加 web（search/fetch provider registry）与 LSP（stdio provider）。
10. 最后加 workflow/PTC（通用程序运行时）与 schedule（durable timer）。不要在第 1 步就把这些全部塞进 core。

---

## 11. 未决问题与核验缺口

1. 未运行任何测试或构建；所有结论来自静态阅读。DSH 的 `vitest` 套件没有执行，因此无法确认边界条件与并发行为。
2. 未深读 `sandbox-local` 的原生 runner 实现（bwrap profile、Seatbelt profile、Windows ACL SID/ACE 细节）与 `ssh-helper-runtime` 的完整协议；只读了 README 与主文件入口。
3. 未深读 `schedule` 的 v2 存储 schema、`storage-domain` 的版本迁移细节；只确认了 service 合同与 delivery 语义。
4. 未深读 `team/agent-team` 的 `journal.ts` 与 `projection.ts` 全部实现；任务 DAG/所有权/ CAS 已核实，但持久化事务细节未逐行核对。
5. 未深读 `skill` registry 的 layer/cache 全部实现；rank 与 root 已核实，cache key/失效细节来自文档。
6. 未深读 `experimental/auto-review` 的 reviewer prompt 与 deny/ask 映射；只知道它是 off-by-default 的 experimental per-call review。
7. 未深读 `goal` 的 continuation driver（哪个插件消费 `goal/activation-changed` 并启动下一轮）；goal 文档只覆盖 domain 与 service。
8. 未深读 `user-questions` 的 Client 实现（ui-approval/ui-question）与 Remote 事件投影；服务端语义已核实，前端展示链路未逐行读。
9. 未深读 `deliverables/workspace-changes` 的 git 快照与 whole-file capture 实现；只读了类型与事件契约。
10. 未深读 `mcp-manager` 的 OAuth/模板/重连全部实现；MCP 的错误码与资源可见性已核实，管理面细节来自文档。
11. `docs/subsystems/*.md` 的中文对照（`.zh.md`）未逐篇对照；本报告以英文原文与源码为准。
12. 行号基于提交 `4b399c3`；后续提交可能导致行号漂移。引用时建议用"文件 + 符号名"作为稳定锚点。
13. 没有评估性能（每次策略解析的开销、projection fold 成本、job ring 的内存占用）；这些是设计取舍而非缺陷，但 AOX 需要自己的基准。
14. 没有验证 DSH 的 Windows 实机行为；Windows ACL backend 的 partial enforcement 结论来自文档与源码注释。

---

## 12. 证据索引

以下为实际读过的关键文件与锚点（repo-relative；`~` 表示章节/符号而非精确行）。

### 文档

- `docs/capability-seams.md:4-831` — 服务图谱与 role/owner/implementations/consumers 表；关键行：`:782` `ctx.tools`、`:800` `ctx.subprocess`、`:801` `ctx.shell`、`:803` `ctx.terminals`、`:804` `ctx.sandbox`、`:805` `ctx.sandboxPolicy`、`:806` `ctx.approval`、`:807` `ctx.permissionPresets`、`:808` `ctx.ptcRuntime`、`:809` `ctx.fs`、`:810` `ctx.compaction`、`:811` `ctx.subagents`、`:813` `ctx.agentTeams`、`:816` `ctx.jobs`、`:817` `ctx.web`、`:824` `ctx.workflowEngine`、`:826` `ctx.lsp`。
- `docs/subsystems/sandbox.md:9-166` — modes、enforcement、per-call policy、ConfinedArgv、fail-closed。
- `docs/subsystems/approval.md:9-88` — identity/outcome、per-session policy、request、dispatch/audit。
- `docs/subsystems/permission-presets.md:9-77` — preset table、Auto、current/custom、switch。
- `docs/subsystems/plan.md:5-39` — soft guidance、logged state、pending selection、exit tool。
- `docs/subsystems/filesystem.md:5-386` — target identity、patch、write/edit guards、fs events、observed state、error taxonomy、no timeouts。
- `docs/subsystems/shell.md:5-235` — DSH env、request/spec split、ShellRunResult、sandbox info、ShellProcess。
- `docs/subsystems/subprocess.md:5-255` — executable lookup、DSH env、stdio、spawn spec、handle、terminal primitive。
- `docs/subsystems/ssh.md:5-29` — execution coordinates、transport/trust、lifetime/cancellation、composition scope。
- `docs/subsystems/mcp.md:5-105` — configuration、responsibilities、protocol/results、resources/instructions、limits。
- `docs/subsystems/skills.md:5-238` — provider registry、discovery priority、identity、summaries、lookup、session catalog、browser catalog。
- `docs/subsystems/compaction.md:5-135` — events、image offload、CompactionResult、service、failure codes、pruning outcomes。
- `docs/subsystems/subagent.md:5-430` — capabilities/activation、local children、names、messages、durable enumeration、results、provider contract。
- `docs/subsystems/agent-team.md:5-117` — identity/roster、messages、task DAG、web projection、replay。
- `docs/subsystems/goal.md:5-164` — identity/lifecycle、durable changes、requests/notifications、service behavior。
- `docs/subsystems/jobs.md:5-394` — ids/status、lifecycle records、producer contract、output ring、consumer views、events、service behavior。
- `docs/subsystems/schedule.md:5-133` — durable tasks、versioning、recurrence rules、targets、management、host delivery。
- `docs/subsystems/workflow.md:5-133` — start request、meta、result、run、failure discipline、events、durable chat records。
- `docs/subsystems/ptc-runtime.md:5-258` — run request/spec、bindings、output/failure taxonomy、service。
- `docs/subsystems/web.md:5-150` — two operations、search/fetch、provider availability、fetch network policy、errors、service。
- `docs/subsystems/lsp.md:5-189` — operations/coordinates、request/result、provider/service、failures。
- `docs/subsystems/terminal.md:5-91` — identity/readiness、backend/live session、send/retained output、ownership/durability。
- `docs/subsystems/attachment.md:5-178` — identity/verified metadata、commit payloads、store contract、file uploads。
- `docs/subsystems/user-questions.md:5-212` — options/intent、question item、request/answer、timed questions/late replies、errors。
- `docs/subsystems/deliverables.md:5-140` — PresentedFile、WorkspaceChangedFile、summary、diff、events。
- `docs/subsystems/session-title.md:5-153` — durable title state、auxiliary request record、provider input/output。
- `docs/tool-execution-pipeline.md:4-66` — pipeline graph and ordering.
- `.agents/notes/implemented/architecture/2026-06-13-capability-seams.md` — seam role definitions and terminology.
- `.agents/notes/implemented/architecture/2026-07-28-portable-execution-world-consumers.md` — fs+subprocess execution world and portable consumers.
- `.agents/notes/implemented/architecture/2026-09-11-posix-ssh-runtime.md` — SSH provider family decision, transport/trust, consequences.
- `packages/bundle/base/cordis.patch.yml:245-300` — shipped sandbox/approval/permission composition and `fs-observation-policy` disabled row.

### 源码

- `packages/sandbox/sandbox/src/index.ts:38-230` — SandboxMode/SandboxPolicy/ConfinedArgv/errors/abstract provider/confine.
- `packages/sandbox/sandbox/src/escalation.ts:44-263` — WIDER_MODES, validateEscalationArgs, approveEscalation.
- `packages/sandbox/sandbox-policy/src/index.ts:96-281` — Config/defaults, resolve precedence, workspace root, registerWritableRoot, overrideOf.
- `packages/sandbox/sandbox-policy/src/session-mode.ts:53-56` — setSandboxMode append path.
- `packages/sandbox/sandbox-local/src/index.ts:88-141` — platform runner chain/probes; `README.md#runner-selection`.
- `packages/interaction/user-approval/src/types.ts:32-93` — ApprovalOutcome and audit events + waterfall.
- `packages/interaction/user-approval/src/index.ts:118-334` — setApprovalPolicy, request, decide, never-before-dispatch, fail-closed normalization.
- `packages/interaction/permission-presets/src/index.ts:182-236/378-529` — Config/defaults, registerAuto, current/derive, set/apply, permission/preset.
- `packages/interaction/user-questions/src/index.ts:78-387` — ask/askTimed, NO_PROVIDER, caller validation, waterfall.
- `packages/core/tools/src/events.ts:8-56` — pre-execute/execute/post-execute/result event contracts.
- `packages/core/tools/src/contracts.ts:366-418` — PreToolDecision/PostToolDecision/ToolGuard.
- `packages/core/tools/src/index.ts:358-402` — executor selection, guard registration, checkGuards.
- `packages/core/tools/src/pipeline.ts:186-233/263-336/374-439/453-494/507` — prepare/dispatch/post-execute/approval resolution.
- `packages/shell/shell/src/index.ts:64-66` — ShellExecutor Definition.
- `packages/shell/bash-local/src/index.ts:97-98/259` — LocalBashExecutor, inject subprocess, spawn.
- `packages/shell/bash-sandbox/src/index.ts:45-189` — SandboxBashExecutor, execute, confine.
- `packages/shell/tool-bash/src/index.ts:253-281` — sandbox policy resolution and escalation approval.
- `packages/subprocess/subprocess/src/index.ts:124-126` — SubprocessRuntime Definition.
- `packages/subprocess/subprocess-local/src/index.ts:77` — LocalSubprocessRuntime.
- `packages/terminal/terminal/src/index.ts:87` — TerminalSessionService.
- `packages/terminal/terminal-bash/src/index.ts:28/108/195/207` — inject, NO_SANDBOX, spawnTerminal, policy resolution.
- `packages/lsp/lsp/src/index.ts:101/157` — registerProvider, LSP_UNAVAILABLE.
- `packages/lsp/lsp-stdio/src/index.ts:36/162/173` — inject fs/lsp/subprocess, resolveExecutable, spawn.
- `packages/fs/fs/src/index.ts:104-106` — FileSystem Definition.
- `packages/fs/fs-local/src/index.ts:75` — LocalFileSystem.
- `packages/fs/fs-sandbox/src/index.ts:55-175` — SandboxedFileSystem, checkedTarget, FS_SANDBOX_DENIED.
- `packages/fs/fs-observation-policy/src/index.ts:62-130` — write/edit/delete intent decisions and observed state.
- `packages/ssh/ssh/src/index.ts:59-316` — SshConnection, helper digest check, ptcLaunch.
- `packages/ssh/fs-ssh/src/index.ts:16-32` — SshFileSystem, processPath/fileUrl/contains.
- `packages/ssh/subprocess-ssh/src/index.ts:229/284` — SshSubprocessRuntime spawn/spawnTerminal.
- `packages/ssh/sandbox-ssh/src/index.ts:10` — SshSandboxProvider.
- `packages/skill/skill/src/index.ts:31/359` — BUNDLED_SKILL_RANK, SkillRegistry.
- `packages/skill/skill-filesystem/src/index.ts:36-40/257-269` — rank constants and roots.
- `packages/skill/tool-skill/src/index.ts:226-296` — agent/pre-step catalog injection and reminders.
- `packages/compaction/compaction/src/index.ts:119-194` — CompactionEngine methods.
- `packages/compaction/compaction/src/types.ts:17-120` — compaction events and CompactionResult.
- `packages/subagent/subagent/src/types.ts:37-373` — activation spec, capabilities, start request, continuable request/spec, result, run, provider.
- `packages/subagent/subagent/src/index.ts:259-299/530-616` — startActivation, registerProvider, getProvider, capability checks.
- `packages/subagent/subagent/src/manager.ts:308/430/533/719/748-1095` — startLocal/startExternal, name reservation, capacity, disposal.
- `packages/team/agent-team/src/index.ts:46` — TeamService.
- `packages/team/agent-team/src/task-board.ts:30-286` — create/get/list/update/claim/reassign/delete and authorization.
- `packages/team/agent-team/src/task-graph.ts:26-69` — complete DAG validation.
- `packages/team/agent-team/src/types.ts:64-113` — TeamTaskSnapshot/View/Projection.
- `packages/jobs/jobs/src/index.ts:89-97` — JobRegistry Definition.
- `packages/jobs/jobs-local/src/index.ts:34-44/218-222` — defaults and controller gating.
- `packages/jobs/tool-jobs/src/index.ts:2/43/435` — job_output/list/kill model tools.
- `packages/schedule/schedule/src/index.ts:72/218-225` — resolve-agent waterfall, service inject/storage.
- `packages/workflow/workflow/src/index.ts:163-174` — WorkflowEngine Definition.
- `packages/workflow/workflow/src/runtime-types.ts:19/40` — WorkflowStartRequest/WorkflowRun.
- `packages/workflow/workflow-ptc/src/index.ts:106-169` — inject, TS check, start, policy resolution.
- `packages/workflow/workflow-ptc/src/host.ts:218/312` — startActivation and sandboxPolicy.
- `packages/ptc-runtime/ptc-runtime/src/index.ts:86-164` — PtcRuntime Definition, language, resolve/run.
- `packages/ptc-runtime/ptc-runtime-node/src/index.ts:24-25` — NodePtcRuntime and inject.
- `packages/web/web/src/index.ts:104-272` — WebRuntime, provider registries, selection.
- `packages/mcp/mcp-client/src/host.ts:56` — McpClientHost.
- `packages/mcp/mcp-manager/src/index.ts:171` — McpServerManager.
- `packages/mcp/mcp-resources/src/index.ts:58` — McpResourceRuntime.
- `packages/mcp/mcp-client/src/diagnostic.ts:52-86` — McpToolError codes.
- `packages/attachment/attachment/src/index.ts:77-299` — AttachmentStore abstract surface.
- `packages/attachment/attachment-local/src/index.ts:160/192` — LocalAttachmentStore and `<DSH_HOME>/attachments/v1`.
- `packages/plan/plan-mode/src/index.ts:196/325/381` — plan:policy section, PLAN_NOT_ACTIVE, PLAN_REVISION_REQUESTED.
- `packages/deliverables/workspace-changes/src/types.ts` — summary/diff contract (doc + type).
- `packages/session/session-title/src/index.ts` — title service (doc + generated surface).

---

## 13. 参考文档清单（本子系统必读）

`docs/capability-seams.md`；`docs/subsystems/` 下：`sandbox.md`、`approval.md`、`permission-presets.md`、`plan.md`、`filesystem.md`、`shell.md`、`subprocess.md`、`ssh.md`、`mcp.md`、`skills.md`、`compaction.md`、`subagent.md`、`agent-team.md`、`goal.md`、`jobs.md`、`schedule.md`、`workflow.md`、`ptc-runtime.md`、`web.md`、`lsp.md`、`terminal.md`、`attachment.md`、`user-questions.md`、`deliverables.md`、`session-title.md`；`docs/tool-execution-pipeline.md`；`docs/architecture.md`；`.agents/notes/implemented/architecture/2026-06-13-capability-seams.md`、`2026-07-28-portable-execution-world-consumers.md`、`2026-09-11-posix-ssh-runtime.md`。

---

（完）
