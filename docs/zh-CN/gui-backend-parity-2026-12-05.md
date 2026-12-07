# AOX Tauri GUI 后端能力对接清单

- **审计日期：** 2026-12-05
- **实施更新：** 2026-12-05 晚些时候已按本清单落地第一批修复（见文末“实施状态”）。本文件保留原始缺口证据；已修复项以实施状态为准。
- **审计对象：** `crates/aox-gui-tauri`（Tauri 2 shell + React 前端）
- **对照范围：** `aox-api`、`aox-ui`、`aox-session`、`aox-session-jsonl`、`aox-agent`、`aox-compact`、`aox-config`、`aox-subagent`、`aox-types`、`aox-jobs`、`aox-schedule`、`aox-team`、`aox-attachment`、`aox-mcp`、`aox-plugin`、`aox-skills`
- **审计方式：** 只读静态审查。未修改任何 Rust/TypeScript 源码、配置、测试或脚本；未运行构建与测试。
- **证据口径：** 仓库相对路径 + 行号；命令/方法名以源码为准。
- **重要前提：** `aox-gui-tauri` 在根工作区中被 `exclude`，`cargo test --workspace` 不覆盖它；README 也明确它是 experimental shell，TUI 仍是产品面。本清单按“要把 Tauri GUI 做成可用桌面前端”的目标评估，不改变这一架构事实。

---

## 0. 结论摘要

一句话：**GUI 的“骨架”和会话主链路已经打通，但用户日常最需要的“会话管理、模型/provider 管理、用量真实性、worktree、压缩可视化”大多停在“后端已实现、Tauri 没命令、React 没接线”或“前端只有禁用占位”的状态。**

已确认的基线：

- Tauri 只注册了 **24 个命令**：会话 15 个、文件 3 个、Git 2 个、PTY 4 个。
- React 的 `AgentBackend` 与这 24 个命令一一对应；其中 **`close_session`、`get_snapshot` 没有任何前端调用点**（死命令）。
- `CoreHandle`/`aox-ui` 中大量 GUI 相关能力没有对应的 Tauri 命令：删除/清理会话、rewind、恢复、只读打开、默认模型持久化、provider/凭据、队列编辑、工作目录/信任、手动压缩、停止子代理、jobs/schedules、MCP/插件管理、诊断导出等。
- 三个最影响“体感”的问题不是缺按钮，而是**数据传错了**：
  1. 上下文环用的是**整场会话累计 token**，不是“当前请求的上下文占用”；
  2. 准确的 `MetricsView`（含 `context_tokens`、`context_percent`、`context_breakdown`、`cost_usd`）在 `CoreSnapshot`/`UiSnapshot` 中存在，但 Tauri 的 `GuiSnapshot` **没有这个字段**，前端永远拿不到；
  3. 自动压缩后生成的 `CompactCheckpoint` 消息是 `user` 角色，React 没识别这个 source，会被渲染成**用户发的一条消息**。

用户点名的六项能力，直接结论：

| 能力 | 结论 | 最高优先级 |
| --- | --- | --- |
| 每个对话的管理 | 打开/切换/分叉/未读可用；**删除、重命名、归档、搜索、恢复、rewind 不可用**；pin 只存在 localStorage | P0 |
| 模型切换 / 思考强度 | 模型搜索、切换、effort 菜单已可用；**默认模型持久化、provider/凭据管理、provider 测试/重载不可用** | P0（provider）/ P1（默认模型） |
| Worktree | **没有会话级 worktree**；只有 subagent 的 `Task` 工具支持 `isolation:"worktree"`，GUI 无法选择/观察/清理；状态栏是禁用占位 | P0 |
| 用量统计 | **当前显示不准确**（累计值当上下文占用）；准确的 metrics、成本、分类明细未传到前端 | P0 |
| Agent 参数管理 | 最大步数、重试、空闲超时、系统提示词、压缩参数可在会话内热更新；**参数不持久化为默认、sandbox 设置不影响当前 agent、子代理参数/preset 仍是 config-only**；手动压缩与压缩状态也不可见 | P1/P2 |
| 自动压缩 | 后端自动触发已实现，压缩参数可编辑；**手动压缩不可达、压缩检查点渲染错误、失败/状态不可见** | P0（渲染）/ P1（手动） |

### 0.1 先做这 6 件（P0）

1. **把 `MetricsView` 接进 `GuiSnapshot`，前端上下文环改用 `context_tokens/context_percent`**（U-01、U-02）——不改后端核心，收益最大。
2. **把 `CompactCheckpoint` 从用户气泡改成压缩检查点卡片**（C-02）——自动压缩后当前会出现“用户发了一大段摘要”的假象。
3. **会话删除 + 关闭生命周期**（S-01、S-09、S-15）——先 close 再 delete/fork，解决锁与句柄泄漏。
4. **Provider/凭据/测试/重载的 Tauri 命令与设置页**（M-04、M-05）——否则首次配置或 key 失效时 GUI 无法自救。
5. **手动压缩 + 压缩状态/失败反馈**（C-01、C-03、C-04）。
6. **会话级 worktree（复用 subagent helper）**（W-01）——用户点名，且是当前完全缺失的唯一大功能。

---

## 1. 判定口径

### 1.1 三层链路

每个能力按三层核对，只有三层都通才算 “OK”：

```text
Rust 后端能力（aox-api / aox-* crate）
        ↓
Tauri IPC 命令（src-tauri/src/lib.rs + modules/*.rs）
        ↓
React 调用与 UI（src/backend/tauri.ts + stores/features）
```

### 1.2 标签

| 标签 | 含义 |
| --- | --- |
| `B-MISSING` | Rust 后端没有这个能力，需要新增实现 |
| `B-PARTIAL` | 后端有近似能力，但缺字段/语义/入口 |
| `T-UNEXPOSED` | 后端已实现，Tauri 没有命令或参数 |
| `F-UNWIRED` | Tauri 命令存在，前端从不调用 |
| `F-STUB` | 前端有控件，但禁用、占位、mock 或 no-op |
| `ACCURACY` | 显示的数值/语义错误、过期或标签不符 |
| `OK` | 三层完整可用 |

### 1.3 优先级

- **P0**：用户点名的核心工作流；不做会阻塞日常使用，或会误导用户做错误决策。
- **P1**：重要管理与可见性；有替代路径但体验明显残缺。
- **P2**：打磨、一致性、非核心桌面能力。

### 1.4 计数

本清单共 **124 个条目**（含 3 个用于对照的 OK 条目）：

| 优先级 | 数量 |
| --- | --- |
| P0 | 6 |
| P1 | 50 |
| P2 | 65 |
| OK（对照） | 3 |

> 一个条目可能同时是 `T-UNEXPOSED` + `F-STUB` 或 `B-MISSING` + `F-STUB`；缺口类型按主标签写在标题里，不做重复计数，完整分布见第 4 节。

---

## 2. 能力总表

图例：`✅` 完整；`◐` 部分；`✗` 缺失/未接；`—` 不适用。

### 2.1 会话与对话

| 能力 | Rust 后端 | Tauri | React | 缺口 | 优先级 |
| --- | --- | --- | --- | --- | --- |
| 会话列表（按项目） | ✅ `list_sessions` | ✅ `list_project_sessions` | ✅ | OK | — |
| 新建/打开会话 | ✅ `CoreHandle::open_local` | ✅ `open_session` | ✅ | OK | — |
| 切换已打开会话 | ✅ 句柄缓存 | ✅ `open_session` 复用 | ✅ | OK | — |
| 关闭会话 | ✅ `close_session` | ✅ 已注册 | ✗ 0 调用 | F-UNWIRED | P1 |
| Fork 整场会话 | ✅ `fork_session` | ✅ `fork_session` | ✅ | OK（已打开会话除外） | — |
| Fork 已打开会话 | ◐ 源目录被 writer.lock 占住 | ✅ 命令直接调用 | ◐ 活动会话 Fork 可能失败 | B-PARTIAL/F-UNWIRED | P1 |
| 删除会话 | ✅ `delete_session` | ✗ | ✗ 菜单禁用 | T-UNEXPOSED/F-STUB | **P0** |
| 清理/保留策略 | ✅ `prune_sessions`/`prune_selected` | ✗ | ✗ | T-UNEXPOSED | P1 |
| 重命名会话 | ✗ 无持久化 rename | ✗ | ✗ 菜单禁用 | B-MISSING/F-STUB | P1 |
| 归档会话 | ✗ 无 archived 状态 | ✗ | ✗ 菜单禁用 | B-MISSING/F-STUB | P1 |
| 置顶会话 | ✗（仅本地 prefs） | ✗ | ◐ localStorage | B-PARTIAL | P2 |
| 未读标记 | —（前端派生） | — | ✅ | OK | — |
| 全文/条件搜索 | ◐ `SessionQuery` 仅在 `aox-session-jsonl`，`aox-api` 无门面 | ✗ | ✗ 按 session-id 过滤，标题搜不到 | B-PARTIAL/T-UNEXPOSED | P1 |
| 恢复/继续中断 | ✅ `resume_state`/`continue_interrupted` | ✗ | ✗ | T-UNEXPOSED | P1 |
| Rewind 最近一轮文件改动 | ✅ `rewind_last_turn` | ✗ | ✗ 按钮禁用 | T-UNEXPOSED/F-STUB | P1 |
| 只读打开 | ✅ `open_local_read_only` | ✗ | ✗ | T-UNEXPOSED | P1 |
| 消息级 fork | ✗（只有整场 fork） | ✗ | ✗ 按钮禁用 | B-MISSING/F-STUB | P2 |
| 队列查看 | ✅ `queue()` | ✅ snapshot | ✅ chips | OK | — |
| 队列编辑/删除 | ✅ `edit_queued`/`remove_queued` | ✗ | ✗ | T-UNEXPOSED | P1 |
| 工作目录切换 | ✅ `set_working_directory` | ✗ | ✗ | T-UNEXPOSED | P1 |
| 附加目录 | ✅ `set_additional_directories` | ✗ | ✗ | T-UNEXPOSED | P1 |
| 项目信任 | ✅ `TrustStore::grant/revoke` | ✗ | ✗（仅有 i18n 文案） | T-UNEXPOSED/F-STUB | P1 |
| Plan 模式审查/退出 | ✅ `QuestionIntent::PlanReview`/`leave_plan_mode` | ✗ | ✗ 当普通问题渲染 | T-UNEXPOSED/F-PARTIAL | P1（S-19） |
| 会话导出 Markdown | ✅ TUI `/export` 逻辑 | ✗ | ✗ | T-UNEXPOSED | P2（S-20） |
| 权限规则查看/撤销 | ✗ 无 rule catalog API | ✗ | ✗ 只有模式 | B-MISSING | P2（A-14） |
| Managed policy 模式锁 | ✅ diagnostics 字段 | ✅ 已传 | ✗ 类型/UI 未用 | ACCURACY | P2（A-15） |

### 2.2 模型、思考强度与 Provider

| 能力 | Rust 后端 | Tauri | React | 缺口 | 优先级 |
| --- | --- | --- | --- | --- | --- |
| 模型目录 | ✅ `ProviderCatalogView` | ✅ bootstrap/snapshot | ✅ | OK | — |
| 模型搜索/切换 | ✅ `select_model` | ✅（Session scope） | ✅ | OK | — |
| 思考强度 | ✅ `reasoning_effort` | ✅ | ✅ `EffortMenu` | OK | — |
| 默认模型持久化 | ✅ `set_default_selection` | ✗（命令固定 Session scope） | ✗ | T-UNEXPOSED | P1 |
| Provider 新增/修改/删除 | ✅ `add_provider`/`update_provider_config`/`remove_provider_config` | ✗ | ✗ | T-UNEXPOSED | **P0** |
| API Key / 凭据录入 | ✅ `set_provider_credential`/`clear_provider_credential` | ✗ | ✗ | T-UNEXPOSED | **P0** |
| Provider 测试 | ✅ `test_provider` | ✗ | ✗ | T-UNEXPOSED | P1 |
| 目录重载 | ✅ `reload_catalog` | ✗ | ✗ | T-UNEXPOSED | P1 |
| 模型配置/fallback 路由 | ✅ `update_model_config`/`update_fallback_route` | ✗ | ✗ | T-UNEXPOSED | P1 |
| 模型价格/上下文窗口 | ✅ `ModelPriceView`/`context_window` | ✅ | ◐ 仅上下文窗口 | F-PARTIAL | P2 |
| 运行中切换模型 | ✅ 排队 pending selection | ✅ actor 已转发 | ✗ 强制禁用 | F-UNWIRED | P1 |
| 项目级 catalog/default | ✅ 每项目配置 | ◐ bootstrap 只按首个项目 | ✗ 切项目不重算 | ACCURACY | P1 |
| Selection pending/degraded/last_used | ✅ `SelectionView` | ✅ | ✗ 不渲染 | F-UNWIRED | P1 |
| Provider 状态/凭据徽标 | ✅ catalog credential/status/failures | ✅ | ◐ 只有文字状态 | F-PARTIAL | P1 |
| Catalog 失败/source/unverified | ✅ | ◐ `provider_catalog_error` 未进 Bootstrap | ✗ | F-PARTIAL | P2 |
| OAuth ProviderAuth | ✅ `OAuth` 变体 | ✅ | ✗ TS union 缺 `oauth` | ACCURACY | P2 |
| 自定义模型条目 | ◐ 可 upsert，缺 effort/价格/删除 | ✗ | ✗ | B-PARTIAL | P2 |

### 2.3 Worktree

| 能力 | Rust 后端 | Tauri | React | 缺口 | 优先级 |
| --- | --- | --- | --- | --- | --- |
| 会话级 worktree | ✗ | ✗ | ✗ 状态栏占位 | B-MISSING/F-STUB | **P0** |
| Subagent worktree 隔离 | ✅ `Task` 工具 `isolation:"worktree"` | ✗（agent 内部调用） | ✗ 不可选择 | B-PARTIAL/T-UNEXPOSED | P1 |
| Worktree 列表/清理 | ◐ 仅 subagent 内部 create/remove | ✗ | ✗ | B-PARTIAL | P1 |
| Git 面板 | ✅ 项目根 branch/diff | ✅ `git_summary`/`git_file_diff` | ✅ | OK（仅根仓库） | — |
| 在 worktree 中看 diff/files | ✗（命令只接受 project root） | ✗ | ✗ | B-PARTIAL | P1 |
| Diff 截断提示 | ◐ 截断但无标记 | ◐ 无 truncated 字段 | ✗ 永远 false | ACCURACY | P2（W-09） |

### 2.4 用量、上下文与成本

| 能力 | Rust 后端 | Tauri | React | 缺口 | 优先级 |
| --- | --- | --- | --- | --- | --- |
| 会话累计 token | ✅ `UsageProjection::total()` | ✅ `conversation.usage` | ✅ | OK | — |
| 当前上下文占用 | ✅ `MetricsView.context_tokens/percent` | ✗ `GuiSnapshot` 丢弃 metrics | ✗ | T-UNEXPOSED/ACCURACY | **P0** |
| 上下文分类明细 | ✅ `context_breakdown` | ✗ | ✗ | T-UNEXPOSED | P1 |
| 成本 | ✅ `cost_usd`/`cost_known` | ✗ | ✗ | T-UNEXPOSED | P1 |
| TTFT/解码/工具耗时 | ✅ `MetricsView` | ✗ | ✗ | T-UNEXPOSED | P2 |
| 压缩次数/缓存断裂 | ✅ `MetricsView` | ✗ | ✗ | T-UNEXPOSED | P2 |
| 上下文环公式 | — | 传了累计值 | ✗ 累计值/窗口 | ACCURACY | **P0** |
| “最新请求”标签 | — | — | ✗ 与数据不符 | ACCURACY | P1 |

### 2.5 Agent 参数与压缩

| 能力 | Rust 后端 | Tauri | React | 缺口 | 优先级 |
| --- | --- | --- | --- | --- | --- |
| max_steps / max_retries / idle_timeout | ✅ `AgentOptionsPatch` + settings | ✅ `update_setting` | ✅ AgentPage | OK | — |
| 系统提示词 override | ✅ `agent.system_prompt` | ✅ | ✅ TextSettingRow | OK | — |
| sandbox mode | ◐ 只影响未来 child | ✅“保存成功” | ✅ 显示新值 | ACCURACY | P1（A-12） |
| 压缩开关/阈值/保留/摘要上限 | ✅ `CompactionPolicy` | ✅ 通过 settings | ✅ AgentPage | OK（细节见 C-05） | — |
| 手动压缩 | ✅ `CoreHandle::compact` + `UiIntent::Compact` | ✗ | ✗ | T-UNEXPOSED | P1 |
| 压缩状态/进度/失败 | ◐ 事件与 metrics 有 | ✗ snapshot 不含 metrics | ✗ | T-UNEXPOSED/ACCURACY | P1 |
| 压缩检查点渲染 | — | 已传 message | ✗ 渲染成 user | ACCURACY | **P0** |
| 参数默认值持久化 | ✗ 仅 runtime/session | ✗ | ✗ | B-PARTIAL | P1 |
| advanced 标记 | ✅ descriptor | ✅ | ✗ 未使用 | F-PARTIAL | P2 |
| 启动提示（低 max_steps 等） | ✅ `startup_notices` | ✗ 未读取 | ✗ 不展示 | F-PARTIAL | P2 |
| 子代理预设 | ✅ `AgentPreset` | ✗ | ✗ | B-PARTIAL/T-UNEXPOSED | P2 |

### 2.6 子代理、任务、定时、目标

| 能力 | Rust 后端 | Tauri | React | 缺口 | 优先级 |
| --- | --- | --- | --- | --- | --- |
| 子代理列表 | ✅ `SubagentTaskView` | ✅ snapshot | ✅ SubagentsPane | OK（只读） | — |
| 停止子代理 | ✅ `stop_task` | ✗ | ✗ | T-UNEXPOSED | P1 |
| 子代理模型/隔离/目录可见 | ◐ view 缺字段 | ✗ | ✗ | B-PARTIAL | P1 |
| Jobs（后台任务） | ✅ `JobService` CRUD/kill | ✗ | ✗ RoutinesModal 占位 | T-UNEXPOSED/F-STUB | P1 |
| Schedules（定时） | ✅ `ScheduleService` CRUD/run_now | ✗ | ✗ 同上 | T-UNEXPOSED/F-STUB | P1 |
| Goal 查看 | ✅ `GoalView`（在 conversation 内） | ◐ 类型为 unknown | ◐ 无专用 UI | F-PARTIAL | P1 |
| Goal 启动/停止/推进 | ✅ `goal_command`/`set_goal_round_driver` | ✗ | ✗ | T-UNEXPOSED | P1 |
| Team 看板 | ✅ `aox-team` | ✗ | ✗ | T-UNEXPOSED | P2 |

### 2.7 扩展、安全与诊断

| 能力 | Rust 后端 | Tauri | React | 缺口 | 优先级 |
| --- | --- | --- | --- | --- | --- |
| MCP 服务器列表 | ✅ `mcp_servers` | ◐ diagnostics | ✅ 只读列表 | OK（只读） | — |
| MCP 启停/重启/增删改 | ✅ `mcp_*` | ✗ | ✗ | T-UNEXPOSED | P1 |
| MCP OAuth / 待审批 | ✅ `mcp_begin_oauth`/`pending_mcp` + approve | ✗ | ✗ | T-UNEXPOSED | P1 |
| 插件列表 | ✅ `plugin_views` | ◐ diagnostics 字符串 | ✅ 只读 | B-PARTIAL | P1 |
| 插件安装/启停/市场 | ✅ `plugin_*`/market | ✗ | ✗ | T-UNEXPOSED | P1 |
| Skills / Commands / Slash | ✅ | ✗ | ✗（`/` 只插入字符） | T-UNEXPOSED | P1 |
| Hooks / Profile / Telemetry | ✅ 配置/环境驱动 | — | — | 设计如此 | — |
| 项目信任 grant/revoke | ✅ `TrustStore` | ✗ | ✗ | T-UNEXPOSED | P1 |
| 诊断导出 | ✅ `export_diagnostics` | ✗ | ✗ | T-UNEXPOSED | P1 |
| 附件（文件） | ✅ `AttachmentStore` | ◐ 仅传 path | ✗ 选择后未发送 | B-PARTIAL/F-UNWIRED | P1 |
| 图片粘贴/拖拽/引用 | ✅ `save_image`/`ImageRef` | ✗ | ✗ | B-PARTIAL/F-PARTIAL | P1 |
| MCP URL elicitation | ✅ 映射为问题 | ◐ 无 opener | ✗ 不打开链接 | F-STUB | P2（X-12） |
| 遥测配置/导出 | ✅ telemetry/trace | ◐ trace path 只读 | ◐ 只读 | F-PARTIAL | P2 |

### 2.8 前端基础体验

| 能力 | 状态 | 缺口 | 优先级 |
| --- | --- | --- | --- |
| Browser 面板 | 全禁用空态 | F-STUB | P2 |
| Routines 面板 | 说明“未暴露” | F-STUB | P2（与 G-04 合并） |
| 标题栏前进/后退 | 禁用 | F-STUB | P2 |
| 斜杠命令 / @ 补全 | 只插入字符，无补全 | F-STUB | P2 |
| 会话搜索 | 按 value=session-id 过滤，标题不可搜 | ACCURACY | P1（与 S-10 合并） |
| “Import CC sessions” 横幅 | 实际打开最新 AOX 会话 | F-STUB | P1（S-18） |
| Snapshot notices | 字段存在，前端不渲染 | F-UNWIRED | P1 |
| Transcript view | 全局偏好冒充每会话 | ACCURACY | P2 |
| Chat min width 滑块 | 没有样式读取 | F-STUB | P2 |
| Mock/fixtures | 静态 import 进入生产 bundle | ACCURACY | P2 |
| 桌面 shell | 无 single-instance/window-state/tray/updater/关闭确认 | B-MISSING | P2（UI-18） |
| 系统通知 | 只有应用内 toast/小圆点 | B-MISSING | P2（UI-19） |
| 终端生命周期 | 硬编码 shell、退出码 0/None、无 tabs | ACCURACY | P2（UI-20） |
| 快捷键帮助 | 硬编码，无帮助/重绑定 | F-STUB | P2（UI-21） |
| 移除项目 | `removeProject` 未接线 | F-UNWIRED | P2（UI-22） |
| i18n/locale | 仅 `en.ts`，locale 未使用 | F-PARTIAL | P2 |
| 主题持久化 | localStorage，非 config | F-PARTIAL | P2 |

---

## 3. 直接回答：哪些是后端欠缺，哪些是已有接口没接上

### 3.1 Rust 后端本身欠缺（需要新增实现）

1. **会话重命名（持久化）**：`SessionSummary.title` 存在，但由 `title_for()` 从首条用户消息派生（`crates/aox-session-jsonl/src/lib.rs:930`），没有 rename 事件/索引覆盖；`SessionEventData` 无 `Renamed` 变体。GUI 菜单因此只能禁用。
2. **会话归档（持久化）**：`SessionSummary` 无 archived 字段，`SessionStore` 无 archive API，索引也不记录。
3. **会话级 worktree**：`worktree` 只存在于 `crates/aox-subagent/src/lib.rs:1089-1175`，是 `Task` 工具的 `isolation:"worktree"` 内部实现；`aox-api`、`aox-agent`、Tauri 的 `open_session` 都没有 workspace/worktree 覆盖入口。
4. **消息级 fork**：`fork_session` 只复制整场日志；没有“从某条消息 fork”的 API。
5. **全文会话搜索的 runtime 门面**：`JsonlSessionStore::query(&SessionQuery)` 已实现（`crates/aox-session-jsonl/src/lib.rs:590-642`），但 `aox-api` 没有导出/封装，Tauri 无法直接调用。
6. **子代理视图字段**：`SubagentTaskView` 没有 model、preset、cwd、isolation、worktree path 等字段（`crates/aox-subagent/src/lib.rs:238-251`），GUI 无法展示“这个子代理在哪个 worktree、用什么模型”。
7. **压缩状态快照**：`CompactionPolicy` 与压缩事件存在，但 `GuiSnapshot` 没有压缩状态/失败原因/最近压缩时间等便于 UI 展示的聚合字段。
8. **附件引用链路**：后端有 `AttachmentStore`（`save_image`/`save_file`/`ImageRef`/`FileRef`），GUI 只传 `ContentBlock::File` 路径；图像粘贴、拖拽、附件引用没有端到端入口。
9. **用量 last/attempts 快照**：`UsageProjection` 有 `last()`/`attempts()`，但 `ConversationView` 只带 `total`；GUI 若想显示“最近一次请求”需要新增字段或直接暴露 metrics。
10. **会话 sections/分组**：后端无 sections；若要对齐参考产品的 “Move to section”，需要本地 UI 或新的索引元数据。
11. **权限规则目录/增删**：配置有 allow/deny 规则，打开时加载，但 `CoreHandle` 没有 rule catalog/list/add/remove；“Always allow”只是 session rule，用户无法查看/撤销自动批准。`DiagnosticsView.policy_rules` 只统计 managed policy。
12. **桌面 shell 基础设施**：single-instance、window-state、tray、auto-updater、关闭确认、系统通知/未读徽标都未接入；这属于 Tauri shell 能力，不是 aox-api 核心，但属于“后端/宿主欠缺”。

### 3.2 后端已有，Tauri 完全未暴露

以下能力在 `CoreHandle`/`aox-api` 中可直接调用，但 `src-tauri/src/lib.rs` 没有命令：

| 能力 | 现有后端入口 | 建议 Tauri 命令 |
| --- | --- | --- |
| 删除会话 | `aox_api::delete_session` | `delete_session(project, session_id)` |
| 清理预览/执行 | `prune_sessions`/`prune_selected` | `preview_prune`/`prune_sessions` |
| 关闭会话 | `AppState::close_session` | 已有 `close_session`（前端未调用） |
| 恢复/继续 | `CoreHandle::resume_state`/`continue_interrupted` | `open_session` 增加 `resume/continue` 或独立命令 |
| 只读打开 | `CoreHandle::open_local_read_only` | `open_session` 增加 `read_only` |
| Rewind | `CoreHandle::rewind_last_turn` | `rewind_last_turn` |
| 默认模型 | `CoreHandle::set_default_selection` | `select_model(..., scope:"default")` 或独立命令 |
| Provider 配置 | `add_provider`/`update_provider_config`/`remove_provider_config` | `provider_add/update/remove` |
| 凭据 | `set_provider_credential`/`clear_provider_credential` | `set_provider_credential`/`clear_provider_credential` |
| Provider 测试/重载 | `test_provider`/`reload_catalog` | `test_provider`/`reload_catalog` |
| 模型配置/fallback | `update_model_config`/`update_fallback_route` | 对应命令 |
| 队列编辑/删除 | `edit_queued`/`remove_queued` | `edit_queued`/`remove_queued` |
| 工作目录 | `set_working_directory`/`set_additional_directories` | `set_working_directory`/`set_additional_directories` |
| 项目信任 | `TrustStore::grant/revoke` | `trust_project`/`revoke_project_trust` |
| 手动压缩 | `CoreHandle::compact` | `compact_session` |
| 停止子代理 | `CoreHandle::stop_task` | `stop_task(session_id, task_id)` |
| Goal | `goal_command`/`set_goal_round_driver` | `goal_command` |
| Jobs | `JobService::{start,list,kill,remove}` | `jobs_list`/`jobs_kill`/... |
| Schedules | `ScheduleService::{create,list,edit,delete,run_now}` | `schedules_*` |
| MCP | `mcp_*` | `mcp_*` |
| 插件 | `plugin_*`/market | `plugin_*` |
| 诊断导出 | `export_diagnostics` | `export_diagnostics` |
| 导出 Markdown | TUI `/export`（需抽到 aox-api） | `export_session_markdown` |
| 附件 | `AttachmentStore::save_image/save_file` | `save_attachment` |
| 会话搜索 | `SessionQuery`（需先加 aox-api 门面） | `search_sessions` |
| 退出 plan | `CoreHandle::leave_plan_mode` | `leave_plan_mode` |

### 3.3 后端已有、但 `aox-api` 门面也没暴露

- **全文/条件会话搜索**：能力在 `aox-session-jsonl`，但 `aox-api` 只导出 `list_sessions`/`fork`/`delete`/`prune`，没有 `query_sessions`。要么在 `aox-api` 增加薄封装，要么让 Tauri 直接依赖 `aox-session-jsonl`（不推荐，会让 GUI 越过 facade）。
- **文件历史（rewind 的底层）**：`SessionFileHistory` 由 `CoreHandle` 持有，但没有只读查询 API（例如“上一轮改了哪些文件”），UI 无法先预览再 rewind。
- **压缩状态聚合**：`MetricsView.compactions` 已有，但没有压缩进行中/失败原因的投影；需要新增快照字段或事件类型。

### 3.4 Tauri 已有、前端没接线

| Tauri 命令 | 前端调用数 | 影响 |
| --- | --- | --- |
| `close_session` | **0** | 会话打开后永不关闭；删除/清理会被日志锁挡住；长期运行句柄只增不减 |
| `get_snapshot` | **0** | 纯事件驱动；断线/漏事件后没有手动补齐入口（当前靠 snapshot 事件兜底） |

其余 22 个命令均有调用点；`subscribe_events`、`list_dir`、`search_files`、`read_file`、`git_summary`、`git_file_diff`、PTY 四个命令均正常接线。

### 3.5 前端占位 / 假功能

| 位置 | 现象 | 说明 |
| --- | --- | --- |
| `features/sidebar/Sidebar.tsx:173-181` | 重命名/归档/删除禁用 | 删除后端其实有；重命名/归档后端没有 |
| `features/composer/StatusBar.tsx:118-125` | Worktree 芯片禁用 | 工具提示 “Worktrees are not supported by this agent yet” |
| `features/transcript/Transcript.tsx:78-93` | Rewind / Fork from message 禁用 | rewind 后端已有；消息级 fork 后端没有 |
| `features/routines/RoutinesModal.tsx:25-34` | 明说“shell 未暴露” | jobs/schedules 后端完整 |
| `features/workspace/BrowserPane.tsx:9-37` | 整页禁用 + “not available in this build” | 无浏览器嵌入 |
| `features/titlebar/Titlebar.tsx:136-139` | 前进/后退禁用 | 无导航历史 |
| `features/composer/Composer.tsx:160-183` | `/` 与 `@` 只插入字符 | 没有命令/文件补全菜单 |
| `features/composer/Composer.tsx:106-118` | 队列只读 chips | 编辑/删除后端已有 |
| `features/palette/CommandPalette.tsx:127-170` | 只有新建、设置、面板开关、会话跳转 | 无模型、压缩、搜索、会话管理命令 |

### 3.6 数值 / 语义不准确

1. **上下文环与百分比**：`StatusBar.tsx:152-156` 与 `ContextPopover.tsx:105-109` 使用 `conversation.usage`（`UsageProjection::total()`，整场累计）计算 `used = input + cache_creation + cache_read`，再除以当前模型 `context_window`。多轮后必然逼近/超过 100%，并被 `Math.min(100, …)` 截断。它衡量的是“整场会话累计 prompt token”，不是“当前请求的上下文占用”。
2. **准确的 metrics 被 Tauri 丢弃**：`CoreSnapshot.metrics`（`crates/aox-api/src/snapshot.rs:139`）与 `UiSnapshot.metrics`（`crates/aox-ui/src/snapshot.rs:19`）都存在，但 `GuiSnapshot`（`src-tauri/src/events.rs:49-60`）没有 `metrics` 字段，`GuiSnapshot::from_ui` 也不复制它。前端类型 `GuiSnapshot`（`src/backend/types.ts:295-306`）同样没有。
3. **ContextPopover 文案与数据矛盾**：界面写着 “Measured input tokens for the latest request”，实际用的是累计 `usage`（`ContextPopover.tsx:183-186`）。
4. **压缩检查点渲染**：`crates/aox-session/src/derive.rs:217-226` 把压缩摘要构造成 `MessageRole::User` + `MessageSource::CompactCheckpoint`；前端 `lib/transcript.ts` 的 `sourceRole()` 没有处理 `compact_checkpoint`，`skipMessage()` 也不跳过，于是摘要进入 `message.role === 'user'` 分支，显示为用户消息。
5. **启动提示不可见**：`CoreHandle::startup_notices`（如 max_steps 过低）没有 Tauri/前端读取路径；`GuiSnapshot.notices` 只承载 attach 之后 `UiController::observe` 收到的 `CoreEvent::Error`（`controller.rs:205-213`），且前端从不渲染该字段（`grep` 仅 fixtures/types 命中）。
6. **`GuiSnapshot` 丢 recovery**：`UiSnapshot.recovery` 有值，Tauri 未传；恢复/崩溃报告无法展示。
7. **`ConversationView.goal` 弱类型**：前端 `GoalView` 定义为 `{[key:string]: unknown}`，goal 的进度/阻塞原因无法可靠渲染。

---

## 4. 详细清单

### 4.1 会话与对话管理（S）

#### S-01 删除会话 — [P0] [T-UNEXPOSED / F-STUB]

- **后端：** `aox_api::delete_session(root, id)` 已实现（`crates/aox-api/src/lib.rs:2102`）；`JsonlSessionStore::delete` 会处理锁与不存在的情况。
- **Tauri：** 没有命令；`AppState` 只持有 open/close/fork。
- **前端：** 侧栏菜单 `Delete` 被禁用，提示 “Not supported by this agent yet”（`Sidebar.tsx:179-181`）。
- **影响：** 用户无法清理会话；结合 `close_session` 从不调用，已打开会话还会被日志锁保护，后续 prune 也删不掉。
- **需要做什么：**
  1. 增加 `delete_session(project, session_id)`：先 `AppState::close_session`，再调用 `aox_api::delete_session`，最后刷新项目索引。
  2. 前端删除前确认；删除后若当前会话被删，清空 `activeSessionId` 并刷新列表。
  3. 若删除失败（锁/权限），把错误 toast 出来。
- **验收：** 关闭应用再打开，删除的会话不再出现在列表；删除已打开会话不会留下锁文件；无 panic。

#### S-02 清理/保留策略 — [P1] [T-UNEXPOSED]

- **后端：** `prune_sessions(root, keep, retention_days, dry_run)` 与 `prune_selected(...)` 完整（`crates/aox-api/src/lib.rs:2075-2130`），支持预览、保留当前会话、跳过已锁/已变更会话。
- **Tauri/前端：** 无命令、无 UI。
- **需要做什么：** 增加 `preview_prune` 与 `prune_sessions` 命令；在设置/会话管理里展示 `PrunePreview`（候选数、字节数、跳过原因），确认后执行。
- **验收：** dry-run 不删除任何文件；确认执行后只删除预览中的 id；当前会话始终保留。

#### S-03 重命名会话 — [P1] [B-MISSING / F-STUB]

- **后端：** `SessionSummary.title` 存在，但由首条用户消息派生（`crates/aox-session-jsonl/src/lib.rs:930-948`）；没有 rename 事件/索引覆盖。`grep rename` 在 `aox-session*` 无实现。
- **前端：** 菜单禁用。
- **需要做什么：**
  - 方案 A（推荐）：新增 `SessionEventData::SessionRenamed { title }`，由 `derive`/index 读取最新标题；`aox-api::rename_session(root, id, title)`。
  - 方案 B：在 session 目录写 sidecar metadata，`SessionSummary` 合并；注意不要成为第二消息存储（AGENTS 约束）。
  - Tauri `rename_session`；前端内联编辑/对话框。
- **验收：** 重启后标题保持；fork 子会话继承/可覆盖；空标题回退到首条消息派生。

#### S-04 归档会话 — [P1] [B-MISSING / F-STUB]

- **后端：** 无 archived 字段/API；`SessionSummary` 没有该字段（`crates/aox-session/src/store.rs:62-89`）。
- **前端：** 菜单禁用。
- **需要做什么：** 在索引/元数据增加 `archived_at`（或布尔）；`list_sessions` 默认过滤，提供“显示归档”；Tauri `archive_session`/`unarchive_session`。若坚持“归档只是 UI 隐藏”，可先做本地 prefs，但跨设备/重启语义弱。
- **验收：** 归档后默认列表不显示；可恢复；不影响 fork/prune。

#### S-05 置顶 — [P2] [B-PARTIAL]

- **现状：** 仅 `prefsStore.pinnedSessions`（localStorage，`stores/prefsStore.ts:29`）；后端无 pin 字段。
- **评估：** 单机 UI 偏好可以接受；但换机器/重装丢失，且无法在会话索引中排序。
- **需要做什么（可选）：** 若要持久化，增加 `pinned` 元数据并让 `list_sessions` 排序；否则在 README/设置中说明这是本机偏好。
- **验收：** 重启保留；与未读/运行状态不冲突。

#### S-06 Rewind 最近一轮 — [P1] [T-UNEXPOSED / F-STUB]

- **后端：** `CoreHandle::rewind_last_turn()`（`crates/aox-api/src/lib.rs:7690`）会从 sidecar file history 恢复上一轮 write/edit 改动的文件；运行中/只读会拒绝。
- **Tauri/前端：** 无命令；Transcript 的 Rewind 按钮禁用（`Transcript.tsx:78-85`）。README 第 86 行“Rewind is not exposed by aox-api”已经过期。
- **需要做什么：** Tauri `rewind_last_turn(session_id)`；按钮在非 running 时可用；执行前展示将恢复的文件列表（需要后端补一个 preview API，见 3.3）；成功后提示恢复数量。
- **验收：** 运行中按钮禁用/命令返回明确错误；恢复后文件内容与 sidecar 一致；不影响会话日志。

#### S-07 恢复/继续中断 — [P1] [T-UNEXPOSED]

- **后端：** `CoreHandle::resume_state()`、`continue_interrupted()`、`initial_recovery()` 均存在（`lib.rs:6566-6610`）；`RecoveryReport` 在 `CoreSnapshot`/`UiSnapshot`。
- **Tauri/前端：** `GuiSnapshot` 没有 recovery；没有“继续”入口。`open_session` 也没有先调用 `check_session`/`session_workspace` 做预检（ACP 的 resume 路径有类似校验）。
- **需要做什么：** `GuiSnapshot` 增加 recovery/resume_state 摘要（或独立命令）；`open_session` 前做 `check_session`/workspace 校验；会话打开时若有中断/恢复报告，显示横幅与“继续”按钮；`continue_interrupted` 暴露为命令。
- **验收：** 崩溃/中断后的会话能显示原因；点击继续只追加一次续跑消息；重复点击幂等。

#### S-08 只读打开 — [P1] [T-UNEXPOSED]

- **后端：** `CoreHandle::open_local_read_only`（`lib.rs:4517`）；只读会禁用 submit/compact/rewind/permission 变更等。
- **Tauri/前端：** `open_session` 没有 `read_only` 参数；UI 无入口。
- **需要做什么：** `open_session` 增加 `read_only: Option<bool>`；只读时隐藏 composer/禁用发送，显示只读徽标；用于查看历史/归档会话。
- **验收：** 只读会话无法发送/压缩/改设置；不会写 session log。

#### S-09 关闭会话 — [P1] [F-UNWIRED]

- **后端/Tauri：** `close_session` 已注册（`src-tauri/src/lib.rs:38`），`AppState::close_session` 会 shutdown actor 并从 map 移除（`state.rs:172-181`）。
- **前端：** `backend.closeSession` 0 调用。
- **影响：** 每个打开过的会话线程常驻；删除/清理被锁；内存与句柄增长。
- **需要做什么：** 在项目切换、会话列表移除、删除前调用；或提供“关闭会话”菜单；监听 `beforeunload` 调 close（尽力）。
- **验收：** 切换项目后旧会话线程退出；删除前不再报 locked。

#### S-10 会话搜索 — [P1] [B-PARTIAL / T-UNEXPOSED]

- **后端：** `JsonlSessionStore::query(SessionQuery)` 支持 text/cwd/model/provider/title/tool/time/errors/origin/limit（`crates/aox-session-jsonl/src/lib.rs:590-642`），但 `aox-api` 未封装；只有 `aox-sdk` 使用。
- **前端：** `CommandPalette` 虽然显示标题/项目，但 `Command.Item` 的 `value` 被设成 `session-${session.id}`（`CommandPalette.tsx:162`），cmdk 按 value 过滤，所以**输入标题根本匹配不到**，只有会话 id 能匹配；它却以“Search sessions”呈现。
- **需要做什么：** 在 `aox-api` 增加 `search_sessions(root, query)`；Tauri 命令；搜索面板显示 snippet/命中会话；可点击跳转。前端过渡期先把 value 设为 `title + project + id`，让标题可搜。
- **验收：** 能按消息内容/工具/错误/模型搜索；limit 有上限；无索引时降级为标题搜索并提示；输入标题能命中。

#### S-11 队列编辑/删除 — [P1] [T-UNEXPOSED]

- **后端：** `CoreHandle::edit_queued`/`remove_queued`（`lib.rs:7650-7677`）；`QueueView` 已在 snapshot。
- **前端：** Composer 只读展示 queue chips（`Composer.tsx:106-118`）。
- **需要做什么：** Tauri `edit_queued`/`remove_queued`；chips 增加编辑/删除；失败时刷新队列。
- **验收：** 运行中可移除下一条；编辑后队列文本更新；不触发额外 turn。

#### S-12 工作目录 / 附加目录 / 信任 — [P1] [T-UNEXPOSED]

- **后端：** `set_working_directory`、`set_additional_directories`、`is_working_directory_trusted`、`TrustStore::grant/revoke`（`lib.rs:7248-7400`；`trust.rs`）。
- **Tauri/前端：** 无命令；只有 System 页只读显示 `workspace_trusted`（`pages.tsx:965`）；i18n 已有 `trustProject`/`notTrusted` 文案但未使用。`diagnostics.workspace` 是会话 header 的起点，不是实时工作目录；切换 cwd 后 UI 的 `activeProject` 也不会更新。
- **需要做什么：** `set_working_directory`（在工作区内或已信任）、`add_directory`、`trust_project`/`revoke_trust`；信任后需要重新打开会话/重载配置；UI 在项目菜单/设置中展示信任状态与原因；快照增加实时 `working_directory`/`additional_directories`。
- **验收：** 未信任项目的 `.aox/config.toml` 不生效；信任后可生效；工作目录越界被拒绝。

#### S-13 会话元数据展示 — [P2] [F-PARTIAL]

- **现状：** `SessionSummary` 有 `model`、`message_count`、`bytes`、`origin`、`updated_at`（`store.rs:62-89`），侧栏只显示标题/相对时间/状态点（`Sidebar.tsx:124-147`）。
- **需要做什么：** 侧栏/详情显示模型、消息数、大小、fork 来源；对 `interpretable=false` 的会话禁用打开并显示原因。
- **验收：** 会话列表能区分 fork/子代理/不可解释会话。

#### S-14 消息级 fork — [P2] [B-MISSING / F-STUB]

- **后端：** 无“从某条消息 fork”的 API；只有整场 `fork_session`。
- **前端：** 按钮禁用（`Transcript.tsx:87-93`）。
- **需要做什么：** 若要做，新增 `fork_session_at(root, id, cutoff_seq)`，复制到指定事件序；Tauri/UI 传入消息 id 对应的 seq。否则移除该按钮，避免假 affordance。
- **验收：** fork 后历史截止到指定消息；其余日志/用量按新会话重新开始。

#### S-15 已打开会话的 Fork 会撞锁 — [P1] [B-PARTIAL / F-UNWIRED]

- **后端：** `JsonlSessionStore::fork` 会先 `LockGuard::acquire` 源目录（`crates/aox-session-jsonl/src/lib.rs:240-277`）；写会话的 `JsonlSessionHandle` 持有同一把 `writer.lock`（`lib.rs:319-324,982`）。同一进程第二次 `try_lock_exclusive` 在 Windows（LockFileEx）与 Unix（flock）上都会与已持有的句柄冲突，返回 `StoreError::Locked`。
- **Tauri：** `AppState::fork_session` 直接调用 `aox_api::fork_session`，没有先关闭源会话（`state.rs:285-298`）。
- **前端：** `forkActive` 对当前会话执行 Fork（`sessionStore.ts:483-494`）；如果该会话正打开，可能直接失败；侧栏对未打开会话 Fork 通常可成功。
- **需要做什么：** 在 `fork_session` 前关闭源会话，fork 成功后再按需重新打开源会话；或提供“fork-through-handle”路径（由已打开 handle 复制前缀）。UI 上对活动会话的 Fork 应确认“会短暂关闭当前会话”。
- **验收：** 活动/非活动会话都能 Fork；失败时错误可读；不会留下锁文件。

#### S-16 新会话延迟创建 — [P2] [UX]

- **现状：** `startNewSession` 只清空 `activeSessionId`（`sessionStore.ts:351-353`）；第一次 `send()` 才调用 `backend.openSession(project, null)`（`sessionStore.ts:355-380`）。Tauri `open_session(None)` → `CoreHandle::open_local(SessionSpec::New)`。
- **影响：** 发送第一条消息之前不会创建/索引会话，侧栏不会出现空草稿；连续点“新建”不会产生重复会话。这是合理设计，但 UI 没有说明。
- **需要做什么：** 保持延迟创建并在 NewSession 明确“发送后才会创建会话”；或改成“新建即创建 + 放弃时 close”，需防抖。

#### S-17 会话索引不及时刷新 — [P2] [F-PARTIAL]

- **现状：** `list_project_sessions` 能返回 `updated_at`/`message_count`/`bytes`/`title`；前端只在 boot、首次 send、openSession、fork、addProject 时刷新（`sessionStore.ts:176-187,330-345`）。`applyEvent` 只更新 snapshot/unread/live，不更新 `projects[].sessions`（`sessionStore.ts:117-174`）。
- **影响：** 侧栏的 `updated_at` 相对时间会停在最后一次刷新；外部新增/修改的会话要等重启或手动刷新。`message_count`/`bytes` 目前根本没有渲染（只在 types/fixtures 中出现），所以不会“显示错”，但也没有可用信息；`selectProject` 也不会刷新列表。
- **需要做什么：** 在 snapshot `running → idle` 时按项目增量调用 `listProjectSessions` 合并 summaries；已打开会话可直接用 snapshot 的 `updated_at`（需要快照字段）；窗口重新聚焦/重新选中项目时刷新一次。

#### S-18 “Import Claude Code sessions” 横幅误导 — [P1] [ACCURACY / F-STUB]

- **现状：** NewSession 对任何已有 AOX 会话的项目显示 “Import N Claude Code CLI sessions”（`NewSession.tsx:86-105`；i18n `en.ts:96-97`），点击只是 `openSession(project, sessions[0].id)`，打开该项目最新的 **AOX** 会话。
- **后端：** 没有任何 Claude Code 会话导入器。
- **影响：** 用户以为导入了外部会话，实际上只是打开了已有会话；这是明确的假功能。
- **需要做什么：** 要么改成“Open latest session”，要么实现真正的导入器（读取 CC 会话格式、写 AOX 日志、标记来源），并只在有可导入内容时显示。
- **验收：** 文案与行为一致；不存在无后端支持的“导入”承诺。

#### S-19 Plan 模式审查与退出 — [P1] [T-UNEXPOSED / F-PARTIAL]

- **后端：** plan 提交以 `QuestionIntent::PlanReview` + Markdown detail 到达（`crates/aox-tools-builtin/src/lib.rs:2462-2466`）；`CoreHandle::leave_plan_mode` 存在（`lib.rs:7603-7610`）；TUI 有专用可滚动 plan-review 模态（`crates/aox-tui/src/screens.rs:1409-1452`）。
- **Tauri/前端：** 没有 leave-plan 命令；`QuestionCard` 完全不读 `QuestionView.intent`（`types.ts:112-128`；`QuestionCard.tsx:36-64,114-190`），把 detail 当原始文本块渲染（Markdown 标题/列表塌缩、无滚动），标题仍是泛化的“The agent has a question”。
- **影响：** 用户可以从权限菜单选 Plan，但 plan 审查/批准实际上不可用；也无法主动退出 plan。
- **需要做什么：** 专用 PlanReview 组件（Markdown + 滚动 + 批准/打回）；Tauri `leave_plan_mode`；状态栏显示 plan 模式；批准后自动离开 plan（按现有语义）。
- **验收：** plan 审查可读、可滚动、可批准/打回；可手动退出；不把 plan 当普通问答。

#### S-20 对话导出 Markdown — [P2] [T-UNEXPOSED]

- **现状：** TUI `/export` 会把会话写成 `export-<session>.md`（`crates/aox-commands/src/lib.rs:95-124`；`crates/aox-tui/src/app.rs:3244-3287`）；GUI 只有主题 JSON 导出，没有会话导出；`AgentBackend`/Tauri 命令均无。
- **需要做什么：** 复用 TUI 的导出逻辑（或抽到 aox-api），增加 `export_session_markdown(session_id)` + 保存对话框；会话菜单/命令面板入口；导出内容包含用户/助手/工具卡片与时间。
- **验收：** 导出的 Markdown 可读、无密钥/内部路径泄漏（或明确警告）；大会话有大小上限/截断提示。

---

### 4.2 模型、思考强度与 Provider（M）

#### M-01 模型列表/搜索/切换 — [OK]

- `ProviderCatalogView` 由 bootstrap/snapshot 提供；`ModelMenu` 支持按 model/display/upstream/provider display name 搜索（`ModelMenu.tsx:11-19`），不可用模型/未就绪 provider 禁用；切换调用 `selectModel`（`sessionStore.ts:417-429`）。
- **小问题：** 搜索不含 `provider.id`（TUI 的 picker 含）；`ModelSource`/unverified/catalog failures 没有徽标；切换时若同模型保留当前 effort，否则用模型默认/首项（`ModelMenu.tsx:47-56`）。
- **建议：** 搜索 haystack 加 provider id；显示 source/unverified 徽标。

#### M-02 思考强度 — [OK]

- `EffortMenu` 根据 `model.reasoning_efforts` 显示（`StatusMenus.tsx:94-154`）；无 effort 的模型显示“无此控制”；运行中禁用。
- 后端 `ModelSelection.reasoning_effort` 进入 selection 记录；`SelectionView` 回传，且 effort 会随会话日志持久化。
- **小问题：** 切到别的模型再切回来，effort 重置为该模型默认，不记忆“每个模型上次选择”。可按模型缓存 last effort（P2）。

#### M-03 默认模型持久化 — [P1] [T-UNEXPOSED]

- **后端：** `CoreHandle::set_default_selection(selection)` 会持久化为未来会话的默认（`lib.rs:6128-6145`），当前会话不变；TUI 的模型选择器有 default scope。
- **Tauri：** `select_model` 固定 `SelectionScope::Session`（`modules/session_api.rs:113-121`；`session.rs:329-338`），没有 Default 入口。
- **前端：** `selectModel` 在没有 active session 时只改本地 `defaultModel`（`sessionStore.ts:417-422`），不写 config；更严重的是**有会话时也把 session 选择写进 `defaultModel`**（`sessionStore.ts:424-425`），于是同一进程里新会话会继承上一个会话的模型，重启后又回到配置默认。
- **需要做什么：** `select_model` 增加 `scope: "session" | "default"`（或独立 `set_default_model`）；前端模型菜单增加“设为默认”；session-scope 切换不要覆盖草稿默认；失败时把错误显示在模型菜单而不是只 toast。
- **验收：** 设为默认后重启 app/新建项目仍是该模型；当前会话不被切换；session 切换不影响草稿默认；失败时草稿不显示错误模型。

#### M-04 Provider 与凭据管理 — [P0] [T-UNEXPOSED]

- **后端：** `update_provider_config`、`remove_provider_config`、`add_provider`、`update_model_config`、`update_fallback_route`、`set_provider_credential`、`clear_provider_credential` 全部存在（`lib.rs:6164-6300`）；TUI 已在使用 provider/model 增删（`crates/aox-tui/src/app.rs:1625-1718,4305-4330`）。
- **Tauri：** 没有任何 provider/credential 命令。
- **前端：** 仅 `System`/`Developer` 页只读显示 `provider` 与 `credential_present`（`pages.tsx:992-995`）；`ConnectorsPage` 只读 MCP 列表；没有 API Key 输入。
- **影响：** 当 provider 状态是 `credential_missing` 时，用户在 GUI 里无法修复，只能手改 `~/.config/aox/config.toml` 或用 TUI。模型菜单会把 provider 标成不可用，但没有“去配置”的路径。
- **额外风险：** 删除仍被 `[provider.default]`/`[provider.fallback]` 引用的 provider 会让配置不可解析，之后每次新建会话都可能失败；`Bootstrap` 没有 `provider_catalog_error` 字段（`state.rs:26-37`），GUI 无法解释/修复。
- **凭据形态：** OAuth provider 使用 `aox-oauth/<provider>` grant，而 `set_provider_credential` 写的是 bearer credential；UI 必须区分，否则会覆盖/错配。
- **需要做什么：**
  1. Tauri 命令：`provider_add/update/remove`、`set_provider_credential`、`clear_provider_credential`、`test_provider`、`reload_catalog`、`update_model_config`、`update_fallback_route`。
  2. 设置页新增 Provider/Models 页面：provider 列表、状态、凭据来源（env/config/keychain/OAuth）、掩码输入、测试连接、模型启用/价格/上下文窗口、fallback。
  3. 密钥只走 `SecretString`/凭据存储，不在前端持久化；错误信息脱敏；OAuth 与 bearer 分开入口。
  4. 删除 provider 前校验 default/fallback 引用并提示重指向；`Bootstrap` 增加 `provider_catalog_error`。
- **验收：** 新增 provider 后无需重启即可出现在模型菜单；测试失败有可读错误；密钥不出现在日志/诊断导出；删除被引用 provider 有阻断/重指向提示。

#### M-05 Provider 测试/重载 — [P1] [T-UNEXPOSED]

- 后端 `test_provider(provider_id)` 返回 `ProviderTestView`（`lib.rs:6404`）；`reload_catalog` 重新读取配置并更新（`lib.rs:6232`）。
- 需要 Tauri 命令与设置页按钮；测试结果展示延迟/错误/模型可用性。
- **注意：** 搜索/更新 |provider| 配置后必须重载 catalog，否则 `SelectModel` 仍用旧 plan（历史审计也指出过 `reload_catalog` 的旧 plan 问题，需确认修复）。

#### M-06 模型配置/fallback — [P1] [T-UNEXPOSED]

- `update_model_config(ModelConfigPatch)`、`update_fallback_route(...)` 存在；无 Tauri/UI。
- `ModelConfigPatch` 目前不能设置 reasoning efforts/default effort/image/price/tags，也不能删除模型条目（`B-PARTIAL`）。
- 需要设置页支持：显示名、上下文窗口、最大输出、价格、reasoning efforts、启用/禁用、删除、fallback provider/model；fallback 在模型/provider 页面可见。
- **验收：** 修改后 catalog 立即反映；非法值被拒绝且不改配置；删除模型/重指向 fallback 有校验。

#### M-07 模型价格/上下文 — [P2] [F-PARTIAL]

- `ModelView.price`/`context_window`/`max_output_tokens`/`image_input` 已传前端（`types.ts:204-216`）；`ModelMenu` 用 `modelMeta` 显示类似 `$3/15` 的价格但**没有单位**，cache write/read 价格被丢弃（`lib/catalog.ts`）；`ContextPopover` 显示上下文窗口。
- 需要：模型列表显示“per 1M tokens”与 cache 价格/能力徽标；成本估算使用同一价格；与 U-03 的成本展示共用格式化函数。

#### M-08 运行中切换 — [P1] [F-UNWIRED]

- 后端明确支持运行中切换模型/effort：`select_model` 可排队 pending selection，下一步生效；TUI 允许并显示 `*`。
- GUI 在 `running` 时禁用模型/effort 菜单（`StatusBar.tsx:176,195`），且 `SelectionView.pending` 从不渲染；`EffortMenu` 只把 `disabled` 传给内部 Chip，没有传给 `Menu` 本身（`StatusMenus.tsx:118-126`）。
- **需要做什么：** 运行中允许打开菜单并提交（actor 已转发）；用 `selection.pending` 显示“待应用”徽标；把 `disabled` 传给 `Menu` 保持一致，或明确禁用并提示“回合结束后可用”。
- **验收：** 运行中切换后状态栏显示 pending；下一步使用新模型；失败时回退并提示。

#### M-09 Provider 状态修复入口 — [P1] [F-PARTIAL]

- 模型菜单显示 `provider.status`（`credential_missing`/`invalid`），但只有一句文字，没有“配置/重试”按钮；catalog 的 credential source/masked/failures 未渲染。
- 与 M-04/M-05 合并实现：状态/凭据徽标 + “Set API key/Test/Reload” 入口，点击跳转设置页对应 provider。

#### M-10 项目级 catalog/default 未按项目解析 — [P1] [ACCURACY]

- **现状：** `bootstrap(known_projects)` 只用第一个项目加载配置并解析 `catalog`/`default_model`（`state.rs:63-109`）。前端切换项目只改 `activeProject`（`sessionStore.ts:309-315`），draft 状态栏仍显示第一个项目的模型/provider。
- **影响：** 在第二个项目新建会话时，core 用第二个项目的 catalog，却尝试套用第一个项目的默认模型（`applyDraftSettings`，`sessionStore.ts:192-217`）；这可能失败，且失败后第一条消息仍走第二个项目的配置路由，而 UI 显示的是另一个模型。
- **需要做什么：** 增加按项目解析 catalog/default 的命令（或轻量 session-less core），项目切换时刷新 draft catalog/default；`applyDraftSettings` 与 `snapshot.catalog` 比较而不是 bootstrap catalog。
- **验收：** 切项目后模型菜单/默认模型立即变为该项目的配置；新建会话首条消息使用 UI 所示模型；失败不静默。

#### M-11 Selection pending/degraded/last_used 不渲染 — [P1] [F-UNWIRED]

- `SelectionView` 有 `selected`/`last_used`/`pending`/`degraded`（`types.ts:179-184`），但前端只用 `selectionOf` 取 selected/last_used；`pending`/`degraded`/`last_used` 从不展示。
- **影响：** provider 被移除/凭据被清后，会话进入 degraded，发送会失败，但状态栏仍显示旧模型；自动 fallback 后状态栏仍显示所选模型；用户不知道实际用了哪条路由。
- **需要做什么：** degraded 横幅+错误+“选择模型”；pending 徽标；status bar/popover 显示 last_used 与实际路由（含 fallback）。
- **验收：** 三种状态都有可见 UI；点击可修复/切换。

#### M-12 Catalog 失败/source/unverified 未展示 — [P2] [F-PARTIAL]

- `ProviderCatalogView.failures`、`ModelView.source`、`ModelStatus::Unverified` 都传到了前端，但 `ModelMenu`/设置页不渲染；`Bootstrap` 也没有 `provider_catalog_error`（`state.rs:26-37`），配置解析失败时模型菜单只是禁用，没有解释。
- **需要做什么：** `Bootstrap` 增加 `provider_catalog_error`；catalog failures 在设置/模型菜单显示；unverified/source 徽标。
- **验收：** 配置错误在 GUI 可诊断；unverified 与 available 可区分。

#### M-13 `ProviderAuth` TS 契约缺 OAuth — [P2] [ACCURACY]

- Rust `ProviderAuth` 有 `Credential`/`None`/`Oauth`（`crates/aox-config/src/lib.rs:859-867`），Tauri 序列化会发 `"oauth"`；前端类型只声明 `'credential' | 'none'`（`types.ts:222`），任何基于 auth 的徽标/编辑器都会漏掉 OAuth。
- **需要做什么：** TS union 加 `'oauth'`；渲染 OAuth 徽标；凭据入口区分 grant 与 bearer。

#### M-14 自定义模型条目管理不完整 — [P2] [B-PARTIAL]

- 后端可 upsert 模型并改显示名/上下文/输出，但不能设置 reasoning efforts/default effort/image/price/tags，也不能删除模型条目（TUI 同样受限）。
- **需要做什么：** 扩展 `ModelConfigPatch`（或独立模型 API）补齐字段与删除；Tauri/Models 页暴露。
- **验收：** 自定义模型的 effort/价格与内置模型一致可配；可删除且不会留下悬空引用。

---

### 4.3 Worktree（W）

#### W-01 会话级 worktree — [P0] [B-MISSING / F-STUB]

- **现状：** 整个仓库只有 `aox-subagent` 的 worktree 实现：`create_git_worktree`/`remove_git_worktree`/`finalize_git_worktree`（`crates/aox-subagent/src/lib.rs:1089-1175`），并且只在 `Task` 工具的 `isolation:"worktree"` 分支里使用（`lib.rs:625-665`）。
- **后端：** `CoreHandle::open_local` 本身接受任意 cwd，`set_working_directory` 也能移动活动会话——**cwd 机制已经存在**。缺的是 worktree 生命周期（create/list/keep/remove）、session→worktree 的持久关联，以及 Tauri 的 `open_session` 参数（目前只传 canonicalized project）；因此仍归为 `B-MISSING`，但不是“连 cwd 都不能换”。
- **前端：** 状态栏只有一个禁用芯片（`StatusBar.tsx:118-125`），NewSession 只能选项目（`NewSession.tsx:42-83`）。
- **需要做什么（建议最小设计）：**
  1. 在 `aox-api` 增加 `GitWorktreeService`（或复用 `aox-subagent` 的 helper）：`list(project)`、`create(project, name, base)`、`remove(project, path)`，并返回 branch/path/clean/dirty。
  2. `open_session` 增加 `workspace: Option<PathBuf>`（必须位于项目根或已信任的 worktree）；`CoreSettings.launch_cwd`/`working_directory` 指向 worktree。
  3. Tauri 命令 `worktree_list/create/remove`；NewSession 选择“使用 worktree”；状态栏芯片显示当前 worktree/branch，可切换。
  4. Git 面板与 Files 面板接受 workspace 覆盖，而不是只接受 project root（`git.rs:58-63` 目前每次 `repo_root(project)`）。
  5. 清理策略：干净 worktree 自动/手动删除，脏 worktree 保留并提示路径；分支命名沿用 `worktree-<slug>` 或可配置。
  6. **会话根约束：** 当前 `session_root` 从 project 路径派生（`config.rs:44-51`）。如果用户把 worktree 当成新 project 打开，会话日志会落到 `<worktree>/.aox/sessions`，导致谱系分裂。会话级 worktree 必须让 `session_root` 继续锚定 origin project，只把 cwd 指向 worktree。
- **验收：** 新建会话可选 worktree；会话日志仍在 origin project 的 session root；会话内文件/Git 面板显示 worktree 内容；删除 worktree 前检查未提交改动；无 git/无 HEAD 时给出明确错误。

#### W-02 Subagent worktree 不可选择 — [P1] [B-PARTIAL / T-UNEXPOSED]

- `Task` 工具 schema 支持 `isolation:"worktree"`、`cwd`、`model`（`aox-subagent/src/lib.rs:1551-1563`），但这是**模型调用工具**的参数，不是 GUI 的会话级选择。
- GUI 无法在启动子代理前选 isolation，也无法看到子代理是否用了 worktree。
- **需要做什么：** 若产品允许用户显式发起子代理，增加“子代理任务”表单（prompt/preset/model/isolation/cwd）；否则至少在 SubagentsPane 展示 isolation/worktree path（需要 B-PARTIAL 的字段）。
- **验收：** 用户可明确选择/看到隔离模式；worktree 结果（保留/删除）有提示。

#### W-03 子代理视图缺字段 — [P1] [B-PARTIAL]

- `SubagentTaskView` 字段见 `crates/aox-subagent/src/lib.rs:238-251`：没有 model、preset、cwd、isolation、worktree path、错误。
- Tauri `SubagentView` 只映射现有字段（`events.rs:13-44`）。
- **需要做什么：** 扩展 view（后端 + 序列化 + Tauri + 前端类型/面板）；SubagentsPane 显示模型/目录/隔离/错误。
- **验收：** 子代理卡片能回答“它在哪、用什么模型、是否在 worktree、为什么失败”。

#### W-04 Git/Diff 面板只支持项目根 — [P1] [B-PARTIAL]

- `git_summary(project)`/`git_file_diff(project, path)` 每次都从 project 解析 repo root（`modules/git.rs:58-63,106-164`）；没有 workspace/worktree 参数。
- **需要做什么：** 命令增加可选 `workspace`；DiffPane 使用当前会话 workspace；FilesPane 同理（`list_dir`/`read_file` 目前以 project 为根，`files.rs` 有 `validated(project, path)`）。
- **验收：** 在 worktree 中看到的是 worktree 的 diff/文件，不是主工作区。

#### W-05 状态栏 worktree 占位 — [P2] [F-STUB]

- `StatusBar.tsx:118-125` 的芯片是 `aria-disabled`，无交互；tooltip 明确“不支持”。
- 与 W-01 一起实现；在未完成前建议移除该芯片，避免误导。

#### W-06 Worktree 保留/清理语义 — [P2] [B-PARTIAL]

- 现有 subagent 逻辑：干净 worktree 删除；有未提交改动或新提交则保留并追加说明（`aox-subagent/src/lib.rs:1150-1175`）。分支不会自动删除。
- **缺口：** 崩溃/强杀会留下孤儿 worktree 与分支，没有 discover/prune；重启后 slug 可能碰撞；新 worktree 没有 `node_modules`/缓存等 ignored 产物；保留状态只有一段 prose。没有 base ref/自定义名字参数。
- 会话级 worktree 应复用同一语义，并在 UI 展示“保留路径/分支/如何合并”。需要定义：合并、rebase、PR、丢弃；增加 `.aox/worktrees` 的 bounded orphan 扫描/清理、slug 去重、base ref 选择。

#### W-07 ACP/外部 subagent 会静默忽略 isolation — [P1] [B-PARTIAL]

- `Task` 工具 schema 暴露 `isolation:"worktree"`，但只有 `InProcessSubagentProvider` 真正实现；使用 `acp` 或 host 提供的 provider 时，worktree 隔离可能被静默跳过，模型/用户却以为已隔离。
- **需要做什么：** 在 provider 能力矩阵中声明 `worktree: bool`；`TaskTool` 在启动前拒绝或显式降级（绝不静默）；tool description 反映能力。
- **验收：** 不支持隔离的 provider 收到 isolation 请求时明确报错/提示降级；不会在父 cwd 静默运行。

#### W-08 Diff 的 base/状态对 worktree 分支不准确 — [P2] [ACCURACY]

- worktree 分支上的提交在 `git status` 里是干净的，`git_summary_sync` 会把所有已提交的 add/delete/rename 标成 `modified`（`git.rs:106-164`）；DiffPane 的 base 控件是惰性的，无法改 base。
- **需要做什么：** `git_summary`/`git_file_diff` 接受 base ref；用 `git diff --name-status <base>` 推导每文件状态；base 控件做成菜单（origin default/main/任意 ref）；显示当前 branch。

#### W-09 Diff 截断未告知 — [P2] [ACCURACY]

- 后端把 tracked diff 截断到 4MB、untracked 到 2000 行，并给 untracked 追加假的 `\ No newline at end of file`（`git.rs:210-232`）；前端 `parseUnifiedDiff` 永远返回 `truncated:false`（`lib/diff.ts:3-42`），`DiffLines` 只有在 true 时才显示提示（`DiffLines.tsx:37-51`）。
- **影响：** 用户可能把不完整的 diff 当成完整内容审查/批准。
- **需要做什么：** 后端返回 `truncated`/`reason` 和正确的 no-newline 标记；前端解析并显示截断横幅；恢复完整 diff 的入口（打开文件/增大上限）。
- **验收：** 超过上限时明确显示“已截断”，不会误判文件结尾。

---

### 4.4 用量统计（U）

#### U-01 上下文环使用累计值 — [P0] [ACCURACY]

- **代码路径：**
  - `ConversationView.usage` 来自 `UsageProjection::total()`（`crates/aox-api/src/lib.rs:9865-9876`、`10558-10570`）。
  - `UsageProjection::total` 在所有 `AssistantMessage`/`CompactionEnd` 上 `merge`（`crates/aox-session/src/projection.rs:227-300`），是整场会话累计。
  - `StatusBar.tsx:152-156` 与 `ContextPopover.tsx:105-109` 用 `input + cache_creation + cache_read` 除以 `context_window`。
- **结果：** 第 N 轮后环显示的是“整场累计 prompt token / 模型窗口”，会被截断到 100%；用户会误以为上下文已满，或误判压缩时机。**Fork 会继承父会话的累计 usage，所以新 fork 的环一开始就是满的。**
- **修复：** 使用 `MetricsView.context_tokens`/`context_percent`（见 U-02）；把 `conversation.usage` 只用于“会话累计”一栏。
- **验收：** 单轮长对话环接近真实占用；多轮后不会无脑 100%；压缩/fork 后环正确下降/重置。

#### U-02 `GuiSnapshot` 丢弃 metrics — [P0] [T-UNEXPOSED / ACCURACY]

- **后端：** `MetricsView`（`crates/aox-api/src/metrics.rs:31-120`）包含 `context_tokens`、`context_window`、`context_percent`、`context_breakdown`、`cost_usd`、`cost_known`、`input/output/cache` 累计、`token_histogram`、`compactions`、`ttft_ms`/`decode_ms`、`tool_metrics`。
- `CoreSnapshot` 有 `metrics`（`snapshot.rs:139`）；`UiSnapshot` 有 `metrics`（`aox-ui/src/snapshot.rs:19`）；`GuiSnapshot` 没有（`src-tauri/src/events.rs:49-60`）。这是**单一缺失点**：后端不需要改，Tauri 转换层补字段即可。
- **修复：** 在 `GuiSnapshot` 增加 `metrics: MetricsView`（或裁剪后的 `UsageView`），`from_ui` 复制；前端类型同步；ContextPopover/StatusBar 使用它。若担心 25Hz snapshot 负载，可加独立 `get_metrics` 命令。
- **验收：** DevTools/前端 state 能看到 metrics；环、popover、成本都来自同一字段。

#### U-03 成本/分类/耗时不可见 — [P1] [T-UNEXPOSED]

- `context_breakdown` 有 `input`/`output`/`cache_read`/`cache_creation`（`metrics.rs:326-342`）；成本在 `add_usage` 中按 `ModelPrice` 计算（`metrics.rs:430-446`）；价格来自 `RequestHeader` route price 或 `aox_types::model_price`（`metrics.rs:285-289`）。
- 前端没有 usage 页面，只在 ContextPopover 显示累计 input/output；没有成本、TTFT、工具耗时、压缩次数。
- **成本口径缺口（后端）：** 压缩摘要 usage 与 MCP sampling usage 没有进入 `add_usage`；`cost_known` 是“一旦为真就保持为真”，混用有价/无价模型时会低估成本却仍显示 known。
- **需要做什么：** 新增 Usage 页/会话详情：当前上下文（环形+分类）、会话累计、成本（known/unknown）、TTFT/解码、工具耗时、压缩次数；把 CompactionEnd/MCP sampling usage 计入；无价样本把 `cost_known` 置 false。
- **验收：** 数字与 `MetricsView` 一致；未知价格显示“未知”而不是 0；token 总量与成本可对账。

#### U-04 “最新请求”文案矛盾 — [P1] [ACCURACY]

- `ContextPopover.tsx:183-186` 写着 “Measured input tokens for the latest request”，实际是累计 `usage`。
- 修复：改用 metrics 后文案才成立；否则改成“会话累计”。

#### U-05 用量明细字段不足 — [P2] [B-PARTIAL]

- `UsageProjection` 有 `last()`/`attempts()`（`projection.rs:234-247`），但 `ConversationView` 只带 `total`。
- `last` 也可能是 `CompactionEnd` 或 MCP sampling usage，不能无条件标成“最新请求”；`attempts` 是“带 usage 的样本数”，不是模型调用数。若要做“最新请求”，更安全的做法是在 `MetricsView` 增加显式 `latest_prompt/output/cache_*` 字段，而不是直接暴露 `last()`。

#### U-06 子代理用量口径 — [P2] [ACCURACY]

- Tauri `SubagentView.tokens = task.usage.total_tokens()`（`events.rs:27-43`）；这是子代理累计总量，包含 cache_read/cache_creation。一个每轮重发 100k prompt 的子代理会显示约 1M tokens，这是处理量，不是新 token、上下文占用或成本。
- 需要：分别显示“当前 prompt/最近一轮”和“累计 prompt/completion/cache”；有价格时加成本；明确标签。

#### U-07 恢复会话的用量回放 — [OK]

- `Metrics::replay` 从 session log 重建计数器（`metrics.rs:171-177`），`UsageProjection` 也在打开时重放；恢复会话的总量是可信的。问题只在 GUI 没拿到 metrics。

#### U-08 压缩后的 context_tokens 反而偏高 — [P1] [ACCURACY / B-PARTIAL]

- 自动/手动压缩后，`MetricsView.context_tokens` 仍按“被移除 span 的大小”计算，而不是“新的 system + summary + retained tail”，要等到下一次 `AssistantMessage` 采样才纠正；`context_breakdown` 也保留压缩前样本。因此在最需要看“压缩是否生效”的时刻，环反而偏高。
- **需要做什么：** 在 `CompactionSummary` 上记录压缩后上下文估算（summary + retained tail + static system/tools），或由 `Metrics` 从 surface 重算；压缩时清空 `context_breakdown`；加测试断言压缩后 `context_tokens` 小于压缩前。

#### U-09 会话活动统计不可见 — [P2] [T-UNEXPOSED]

- `MetricsView` 还有 turns/steps/tool_calls/tool_failures/approvals_*/compactions/token_histogram/per_tool metrics；TUI 有 Cost/Diagnostics 面板，GUI 没有。
- **需要做什么：** 增加 Usage/Statistics 区域或 dock pane；注意 `turns_completed` 统计所有 `TurnEnd`（含 failed/aborted），标签要区分 “ended” 与 “succeeded”。

#### U-10 缺少按会话/全局用量与成本汇总 — [P2] [B-MISSING]

- 每个打开的 `CoreHandle` 只有自己的 `MetricsView`；会话列表没有 usage/cost 汇总，GUI 只显示当前会话；子代理花费不聚合。
- **需要做什么：** 在 `SessionSummary`/`list_sessions` 增加用量摘要（按日志 mtime 缓存）或 `get_session_usage`；若要 app-global，再汇总 workspace（含子代理日志），并避免 fork 前缀重复计数（U-11）。

#### U-11 Fork 的用量基线 — [P2] [B-PARTIAL]

- Fork 复制父会话前缀，因此继承父会话的累计 usage；任何“原始会话 + fork”求和的账本都会重复计算，当前 ring 也会一开始就满。
- **需要做什么：** 记录 fork 基线（继承总量或只统计 `SessionEndSeed` 之后的事件），暴露 inherited vs new usage；occupancy 仍用 metrics。

#### U-12 Cache break 计数/原因不一致 — [P2] [ACCURACY]

- `cache_break_reasons["compaction"]` 会同时被 RequestHeader 分支和 response cache_break 事件递增，而 `cache_breaks` 只加一次；其他 break 的 header 分类（system_changed/tools_changed/params_changed）与 response 分类（system_prompt/tools_added_or_removed/model_changed/ttl_or_prefix_eviction）不一致。`sum(reasons)` 可能大于 `cache_breaks`。
- **纠正：** Retry header 不是“无缓存影响的 retry”，而是 fallback model/provider 切换（`aox-agent/src/lib.rs:5409-5465`）；应保留但改名为 model/provider change，不要直接排除。
- **需要做什么：** 每次 break 只计一次、统一分类、把 Retry 归为 model/provider change；加 `sum(reasons) <= cache_breaks` 测试。

#### U-13 账号配额/限流状态缺失 — [P2] [B-MISSING]

- 参考产品会解析 provider 的 rate-limit/quota 头并显示 5 小时/每周用量与重置时间；AOX 只把 429/quota 归类成 `ErrorCode`，没有窗口利用率/重置时间/计划用量视图。
- **需要做什么：** 在 adapter 层解析可用 header（provider-specific），通过 `MetricsView`/独立状态暴露；不可用时明确显示“provider 未提供”。不要编造统一配额。

---

### 4.5 Agent 参数管理（A）

#### A-01 运行参数设置 — [P1] [OK]

- 后端：`AgentOptionsView`/`AgentOptionsPatch`（`crates/aox-agent/src/lib.rs:333-339`）；`CoreHandle::agent_options`/`update_agent_options`（`lib.rs:5850-5872`）；`aox_config::options::SETTINGS` 描述符（`crates/aox-config/src/options.rs:40-170`）。
- Tauri：`get_settings`/`update_setting` 通用命令；`update_setting` 会映射到 `AgentOptionsPatch` 并热更新（`lib.rs:6037-6090`）。
- 前端：`AgentPage` 动态渲染所有 group（`pages.tsx:774-804`），包括 `agent.*`、`compaction.*`、`permissions.*`；`TextSettingRow` 处理 `agent.system_prompt`（`pages.tsx:533-620`）。
- **结论：** 会话内参数编辑主链路已通；但参数不会成为默认（A-08），sandbox 切换不作用于当前 agent（A-12），系统提示词是危险的全量替换（A-13），子代理参数/preset 仍是 config-only（G-08/G-09）。

#### A-02 `advanced` 描述符未使用 — [P2] [F-PARTIAL]

- `SettingDescriptor.advanced` 存在（`options.rs:31`），AgentPage 没有折叠/过滤；所有参数平铺。建议高级参数默认折叠，提供“显示高级”。

#### A-03 无活动会话时不能改参数 — [P2] [F-PARTIAL]

- `AgentPage` 在 `!active` 时显示 “Open a session to edit its runtime options.”（`pages.tsx:782-784`）。
- 参数是 session-scoped；若用户想在新建会话前改默认值，当前只能先随便开一个会话。可增加“草稿会话设置”或把默认值写回配置（需要后端支持）。

#### A-04 没有原子 `AgentOptionsPatch` 命令 — [P2] [DESIGN]

- 现在只能逐 key `update_setting`；批量更新会产生多次 settings 快照/校验。建议增加 `update_agent_options(patch)` 命令，前端批量表单一次提交。
- 不是功能阻塞；与 A-01 的通用设置兼容即可。

#### A-05 数值参数无法恢复默认/null — [P2] [ACCURACY / F-PARTIAL]

- `compaction.trigger_tokens` 的 `SettingValue::Null` 表示自动（`lib.rs:2802-2808`）；`valueOf` 把 Null 变空串，`toDisplay` 又把 `Number('')` 变成 `0`，于是输入框显示 0；失焦时按 min=1 校验失败并提示 “Must be at least 1”。
- `RuntimeSetting` 的数字输入只接受数字，空/重置会被 `applyNumber` 拒绝（`pages.tsx:668-716`）；一旦设置过 trigger，就再也回不到 Auto。
- 修复：Null 显示为空或 “Auto”；增加 Reset/auto 按钮，发送 `{kind:'null'}`；不要用 `Number('')` 兜底。后端已支持（`lib.rs:6068-6075`）。

#### A-06 启动提示不展示 — [P2] [F-PARTIAL]

- `CoreHandle::startup_notices()`（例如 `agent.max_steps` < 32 的警告）存在，但 Tauri 从未调用；`GuiSnapshot.notices` 只包含 attach 后观察到的 `CoreEvent::Error`，启动期提示可能完全丢失。
- 建议在打开会话时显式读取 `startup_notices`（或让 `UiController::attach` 预置），作为 toast/横幅展示；与 C-04、UI-05 合并。

#### A-07 子代理预设管理 — [P2] [B-PARTIAL / T-UNEXPOSED]

- `aox-subagent/src/presets.rs` 支持内置 + user/project markdown 预设，`Task` 工具可引用；GUI 无预设列表/编辑/选择。
- 若要“agent 参数管理”覆盖子代理，增加 Tauri `list_agent_presets` 与设置页只读/编辑（项目预设需信任）。

#### A-08 参数是会话级，不会成为默认 — [P1] [B-PARTIAL]

- **现状：** `max_steps`/`max_retries`/`idle_timeout`/`system_prompt`/`sandbox_mode`/`compaction.*` 通过 `update_setting` 只写进当前 `AgentOptionsPatch`/runtime，不写回 `aox_config`；新会话/重启即恢复配置默认。`AgentPage` 又要求先有 active session（`pages.tsx:782-784`）。
- **影响：** 用户无法在 GUI 里配置“以后所有会话都这样”；每次新会话都要重设。与 `permissions.mode` 不同（后者会写 `user_config`）。
- **需要做什么：** 增加 default-scope 写入（`update_setting` 带 `scope` 或独立 `update_default_settings`），或在 AgentPage 增加“Save as default”；设置页在无会话时可编辑默认值。注意 restart-hot 参数需要新会话生效。
- **验收：** 设为默认后新会话/重启仍生效；会话级覆盖不污染默认；restart 类参数明确提示。

#### A-09 AgentPage 的 permission mode 与 Bypass 确认冲突 — [P2] [ACCURACY]

- `AgentPage` 把所有 settings group 平铺，包括 `permissions.mode`；在这里选 `bypass_permissions` 会走 `update_setting(..., acknowledged=false)`，core 以 “bypass_permissions mode requires explicit acknowledgement” 拒绝（`lib.rs:5966-5975`），用户看到错误；专用 PermissionsPage 才有 `BypassConfirm`。
- **需要做什么：** 从 AgentPage 隐藏 `permissions.*`（由 PermissionsPage 统一负责），或在该行接 `BypassConfirm` 并调用 `set_permission_mode`。
- **验收：** Bypass 只能通过确认对话框开启；AgentPage 不再出现必失败的选项。

#### A-11 AgentOptionsPatch 覆盖面偏窄 — [P1] [B-PARTIAL]

- 当前可运行时调整的只有 `max_steps`/`max_retries`/`idle_timeout`/`compaction`/`system_prompt`（`AgentOptionsView`，`aox-agent/src/lib.rs:333-339`）。`max_turns`、`token_budget`、`max_output_tokens`、`context_window`、fallback provider/model 等构建期参数没有 settings descriptor，也不能热改。
- 参考产品把 maxTurns、模型/effort、permission、isolation 等作为每 agent 可配项；AOX 的 Task preset 有这些，但主 agent 没有统一编辑面。
- **需要做什么：** 明确哪些参数应热改（max_turns/token_budget 可作为下一步生效），扩展 `AgentOptionsPatch`/`SettingsView` 或新增只读展示；不要为一次性参数制造伪热更新。
- **验收：** 用户能在 GUI 看到并修改产品承诺可调的 agent 参数；不能热改的参数明确标 restart/新会话。

#### A-12 `agent.sandbox_mode` 设置“保存成功”但不影响当前 agent — [P1] [ACCURACY]

- `update_setting("agent.sandbox_mode")` 只写 `RuntimeContext.sandbox_mode` 与 `live_sandbox`（`lib.rs:6017-6030`）；`live_sandbox` 只被 child factory 使用（`lib.rs:4919`），当前 agent 的 `ToolContext` 仍来自打开时的 `AgentConfig.sandbox_mode`（`aox-agent/src/lib.rs:5592`）。`diagnostics()` 也只刷新 permission mode，System/Developer 页仍显示启动值。
- **影响：** 用户以为切换了 sandbox，实际只有之后创建的子代理生效；主会话工具策略不变。
- **需要做什么：** 把 sandbox 放进 `AgentOptionsPatch`/RuntimeOptions 并在构建 ToolContext 时读取，或把 descriptor 标成 `Restart` 并显示 Restart tag；同步刷新 `DiagnosticsView.sandbox_mode`。
- **验收：** 切换后下一次工具调用的策略真的改变，或 UI 明确告知需重启。

#### A-13 系统提示词 override 缺少边界提示 — [P2] [UX]

- `agent.system_prompt` 是**完整替换**：设置后默认身份/操作/工具/安全/环境段全部被丢弃，且会影响压缩摘要请求；没有大小上限/确认，下一轮才生效。清空会恢复默认，但重开会话时 config 里的 `agent.system_prompt` 会重新出现。
- **需要做什么：** 放在高级折叠区，增加警告/确认与长度上限；考虑“追加”模式；在文案中说明下一轮生效与会话级持久性。
- **验收：** 用户不会误以为是在默认提示词上追加；超长输入有拒绝提示。

#### A-14 权限规则目录/增删/可见性缺失 — [P2] [B-MISSING]

- 配置里有 `permissions.allow/deny`、`tools.allow/deny`（`crates/aox-config/src/lib.rs:1036-1056,1106-1113`），打开会话时加载进 RuleSet（`lib.rs:899-903,2013-2042`）；但 `CoreHandle` 没有规则列表/增删 API，`update_setting` 只处理 `permissions.mode` 与 bypass（`lib.rs:5967-6015`），“Always allow”只加 session rule（`aox-agent/src/lib.rs:5980-6017`）。`DiagnosticsView.policy_rules` 只统计 managed policy 的 deny/ask。
- **前端：** PermissionsPage 只有模式选择（`pages.tsx:809-870`），用户无法查看/撤销自动批准了什么。
- **需要做什么：** 增加 rule catalog 读取与 add/remove（持久化到 config 或明确的 session 规则），在 Permissions 页展示来源（user/project/session/managed）与“撤销 Always allow”；不要把 managed policy 规则混进可编辑列表。
- **验收：** 能看见并撤销会话级/用户级规则；managed 规则只读；删除后下一次工具调用生效。

#### A-15 Managed policy 的模式锁未反映到 UI — [P2] [ACCURACY]

- `DiagnosticsView` 有 `policy_bypass_locked`/`policy_auto_locked`（`lib.rs:165-168`），TUI 会显示并跳过不可用模式；前端 `DiagnosticsView` 类型没有这两个字段（`types.ts:253-279`），`StatusMenus`/`PermissionsPage` 无条件列出 Auto/Bypass（`StatusMenus.tsx:72-83`；`pages.tsx:827-836`）。
- **影响：** 托管环境下用户可选一个被锁的模式，提交后才收到错误；策略状态不可见。
- **需要做什么：** TS 字段补全；菜单/页面禁用被锁模式并显示原因；如果模式被策略强制，显示当前实际模式。
- **验收：** 锁定模式不可选/有解释；与实际 policy 一致。

---

### 4.6 自动压缩（C）

#### C-01 手动压缩不可达 — [P1] [T-UNEXPOSED / F-MISSING]

- 后端：`CoreHandle::compact()`（`lib.rs:7719-7728`）设置 `compact_requested`，在下一空闲点执行 `run_manual_compaction`（`lib.rs:8968-8984`）；如果队列里还有 next-turn，会延后而不是丢弃。`UiIntent::Compact` 已存在（`aox-ui/src/intent.rs:47`），`UiController::dispatch` 已处理（`controller.rs:367-369`）。内置命令 `/compact` 也存在，但 GUI 没有命令分发。成功/无操作没有专门的用户可见信号，失败以 `CoreEvent::Error` 到达（但前端不渲染）。
- Tauri：actor 没有 `ActorCommand::Compact`，命令列表没有 compact。
- 前端：没有“立即压缩”入口（会话菜单/命令面板/设置页都没有）；Composer 的 `/` 只插入字符。
- **需要做什么：** Tauri `compact_session(session_id)` → `UiIntent::Compact`；前端在会话菜单/命令面板/`/compact` 增加“Compact now”，运行中禁用/排队；完成后 toast。
- **验收：** 点击/输入 `/compact` 后触发压缩（模型调用可能较慢），状态从 idle→maintenance→idle；失败有错误提示。

#### C-02 压缩检查点渲染成用户消息 — [P0] [ACCURACY]

- `derive.rs:217-226`：`compaction_message` 使用 `MessageRole::User` + `MessageSource::CompactCheckpoint`。
- 前端 `lib/transcript.ts:65-75` 的 `sourceRole` 只处理 `working_directory`/`goal`/`schedule`/`plugin`；`compact_checkpoint` 落到默认 `null`，随后 `message.role === 'user'` 分支（`transcript.ts:122-126`）把它渲染成用户消息。
- **影响：** 自动压缩后，摘要会像用户发言一样出现在对话里；用户可能误以为是自己发的，且无法折叠/区分。它还成为最后一个 user item，因此会获得 **Edit** 动作（Transcript 的 Edit 渲染在所有用户消息上，不只是最新一条），可以把机器生成的摘要复制进 composer。
- **修复：** `sourceRole` 增加 `compact_checkpoint → 'compaction'`，渲染为可折叠的系统卡片/分隔线；或 `skipMessage` 跳过并在 transcript 顶部显示“已压缩”提示；对 checkpoint 抑制 Edit/Rewind。
- **验收：** 压缩后不出现用户气泡；摘要以“压缩检查点”样式展示；历史消息可展开；checkpoint 没有 Edit。

#### C-03 压缩状态不可见 — [P1] [F-MISSING]

- 自动压缩在每轮请求前根据 `should_compact` 触发（`aox-agent/src/lib.rs:2813`）；阻塞阈值 `is_blocking` 会结束 turn 并提示（`lib.rs:2896-2905`）。
- GUI 没有“压缩中/已压缩/距阈值多远/连续失败次数”的展示；`MetricsView.compactions` 也没传到前端。
- **需要做什么：** 用 `metrics.context_tokens` + 配置阈值计算进度；压缩中显示状态；失败次数/原因展示（需要后端聚合，见 3.1-7）。
- **验收：** 用户能看到为何压缩、何时压缩、失败怎么办。

#### C-04 压缩失败/错误通知不可见 — [P1] [F-MISSING]

- 压缩失败会写 `CompactionEnd { error }` 事件；`CoreEvent::Error` 进入 `GuiSnapshot.notices`，前端不读。
- **修复：** 与 UI-05 一起：snapshot notices → toast/错误横幅；压缩错误优先展示。

#### C-05 压缩参数 — [P2] [OK / F-PARTIAL]

- `compaction.enabled`、`compaction.trigger_tokens`、`compaction.retain_percent`、`compaction.max_summary_tokens` 都在 settings 描述符中（`options.rs:100-146`），AgentPage 渲染；`update_setting` 映射到 `CompactionPolicy`（`lib.rs:6060-6090`）。
- 细节：`trigger_tokens` 的 null/自动值无法通过数字输入恢复（A-05）。

#### C-06 压缩失败重试/上限展示 — [P2] [F-MISSING]

- 后端 `MAX_CONSECUTIVE_FAILURES = 3`（`aox-compact/src/policy.rs:10`）；GUI 不展示。建议在压缩卡片/Usage 页显示连续失败与最后一次错误。

#### C-07 压缩后的 token 变化 — [P2] [F-MISSING]

- `MetricsView.context_tokens` 在压缩后应下降；当前前端用累计值，反而只增不减。U-01/U-02 修复后自然可见；后端 post-compaction 估算问题见 U-08。

#### C-08 关闭自动压缩不等于提高硬上限 — [P2] [ACCURACY]

- `compaction.enabled=false` 会让 `should_compact` 返回 false，但 `is_blocking` 不检查 enabled；到 blocking 阈值仍会以 `TurnEndReason::Blocked` 结束回合。GUI 文案只写“Unset uses the model window”，没有解释 13k buffer、3k blocking buffer 或“关闭自动压缩仍会撞硬上限”。
- **需要做什么：** 在设置/ContextPopover 说明有效阈值与 blocking 行为；或产品上让 enabled=false 同时改变阻塞策略（需谨慎）。
- **验收：** 用户能理解关闭自动压缩后仍可能被阻塞；不会误以为可以无限对话。

#### C-09 回合结束原因不可见 — [P2] [ACCURACY]

- `ConversationView.last_turn_end` 包含 Blocked（上下文过长）、MaxSteps、Error 等，但前端类型是 opaque record，Transcript 不渲染；用户只看到“突然停了”。
- **需要做什么：** 在 transcript 底部显示 turn-end 横幅；Blocked 时直接给“立即压缩”按钮（依赖 C-01）。
- **验收：** 阻塞/步数上限/错误都有明确原因与下一步操作。

---

### 4.7 子代理、任务、定时、目标（G）

#### G-01 子代理列表 — [P1] [OK]

- `CoreHandle::tasks()` → `SubagentView` → `GuiSnapshot.subagents` → `SubagentsPane`；显示名称/状态/输出/工具数/耗时/tokens/最近工具。
- 自动打开逻辑：App 检测到新 subagent 时打开 `subagents` 面板（`App.tsx:166-188`）。主链路可用。

#### G-02 停止子代理 — [P1] [T-UNEXPOSED]

- 后端 `CoreHandle::stop_task(id)`（`lib.rs:6939-6944`）→ provider `stop_task`；Tauri 无命令；SubagentsPane 无停止按钮。
- **需要做什么：** `stop_task(session_id, task_id)`；面板每个运行中子代理显示停止；确认后调用；刷新状态。
- **验收：** 停止后状态变为 interrupted/aborted；不误杀其他任务。

#### G-03 子代理详情 — [P1] [B-PARTIAL]

- 见 W-03；`SubagentTaskView` 有 `run_seq`，但 Tauri `SubagentView` 没有映射它；`status` 仍以字符串/label 传输，缺少模型、preset、cwd、isolation、错误字段。
- 需要扩展字段并展示 prompt 摘要、模型、isolation、错误、输出尾部。
- **附加缺口：** ACP 子代理不在 `core.tasks()` 里（CoreHandle 只持有 in-process/host provider），GUI 看不到也停不了；没有 queued 状态，超过 `max_active` 会直接 `Capacity` 失败；子会话是完整 JSONL，但 facade 拒绝作为 root 打开，GUI 无法看子代理完整 transcript。建议分别用 provider 聚合、Queued 状态、只读 child-transcript API 解决。

#### G-04 Jobs / Schedules — [P1] [T-UNEXPOSED / F-STUB]

- 后端完整：
  - Jobs：`start`/`list`/`get`/`read`/`wait`/`kill`/`remove`（`crates/aox-jobs/src/service.rs:291-574`）。
  - Schedules：`create`/`list`/`view`/`history`/`edit`/`delete`/`set_active`/`run_now`（`crates/aox-schedule/src/service.rs:354-605`）。
- Tauri：没有命令；`RoutinesModal` 明确“shell 未暴露”（`RoutinesModal.tsx:25-34`）。
- **注意：** schedule 是 per session-store-root 的单写者；每个打开的 CoreHandle 都尝试独占 owner lock。GUI 从不 close_session，同一项目打开第二个会话时，第二个 ScheduleService 会因 owner 冲突失败，`list()` 返回空，看起来像“没有 schedule”。需要 AppState 共享一个 owner，或关闭旧会话。
- **实时性：** job/schedule 变化目前不是 CoreEvent，UI 只能轮询；需要事件或 RoutinesSnapshot。
- **需要做什么：** Tauri `jobs_list/jobs_kill/jobs_remove`、`schedules_list/create/edit/delete/run_now`；RoutinesModal 替换为真实列表/表单；排队输入也可在此管理；处理 owner 冲突并显示错误。
- **验收：** 能查看/停止 job；能创建/暂停/立即运行 schedule；错误（无权限/无 store/owner 冲突）可读；第二个会话不静默清空。

#### G-05 Goal — [P1] [T-UNEXPOSED / F-PARTIAL]

- `ConversationView.goal` 已在 snapshot（`lib.rs:308-312`），但前端类型是 `{[key:string]: unknown}`（`types.ts:130-132`），没有专用 UI；`goal_command`/`set_goal_round_driver` 未暴露。
- **已有可用路径：** goal blocker 通过通用 question gate 工作（“Mark blocked / Keep active”），GUI 能答；但前提是 goal 已经由 TUI/SDK/model 创建。
- **需要做什么：** 强类型 `GoalView`；Tauri `goal_command`；composer/侧栏显示目标阶段、轮次、阻塞原因；启动/暂停/继续/结束；`/goal` 解析；显示自动轮次驱动是否开启。
- **验收：** goal 状态实时更新；命令失败有原因；不重复启动。

#### G-06 Team 看板 — [P2] [T-UNEXPOSED]

- `aox-team` 有完整 board/task/claim/message/permission API（`crates/aox-team/src/lib.rs:349-978`），但 `CoreHandle` 既不持有也不暴露 TeamHandle；`aox-api`/Tauri 没有 facade；TUI 也没有面板。桌面 GUI 暂无入口。
- **显示 bug：** team 消息是 plugin source `aox.team` 的 user 消息，前端 `sourceRole` 不识别，会渲染成普通用户气泡（正文里有 `[team message #N from X to Y]`）。
- 若要做团队协作 UI，需要 CoreHandle 保存/暴露 serializable board projection + Tauri + 面板；至少先把 `aox.team` 映射成 team notice。

#### G-08 子代理运行参数仍是 config-only — [P1] [B-PARTIAL]

- `subagent.enabled`/`max_depth`/`max_active`/`default model`/`default prompt`/ACP 设置只在 `config.toml`，打开会话时复制进 `CoreSettings`；没有 runtime update API、没有 `SettingView` descriptor、没有 Bootstrap 字段、没有 GUI 页。改完必须手改配置并重开会话。
- **需要做什么：** 增加 subagent 设置区（enabled/max depth/max active/default model/prompt/ACP command/args/permission），持久化到 config，明确 restart 语义；在 Bootstrap/SettingsView 暴露当前有效值。
- **验收：** 用户能在 GUI 调整子代理并发/默认模型；新会话生效；非法值被拒。

#### G-09 Agent preset 目录/编辑器缺失 — [P1] [B-PARTIAL]

- Agent preset 是文件驱动的丰富定义（内置 + `.aox/agents/*.md`），决定 tools/model/effort/permission/max steps/workspace writes/shell prefixes/skills/MCP/hooks/prompt sections；目前只有模型能在 Task tool description 里看到，GUI 没有 serializable catalog、没有读取/保存 API、没有编辑页。
- **需要做什么：** 增加 `AgentPresetView`/`AgentCatalogView` 与带校验的 load/save；Tauri + Settings > Agents 页；在子代理卡片显示实际 preset/model/effort。
- **验收：** 用户能看到/编辑 preset；项目 preset 需信任；Task 实际使用的 preset 可追溯。

#### G-10 子代理列表状态/时长不准 — [P2] [ACCURACY]

- `SubagentsPane` 把所有 `status !== 'running'` 的任务归入 “Completed”；aborted/error/blocked/max-tokens/max-turns 都被当成完成。重开会话后从 catalog_entry 恢复的子代理 `duration_ms=0`、`run_seq=1`，卡片显示破折号且无法区分多次运行。
- **需要做什么：** 分离 aborted/error/blocked/max tokens/max turns 分组；从子会话 TurnStart/TurnEnd 计算时长；把 `run_seq` 传过 Tauri 并显示。
- **验收：** 状态标签与真实 stop reason 一致；恢复后的时长/轮次可信。

#### G-11 Schedule 所有权与多会话冲突 — [P1] [B-PARTIAL]

- 见 G-04 的 owner lock；这是多会话 GUI 的结构性问题，且与 S-09（从不 close）叠加。用户打开两个同项目会话后，routines 可能静默变空。
- **需要做什么：** AppState 按 session root 共享一个 ScheduleService/owner，其他会话用只读 handle；或切换会话时关闭旧 core；UI 显示 owner/error 状态。
- **验收：** 同一项目多会话下 schedules 仍可见/可操作；冲突有明确提示。

#### G-07 子代理 worktree 结果展示 — [P2] [F-MISSING]

- 现有 subagent 在脏 worktree 时会保留并在 output 追加说明（`aox-subagent/src/lib.rs:1250-1260`）；SubagentsPane 只显示 output，用户不易发现。建议解析/高亮“保留的 worktree 路径”。

---

### 4.8 扩展、安全与诊断（X）

#### X-01 MCP 管理 — [P1] [T-UNEXPOSED / F-PARTIAL]

- 后端：`mcp_servers`/`mcp_prompts`/`invoke_mcp_prompt`/`mcp_restart`/`mcp_set_enabled`/`mcp_probe`/`mcp_add_server`/`mcp_remove_server`/`mcp_edit_server`/`mcp_add_browser_preset`（`lib.rs:6759-6900`）。
- Tauri：只有 `diagnostics.mcp_servers` 随 snapshot 传；没有管理命令。通用 settings registry 只有 agent/compaction/permissions key，无法用 `update_setting` 改 MCP（未知 key 会被拒）。
- 前端：`ConnectorsPage` 只读列表（名称/工具数/sandbox/状态）；`ContextPopover` 只显示数量，且把配置数当 connected。
- **补充：** `mcp_add_server`/`mcp_edit_server` 在 `crates/` 内没有 host 调用点（TUI 也只做 toggle/restart/remove），所以“新增 MCP server”目前在任何前端都需要手改 config。
- **需要做什么：** 命令 + 设置页：启停、重启、探测、增删改、MCP prompt 调用、待审批列表；敏感操作确认；list 用实时 `mcp_servers()`。
- **验收：** 修改后 `mcp_servers` 状态更新；失败原因可读；不会在未信任项目自动启用项目 MCP。

#### X-02 MCP OAuth / 审批 — [P1] [T-UNEXPOSED]

- 后端 `mcp_begin_oauth`/`mcp_cancel_oauth`/`approve_mcp_server`/`revoke_mcp_server`（`lib.rs:6840-6900`；free functions at 1733/1742）。
- 前端 `pending_mcp` 类型存在但从不渲染（`types.ts:270`）。
- **需要做什么：** 待审批 MCP 卡片（名称/digest/reason）→ 批准/拒绝；OAuth 打开授权 URL/等待回调；状态轮询或事件。
- **验收：** 未批准的项目 MCP 不会连接；OAuth 取消后状态回退。

#### X-03 插件 — [P1] [T-UNEXPOSED / F-PARTIAL]

- 后端：`plugin_views`/`install_plugin`/`enable_plugin`/`disable_plugin`/`uninstall_plugin`/`plugin_configure`/`plugin_market_*`（`lib.rs:6687-6759` + free functions）。`plugin_configure` 在全仓库没有调用点（含 TUI）。
- 前端：`PluginsPage` 只显示 `diagnostics.plugins` 字符串（`pages.tsx:924-934`），没有安装/启停/市场；而该字符串是错误日志，成功加载时可能为空（见 X-11）。
- **安全要求：** install/enable 必须走 digest 校验与 `enable_plugin_with_surfaces`；非沙箱插件需要显式 grant；secret 字段只写、只显示 configured。
- **需要做什么：** 插件列表（id/版本/状态/权限/grant/user_config）、启停/卸载、市场搜索/安装/更新/回滚、配置表单；安装/启用需展示 capability grant；变更后提示新会话生效。
- **验收：** 插件状态与配置实时更新；失败/签名/权限错误可读；密钥不回传。

#### X-04 项目信任 — [P1] [T-UNEXPOSED / F-STUB]

- 后端 `TrustStore::grant/revoke`（`trust.rs:43-66`）；`config::load_for` 只对 trusted 项目加载 `.aox/config.toml`（`src-tauri/src/config.rs:13-32`）。
- 前端：只有 System 页只读 `workspace_trusted`；i18n 有 `trustProject`/`notTrusted`/`trustNote` 但未使用（`i18n/en.ts:104-106,186`）。
- **需要做什么：** 未信任提示条 + “信任并重载”按钮；Tauri `trust_project`/`revoke_project_trust`；信任后重新 bootstrap/open session。注意安全提示：项目配置/插件/MCP 只应在信任后生效。
- **验收：** 未信任时 `.aox/config.toml` 不生效；信任后生效；撤销后下次打开不加载。

#### X-05 Skills / Commands / Slash 面板 — [P1] [T-UNEXPOSED]

- 后端：技能目录（`SkillTool`、`record_skill`/`fork_skill_with_options`/`grant_skill_turn_tools`）、内置命令（`/compact`、`/mcp`、`/plugin`、`/discover`、`/model`、`/add-dir`、`/diagnostics` 等）、`.aox/commands`、插件命令文件、MCP prompts（`mcp_prompts`/`invoke_mcp_prompt`）。
- Tauri/前端：无发现/分发入口；Composer 的 `/` 只插入字符（`Composer.tsx:160-183`）。因此 `/compact` 也不可达（与 C-01 同一根因）。
- **配置型能力（不是缺口）：** Hooks、profile 能力裁剪、telemetry sink 是 config/env-only by design；GUI 会话会正常执行，不需要编辑 UI。可在设置里做只读摘要，但不要把“无插件式 hook 编辑器”算成缺陷。
- **需要做什么：** 提供命令/技能列表命令（含 trust 门控与插件根）；解析并执行 `/` 命令；内置命令映射到 actor intent（compact/model/permission/MCP）；MCP prompt 与 skill fork 在 Tokio 路径执行，不要在普通 actor 线程阻塞。
- **验收：** `/compact` 可执行；命令/技能可搜索；项目命令/技能只在信任后出现；执行错误可读。

#### X-06 诊断导出 — [P1] [T-UNEXPOSED]

- 后端 `CoreHandle::export_diagnostics()`（`lib.rs:5814-5827`）返回脱敏 JSON（含 metrics/trace path）。
- Tauri/前端：无命令；Developer 页只显示部分字段。
- **需要做什么：** `export_diagnostics(session_id)` → 返回字符串或保存对话框；前端复制/保存；确保脱敏。
- **验收：** 导出内容不含 prompt/tool 正文与密钥；包含 metrics/diagnostics。

#### X-07 附件 — [P1] [B-PARTIAL / F-UNWIRED]

- 后端 `AttachmentStore` 支持 `save_image`/`save_file`/`read_*`/`project_image`（`crates/aox-attachment/src/lib.rs:129-257`）；`CoreHandle::submit_message_with_attachments` 支持 `ContextAttachment`；请求时 `aox-agent/src/attachments.rs` 会把 `ImageRef` 解析成 route 尺寸图片、`FileRef` 解析成有界文本。
- **前端现状（关键 bug）：** Composer 维护 `attachments` 状态，但 `submit()` 只调用 `send(value, mode)`，**附件从未传给 store/backend**，随后 `setAttachments([])` 清空（`Composer.tsx:78-84`）；`sessionStore.send` 也没有 attachments 参数（`sessionStore.ts:355`）。所以文件选择器看起来可用，实际什么也没发送。
- **即使传了 path：** Tauri `send_message` 构造的是 `ContentBlock::File`（`state.rs:183-203`），而 Anthropic/OpenAI 适配器把它渲染成字面量 `[file: path]`（`anthropic/src/lib.rs:1280-1283`、`openai/src/lib.rs:748-751`），**不会读取文件内容**；图片也不会作为图片发送。AttachmentStore 的 `ImageRef`/`FileRef` 路径完全没被使用。
- **需要做什么：** Tauri 增加 `save_attachment`（走 `core.attachments()`，强制大小/媒体上限，返回 `ImageRef`/`FileRef`）；`send_message` 接受引用并走 `submit_message_with_attachments`；前端把附件透传；按 media type 区分图片/文件；增加粘贴/拖拽/缩略图/`@` 文件选择。
- **验收：** 图片在多模态模型可用；文本文件内容进入请求；附件在会话日志可重放；大文件/超限有明确提示。

#### X-08 遥测/追踪 — [P2] [F-PARTIAL]

- 后端 `TelemetrySink`/`OtlpTelemetry`/`TraceSink`（`telemetry.rs`/`trace.rs`）；Tauri 只在 Developer 页显示 `trace_path`。
- 配置驱动为主；如需 GUI，增加“打开 trace 文件/导出”即可。注意不要暴露敏感请求内容。

#### X-09 Capabilities / Plugin 贡献 — [P2] [T-UNEXPOSED]

- `aox-api/src/capabilities.rs`、`plugin_contrib.rs`；GUI 无展示。可作为诊断/插件页的一部分。

#### X-10 诊断快照不刷新 — [P2] [ACCURACY]

- `DiagnosticsView` 的 MCP 状态、pending approvals、plugin text、workspace trust、trace path 都是会话打开时捕获；只有 `permission_mode` 是实时的（`lib.rs:6646-6654` 的 `diagnostics()` 读取的是启动快照）。MCP 重启/OAuth 成功后 UI 仍显示旧行；`ContextPopover` 还把“配置的服务器数”当作 `connected`，没有过滤 `McpServerView.connected`（`ContextPopover.tsx:110`）。
- **需要做什么：** Connectors/popover 读 `core.mcp_servers()` 实时值，或在发 snapshot 前刷新 diagnostics 的 MCP 字段；区分 connected/disabled/failed；会话事实（workspace/session_root）与运行时状态分开。
- **验收：** 重启/审批/断开后状态立即更新；连接数只统计 connected。

#### X-11 插件页把错误日志当成插件清单 — [P2] [ACCURACY]

- `diagnostics.plugins` 是错误日志字符串，不是 inventory；成功加载的插件可能让它为空，于是 `PluginsPage` 显示 “No plugins installed”，实际插件已启用；LSP 配置错误也会被显示成插件（`pages.tsx:924-934`）。
- **需要做什么：** 暴露 `plugin_views()`（id/version/enabled/digest/grant/contributions/user_config），与 `plugin_errors` 分开渲染；错误单独展示。
- **验收：** 启用插件后能看到条目；错误不再冒充插件；支持与禁用状态可见。

#### X-12 URL 模式 MCP elicitation 不会打开链接 — [P2] [F-STUB]

- URL 模式 elicitation 被映射成 Open/Decline 问题（`crates/aox-api/src/mcp_elicitation.rs:191-211`）；选择 Open 只让 handler 返回 `accept({})`（`:213-227`），`QuestionCard` 只记录答案，没有任何 opener/browser 调用，Tauri 也没装 opener/shell 插件。
- **影响：** 用户以为打开了授权/确认页面，服务器收到 accept，但用户从未访问 URL。
- **需要做什么：** 安装 opener/shell 插件（或在前端用受控 `window.open` + allowlist），只在用户显式选择 Open 后打开；打开失败要回报并不要 accept，或明确改为“复制链接”。
- **验收：** Open 真的打开 URL；失败有提示；服务端状态与用户操作一致。

---

### 4.9 前端基础体验与死控件（UI）

#### UI-01 Browser 面板 — [P2] [F-STUB]

- `BrowserPane.tsx` 整页禁用，文案 “not available in this build”；Dock 默认包含该面板（`dockStore.ts:6-7`）。
- 方案：实现 Tauri webview/iframe（安全策略、URL 白名单、dev server 探测）或从默认布局移除，避免空白面板。

#### UI-02 Routines — [P2] [F-STUB]

- 与 G-04 合并；在实现前可把入口隐藏或标注“TUI only”。

#### UI-03 标题栏前进/后退 — [P2] [F-STUB]

- `Titlebar.tsx:136-139` 禁用；没有会话导航历史栈。可实现最近会话栈或移除按钮。

#### UI-04 斜杠/@ 补全 — [P2] [F-STUB]

- Composer 只插入 `/` 或 `@`（`Composer.tsx:160-183`），没有候选列表。`@` 文件引用后端 `mentioned_file_context` 会展开（`lib.rs:7108+`），但用户不知道可引用哪些文件；建议做文件补全 + `/` 命令列表。

#### UI-05 Snapshot notices 未渲染 — [P1] [F-UNWIRED]

- `GuiSnapshot.notices` 有类型但前端从未读取；`GuiEvent::Notice` 只用于 lag 警告（`session.rs:237-243`）。
- 修复：在 `applyEvent` 的 snapshot 分支中对比新 notices，转换为 toast/横幅；去重（按 code+message）。
- **验收：** 启动警告、压缩失败、恢复提示可见；同一 notice 不重复弹。

#### UI-06 `get_snapshot` 死命令 — [P2] [F-UNWIRED]

- 0 调用；事件断流时无法手动拉取。可在 `subscribe` 失败/页面重新可见时调用一次；否则移除命令减少表面积。

#### UI-07 i18n / locale — [P2] [F-PARTIAL]

- 只有 `src/i18n/en.ts`；`Bootstrap.locale` 未用于 UI；`aox-i18n`/`locales/zh-CN` 未接入 Web 前端。
- 若产品要求中文 UI，需要 TS i18n 层 + locale 切换 + 日期/数字格式；否则在设置里明确仅英文。

#### UI-08 主题持久化 — [P2] [F-PARTIAL]

- 主题在 `ThemeConfig`/localStorage（`core/theme.ts`），未写回 `aox_config.ui.theme`；Bootstrap 只读取初始主题。
- 若希望 TUI/GUI 共享主题，增加配置写入命令；否则标注为 GUI 本地偏好。

#### UI-09 会话 sections/分组 — [P2] [B-MISSING / F-MISSING]

- 参考产品的 “Move to section” 在 AOX 无后端/UI；若要，增加本地 sections（prefs）或索引元数据；优先级低。

#### UI-10 会话关闭与项目切换 — [P2] [F-UNWIRED]

- 与 S-09 合并；切换项目/新建会话时关闭旧句柄，避免锁与内存。

#### UI-11 CommandPalette 细节 — [P2]

- `CommandPalette.tsx:92-93` 重复 `open={open}` prop（React 会警告/后者覆盖）；可清理。
- 命令数量少：建议增加“压缩、删除会话、重命名、设为默认模型、打开设置页、切换 worktree”等命令，作为 P1 功能的快速入口。

#### UI-12 `aox-ui` 复用缺口 — [P2] [DESIGN]

- React 重新实现了模型选择、队列、overlay、设置搜索等；`aox-ui` 的 `ModelPicker`/`ComposerState`/`ListModel`/`OverlayStack`/`UiPreferences`/`Surface` 未被 GUI 使用（GUI 只用 `UiController` 的事件/快照/设置）。
- 影响：TUI 与 GUI 的模型选择/队列/设置搜索逻辑可能漂移。建议至少共享 `ModelPicker` 的数据规则与 `SettingDescriptor`（后者已共享）。
- 不要求迁移渲染层；记录为设计债。

#### UI-13 Transcript view 是全局偏好，不是每会话 — [P2] [ACCURACY]

- 标题栏菜单把 transcript view 呈现为当前会话的显示模式，但 `prefsStore.transcriptView` 是单个持久化全局值（`prefsStore.ts:15`）；切换会影响所有已打开/未来会话。
- **需要做什么：** 按 session id 存储视图（或改文案为 “Default transcript view”，把 General 默认与会话覆盖分开）。

#### UI-14 “Chat min width” 滑块无效 — [P2] [F-STUB]

- Appearance 的 Chat min width 滑块更新 CSS 变量，但聊天面板的真实最小宽度来自 dockview 硬编码 420，没有任何样式读取该变量；拖动无效果。
- **需要做什么：** 把变量接到 chat panel/dock 约束，或移除滑块。

#### UI-15 MockBackend/fixtures 进入生产 bundle — [P2] [ACCURACY]

- `backend/index.ts` 在 Tauri 内正确选择 `TauriBackend`，但 `MockBackend` 与 `fixtures.ts` 是静态 import，fixture 数据（含中文示例与本地 `E:\AOX` 路径）会被打进生产 webview bundle；直接用浏览器打开 `dist/index.html` 还会进入假项目/假会话。
- **需要做什么：** 把 mock 放到 `import()`/独立入口，按 `isTauri` 或 dev 标志懒加载；生产构建排除 fixtures。

#### UI-16 `ProjectionSnapshot` 被整体丢弃 — [P2] [T-UNEXPOSED]

- `UiSnapshot.projections`（todos、deliverables、workspace_changes、approvals history、request header、working projection 等）没有进入 `GuiSnapshot`；前端也没有 todo 列表/deliverable 卡片/workspace changes 汇总/审批历史。
- **需要做什么：** 把需要的 projection 类型化进 `GuiSnapshot`（不要直接塞整块 JSON），优先 todos、deliverables、workspace_changes；在 transcript/侧栏/diff 中展示。
- **验收：** TodoWrite 后能看到任务清单；deliverable/workspace changes 有 UI；不引入第二消息存储。

#### UI-17 快照粒度过粗 — [P2] [PERF]

- Tauri actor 把所有 dirty 事件折叠成“完整 snapshot（全部 messages/tool cards/diagnostics/subagents）”，按 40ms 节流推送；长会话每个 tick 都付全量 IPC 与 React 协调成本；`metrics` 若再加进去会更大。
- **需要做什么：** 对 metrics/status/subagent 生命周期提供增量事件或独立快照；消息列表按 seq 增量；保留全量 snapshot 作为断线恢复。
- **验收：** 长会话流式输出时 IPC/CPU 明显下降；断线后仍能通过全量 snapshot 恢复。

#### UI-18 桌面 shell 基础能力缺失 — [P2] [B-MISSING]

- 只安装了 `tauri-plugin-dialog`；没有 single-instance、window-state 恢复、tray、auto-updater；每次启动都 clamp/center 窗口（`src-tauri/src/lib.rs:16-30`）；关闭窗口立即销毁所有 session actor，没有确认；第二次启动会创建独立实例操作同一 config/session root。
- **需要做什么：** 至少加 single-instance + close 确认（有运行中回合/审批时）；window-state 插件；tray/updater 按产品需要。关闭确认要列出运行中的会话数。
- **验收：** 不会双开写同一 session root；误关闭前有确认；窗口位置/大小可恢复。

#### UI-19 缺系统通知/未读徽标 — [P2] [B-MISSING]

- TUI 会在后台完成/审批/问题时发终端通知（`aox-tui/src/app.rs:544-550,642-670`）；GUI 只有应用内 toast 和侧栏小圆点，而且小圆点只在“运行中→空闲且非活动会话”时设置（`sessionStore.ts:130-137`）。审批、问题、子代理完成在窗口失焦时没有任何 OS 通知。
- **需要做什么：** 加 `tauri-plugin-notification`，在后台回合完成、子代理完成、审批/问题待处理时发通知；窗口/tray 未读徽标；首次使用时请求权限。
- **验收：** 失焦时能收到通知；点击通知回到对应会话；不重复轰炸。

#### UI-20 终端生命周期/退出码不准确 — [P2] [ACCURACY]

- shell 硬编码（`pty.rs:147-156`）；reader EOF 报 `code: None`，`pty_close` 永远报 0（`pty.rs:73-86,134-143`）；`TerminalPane` 每次挂载创建一个 PTY、卸载即杀（`TerminalPane.tsx:29-109`），没有 tabs/scrollback 持久化；`newTerminal`/`closeTerminal` 文案未使用。
- **需要做什么：** shell 选择（配置/设置）；从 child 读取真实 exit status 并在 close 时保留；多 tab/scrollback 持久化（或明确单终端语义）；关闭前确认运行中的命令。
- **验收：** 退出码可信；切换面板不丢终端；用户可选择 shell。

#### UI-21 快捷键帮助/自定义缺失 — [P2] [F-STUB]

- 快捷键是 `App.tsx:174-231` 的硬编码 window listener，标题栏菜单只有静态标签；没有帮助 overlay 或重绑定 UI，而 TUI 有 `/keybindings`。
- **需要做什么：** 加快捷键帮助 overlay（至少列出当前键位）；若要重绑定，用配置/命令注册表并处理平台差异。
- **验收：** 用户能在应用内查到所有快捷键；冲突/平台差异有说明。

#### UI-22 无法从侧栏移除项目 — [P2] [F-UNWIRED]

- `prefsStore.removeProject` 已实现（`prefsStore.ts:22-23,56-57`），但 `sessionStore` 没有 action、Sidebar 没有入口（`Sidebar.tsx:193-321` 只有 add/select）；`removeProject` i18n 文案未使用。
- **需要做什么：** 项目右键/菜单“Remove project”（仅从列表移除，不删磁盘）；关闭该项目打开中的会话、清空 activeProject/snapshots；失败路径（路径不存在）也能移除。
- **验收：** 移除后侧栏不再显示；重新添加可恢复；不会删除任何会话文件。

---

## 5. 建议实施顺序

### Phase 0：数据正确性（1–2 天）

1. `GuiSnapshot` 增加 `metrics`（U-02）。
2. 前端 ContextRing/ContextPopover 改用 `metrics.context_tokens/window/percent/breakdown`（U-01/U-03/U-04）。
3. 压缩检查点识别与渲染（C-02）。
4. snapshot notices → toast（UI-05 / C-04 / A-06）。
5. 修正压缩后 `context_tokens` 估算与 `compaction.trigger_tokens` 的 Null 显示（U-08/A-05）。

> 这一阶段不改后端核心，只补齐 Tauri 快照字段与前端渲染，收益最大。

### Phase 1：会话生命周期（2–4 天）

1. `delete_session` + close-before-delete（S-01/S-09）。
2. `close_session` 在切换/删除时调用（UI-10）。
3. `rewind_last_turn`（S-06）。
4. 恢复/继续 + recovery 展示（S-07）。
5. 只读打开（S-08）。
6. 重命名（S-03，需后端事件/元数据）与归档（S-04）。
7. 会话搜索 facade + Tauri + UI（S-10）。
8. Plan 审查/退出（S-19）、导出 Markdown（S-20）。

### Phase 2：模型、Provider、Worktree（3–5 天）

1. Provider/凭据/测试/重载命令与设置页（M-04/M-05/M-06）；`Bootstrap.provider_catalog_error` 与 catalog failures（M-12）。
2. 默认模型持久化（M-03）；修正 session 切换污染 draft default。
3. 会话级 worktree 后端 + Tauri + NewSession/状态栏（W-01）。
4. Git/Files/Diff 面板接受 workspace（W-04）。
5. 子代理视图字段与 isolation 展示（W-02/W-03）。
6. 修正 sandbox 热更新的“假成功”（A-12）。

### Phase 3：管理能力（3–5 天）

1. 手动压缩 + 压缩状态（C-01/C-03/C-09）。
2. 队列编辑/删除（S-11）。
3. 工作目录/附加目录/信任（S-12/X-04）。
4. 子代理停止（G-02）、子代理运行参数（G-08）、Agent preset 目录（G-09）。
5. Jobs/Schedules/Routines（G-04）与 schedule owner 冲突（G-11）。
6. MCP/插件管理（X-01/X-03）；MCP URL elicitation（X-12）。
7. 诊断导出（X-06）、附件透传（X-07）。
8. agent/compaction 默认值持久化（A-08）；权限规则（A-14）与 managed policy 锁（A-15）。

### Phase 4：体验与一致性（持续）

- Goal UI（G-05）、浏览器面板（UI-01）、i18n（UI-07）、主题写回（UI-08）、命令面板扩展（UI-11）、aox-ui 复用（UI-12）、transcript view/chat min width/mock bundle（UI-13/UI-14/UI-15）、projections（UI-16）、快照粒度（UI-17）、桌面 shell/通知/终端/快捷键/移除项目（UI-18..UI-22）、Diff 截断（W-09）、账号配额（U-13）。

---

## 6. 验收清单（按层）

### 6.1 后端 / Tauri

- [ ] 每个新增命令都有明确的错误映射（不是 `String` 泛化；至少 `Notice`/错误码）。
- [ ] 只读会话拒绝所有写操作（select/compact/rewind/queue edit/permission）。
- [ ] 删除/清理会话前先关闭句柄，锁错误可读。
- [ ] 凭据输入/导出/日志脱敏；诊断导出不含 prompt/tool 正文。
- [ ] 信任变更后重新加载项目配置；撤销后下次打开不加载。
- [ ] worktree 路径必须位于项目根或已信任目录；dirty 时不自动删除。
- [ ] `GuiSnapshot` 字段与前端类型一一对应；可选字段 `serde(default)`。
- [ ] 所有新增命令在 `generate_handler!` 注册，前端 `AgentBackend` 有实现。
- [ ] `close_session`/`get_snapshot` 要么接线，要么移除。

### 6.2 前端

- [ ] 上下文环/百分比与 `metrics.context_percent` 一致；压缩后下降。
- [ ] 成本显示区分 known/unknown；不要用 0 冒充未知。
- [ ] 压缩摘要不显示为用户消息；有“已压缩”标识。
- [ ] notices 去重后 toast；不刷屏。
- [ ] 删除/重命名/归档/搜索/恢复/rewind 都有 loading/错误/空态。
- [ ] 运行中禁用写操作并给出原因（“本轮结束后可用”）。
- [ ] 队列编辑/删除不引发额外 turn。
- [ ] 模型/provider 变更后 catalog/选择实时更新。
- [ ] 中文/英文切换（若实现）覆盖新增文案；日期/数字格式正确。
- [ ] 所有禁用控件要么实现，要么移除/标注，避免“假按钮”。

### 6.3 回归

- [ ] 新建会话 → 发消息 → 切模型/effort → 压缩 → 重启 → 恢复，snapshot 与日志一致。
- [ ] 打开两个项目/两个会话，事件不串台；切换后 unread/running 状态正确。
- [ ] 删除当前会话后 UI 回到 NewSession；无残留句柄。
- [ ] worktree 会话的 Files/Diff/Terminal 都指向 worktree。
- [ ] subagent 停止/完成/失败状态正确；worktree 保留提示可见。

---

## 附录 A：Tauri 命令清单（审计时基线 24；第二轮已扩充至 70+）

> 下表保留 2026-12-05 审计时的基线，便于对照缺口；当前注册清单以 `crates/aox-gui-tauri/src-tauri/src/lib.rs` 的 `generate_handler!` 为准。

| # | 命令 | 参数 | 前端调用 |
| --- | --- | --- | --- |
| 1 | `bootstrap` | `known_projects` | ✅ |
| 2 | `list_project_sessions` | `project` | ✅ |
| 3 | `open_session` | `project`, `session_id?` | ✅ |
| 4 | `close_session` | `session_id` | ✗ 0 |
| 5 | `fork_session` | `project`, `session_id` | ✅ |
| 6 | `subscribe_events` | `channel` | ✅ |
| 7 | `send_message` | `session_id`, `text`, `mode`, `attachments` | ✅ |
| 8 | `interrupt_session` | `session_id` | ✅ |
| 9 | `respond_approval` | `session_id`, `request_id`, `decision` | ✅ |
| 10 | `respond_question` | `session_id`, `call_id`, `answers?` | ✅ |
| 11 | `select_model` | `session_id`, `provider`, `model`, `reasoning_effort?` | ✅（Session scope） |
| 12 | `set_permission_mode` | `session_id`, `mode`, `acknowledged?` | ✅ |
| 13 | `get_snapshot` | `session_id` | ✗ 0 |
| 14 | `get_settings` | `session_id` | ✅ |
| 15 | `update_setting` | `session_id`, `key`, `value` | ✅ |
| 16 | `list_dir` | `project`, `path` | ✅ |
| 17 | `search_files` | `project`, `query` | ✅ |
| 18 | `read_file` | `project`, `path` | ✅ |
| 19 | `git_summary` | `project` | ✅ |
| 20 | `git_file_diff` | `project`, `path` | ✅ |
| 21 | `pty_open` | `project`, `cols`, `rows` | ✅ |
| 22 | `pty_write` | `id`, `data` | ✅ |
| 23 | `pty_resize` | `id`, `cols`, `rows` | ✅ |
| 24 | `pty_close` | `id` | ✅ |

注册位置：`crates/aox-gui-tauri/src-tauri/src/lib.rs:34-59`；命令实现：`modules/session_api.rs`、`modules/files.rs`、`modules/git.rs`、`pty.rs`。

**没有 Tauri 出口的 `UiIntent`：** `SetCredential`、`ClearCredential`、`TestProvider`、`ReloadCatalog`、`Compact`，以及 `SelectModel` 的 `SelectionScope::Default`。`SubmitComposer` 不需要（前端自己持有 composer 文本）。这也是 3.2 列表的另一种看法。

## 附录 B：`CoreHandle` 中与 GUI 相关但未暴露的方法（节选）

| 方法 | 行号 | 用途 |
| --- | --- | --- |
| `open_local_read_only` | 4517 | 只读查看历史 |
| `resume_state` / `continue_interrupted` | 6573 / 6582 | 崩溃恢复/继续 |
| `set_default_selection` | 6128 | 默认模型持久化 |
| `update_provider_config` / `remove_provider_config` / `add_provider` | 6164 / 6175 / 6184 | provider 管理 |
| `update_model_config` / `update_fallback_route` | 6206 / (free fn 479) | 模型/fallback |
| `reload_catalog` | 6232 | 热重载目录 |
| `set_provider_credential` / `clear_provider_credential` | 6288 / 6296 | 凭据 |
| `test_provider` | 6404 | 连接测试 |
| `edit_queued` / `remove_queued` | 7650 / 7665 | 队列管理 |
| `rewind_last_turn` | 7690 | 文件回滚 |
| `compact` | 7719 | 手动压缩 |
| `goal_command` / `set_goal_round_driver` | 7633 / 7622 | 目标 |
| `set_working_directory` / `set_additional_directories` | 7280 / 7386 | 工作区 |
| `stop_task` | 6939 | 停止子代理 |
| `export_diagnostics` | 5814 | 诊断导出 |
| `metrics` | 5802 | 准确用量 |
| `agent_options` / `update_agent_options` | 5850 / 5859 | 参数（已通过 settings 部分可达） |
| `tasks` | 6655 | 子代理视图 |
| `jobs` / `schedule` | 6904 / 6910 | 后台任务 |
| `mcp_*` | 6759-6900 | MCP |
| `plugin_*` | 6687-6759 | 插件 |

说明：行号来自 2026-12-05 的 `crates/aox-api/src/lib.rs`；移动后会变化，使用前以符号名为准。

## 附录 C：`GuiSnapshot` 与 `UiSnapshot` 的字段差

| 字段 | `CoreSnapshot` | `UiSnapshot` | `GuiSnapshot`（Tauri） | 前端可用 |
| --- | --- | --- | --- | --- |
| `conversation` | ✅ | ✅ | ✅ | ✅ |
| `diagnostics` | ✅ | ✅ | ✅ | ✅ |
| `metrics` | ✅ | ✅ | **✗** | ✗ |
| `queue` | ✅ | ✅ | ✅ | ✅ |
| `selection` | ✅ | ✅ | ✅ | ✅ |
| `catalog` | ✅ | ✅ | ✅ | ✅ |
| `subagents` | ✅（`tasks()`） | —（Tauri 另取） | ✅ | ✅ |
| `notices` | — | ✅ | ✅ | ✗ 未渲染 |
| `recovery` | ✅ | ✅ | **✗** | ✗ |
| `projections` / `typed` | ✅ | ✅ | **✗** | ✗ |
| `goal` | ✅ | ✅ | ◐（在 `conversation.goal`，弱类型） | ◐ |

## 附录 D：证据索引与文档陈旧点

关键证据：

- 24 命令注册：`crates/aox-gui-tauri/src-tauri/src/lib.rs:34-59`。
- 会话命令实现：`modules/session_api.rs:10-167`。
- Tauri actor 只处理 9 类命令：`src-tauri/src/session.rs:16-50,286-372`。
- 快照构造：`src-tauri/src/events.rs:49-79`。
- 前端后端接口：`src/backend/types.ts:433-475`；适配器：`src/backend/tauri.ts:19-171`。
- 上下文环：`features/composer/StatusBar.tsx:152-156`；popover：`features/popovers/ContextPopover.tsx:102-109,183-186`。
- 用量投影：`crates/aox-session/src/projection.rs:227-300`；构建：`crates/aox-api/src/lib.rs:9865-9876,10558-10570`。
- 指标：`crates/aox-api/src/metrics.rs:31-120,326-342,430-446`。
- 压缩检查点：`crates/aox-session/src/derive.rs:217-226`；前端 sourceRole：`src/lib/transcript.ts:65-79,106-126`。
- Worktree：`crates/aox-subagent/src/lib.rs:1089-1175,1551-1563`。
- 模型选择 scope：`src-tauri/src/session.rs:329-338`；默认持久化：`crates/aox-api/src/lib.rs:6128-6145`。
- 会话搜索：`crates/aox-session-jsonl/src/lib.rs:590-642`。
- 标题派生：`crates/aox-session-jsonl/src/lib.rs:930-948`。
- 设置描述符：`crates/aox-config/src/options.rs:40-170`；映射：`crates/aox-api/src/lib.rs:2792-2818,6037-6090`。
- 子代理视图：`crates/aox-subagent/src/lib.rs:238-251`。
- Git 根解析：`src-tauri/src/modules/git.rs:58-63,106-164`。
- 项目信任加载：`src-tauri/src/config.rs:13-32`；TrustStore：`crates/aox-api/src/trust.rs:43-66`。
- 前端死控件：`Sidebar.tsx:173-181`、`StatusBar.tsx:118-125`、`Transcript.tsx:78-93`、`RoutinesModal.tsx:25-34`、`BrowserPane.tsx:9-37`。

文档陈旧点（建议顺手修正）：

- `crates/aox-gui-tauri/README.md:86` 写 “Rewind is not exposed by `aox-api`”，实际 `CoreHandle::rewind_last_turn` 已存在；缺的是 Tauri/UI。
- 同 README `:87-88` 写 “Per-category context usage is not exposed”，实际 `MetricsView.context_breakdown` 已存在；缺的是 `GuiSnapshot` 传输与 UI。
- `Sidebar.tsx` 的 “Not supported by this agent yet” 对 Delete 不成立（后端已支持）；应改为“未接线”或在实现后移除。
- `StatusBar.tsx` 的 “Worktrees are not supported by this agent yet” 对 subagent 也不完全成立（仅会话级不支持）。

## 附录 E：审计与校验说明

**覆盖矩阵（只读并行审查）：**

| # | 审查域 | 主要证据 | 结果 |
| --- | --- | --- | --- |
| 1 | 会话生命周期/管理 | `aox-api` session fns、`aox-session-jsonl`、Tauri `state/session_api`、`sessionStore/Sidebar` | 18 项；删除/重命名/归档/搜索/恢复/rewind 的核心结论 |
| 2 | 模型/effort/provider | `catalog.rs`、`CoreHandle` provider fns、`ModelMenu/StatusBar/settings` | 18 项；provider/credential/default scope 缺口 |
| 3 | 用量/上下文/成本 | `UsageProjection`、`MetricsView`、`GuiSnapshot`、`ContextPopover` | 13 项；累计值 vs context 占用的根因 |
| 4 | Worktree/隔离 | `aox-subagent` worktree helpers、Tauri git/files、状态栏 | 9 项；仅 subagent、无会话级 worktree |
| 5 | Agent 参数/压缩 | `AgentOptionsPatch`、`SETTINGS`、`aox-compact`、`AgentPage` | 20 项；参数热更可用但持久化/sandbox 有坑 |
| 6 | 子代理/团队/jobs/schedules/goals | `subagents.rs`、`aox-team`、`aox-jobs`、`aox-schedule`、`aox-goal` | 23 项；控制面/定时/team 基本未暴露 |
| 7 | MCP/插件/技能/信任/附件/诊断 | `CoreHandle` MCP/plugin fns、`trust.rs`、`attachment`、`settings pages` | 17 项；只读列表 vs 完整管理 |
| 8 | Tauri 表面 vs 前端 | 24 commands、24 AgentBackend methods、12 UiIntent | 39 项；死命令、字段差、快照粒度 |
| 9 | 前端死控件/UI 复用 | `features/*`、`mock/fixtures`、`aox-ui` | 24 项；假入口与 aox-ui 漂移 |
| 10 | CC/DSH 参考语义 | `claude-code/`、`deepseek-harness/` 的对应实现 | 10 项；确认 worktree/usage/compaction 的产品预期 |

校验说明：

- **覆盖批判追加的条目：** plan 模式审查/退出（S-19）、会话导出（S-20）、权限规则目录（A-14）、managed policy 锁（A-15）、Diff 截断（W-09）、MCP URL elicitation（X-12）、桌面 shell（UI-18）、系统通知（UI-19）、终端生命周期（UI-20）、快捷键帮助（UI-21）、移除项目（UI-22）。
- **对抗校验确认的结论：** P0 用量根因（GuiSnapshot 丢 metrics）、会话删除锁、fork 撞锁、compaction.trigger_tokens Null、plan review 缺失等；同时修正了“Retry 应排除”的说法（它其实是 fallback model/provider 切换，应保留并改名）、`message_count` 并未渲染、压缩后 `MetricsView` 自身也需要修（U-08）。
- 本次为静态审查：未运行 `cargo test`/`clippy`/`npm build`；因此“编译通过/运行时行为”未验证，清单中的结论以源码路径与调用关系为准。
- 关键结论已由主审阅者二次核对：`UsageProjection.total` → `ConversationView.usage`、`GuiSnapshot` 丢 `metrics`、`CompactCheckpoint` 的 user 角色、attachments 未透传、`agent.sandbox_mode` 只作用于 child、session `writer.lock` 与 `fork/delete`、schedule owner lock。其余条目来自并行子审计的 file:line 证据。
- `aox-gui-tauri` 不在根工作区，需单独 `cd crates/aox-gui-tauri && npm run tauri build`（README 的 Cargo 缓存环境变量见其 Run 段）。
- 若后续实现，请按 AGENTS.md 的门禁执行：`cargo fmt --all --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`；Tauri crate 另行构建/测试。GUI 的 Rust 命令层改动应补单元测试（`src-tauri` 已有 `#[cfg(test)]` 先例）。
- 行为差异记录：本清单建议复用既有 subagent worktree 语义，不复制参考实现；会话重命名/归档需要新增持久化语义，属于有意扩展，应在实现时记录与 CC/DSH 的差异及理由。Hooks/profile/telemetry 保持 config/env-only 是有意选择，不应为了“功能齐全”引入不安全的 UI 编辑器。

---

## 附录 F：实施状态（2026-12-05，第二轮）

已落地（代码已改，门禁见下）：

- **数据正确性**：`GuiSnapshot.metrics` + ContextRing/Popover 改用 `context_tokens/percent/breakdown/cost`；压缩后 metrics 估算修正；压缩检查点不再渲染为用户消息；snapshot notices → toast；turn-end reason 展示；selection pending/degraded 展示；cost 未知时不再伪报为 0。
- **会话管理**：删除、重命名、归档/取消归档、置顶、清理预览/执行、全文搜索、rewind、只读打开、fork 前关闭源会话；sidecar `meta.json` 保存标题/归档/置顶，不新增第二份消息存储；**消息级 fork**（按可见消息截断，开放工具尾以 fork 恢复语义闭合）；侧栏移除项目（只移除入口，不删磁盘会话）。
- **模型/Provider**：默认模型持久化（`scope: default` + “Set as default”）、API Key 保存/清除、Provider 测试/目录重载、Provider 新增/移除、Provider 模型字段编辑（显示名、上游模型、context window、max output）；Provider/Models 设置页展示状态、凭据来源、失败原因与 effort。
- **Worktree**：`.aox/worktrees` 会话级创建/列表/进入/删除；状态栏 worktree 菜单；Files/Diff/Terminal 跟随 `working_directory`。
- **Agent/压缩/恢复**：`agent.sandbox_mode` 真正作用于当前 agent；`AgentOptionsPatch` 热更新；**agent/compaction 默认值写回用户 config**（`update_agent_defaults`，保留注释与未知键，原子替换）；手动 Compact；压缩状态/成本；`resume_state` 进入快照，**中断回合可“继续本轮”**；诊断 JSON 可复制导出；启动恢复通知可见。
- **任务/扩展**：Jobs/Schedules 列表、创建、暂停/恢复、立即运行、删除；Routines 面板；MCP 实时列表/启停/重启、**OAuth 发起/取消**、待审批 MCP 审批/撤销；插件列表/启停/卸载、**安装、市场搜索/安装/回滚、配置**；项目信任授予/撤销；附加目录 UI；权限规则目录/增删（会话规则可撤销，config 规则只读）。
- **桌面壳**：原生通知（Tauri notification 插件，失败时退回 Web Notification）；托盘 Show/Hide/Quit；关闭前运行/待审批保护；浏览器面板（URL 历史、刷新、外部打开、常见 localhost 端口探测与内嵌、CSP 仅放行 localhost `frame-src`）；终端多标签、shell 选择、8k scrollback、真实退出码（未知为 null，不伪造 0）。
- **i18n**：新增 `src/locales/zh-CN/gui.ts` 全量 UI 字典；语言切换写入 `ui.locale` 并重载；启动时按 config locale 同步（localStorage 优先）；设置页/侧栏/对话/终端等均走同一字典。
- **交互/前端**：附件内容内联发送（文本 ≤64KB）；队列编辑/删除；Plan review Markdown + 滚动 + 退出 plan；Goal 横幅/暂停/恢复/清除/创建；搜索面板全文命中；Diff 截断标记；命令面板补充 compact、set goal、全文搜索。

**门禁记录（第二轮）：**

- `cargo fmt --all --check` 通过。
- `cargo clippy --workspace --all-targets -- -D warnings` 通过。
- `cargo test --workspace` 通过（无失败输出）。
- Tauri：`cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`cargo build`（debug）通过；`npm run tauri build -- --debug --no-bundle` 生成内嵌前端资源的可执行文件并通过启动冒烟。
- 前端：`npx tsc --noEmit`、`npm run build` 通过（仅原有 chunk >500KB 警告）。

### 第三轮交互修复（2026-12-06）

用户使用反馈与全量交互复核后的修复：

- **原生确认框替换**：新增全局 in-app Confirm/Prompt 对话框；删除会话、删除分组、移除项目、移除 provider、移除 worktree、删除 schedule、关闭运行中的窗口等均改为内嵌弹窗，且删除/移除先确认后执行。
- **右键管理**：会话、项目、分组、dock 标签都可右键；项目支持重命名（显示名）、置顶、归档，归档项目从侧栏全局分区、命令面板、New Session 和状态栏环境中过滤；分组可右键重命名/删除/新建。
- **全局设置**：Providers（目录/增删/模型/凭据）、Agent 默认值、Connectors 的 MCP 配置不再要求打开会话；新增 config-backed Tauri 命令与 `[mcp.servers]` 保键写入。默认模型、默认权限模式也可在无会话时持久化。
- **对话体验**：移除多余 “turn Turn completed.”；pending ask_user 不再渲染为已跳过；Skip 提交空答案而不是取消整个请求；问题选项跨快照保留并支持数字快捷键；实时 reasoning/tool 指示在步骤完成后清除；Continue 横幅在提交续跑后不再复现。
- **交互修正**：rewind 仅对最新用户消息出现、先确认、read-only/运行中禁用；fork 运行中禁用；worktree 菜单在会话中存在、Windows 路径归一化、当前工作树检测、重复分支名、PTY 字号 resize；文件预览重复点击、dock 最大化/浮动状态、Escape 与右键菜单冲突、命令面板搜索命中、上下文 popover 的 MCP/Git 状态、浏览器外部 URL 提示等。
- **附件**：图片附件以 base64 Image block 发送给模型；文本附件保留内联。

**边界与说明：**

- Tauri updater 已接入：设置页可配置 HTTPS 更新端点与 minisign 公钥，检查/安装前重新校验；未配置端点时明确报错，不伪造“已是最新”。发布端点和私钥仍由发布流程提供，不属于仓库代码。
- Session sections/自定义分组已实现：新建/重命名/删除分组、拖拽会话入组、会话菜单移出；分组数据只存在 UI 偏好，不改会话日志。chat min width 滑块作用于新建聊天面板；每会话 transcript view 已实现；slash 命令面板与 @ 文件补全已接入 Composer。
- Skills 与 Commands 独立管理页已实现：展示技能来源/路径/调用方式/允许工具，以及内置、prompt、panel、skill、MCP 命令并支持插入 Composer。
- 侧栏项目可移除；移除只清除入口，不删除会话文件。
- Hooks/profile/telemetry 保持 config/env-only（审计中已判定为有意选择，避免引入不安全编辑器）。
- `cargo test --workspace` 覆盖的是工作区 crate；`aox-gui-tauri` 不在根工作区，其 Rust 层只做了 `cargo clippy`/`build` 与启动冒烟，没有独立单元测试覆盖新 Tauri 命令。
- 消息级 fork 仅按 surface 可见消息切分，尚未提供 GUI 内的 fork 点预览；分叉后仍通过现有恢复闭包处理开放工具尾。

### 第四轮中文界面完善（2026-12-06）

按“选择中文后仍有大量英文”的反馈做了一次全量字面量清扫：

- **设置页**：通用、外观、代理、提供方、权限、系统、开发者、技能、命令、连接器、插件全部复查；权限模式、沙箱模式/读取/网络、布尔值、策略来源、诊断计数、凭据来源、模型 effort 列表均按中文显示；Provider 模型行修正了“输出· 推理强度”的空格。
- **面板与对话框**：Routines 的 Jobs/Schedules/Queue/Team 页签、团队看板统计与空态、后台任务/计划的类型与退出码、计划下次运行时间全部本地化；worktree 强制移除确认、终端退出/启动失败提示、终端输入框 aria-label 本地化。
- **动态字符串**：侧栏未读数、上下文 popover 的连接器计数、dockview 的打开/关闭/最大化/浮动等屏幕阅读器播报都改用中文消息。
- **兜底校验**：用 TypeScript AST 扫描 JSX 文本、显示属性、三元表达式与模板字符串；所有 `tr()` 字面量都能在 `zhText` 找到条目，`GuiMessages` 中英文键一一对应。仅保留产品名、字体名、URL、代码/枚举标识和 fixture 数据等非 UI 文案。
- **验证**：`npx tsc --noEmit`、`npm run build` 通过；在浏览器预览中逐页检查设置、侧栏右键菜单、命令面板、Routines、上下文 popover、终端/差异/浏览器/文件面板。

### 第五轮字体选择与中文字体（2026-12-06）

- **系统字体选择器**：外观页的代码字体、界面字体、正文字体不再手输。新增 Tauri `list_system_fonts` 命令（Windows 通过 `font-kit`/DirectWrite 枚举与 WebView 相同的系统字体集合，返回可被 CSS 解析的 family、等宽标记；过滤无 ASCII 字形的符号字体），前端新增可搜索的 `FontPicker`：点击展开、输入法友好的 cmdk 键盘导航、内置字体与系统字体分组、代码字体等宽优先、指针/键盘共享实时预览、刷新按钮与失败重试，大小写/显示名旧值也能正确识别为当前字体。字体仍持久化在 `aox.theme.v1`，不新增 Rust 配置键。
- **中文字体对齐**：正文回退链为“正文字体 → Georgia/Times New Roman（拉丁衬线）→ 当前界面字体 → 中文无衬线（Microsoft YaHei UI / Microsoft YaHei / PingFang SC / Noto Sans SC）→ 中文衬线”，默认 Source Serif 不含中文时，AI 回复中文与界面使用同一字体，拉丁仍保持衬线。`tokens.css` 首屏默认值与运行时栈一致；字号下拉会把存储的非预设值并入选项，避免空白控件。
- **验证**：`cargo fmt`/`clippy`/`cargo test --lib fonts::tests`（真实 DirectWrite 枚举）通过；前端 `tsc` / `vite build` 通过；浏览器预览验证搜索“雅黑”、键盘预览联动、IME Escape 保护、弹层在 1280×720 下完整可见、选择后即时生效与 localStorage 持久化。

### 关闭按钮修复（2026-12-06）

- **现象**：标题栏关闭按钮点击无反应，最小化/最大化正常。
- **原因**：Tauri 的 `onCloseRequested` 回调在未调用 `preventDefault()` 时会自动 `destroy()` 窗口，而 capability 只授予了 `core:window:allow-close`，缺少 `core:window:allow-destroy`；destroy 被拒绝，关闭被静默中止。运行中确认关闭的显式 `destroy()` 同样被拒绝。
- **修复**：capability 增加 `core:window:allow-destroy`；关闭处理始终 `preventDefault()` 后由前端显式 `destroy()`，失败时显示 toast；运行中/等待回答时仍先弹出内嵌确认框。
- **验证**：debug 与 release 可执行文件均通过 Windows UI Automation 点击标题栏“关闭”，进程在 4 秒内退出。

_本文件为审查清单与实施记录；代码改动见工作区。_
