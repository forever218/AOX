# AOX 架构说明

本文是 AOX 当前实现的架构概览，对应 P0–P5 已完成、P6 跳过、P7
Windows-only 硬化完成、P8 自动化适配器和插件安全模型已实现的状态（P8-04 远程会话跳过）。英文的详细设计、清单和差异记录见
[`docs/aox-implementation`](../aox-implementation/README.md)。

## 1. 定位与边界

AOX 是一个原生 Rust 本地编码代理。产品形态是 ratatui TUI（二进制
`aox`），核心通过 `aox-api` 暴露给前端；没有 CLI 子命令、没有
Node/Python 运行时、没有 Web 服务。v1 的目标是同时吸收 Claude Code 的
安全与稳定性，以及 DeepSeek Harness 的组合性与可观察性。

当前明确不做：

- P6 的 egui GUI（骨架保留，不在 v1 关键路径）。
- Linux/macOS 的 OS 沙箱后端；Unix 默认 provider 明确 fail-closed。
- 远程会话、跨进程 teammate、通用动态插件宿主；自动权限分类器已在 V2 接入 auto 模式。
- SSE-only MCP 传输；Streamable HTTP、WebSocket、OAuth、重连和 elicitation 已实现。
- 部分上下文卸载与会话记忆参与压缩。

## 2. 分层与 crate 方向

依赖方向从下到上，前端只依赖 `aox-api`、`aox-config`、`aox-i18n`：

| 层 | crate | 职责 |
|---|---|---|
| 基础类型 | `aox-types` | ID、消息、内容块、错误、权限结果 |
| 会话 | `aox-session`、`aox-session-jsonl` | 事件模型、surface、派生、JSONL 持久化、恢复 |
| 配置与本地化 | `aox-config`、`aox-i18n` | 类型化配置、来源优先级、Fluent 语言包 |
| 凭据 | `aox-credentials` | 凭据引用、DPAPI/属主文件存储、加密 record |
| 命令 | `aox-commands` | 类型化命令注册表、prompt/skill 发现与别名 |
| 模型层 | `aox-llm`、`aox-llm-openai`、`aox-llm-anthropic` | 流协议、装配器、重试、两家适配器 |
| 上下文 | `aox-prompt`、`aox-compact`、`aox-memory` | 提示词分段、压缩、项目指令与记忆 |
| 执行 | `aox-agent`、`aox-tools`、`aox-tools-builtin` | turn/step 循环、工具管线、内置工具 |
| 安全 | `aox-policy`、`aox-sandbox`、`aox-sandbox-win` | 规则与审批、沙箱契约、Windows shell/MCP 助手 |
| 外部能力 | `aox-mcp` | MCP stdio 客户端、工具/资源适配与可选沙箱 |
| 插件 | `aox-plugin` | 数据型 manifest、安装登记、能力授予与 MCP 宿主 |
| 适配基础 | `aox-adapter` | 适配器共享配置加载与 JSON-RPC 分帧 |
| 自动化适配 | `aox-acp`、`aox-sdk` | ACP v1 与 SDK JSON-RPC stdio 服务器（独立二进制） |
| 子代理 | `aox-subagent` | 进程内子会话、任务注册表、通知 |
| 前端接口 | `aox-api` | `CoreHandle`、`CoreEvent`、视图模型、信任存储 |
| 前端 | `aox-tui` | ratatui 界面与 `aox` 二进制 |

`aox-testkit` 只用于测试。除 `aox-sandbox-win` 外，所有 crate 都
`#![forbid(unsafe_code)]`；`aox-sandbox-win` 是经过审查的 Win32
restricted-token runner。

## 3. 会话日志：唯一事实来源

会话写在 `<session root>/<session id>/`：

```text
header.json
events.jsonl
artifacts/tool-results/<call_id>.txt
memory/summary.md
```

已发布的格式 v1 使用 `events.jsonl`；vN（N > 1）的世代写入 `events.vN.jsonl`，
因此 v1→v2 迁移的目标是 `events.v2.jsonl`。`header.json` 记录权威的
`version`。

格式 v2 增加运行状态事件：`WorkingDirectoryChanged`、
`AdditionalDirectoriesChanged`、`PermissionModeChanged` 与 `PolicyDecided`。
它们不携带模型内容，也不进入 surface。已发布的 v1
日志经恒等迁移（事件数量、顺序与序号不变）升级；折叠目录回退到 header
原点，权限模式回退到配置值。v1 二进制会把 v2 世代视为未来格式拒绝，
而不是在未知事件上解析失败。

- 事件只追加，`seq` 必须从 0 开始逐条加一（未知但可忽略的事件也算）；
  出现缺口或乱序即视为损坏并拒绝打开。读取只返回连续有效前缀，尾部撕裂
  会被截断。写入句柄上的读取会先 flush 已接受的追加。
- 写入或 flush 失败会使句柄进入 `Broken` 状态：后续追加不能复用序号，
  读取被拒绝，close 仍会尝试落盘已接受的前缀。
- `SurfaceOp::Append`/`Replace` 定义模型可见历史；`derive_messages()`
  从日志重放，不维护第二份可变消息表。打开时会校验派生；无法派生的日志
  直接打开失败，运行期派生失败上报 `SESSION_DERIVE` 且不发送空对话视图。
- `SurfaceCache` 是派生的增量形式：追加只处理新事件，替换才定位端点、
  拼接区间并递增 `replace_generation`/`content_generation`；追加不递增世代。
  Agent 每 turn 持有一份缓存并按事件尾部同步；API observer 持有
  `SessionView`（surface 加工具卡片）。工具卡片同样增量折叠，仅在替换时重建。
  只有会改变会话视图的事件才物化并发送 `ConversationView`，纯日志事件只更新
  投影表；turn 边界仍会为上下文、会话快照、observer 和 agent 读取并折叠日志，
  F2-07 消除的是逐事件派生，而不是这些线性 turn 级读取。
- 崩溃恢复为未闭合的 turn/step/tool/approval 追加或补全收尾事件；
  只读打开不写恢复事件。
- 一个会话同一时间只有一个写入者，跨进程由锁文件拒绝。
- 旧版本会话只在写入打开时迁移：逐个 vN→vN+1 模块转换原始事件，写入新的
  世代文件，用当前类型校验后再原子改名，最后原子替换 `header.json`；源事件
  文件不被修改。只读打开旧版本返回 `MigrationRequired`；未来版本在解析
  header 前拒绝并带上会话路径，未知旧版本没有完整迁移链也拒绝；未来版本
  不会被列出或清理，未注册的旧版本会列出但不参与清理。迁移步骤必须保持事件
  数量、顺序和 `seq`，因为 surface 区间与压缩摘要引用绝对序号。
- 保留策略显式执行：`[session].retention_days` 默认 30，0 表示不设年龄上限；
  最新持久事件时间（不早于 `created_at`）严格早于 `now - days*24h`
  的会话才可清理；当前会话、子代理会话（含仅有 delegation depth 的旧子日志）、
  非当前格式、被其他进程锁定的会话，以及本版本无法解析或派生的日志都不会
  被选中。TUI 先展示 dry-run 预览，确认时会重新校验年龄、格式、可解析性和
  写锁，只删除预览中的 id；没有后台自动删除。无法解析的日志只用文件时间
  参与显示和排序，不能据此删除。
- 格式 v3 增加 `ContextSnapshot`：唯一的元 user 消息及其条目账本；格式 v4
  增加仅客户端可见的 `DeliverablePresented` 与 `WorkspaceChanges`。旧日志
  通过保持事件与序列不变的恒等迁移升级。
- fork 复制前缀并写入 seeded 标记；resume 从日志重建投影，不修改源日志。
- 模型可见对话按原样记录，便于逐字重放；诊断、错误、审批预览、
  请求头参数和非对话事件做密钥脱敏。会话目录需要按敏感数据保护。

默认根目录是工作区下的 `.aox/sessions`，可在配置 `[session] root`
中改写。

token 估算把 ASCII 按每 token 四个字符计算，其他文字按每字符一个 token
计算，因此中文与混合会话的压缩时机基本正确。provider 结束流时的 replay
元数据会作为非 surface 的 `AssistantReplayState` 事件持久化，并在恢复后保留。

每次 provider 请求以及压缩摘要的前缀都会把物化后的 surface 交给
`aox_session::normalize_for_request`，日志本身不被修改。处理顺序是：先合并
共享同一 message id 的 assistant 块（面向分片行的修复，见 D-81），再丢弃
同 id 下没有非 reasoning 伙伴的纯 reasoning 消息，去掉末尾 assistant 的
尾部 reasoning，最后修复工具配对。缺失结果在下一个回合之前按工具调用声明
顺序补齐；孤立结果与仅含空白的 user/assistant 消息被丢弃。

`resume_state()` 判定恢复后的日志：回合仍打开、被中断、被取消或失败，且
surface 最后一条不是 assistant 消息时可以继续；assistant 结尾表示模型已经
答完。`CoreHandle::continue_interrupted`（或 ACP/SDK resume 的
`continueInterrupted`）会排入恰好一条持久化的、插件来源的 user 消息
"Continue from where you left off."；核心从不自行开始回合。

`SessionChain` 从同一批事件推导父子链：追加事件延续上一行；工具结果延续
声明该调用的 assistant（并行结果共享父节点）；替换事件延续被替换行；压缩
检查点开启新链，逻辑父节点是最后一条被摘要的行。检查点保留尾部时，尾部
首行重新链接到检查点；首行缺失时不重链（fail-open）。链只是来源信息，内容与
顺序仍以 surface 为准。

### 持久上下文快照

唯一一条来源为 `aox.context.snapshot` 的元 user 消息承载项目指令、日期、
工作目录等运行时事实、可用工具与技能，以及 MCP 服务器说明。首次快照、
压缩之后以及工作目录变化之后的快照都是全量；后续回合只发送新增、变化或
移除的条目增量。该消息是类型化的 `ContextSnapshot` 事件，`items` 记录名称、
类别与截断前全文的摘要。去重读取仍在 surface 上的最近快照；被检查点遮蔽时
强制全量重发，不存在额外的可变缓存。`cwd` 事实变化同样使快照失效。条目与
整条消息的字节预算给出确定性的截断与省略说明。项目指令由宿主
`ContextSource` 提供；条件规则仍是按路径触发的独立消息。工具名、技能与
MCP 说明已移出稳定 system prompt，因此公告不会改变缓存前缀；环境尾部仍在
缓存边界之后（D-82）。只读会话无法持久化快照，仍然没有项目上下文。

### 工具集变化

当请求头变化且本路由的工具名集合与该路由上一个请求头不同时，agent 追加
一条 `DeveloperMessage`（role 为 `developer`，source 为 `system`），列出新增
与移除的工具名并引用新请求头的序列号。事件同时携带类型化的
`ToolSetChange`，请求头仍保存完整声明。消息追加在当前 user 消息与请求头
之后，早先消息与仅覆盖缓存前缀的 system 摘要保持可缓存，已记录的请求头与
消息不会被改写。`aox-prompt` 的 `ToolHistoryProjection` 把请求头与变化消息
折叠为按路由的历史：基线声明、按序的变化更新（携带所引用请求头的精确 schema
集合）与最新活动集合。保留名称的 schema 变化会重启序列；不一致的更新或无法
解释的后续请求头回退到活动声明，因此早于本机制写入的会话仍可重建（D-85）。

## 工作目录

`header.cwd` 是不可变的项目原点：信任、项目规则、会话存储与审批历史都锚定
在这里。实时目录作为 `WorkingDirectoryChanged` 事件写入日志，并由
`WorkingDirectoryProjection` 折叠。`CoreHandle::set_working_directory` 在
回合边界应用变更：一次写入同时追加事件与一条模型可见的
`source: working_directory` 通知（引用旧、新路径的 JSON 字符串），更新策略
工作区以及工具、shell、沙箱使用的目录，且从不调用进程级 `chdir`。重复路径
是无操作；回合进行中的变更返回 Busy。相对路径按实时目录解析，而不是进程工作
目录。TUI 提供 `/cd`，SDK 提供
`session/working-directory/get|set`，ACP 提供 `session/set_working_directory`
扩展。`RuntimeContext` 携带项目原点、实时目录、权限模式、审批策略与沙箱
模式。项目原点内的变更无需额外信任；原点之外必须先写入信任存储，
`/cd --trust`、`set_working_directory_trusted` 或 SDK/ACP 请求的
`"trust": true` 会先授予信任。文件工具、shell、沙箱写入根、上下文 provider
以及新创建的子代理跟随实时目录；信任、会话存储、MCP 审批历史、LSP 启动、
技能、项目指令与记忆仍锚定原点：外部移动只改变执行范围，不改变项目身份
（D-73）。记忆与压缩中的历史相对路径按调用发生时的目录解析。记录的目录
消失时，下一次写入打开会提交回原点的恢复事件；只读打开只折叠回退值而不写。

附加目录是会话级根目录。`AdditionalDirectoriesChanged` 记录完整列表，折叠时
后写覆盖先写，清空时写入空列表。根目录会扩大 `PathPolicy`（读与写）、shell
读检查、Auto 分类器的 in-workspace 信号以及沙箱写入 SID 的范围；受保护路径
在每个根目录内仍然受保护。TUI 的 `/add-dir` 与目录选择器、
`CoreHandle::set_additional_directories`、ACP `session/new`/`session/resume`
的 `additionalDirectories` 共用同一服务。原点之外的根目录需要持久信任；缺失
或非目录的根目录返回类型化 `WORKING_DIRECTORY_*` 错误；文件系统根被拒绝；
回合进行中的变更返回 Busy。记录的根目录消失时，打开会话会将其移除，写入打开
会记录保留后的列表。模型可在运行上下文快照中看到该列表；子代理不继承（D-79）。

权限模式同样是持久的：模式变化追加 `PermissionModeChanged`，恢复时最后
记录的模式覆盖配置。回合进行中的模式变更立即生效，并在回合结束时记录。
进入计划模式时，事件会携带进入前的模式，恢复后的批准可回到该模式。

### 计划模式

计划模式是一种带审核工具的权限模式。策略仍然拒绝写入、记忆写入、shell，
以及破坏性或开放世界的调用。系统提示增加计划段，要求模型用只读工具调查，
并通过 `exit_plan_mode` 提交计划；该工具只在 Plan 模式下可用。计划是一段
必须以一级标题开头的 Markdown 文本。

持久的工具调用就是计划，工具结果就是审核结果，因此没有第二份存储。
`QuestionProjection` 把该调用呈现为计划审核问题（intent 为 `plan_review`，
detail 为计划），固定问题 id 为 `plan-review`，选项为 Approve 与 Keep
planning；TUI、SDK 与 ACP 复用同一问题通道。批准会离开计划模式、恢复记录的
进入前模式、追加模式变更事件与 developer 通知，并重建本步的提示与工具集，
使下一次请求不再包含计划段与 `exit_plan_mode`。继续规划会把反馈写入工具结果
并留在计划模式。取消审核会保留计划模式并结束本轮。没有应答方时以
`QUESTION_UNAVAILABLE` 失败关闭；任何一层都不会伪造批准。TUI 提供 `/plan`、
`/plan off` 与 `/plan <message>`。与 `exit_plan_mode` 同批准备的工具已经按
计划模式完成准备，因此同批中的写入会被拒绝，必须在批准后重试（D-87）。
回合进行中的实时模式变更立即作用于策略，并在下一步以及模型响应之后、准备其
工具调用之前重建与模式相关的 scope、工具集与提示；`ToolContext.permission_mode`
读取实时策略，因此流式期间的变更不会让计划审核在过期模式下运行。计划段仅在
工具可用且已连接问题应答方时提及 `exit_plan_mode`，因此没有应答方的子代理
只会得到只读计划指引。每一步最多运行一个交互工具，因为宿主只呈现一个待答
问题；同一步中后续的交互调用会得到 `INVALID_INPUT` 结果，可在下一步重试。

### 同会话目标

一个持久目标可以跨多个回合。`GoalChange` 事件携带完整快照或带修订号的清除
墓碑；严格折叠校验 id、修订连续性、阶段转换、单调时间戳、回合上限，以及
`UserMessage` 来源上的连续目标轮次归属。`aox-goal` 拥有实时服务：active、
paused、blocked、complete 四个阶段；CAS 修订；默认 256 轮上限；目标编辑；
lower-kebab 阻塞原因。完成的目标可以被替换；其他当前目标必须先编辑、暂停、
恢复、阻塞或清除。进程内 activation 独立存在：创建与恢复会 arm；暂停、完成、
阻塞、清除、重启与失败轮次会 disarm。

`get_goal`、`create_goal` 与 `update_goal` 仅在连接目标服务时可用。创建、编辑、
暂停、恢复需要直接的人类回合；完成与阻塞也接受当前目标轮次。工具结果在 meta
中携带持久变更，由 agent 追加，因此日志仍是唯一存储。`update_goal blocked`
会通过问题通道让用户确认后才停止目标；目标轮次的阻塞在三个已承认轮次之前会被
拒绝。达到轮次上限时，driver 以 `round-limit` 记录 blocked。

可选的空闲 driver（`goal_round_driver`，默认开启）在 agent 空闲、收件箱没有
其他输入、且目标 active 并 armed 时，一次启动一个自动轮次。轮次是普通回合，
其 user 消息来源为 `Goal { goal_id, revision, round }`；只有该消息被承认才推进
`rounds_started`。driver 最多保留一个轮次预约，目标变更会使旧预约失效并被
移除，达到上限时阻塞。异常结束的目标轮次只会 disarm，不会自动重试。重启或
fork 会加载持久目标但保持 disarmed；TUI 提示 `/goal resume`，人类要求继续时
模型可重新 arm。`/goal` 支持查看、创建、编辑、暂停、恢复与清除（D-88）。

### 后台作业

shell 工具的 `run_in_background` 会在策略与沙箱约束解析完成之后，把子进程注册
到每个 core 一份的 `aox-jobs` 注册表，因此作业使用的 argv 与环境在启动时即固定。
作业会超出启动它的回合继续运行。每个作业拥有一个有界输出环，使用绝对 UTF-8
字节偏移与模型游标：运行时保留 256 KiB，结束后保留 16 KiB 加上模型尚未消费的
字节，完整的 stdout 与 stderr 溢出到会话 `jobs` 目录下的文件。`job_output`
读取会消费游标；`job_list` 与状态投影不会。

命令的非零退出码报告为 completed 而不是 failed；killed 与 failed 是各自的终止
结果。结算会先释放等待者；只有没有被等待者收取、也没有被 kill 抑制的结算才会
产生一条完成通知。core 把通知变成 agent 收件箱中的 `Plugin { name: "jobs" }`
用户消息：忙碌的 agent 在下一步之前看到它，空闲的 agent 会因此开启一个回合。
`job_output`、`job_list` 与 `job_kill` 仅在连接服务时可用，并位于默认允许集合。
`shutdown` 会终止每个仍在运行的作业树，并在有界时间内等待结算。TUI 使用
Ctrl+B 打开作业列表（D-89）。

### 持久计划任务

core 在 `<session-root>/schedules.json` 持有一个宿主级计划存储。每个任务包含
标题、指令、一种时间规则（`after`、`at`、`every`、`daily`、`weekly`、五字段
`cron` 或有界 `RRULE`）、目标（已有会话、保留并复用的新会话，或每次投递新建
会话）、一个已提交的发生时间、状态与有界的投递历史。服务打开时会先把每个逾期
任务投递一次（最近一次错过的发生），然后启动计时器；重复规则保留锚点并强制
60 秒的最小间隔。目标是持久会话收件箱：当前会话通过实时收件箱入队并被唤醒，
其他已有或新建会话收到同样的收件箱拼接消息，并在下次打开该会话时执行。提醒
是 `Schedule` 来源的用户消息。`schedule_create`、`schedule_list` 与
`schedule_edit` 仅在连接服务时可用；F7 打开列表，可暂停/恢复、立即运行与删除
（D-90）。

### 插件市场与版本

`aox-plugin` 的本地市场索引格式 1 列出精确 SemVer 版本、相对包路径、声明的
manifest/tree/entrypoint 摘要、精确依赖边与 userConfig 声明。安装会把版本复制到
注册表管理的包存储、校验摘要，然后替换活动条目；回滚会重新校验已记录的上一个版本。
依赖闭包在复制前解析，企业 strict 模式要求摘要并限制源目录，孤儿回收保留活动版本与
有限数量的新版本，userConfig 密钥会进入子进程环境，而视图与 Debug 只暴露名称。
`/discover` 面板可搜索、安装、回滚和清理版本（D-94）。

### MCP OAuth 与工具管理

HTTP MCP 服务器可以使用 OAuth 而不是静态令牌：客户端执行受保护资源与授权服务器元数据发现、
动态客户端注册、带回环回调的 PKCE S256、刷新以及 `insufficient_scope` 升级。授权记录存放在
审批存储旁；没有可用授权时服务器显示 `needs-auth`，`/mcp` 面板可发起授权并显示 URL。
管理器支持新增、编辑、启用、停用、重启和探测服务器，并报告 connected、needs-auth、failed、
disabled 状态。`elicitation/create` 通过宿主问题门回答：表单字段映射为问题，URL 模式先询问
是否打开外部页面，`elicitation` 钩子可以先行拒绝或提供程序化结果。工具注解只允许安全方向的
放宽：`readOnlyHint` 可标记只读，`idempotentHint` 可使该只读工具并发安全；破坏性与开放世界
提示不会降低保守默认值。`on_demand` 服务器的工具保持延迟，直到 `load_tools` 准入。运行中
核心的请求模式在打开时组装，因此管理器变更作用于后续组装；初始按需目录通过 `load_tools` 加载。

### 内容寻址附件

输入框与自动化前端通过每个根目录共享的附件存储
（`<session-root>/attachments`）接纳图片与文件。图片会被完整解码、应用 EXIF
方向、转换为单帧 8 位 sRGB、去除元数据、限制到 4096 像素与约 3.5 MB，并以
规范化字节的 SHA-256 发布；普通文件按字节原样按摘要存储。相同字节会去重。
存储引用不包含路径或内联字节，每次读取都会重新校验摘要、长度、格式与尺寸。

会话消息与 MCP 工具结果存储 `ImageRef` 与 `FileRef` 块，而不是内联 base64
或本地路径。请求组装时，agent 会按当前提供方投影图片（Anthropic
1568 像素/3.75 MB，OpenAI 2048 像素/20 MB，其他 1568 像素/3.75 MB），对
路由尺寸的变体做 base64 编码，并把文件引用转换为有界文本或大小占位符。
超过 20 张图片请求上限的引用变成文本占位符；损坏的对象变成可见的错误占位符，
而不是让整个回合失败。旧日志中的内联块仍可解析与渲染（D-91）。

### 交付物与回合变更

`present` 将一个到八个现有普通文件声明为本回合的交付物。它要求存在打开的
turn，相对路径按工作目录解析，并且只在工具成功后追加仅客户端可见的
`DeliverablePresented` 事件。文件内容不会被复制；事件保存绝对路径与可选描述。

每个顶层 turn 打开一个工作区记录器。agent 在策略与审批之后、工具执行之前，
对 `write_file` 或 `edit_file` 的目标做一次捕获；回合结束时将捕获内容与最终
内容比较：文本文件用有界 diff 计算行数，二进制文件（前 8,000 字节含 NUL）
与超过 2 MiB 的文件只列出、不计数，工作目录之外的临时文件被排除。
`WorkspaceChanges` 事件保存持久摘要：最多 500 个文件的路径、显示路径、增删
行数以及二进制/过大标记，并保留完整文件数与总计。两个事件都不进入模型
输入。TUI 在回合结束后渲染最新的交付与变更卡片（D-92）。

`write_file` 与 `edit_file` 还会在策略与审批之后，把变更前的字节报告给可选的
`FileHistorySink`。核心安装 `SessionFileHistory` 到 `<session>.file-history/`：
`history.jsonl` 记录会话回合、路径和内容寻址 blob 摘要，`blobs/` 按不同历史
内容保存副本。`/rewind` 按从新到旧恢复最近一个回合的连续记录，重建旧内容并
删除该回合新建的文件。快照是 sidecar，不是消息存储；会话工作区之外的路径会被
拒绝，回合运行中或只读会话不可回退。shell 造成的修改不会生成快照（D-109）。

## 4. Agent 循环

每个 turn 开始前，agent 组装分节系统提示：身份、工作规则、工具指引、
任务/todo 指引、安全、可选的嵌入 agent 约束，以及工作区/平台/shell/模型
环境。环境段是动态段，其前面的各段构成字节稳定的前缀，Anthropic 适配器
以 `cache_control` 标注；OpenAI 兼容提供方自动缓存并解析缓存 token 用量。
`[agent].system_prompt` 会整体替换该提示；记忆与项目上下文作为消息注入。
`ContextRegistry` 每回合刷新日期、工作目录、模型、git 状态与携带的 todo，
逐 provider 超时且失败时降级为提示。唯一一条 `aox.context.snapshot` 元
user 消息承载这些事实、经宿主 `ContextSource` 提供的项目指令、已准入的
工具名、有界技能目录（`~/.config/aox/skills` 与受信任时的
`<workspace>/.aox/skills`）以及 MCP 服务器说明；完整 `SKILL.md` 由 `skill`
工具按需加载。首次回合、检查点之后与目录移动之后发送全量快照，其余回合只
发送增量，因此工具与技能变化不会改变缓存的系统前缀（D-82）。`SKILL.md`
frontmatter 还支持 `paths`（gitignore 模式；只有 read/write/edit 触及匹配
路径后才进入目录）、`allowed-tools`（技能调用通过策略后作为会话允许规则，
deny 仍然优先）、`disable-model-invocation`/`user-invocable` 以及
`context: fork`/`agent`（正文经子代理提供方以指定预设运行）。每次快照前检查
技能目录的 mtime，编辑与新增无需重启即可生效。内联调用会被记录，压缩后以有界
的 `aox.context.skills` 消息重新声明其正文。一个 `Agent` 负责一个会话，一次只运行一个 turn。turn 由零个或多个
step 组成；每个 step 是一次模型请求加一批工具调用。重试发生在 step
内的请求边界，不重跑 `pre_step` 或用户输入准入。

关键语义：

- LLM 流按 `StreamChunk` 装配为文本、推理、工具调用和 usage；工具参数
  全程保持原始 JSON 字符串。
- 工具执行可与模型响应的剩余部分重叠。适配器在工具块结束（Anthropic）或
  顶层 JSON 对象闭合（OpenAI）时发出携带完整调用的 `BlockEnd`；参数不完整
  时不发出，并在 prepare 阶段按 schema 校验失败处理。
  agent 只提前准入开头连续、只读且并发安全、并且钩子与 deny-first 策略无需
  提示即可放行的调用：先追加持久 `ToolCall`，运行 pre-hook 与策略审计，追加
  `ToolStarted` 并 flush，然后启动工具体。第一个非并发安全、需要审批、
  被拒绝或准备失败的调用会停止后续准入，因此独占调用始终是完整屏障。
  准入按 tool_use 顺序而非块到达顺序进行：后到的完整块必须等待所有更早的
  工具块，因此交错下发的 provider 不能越过更早的屏障。剩余批次执行前先等待
  提前启动的工具体；结果按 tool_use 顺序在持久
  assistant 消息之后提交，post-hook 按同序运行。失败、中断或截断的流会
  取消已启动的工具体并追加非 surface 的 outcome-unknown/aborted 结果，
  恢复流程将其视为已解决；重试或 fallback 的响应会重新发出调用。准入阶段
  遇到的审批推迟到流结束后，因此提示不会阻塞流读取。shell 失败会跳过同一
  批次中后续的 shell 调用（`ABORTED_BEFORE_DISPATCH`），其他工具继续运行。
- 工具可调用 `ToolContext::report_progress`；agent 将每次更新以按调用 id
  索引的临时 `StreamDelta::ToolProgress` 转发给宿主，并做脱敏与长度截断。
  进度不写入会话日志，广播滞后时可能被丢弃。
- 可重试错误按 `Retry-After` 与有界指数退避处理；fallback 是控制信号，
  不是普通错误；90 秒空闲看门狗关闭卡死的流。
- 取消向下传播到工具和流；已有可见内容的取消记录为
  `AssistantMessage { interrupted: true }`，否则记录 `AssistantAttempt`。
- core 每回合只读取一次会话日志并把事件交给 agent；agent 由这些事件
  折叠一次 surface，core 的常驻视图按已提交事件增量更新。上下文估算
  复用逐行缓存，步骤恢复只扫描当前步骤。
- core 以一次提交的活动为驱动：`max_turns` 限制一次活动可运行的排队
  turn 数（0 为不限），达到上限时不再领取新 turn、保留队列并上报
  `TURN_LIMIT` 通知，新提交会开启新预算；`max_steps` 限制单个 turn 内的
  模型请求数，达到时以 `MaxSteps` 结束该 turn。
- `cancel(reason, keep_inbox)` 在保留队列时只中止当前 turn，否则先持久地
  取消 next-turn 与 next-step 输入再中止；首个取消原因生效。
- 会话记忆写入期间状态为 `Maintenance`；关闭、core panic 或运行时失败
  最终进入 `Disposed`，意外 panic 额外上报 `CORE_PANIC`。`when_idle()`
  等待维护与所有排队的 next-turn turn，turn 上限暂停视为空闲，销毁后返回错误。
- token 用量投影到会话状态并显示在 TUI 头部。
- 压缩先执行无模型的微压缩：当前 surface 上超过 8192 个码点的工具结果
  替换为 `ToolResultPruned`（保留前 4096、标记、后 1024 个码点），原始
  事件仍完整保留在日志中。重新估算后若低于触发阈值，则不再请求摘要；
  否则自动压缩或上下文溢出压缩写入 start/summary/end 事件，用基于已裁剪
  前缀生成的用户检查点替换一段 surface，保留与工具配对的尾部。显式
  `CoreHandle::compact()` 在空闲时执行同一维护流程，被阻塞的会话无需
  丢失排队输入即可恢复；连续失败三次后本次会话停用自动压缩。
- 模型预算来自 `aox_types::MODEL_CATALOG`，除非配置显式设置上下文窗口或
  输出上限；回退切换模型后会重新计算当前模型的预算。推理强度是五值请求
  选项，映射为 Anthropic thinking 预算或 OpenAI `reasoning_effort`。
  provider 额外请求头和可选请求超时只来自配置且不写入日志；HTTP 错误
  携带状态码与 request id。用量统计包含缓存读/写、推理 token 与压缩摘要
  调用。默认最多五次尝试，采用带等量抖动的指数退避并以 30 秒封顶，
  provider 的 `retry-after` 优先。配置的回退路由可以同时切换 provider 和
  模型：先应用目标模型的目录预算与推理强度，并重新估算请求；放不下时
  进入溢出压缩而不是发出超限请求。请求按 provider 路由到对应适配器。
- 压缩成功后，agent 在同一 turn 内重建被遮蔽的上下文：先刷新运行时快照，
  再通过 `PostCompactContext` 恢复项目指令、记忆索引、命中已触达路径的
  条件规则和最近读取文件的当前内容；surface 上已有的消息不会重复追加。

- todo 是会话级投影，模型运行时快照与 TUI 共用同一份数据；列表跨 turn
  保留，仅当所有条目都完成时清空。终端宽度不少于 72 列时，右侧 Plan
  侧栏显示该列表。

## 5. 工具、权限与沙箱

工具管线固定为：参数校验 → 预执行 → 审批（若需要）→ guard →
执行 → 后处理 → 定稿 → 结果。guard 只能拒绝，不能放行；参数在策略
检查前冻结，策略不能改写参数。

权限检查顺序是 deny-first：工具级 deny → 工具级 ask → 工具自检 →
工具 deny → `requires_interaction` → 内容级 ask → 安全检查 →
bypass → 工具级 allow → 模式回退。`auto`（V2 默认）放行工作区内普通
调用，对开放世界或未知破坏性工具询问，并在剩余灰区运行确定性风险
分类器；基线信号不触发提示，路径/shell 升级、未知工具与 critical 分数
触发提示，critical 分数直接拒绝。灰区的每次放行与拒绝都追加
`PolicyDecided` 及信号；连续 3 次或累计 20 次自动拒绝后，本会话 Auto
改为询问。`[permissions.auto] enabled = false` 或 `AOX_AUTO_MODE=off`
是强制手动的 kill switch。`BypassPermissions` 仍然不能跳过
deny、内容级 ask、必须交互的工具和安全检查。审批结果是封闭枚举
`AllowedOnce | Rejected | Cancelled | Unavailable`，只有
`AllowedOnce` 放行；每次审批都写 `ApprovalAsked` 和
`ApprovalDecided` 审计事件。

路径安全覆盖规范化、symlink 链解析、工作区边界、UNC/设备名/ADS/
环境变量展开、受保护路径（`.git`、`.aox`、编辑器与 shell 配置）。
shell 安全区分精确、前缀和通配规则，剥离危险环境变量前缀，并拒绝
已知危险模式。

Windows 的 `aox-sandbox-win.exe` 是唯一允许 `unsafe` 的 crate：

- 为每个工作区派生稳定的写入 SID（`S-1-4-<a>-<b>`），为每次运行派生
  临时 SID（`...-1`）。
- 在工作区和私有临时目录上授予可继承的写入 ACE，并拒绝 Everyone
  的 `FILE_DELETE_CHILD`。
- 用 `CreateRestrictedToken` 创建带
  `WRITE_RESTRICTED | DISABLE_MAX_PRIVILEGE` 的 token，以
  `CreateProcessAsUserW` 启动 PowerShell。
- helper 从系统目录解析 PowerShell 绝对路径，并设置
  `NoDefaultCurrentDirectoryInExePath`，避免工作区内的同名程序被优先执行。
- shell 子进程只继承允许列表中的环境变量，不转发 API key、token、
  数据库 URL、Docker 认证和 SSH agent 等变量。
- 用 kill-on-close Job Object 管理整棵进程树。
- 每次受限执行携带 `SandboxExecutionPolicy`：模式、规范化工作区、附加根、
  session id，以及请求的读/网络维度；shell 从实时目录解析，MCP stdio 在
  启动时携带。
- 结果先按结构化 runner-failure 规则判断（匹配的非零退出码加单行致命签名），
  再匹配后端的拒绝方言；成功命令上的拒绝文本不会被重新归类。
- 强制级别报告为 `Partial`，并把 read/network/ipc 列为未强制；请求网络拒绝
  或工作区只读的策略在该后端上 fail-closed，而不是无沙箱运行。标准用户无法
  设置 Low 完整性标签；工作区 ACL 是常驻修改。私有临时目录以 session id
  命名。helper 必须与 `aox.exe` 同目录，否则 shell fail-closed。
- hooks、LSP、git 状态探针、MCP HTTP/WebSocket 以及 MCP 服务器内部的工具体
  是显式未沙箱面；MCP/插件 stdio 服务器按配置模式在启动时受限。

`aox-lsp` 提供可选的只读 `lsp` 工具（定义、引用、实现、悬停）。`[lsp]`
默认关闭；启用后的服务器是受信任配置（`command`、`args`、`env`、
`extensions`、`root`、`request_timeout_ms`）。文件按扩展名路由到第一个匹配
的服务器，服务器按需通过 stdio 启动，使用 Content-Length 分帧的 JSON-RPC。
工具只在内存中打开并同步文档，把 1-based 位置转换为 UTF-16，不修改文件；
超时和服务器退出以工具错误返回。

git 命令不再自动按只读放行：仓库的 `.git/config` 和 attributes 可以
触发外部 diff、textconv、pager 或 fsmonitor 程序，因此 git 命令需要
审批（除非显式启用 bypass）。

钩子是声明式事件总线而非第二套策略引擎：command、HTTP 与 prompt 执行器
共享一套 JSON 协议，覆盖用户提交、会话开始/结束、Stop/SubagentStop、压缩
前后、权限请求、通知、工作目录变化与受监视文件变化。hook 可以返回
`additionalContext`、PreToolUse 的有界 `updatedInput`（派发前重新校验）或
`watchPaths`；command hook 可先返回 `{"async":true}`，稍后以有界队列注入
上下文。拒绝优先于询问，询问优先于允许；hook 的 allow 不能削弱策略拒绝或
审批。每次执行记录为非 surface 的 `hook_result` 事件。

### 用户提问

`ask_user` 向用户呈现 1–4 个结构化问题（id、短标题、正文、2–4 个选项、单选
或多选），并阻塞等待宿主回答。工具调用是持久的问题，工具结果是持久的答案；
`aox-api` 的 `QuestionProjection` 折叠 `ToolCall`、`ToolStarted` 与
`ToolResult` 得出 `pending_question` 视图，因此不存在第二份存储，崩溃恢复
的调用会以未知结果结算而不是继续可答。宿主 `QuestionGate` 通过
`ToolContext` 注入；核心 gate 会缓冲在工具等待之前到达的答案并只结算一次。
缺失或不可达的应答方返回 `QUESTION_UNAVAILABLE`，取消返回中止的工具结果，
答案批次在进入模型前按请求校验（每题恰好一个答案、选项已知、单选/多选规则）。
TUI 渲染问题弹窗，SDK 提供 `userQuestions` 能力与 `user-questions/request`
反向请求，ACP 定义 `session/request_user_question` 扩展。程序化调用方可携带
呈现意图（plain、plan review、approval）；`ask_user` 工具始终使用 plain
意图（D-86），`exit_plan_mode` 使用 plan-review 意图并以计划为 detail
（D-87）。

## 6. 上下文与记忆

- 工作区默认不受信任。首次进入时 TUI 询问信任，`--trust-project`
  可非交互授权，授权写入 `~/.config/aox/trust.json`。项目配置不能
  自行授予信任；受信任的项目配置也只能增加拒绝规则和调整非能力
  设置，不能增加 allow 规则、启用 bypass/accept-edits、定义或启用
  MCP 服务器，也不能定义 hooks、LSP 服务器、ACP 子代理命令或插件
  市场，或任意插值父进程密钥。hook 改写的工具输入会重新经过策略评估。
- 未受信任的运行不使用项目 `.aox/config.toml`，避免仓库请求 bypass
  权限或重定向 provider 凭据；只有受信任的工作区才加载项目配置、
  `.git` 边界内的 `AGENTS.md` 链、`.aox/rules`（含 `paths:` 条件规则）
  和 `.aox/memory` 索引。
- 持久化的 always-allow 会话规则只在会话工作区和启动上下文都受信任时
  重放；从不受信任目录打开工作区本地会话不会安装其中的规则。
- deny 列表在用户、项目和 flag 来源之间取并集，低优先级来源不能清除
  用户拒绝规则；项目插值只允许安全的系统变量列表。
- `@path` include 有深度限制、环检测，并限制在指令根目录内。
- 项目记忆按确定性关键词评分选取至多五个文件；会话记忆是日志的
  分节确定性摘要，写入 `memory/summary.md`，带覆盖范围与摘要标记，
  并省略空段、重复段和重复条目。摘要与标记一致时，手动压缩可直接把
  它作为检查点而不调用模型；LLM 摘要失败时回退到该摘要。
- 记忆写入前检查密钥；检测到疑似密钥时拒绝写入，并在注入前再次脱敏。
- 系统提示包含有界的技能目录（用户 `~/.config/aox/skills` 与受信任工作区的
  `.aox/skills`），完整 `SKILL.md` 正文只在模型调用 `skill` 工具时加载。
- 受信任工作区的系统提示包含稳定的记忆段，并注册有界的 `memory_write`
  工具：校验名称、描述、类型和正文，原子写入带 frontmatter 的记忆文件，
  维护去重的 `MEMORY.md` 索引，并拒绝疑似密钥。不受信任的工作区和只读
  子代理都没有该工具。

## 7. 子代理与任务

`aox-subagent` 提供进程内子代理：同步创建子会话，在专用 Tokio
运行时上执行，子会话拥有自己的 JSONL 日志、取消 token 和受限工具集
（`read_file`、`list_dir`、`glob`、`grep`、`todo_write`）。深度小于
`[subagent] max-depth` 的子代理还会获得 `task`、`list_agents`、`wait_agent`、
`interrupt_agent` 与 `send_message`，因此委派可以嵌套；`task` 的 allow 规则只
写入该子代理自己的策略，达到深度上限的子代理会被明确告知不能继续委派。带有
技能或 MCP provider 的子代理还会获得 `skill` 工具和父级 MCP 工具，并像其他
工具一样受预设过滤。除预设明确允许外，子代理不能写文件或运行 shell。
`AgentCatalog` 提供内置
（`explore`、`review`、`plan`）、用户和受信任项目预设，`task.agent`
选择预设；预设通常只能收窄只读工具集、选择模型、收紧权限模式或降低
step 上限。声明 `write` 或 shell 前缀的预设可以增加工作区写入/编辑工具和
按前缀受限的 shell；子代理策略只允许这些工具与匹配的命令前缀，父级 `task`
调用的审批即覆盖该范围。

`task` 工具有前台和后台两种模式。后台完成时向父会话投递一条
`Plugin` 用户消息，父会话在 turn 边界消费并以新 turn 处理。任务注册表
记录状态、输出、usage、工具次数和耗时；TUI F5 面板可查看并停止运行中
的任务。子会话带有非 surface 的 `aox.subagent` 元数据（预设与名称），因此
重启后可以从日志重建任务目录。共享 `TeamHandle` 通过 `team` 工具为父级和
所有子级提供同一份 CAS 任务板（状态、owner、依赖、版本）与按 owner 隔离的
邮箱；只有 owner 能完成任务，且依赖必须先完成。任务板是会话目录中的
`team.json` sidecar：每次操作获取排他文件锁、重新加载、修改并原子写回，
因此恢复后的会话与两个进程共享同一份任务板。子代理策略需要审批时，通过
同一任务板向 lead 发送权限请求；lead 的 `team` 工具列出请求并用
`approve`/`deny` 作答，子代理按该决定继续。`coordinator` 预设提示子代理把
目标拆成有依赖的任务并按 owner 分派。`send_message` 可续跑空闲
子会话或先 fork；
`list_agents`、`wait_agent`、`interrupt_agent` 操作同一份持久目录。所有子任务
在核心关闭时取消并等待结束。`[subagent]` 可配置启用、
深度、并发容量、默认模型和附加 prompt；provider 通过命名注册表管理，
`task.provider` 选择，默认 `in-process`。provider 声明 `agentPreset`、
`outputSchema`、`depthLimit` 能力；`task` 工具对不支持的能力直接报错，而不是
静默忽略。`output_schema` 必须是封闭子集内的对象根 schema；provider 将子代理
最后一条消息解析为 JSON 并校验，校验值作为工具的 canonical 结果返回。子代理
默认在调用方目录启动，请求可指定其他目录。`[subagent.acp]` 注册进程外
`acp` provider：每次激活启动新进程，经 stdio 使用换行分隔的 JSON-RPC
（`initialize`、`session/new`、一次 `session/prompt`，恢复时
`session/load`），只收集已提交的 `agent_message_chunk` 文本，按配置自动应答
权限请求，清除凭据形态的环境变量，并映射 ACP stop reason。它不声明预设、
schema 或深度能力。

## 8. API 与 TUI

### 运行时装配

`aox-api` 是组合根。`RuntimeBuilder` 从带类型的 `RuntimeProviders`
（sandbox、compaction、memory、workspace、prompt 以及可选 adapter）装配工具
注册表、策略、审批服务、MCP/LSP/skill 管理器、上下文源和 agent。TUI、ACP 和
SDK 通过同一个 builder 打开会话，`open_local_with_builder` 允许宿主替换任一
provider；子代理继承父级的 provider 集合。默认槽位就是生产实现，装配行为不变；
workspace provider 在新会话写入 header 之前解析项目根，已有会话保持日志记录的根，
因此策略、工具、MCP/LSP/skill 与记忆始终指向同一个工作区。

TUI 输入中的 `@path` 会变成图片块（读取、限制 5 MiB、base64 编码）或文件
引用；ACP `session/prompt` 与 SDK `contentBlocks` 接受文本、图片和文件/
资源链接，并共用同一套上限。两家 provider 都原生发送图片（Anthropic 的
工具结果内也可携带，OpenAI 通过后续用户消息携带），单次请求最多 20 张，
超出的图片用显式占位文本代替；仅文本的适配器以 `UNSUPPORTED_CONTENT`
拒绝图片请求。

`aox-api` 提供可克隆的 `CoreHandle`：

- `submit`、带持久消息回执的 `submit_with_receipt`/`submit_message`、
  `steer`、`queue`/`edit_queued`/`remove_queued`、
  `cancel(reason, keep_inbox)`、`when_idle`、`turn_limited`、`status`
  （`Idle`/`Running`/`Maintenance`/`Disposed`）、`respond_permission`、
  `subscribe`；
- `projections`、初始消息/usage/turn end/工具卡片/恢复报告、`diagnostics`、
  任务视图与 `stop_task`；
- 模块级 `list_sessions`/`check_session`/`session_workspace`/
  `fork_session`/`prune_sessions`/`delete_session`；`when_idle` 会释放启动门，
  因此恢复出的排队输入即使没有额外订阅者也能被等待者驱动；
- `CoreEvent` 同时携带原始 `SessionEvent`、派生会话视图、流式增量、
  状态、队列变化和审批请求；
- 后端执行、信任、配置诊断和视图模型。

前端只渲染 `aox-api` 的视图模型、发送命令，不折叠原始日志、不评估
策略、不写会话状态。`[ui] notifications` 可选择 BEL、OSC 9 和/或窗口标题
转义，用于首次审批和新的子代理通知；消息会去除控制字符并限长，首个
transcript 快照只用于登记历史消息，恢复会话时不会重放旧通知。

F4 设置面板可编辑 provider、model、API key 环境变量和权限模式，持久化
locale/通知设置，并可撤销工作区信任；权限模式立即生效，provider 变更在
新会话生效。TUI 的常驻界面是 header、transcript（assistant 文本按 markdown
渲染、diff 带行号）、composer 和 footer；Ctrl+E 展开 diff，
`NO_COLOR`/`AOX_THEME` 调整配色，小于 40x12 的终端显示稳定的最小尺寸提示；
F1 帮助、
F2 会话列表、F3 诊断、F4 设置、F5 任务、Ctrl+K 命令面板。F3 显示凭据是否存在、
沙箱与磁盘状态、locale、会话费用、缓存读写与断裂归因、令牌规模计数、自动决策
计数、运行指标和观测到的 provider 健康；`x` 导出脱敏报告，
`AOX_DIAGNOSTICS_FILE` 开启 JSONL trace。命令面板由类型化的斜杠命令
注册表生成：prompt、local、panel 三类命令，加上用户 prompt 文件，以及
工作区受信任时的项目 prompt 文件。别名在解析时展开；隐藏命令与仅空闲可用的
命令在回合运行时不出现在面板中；选中项显示描述与参数提示。panel 命令在回合
运行期间也会立即执行。prompt 输入按优先级排队：Ctrl+Enter 立即插入当前轮
（now），Enter 排到下一轮（next），F8 在客户端暂存（later），待核心空闲且
无排队消息时再提交。`/context`、`/cost`、`/diff`、`/export`、`/theme`、
`/keybindings`、`/doctor` 打开只读面板；composer 也直接执行 `/name args`。
交互深度：鼠标捕获可选择 transcript 行并通过 OSC 52 复制；Ctrl+F 搜索已渲染的
transcript，n/N 循环跳转；滚动离开底部时显示粘性首条 prompt 与新消息计数。
`~/.config/aox/keybindings.json` 按上下文和组合键映射动作，并按修改时间热加载。
Vim 模式（Esc、h/l/0/$、i/a/A、x、dd/yy、p）与 Ctrl+U/Ctrl+Y 共享 kill ring，
Ctrl+R 搜索历史。大段粘贴折叠为有界占位符，`@file` 提供模糊补全，图片 `@`
token 在 composer 标题显示 chip。`AOX_THEME=auto` 依据 `COLORFGBG` 选择明暗。
搜索、mention 与信息面板使用底部模态层。审批弹窗
默认焦点是拒绝，`y` 允许一次，`a` 始终允许并显示会话规则预览，
`n`/Esc 拒绝，Ctrl+C 取消整个 turn。终端在正常退出、错误和 panic 路径
都会恢复；渲染是脏驱动并合并流式增量。

### 错误与诊断

每个用户可见的失败都带有稳定的 `ErrorCode`、Fluent 消息键和可选的脱敏
detail。`aox-types::error` 用一张表定义这两个封闭集合，生成的
`ErrorCode::ALL`/`parse`/`as_str` 与 `MessageKey::ALL`/`english` 不会彼此
漂移。`AoxError`（以 `aox_api::Notice` 重导出）在构造和反序列化时脱敏
detail，不序列化 source，格式为 `CODE: English (detail)`。

分类只在理解该失败的层做一次：提供方适配器映射 HTTP 与流条件，内置工具
直接产出枚举变体，`aox-session` 的 `StoreError::error_code` 提供会话条件码，ACP/SDK 在
JSON-RPC error data 中报告 `{code, messageKey, detail}`，而格式错误的协议帧
保留数字码和原文。任何消费者都不按消息文本或代码子串路由。TUI 在 footer、
诊断、工具卡片和回合结束行本地化消息键；F6 打开错误详情浮层，显示代码、
本地化消息和脱敏后的 detail。持久化的 `ToolErrorInfo.code` 与回合结束码
保持字符串以兼容旧日志；生产者只能提供 `ErrorCode`，读取端对其他构建写入
的未知值做回退。完整的代码到消息映射见 [errors.md](errors.md)。

## 凭据与密钥引用

`aox-credentials` 持有凭据值，配置只写名字。`CredentialRef` 是 POSIX 风格的
环境变量名；provider header、MCP header 与环境值、LSP 环境值以及 ACP 环境值
都可以包含 `${credential:NAME}` 占位符。解析器校验名称，每次操作都重新解析，
引用缺失或格式错误时整个值失败关闭。provider API key、MCP bearer token 变量
和 OAuth client secret 变量都通过同一组引用层解析，而不是直接读取进程环境。
`CredentialInfo` 只暴露 `configured`、`source`、`writable` 和有界掩码预览；
值、record、错误和导出中都不会出现密钥。

解析顺序固定：已存储值优先，其次是进程环境，然后是 `<workspace>/.env`，最后是
`<home>/.config/aox/.env`。存储值拒绝空字符串，空的回退值视为未配置而不是密钥。
存储在每次操作时重新读取文件，因此外部编辑无需重启即可生效。存储损坏或不可读时，
解析和写入都失败关闭，不会静默回退。

本地存储位于 `~/.config/aox/credentials.bin`（可用 `AOX_CREDENTIALS_FILE` 覆盖）。
Windows 上 JSON 文档使用用户作用域的 DPAPI 和应用程序熵加密，其他用户或机器
无法解密；其他平台依赖仅属主可读的文件，这是已记录的平台限制。写入持有独占
sidecar 锁，序列化文档后原子替换文件。

凭据 record 使用 `<owner>/<id>` 地址空间保存插件持有的授权。唯一写入路径是
串行的 `modify_record` 回调，因此跨进程 token 刷新是安全的。MCP OAuth 授权保存为
`mcp-oauth/<server>` grant record；旧的明文 `mcp-oauth.json` 会在所有授权成功
导入后被删除。诊断通过同样的层报告凭据是否存在，但不会包含存储路径或值。

## 9. MCP 与外部进程

`aox-mcp` 是本地 Model Context Protocol 客户端。它在专用运行时线程上启动
配置的 stdio 服务器，完成 `initialize` 握手，发现工具和资源，并把每个
服务器工具注册为 `mcp__<server>__<tool>`。支持资源的服务器还会获得
`list_resources` 和 `read_resource` 两个工具。名称会规范化为
`[A-Za-z0-9_-]`、限制 64 个字符，并在冲突时追加短哈希。

服务器也可以是 Streamable HTTP 端点：客户端 POST JSON-RPC，声明
`Accept: application/json, text/event-stream`，回放 `Mcp-Session-Id`，附加
配置的 header 与从 `auth_token_env` 读取的可选 bearer token，并接受 JSON 或
SSE 响应。重定向被禁用，URL 中禁止凭据，header/token 不进入 `Debug`。
401/403 映射为 `MCP_AUTH`；已带 session 的 404 视为会话过期。安全的
list/initialize 请求按指数退避重试网络与 5xx 错误，工具调用从不重试。
GET SSE 流按退避重连并转发通知；`tools/list_changed` 会原子替换管理器中的
工具快照。交互式 OAuth（PKCE/DCR/refresh/step-up）和 WebSocket 传输已实现；
仅 SSE 的旧传输未实现。

支持 prompts 的服务器会获得 `prompt` 工具：可列出 prompt 及其必填参数，并把
选中的 prompt 渲染为带角色的内容块。支持 resources 的服务器获得列表、读取和
订阅工具；资源模板以标记列出，文本和图片内容原样保留，其他二进制或音频内容
会带着 MIME 和大小显式省略，不会静默丢失。

可选浏览器预设把固定版本的 Playwright（`@playwright/mcp@0.0.80`）或
Chrome DevTools（`chrome-devtools-mcp@1.9.0`）作为 Node stdio 服务器启动；
两者使用隔离 profile，默认有界面，额外 args 可添加 headless 或端点选项。预设条目不能与 command、
URL、cwd、header、auth 或 OAuth 字段同时出现；额外的 args 和 env 会追加。
预设关闭 MCP 沙箱，因为 Windows 启动器是批处理文件且浏览器必须离开工作区，
但所有浏览器工具仍是 open-world 且需要审批。每个会话装配自己的管理器，
因此每个会话各有一个浏览器客户端，工具命名为 `mcp__<name>__<tool>`，会话
关闭时停止；`/mcp` 面板的 `b` 动作把 Playwright 预设加入当前会话。

MCP 工具按 fail-closed 处理：open-world、非只读，默认需要审批；规则可以
用 `mcp__<server>` 覆盖整个服务器，或用 `mcp__<server>__*` 覆盖其工具；
服务器名不能包含 `__` 或首尾 `_`，内容级 MCP 规则会被拒绝，annotations
不参与授权。服务器 instructions 会转义、限长，并作为有边界的 Plugin
上下文消息注入。单个服务器启动失败不会影响其他服务器；`fail_on_startup`
可以让失败变为致命错误。

stdio 使用一行一个 JSON-RPC 对象，入站帧上限 16 MiB 且增量检查；stderr
只保留有界、已脱敏的尾部，不进入协议流。子进程只继承允许列表环境变量
加上显式配置的环境。工具调用默认 60 秒超时，并响应 AOX 取消。Windows 上
管理器会用 `taskkill /T /F` 终止整棵进程树。每个服务器默认使用
`read-only` restricted-token 模式，`workspace-write` 还会授予工作区、预先
创建 `.aox`，并对 `.aox` 与已存在的 `.git` 目录或 worktree 文件加拒绝写入
ACE，`off` 必须显式选择。helper 以
`--stdio` 直通三条标准流，创建私有临时目录，使用受限 token 和带内存/
进程数限制的 kill-on-close Job Object；helper 缺失、批处理启动器、非 .exe
或 cwd 逃逸时 fail-closed，不会回退到未沙箱进程。配置构建的 stdio 与 HTTP
服务器都是受信任代码，但必须为其权威摘要取得当前工作区的批准后才会启动。
批准文件只保存摘要；command、URL、args、env、headers、cwd、沙箱或启用面
任一变化都会使批准失效，服务器显示为待批准。插件服务器由插件安装摘要与
grant 绑定。批准不是签名；沙箱只是写入约束，不限制读和网络。
插件机制选择记录在 [ADR-011](../adr/0011-dynamic-plugins.md)，威胁模型与
测试语料在 [p8-plugin-security.md](../p8-plugin-security.md)。

`aox-plugin` 在同一 MCP 传输之上增加数据型 `plugin.json`。插件按引用安装，
默认禁用；启用时必须授予不宽于 manifest 的能力与沙箱。登记文件严格解析、
失败关闭；每次加载都重新计算 manifest、入口可执行文件和受限目录树的
SHA-256。`PluginHost` 只暴露被授予的工具/资源/instructions；TUI 启动时把
已启用记录追加为普通 MCP 配置，因此插件工具仍走既有策略与审批管线。
manifest v2 增加 `api_version` 协商，以及 commands、skills、agents、hooks、
LSP 和 prompt 段的相对路径贡献；每种 contribution 都需要对应的 capability
与 grant，纯贡献插件不需要可执行入口。`/plugin` 面板列出插件的校验状态、
声明/授予面、贡献数量和 MCP 服务器状态；安装、启用、禁用、卸载和刷新都调用
同一个登记 API，安装后默认保持禁用。本地市场、精确版本回滚、摘要校验和
孤儿版本收集已实现；没有 CLI 子命令、远程注册表协议或进程内加载。详见 [p8-plugin-host.md](../p8-plugin-host.md)。P8-06 的离线分类器
评估见 [p8-classifier.md](../p8-classifier.md)，它尚未接入策略引擎。

`aox-acp` 只声明实际执行的 prompt 能力：接受文本、图片和嵌入文件链接，
不支持音频；声明 `loadSession`、列表/恢复/关闭能力和 Streamable HTTP MCP，
不声明仅 SSE 传输。会话返回可用权限模式，
`session/set_mode`/`session/set_config_option` 可在运行时切换模式。SDK 适配器
实现 `session/query`（提交、等待、返回最后一条 assistant 文本）、commands 与
host hooks，并流式发送所有会话事件，包括 Plugin 任务通知。ACP 也转发 user 和
Plugin 更新。两个适配器都桥接 `ask_user`（ACP 使用
`session/request_user_question` 扩展，SDK 在客户端声明 `userQuestions` 后使用
`user-questions/request`），并支持在回合边界切换工作目录。

## 10. ACP 自动化适配器

`aox-acp` 是独立二进制，不是 `aox` 的子命令。它通过 stdio 使用 ACP v1
的换行分隔 JSON-RPC 2.0。控制器发送 `initialize`、`session/new`/
`session/load`/`session/resume`、`session/list`、`session/prompt`、
`session/cancel` 和 `session/close`；适配器发送 `session/update`（已提交的
助手消息、推理、工具调用生命周期）以及 `session/request_permission`
（允许一次、始终允许、拒绝）。`session/list` 按创建时间和会话 ID 从新到旧
返回摘要，接受不透明规范游标和可选 `limit`（1–100，默认 100），仅在还有
下一页时返回 `nextCursor`。`session/load` 打开已持久化会话且不继续中断的
回合；`session/resume` 保留显式的 `continueInterrupted` 行为。

每个会话持有一个 `CoreHandle`。每个会话同一时间只允许一个 prompt；
事件泵串行发送更新，prompt 响应在最后一条已提交更新之后发出。prompt
支持文本和 resource link；图片与 `session/set_config_option` 均受支持。
`session/list`/`load`/`resume`/`close` 是自动化扩展。项目配置只在工作区
受信任时加载；`--trust-project` 只信任进程目录。ACP 提供的 MCP 服务器
可以使用绝对 stdio 命令，也可以使用带 header 的 Streamable HTTP URL；
HTTP 服务器与用户配置走同一套 URL、传输和 header 校验。initialize 声明
`loadSession`、列表/恢复/关闭能力和 HTTP MCP 支持，不声明仅 SSE 的传输。
stdout 只包含协议帧，诊断写入 stderr。

## 11. SDK 自动化适配器

`aox-sdk` 是另一个独立 stdio 二进制，协议形状参考 DSH SDK。控制器先调用
`initialize`，给出规范化工作目录、provider、model、可选的 `maxTokens` 和
`approvalRequests` 开关；随后用 `session/prompt` 提交有序的文本/图片
内容块。prompt 返回的是已入队用户消息的持久 ID，不是 turn 结果。
`session/wait` 在根会话、托管子代理、队列输入和事件序列都稳定空闲后返回；
`session/resume` 打开已持久化会话；`session/working-directory/get` 返回
工作区；`shutdown` 关闭全部根会话。

每条新提交的 `SessionEvent` 以 `session.event` 转发，整体状态变化以
`session.status` 转发。`initialize` 响应声明 command、host hook 和 reload
能力。`commands/list` 暴露共享 `aox-commands` 注册表中适合 SDK 的子集
（prompt 命令、可调用 skill、plan、goal、compact、cancel）；
`commands/dispatch` 在不产生模型回合的情况下执行 plan 和 goal 变更，
prompt/skill 命令则按普通用户消息提交并应用其工具与模型元数据。
`commands/reload` 重新发现用户命令和受信任项目命令；`plugins/reload`
重新读取插件注册表、刷新命令，并 upsert 经过摘要校验的插件 MCP 服务器。
客户端用 `hostHooks` 选择加入后，prompt hook 以 `hook/prompt` 请求转发
condition 和 payload，由客户端的 JSON 响应决定 hook 结果。启用审批时，适配器发送带工具名、调用 ID 和原因的
`approval/request`，只接受 allowed-once、rejected 或 cancelled；未启用时
所有 ask 按拒绝 fail-closed。未知 SDK 会话名会惰性创建根会话；UUID 名称
直接作为持久会话 ID，其他名称派生稳定的 UUIDv5，因此进程重启后仍可
`session/resume`。恢复的会话必须属于初始化工作区。
`session/working-directory/set` 接受相对路径、在回合边界切换，并对项目
原点之外的目录要求 `trust: true` 或既有信任。项目配置仍只在信任后
加载，`--trust-project` 只信任进程目录。

SDK 面比 DSH 小：结构化用户提问通过可选的 `userQuestions` 能力提供；
`session/query` 与子代理通知已实现；`timeZone` 只校验不生效；图片必须
附带非空文本；审批只授予单次操作。stdout 只包含协议帧。`aox-adapter` 提供两个适配器共用的换行分帧、配置加载与 MCP
配置校验。

会话根目录的 `session-index.json` 以文件长度和修改时间为键缓存 header 与
summary；列表和 header 读取命中时直接使用，未命中时重算并刷新。索引是
可再生的辅助数据，删除或损坏只会触发重扫，绝不是事实来源。Agent 跨回合
保留一个 `SurfaceCache` 和一个 `RequestAssembler`；追加在原地扩展共享消息
向量，只有位置替换或历史修复才重建。请求构造克隆共享 `Arc`，因此新增一条
消息不会复制整个对话；replay 测试从日志重建出相同的 provider 请求。

## 命名 profile 与补丁层

`[profiles]` 定义有序补丁栈：`active` 选择默认 profile，
`definitions.<name>.patches` 按顺序列出补丁 id。补丁 id 是运行时注册的
纯 Rust 值（`provider.anthropic`、`provider.openai`、`model.sonnet`、
`model.haiku`、`tools.read-only`、`policy.manual`、`policy.auto`）。
profile 可以覆盖 provider、model、allow/deny 规则和权限模式，配置中不执行
任何代码。未知 profile 名、空或重复补丁列表、未知补丁 id 都会在创建会话前
失败关闭。应用 profile 返回记录每个补丁之前设置的 `AppliedProfile`；revert
按从新到旧恢复条目，因此每层生命周期可独立回退。

选中的 profile 在 adapter 解析和运行时装配之前应用。新会话把选择写入
header；重新打开时 header profile 优先于当前配置的选择。缺少 profile 定义
仍会使打开失败，因此只有定义存在时选择才可重放。不存在 Cordis 或进程内
插件运行时。

## 12. 配置与发布

配置优先级：启动参数 > 环境变量 > 项目 `.aox/config.toml` > 用户
`~/.config/aox/config.toml` > 默认值；项目配置文件只在工作区受信任时
参与合并。只支持类型化值、`${ENV}` 插值，不执行任何配置代码。
`[session].retention_days`（默认 30，0 表示不设年龄上限）只能来自用户配置或显式
`--config`，项目配置不能设置。默认
provider 是 `mock`，不会调用真实模型；
OpenAI-compatible 与 Anthropic 通过环境变量提供密钥。

发布使用：

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --workspace --release
```

Windows 打包脚本 `scripts/package.ps1` 生成 `dist/aox-<version>-<host>.zip`，
包含 `aox.exe`、`aox-sandbox-win.exe`、`aox-acp.exe`、`aox-sdk.exe`、
文档、示例配置和 SHA-256。

## 13. 性能与质量

- `crates/aox-bench` 记录 `aox --version` 启动、10k 事件派生、缓存 surface
  尾部追加（仅折叠与折叠加消息物化两项）、10k 事件会话打开、1k 事件追加和
  一次工具调度的五轮中位数；`benchmarks/baseline.json` 是基线，回归超过
  20% 失败，缓存尾追加两项另受 5 ms 上限约束。
- TUI 首帧、按键和流式渲染延迟由 release 延迟测试覆盖。
- 空闲与 100k token 上下文 RSS 由 `scripts/measure-rss.ps1` 测量。
- `cargo bloat` 与 `cargo llvm-lines` 快照记录在
  `benchmarks/size.md`。
- `fuzz/` 提供 `cargo-fuzz` 目标，覆盖会话事件 JSON 和权限规则解析；
  本机缺少 LLVM/ASan，使用稳定版 `mutation_runner` 完成每个目标
  100,000 次固定预算变异（0 崩溃）。
- 安全边界与报告方式见根目录 `SECURITY.md`；2026-11-26 的内部安全
  审查、修复与残余风险见
  [`security-review-2026-11-26.md`](../security-review-2026-11-26.md)。
