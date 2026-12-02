# AOX V3 UI/UX 设计摘要

日期：2026-12-01。状态：V3 设计提案，尚未开始实现。英文完整版见
[docs/v3-ui-ux.md](../v3-ui-ux.md)。

## 目标

V3 的主题不是“再画几个面板”，而是把 TUI 从只能敲命令的毛坯房，变成可点击、
有焦点、有组件、有模型/Provider 选择器的应用；同时把交互状态和动作抽象到
TUI 之外，使未来的 GUI 复用同一套 view model、意图和模型目录，而不是在 TUI
里再写死一遍。

## 现状结论

- `App` 是一个 119 字段的单体状态（`app.rs` 3,859 行），`screens.rs` 是约
  99 KB / 2,785 行的单文件渲染模块，overlay 用 `if/else` 链选择。
- 鼠标只支持 transcript 拖选和滚轮；任何面板打开后鼠标事件全部丢弃；没有
  hit-test、hover、焦点、Tab 顺序、按钮/行/标签页激活。
- 当前“模型切换”是配置编辑：`/model` 打开四行文本设置，provider/model 改动
  要重启才生效；`set_model_override` 只能改 model/effort，且是进程内粘滞状态。
- 配置只有单个 `[provider]` 加一个 fallback；没有 provider 列表、模型目录、
  credential 状态视图或 session 级选择记录。
- `aox-gui` 是空骨架；`aox-api` 的读侧 DTO 很好，但命令、设置、附件、会话
  切换、通知和鼠标逻辑都还在 TUI 里。

## 核心架构

推荐新增一个**不依赖任何渲染器**的 `aox-ui` kernel，边界如下：

```text
aox-types/aox-session      事件与会话真相
        |
aox-config/aox-credentials Provider/模型定义与密钥引用
        |
aox-api                    CoreHandle、路由、projection、provider catalog
        |
aox-ui                     UiHost/UiController、UiSnapshot、UiIntent、
                           overlay/list/picker/composer、action catalog
        |
aox-tui       aox-gui（未来）          aox-sdk/aox-acp
ratatui       egui                      headless JSON-RPC
```

关键约束：

- `aox-ui` 不依赖 ratatui/crossterm/egui；`aox-gui` 不依赖 `aox-tui`。
- `aox-commands` 只保留命令元数据和解析，不依赖 `aox-ui`；`aox-ui` 负责
  `ActionId`/`CommandId` 到 `UiIntent` 的映射，避免循环依赖。
- `ProviderCatalogView`、路由校验、模型选择语义放在 `aox-api`；共享的
  `ModelSelection`/selection event 类型放在 `aox-types`/`aox-session`。
- 会话日志仍是唯一消息和选择真相；UI 只持有可重建的 transient state。
- 新增 `CoreSnapshot` + typed projections + resync：先订阅、再取 snapshot，
  按 `as_of_seq` 丢弃旧事件；广播 lag 时重新 snapshot，不假设事件永不丢。

## Provider / 模型切换

配置增加 `[providers.<id>]` 和嵌套模型目录，保留旧 `[provider]` 兼容：

```toml
[provider.default]
provider = "anthropic"
model = "sonnet"

[providers.anthropic]
kind = "anthropic"
credential = "ANTHROPIC_API_KEY"

[providers.anthropic.models.sonnet]
model = "<upstream-model-id>"
context_window = 200000
max_output_tokens = 16000
image_input = true
reasoning_efforts = ["low", "medium", "high"]
```

要点：

- route 身份是 `(provider_id, model_key)`，upstream model id 只用于请求；
  `RequestHeader` 要能记录 provider id/kind、model key、upstream id 和 cost basis。
- provider id 必须永久稳定；显示名可改；credential 只存引用，绝不进入配置、
  view、日志或 Debug 输出。
- `[providers]`/`[provider.default]`/fallback 只接受 user config 或显式
  `--config`；project config 的 provider/fallback/profile 路由字段必须拒绝并
  提示迁移。
- `auth = "none"` 是显式无认证；不要默认套用 `OPENAI_API_KEY` 等环境变量。
- 未知/自定义模型必须显式 `context_window`；不再使用 200k/8192 的“保守”默认。

切换语义（V3 只做 session + default）：

- idle：记录 `ModelSelectionChanged` 并立即生效。
- streaming：记录 pending，当前流不改；下一个 step 开始时捕获新 route。
- tool batch：下一个 step preparation 使用 pending，包括同一 turn 的 tool
  continuation。
- queued input：按各 turn 开始时生效的 selection 执行；pending 在下一个未开始
  step 前应用。
- `Switch now`：确认后取消当前 turn、保留队列，再应用 pending。
- 切换前做 context 预算、compaction、vision/attachment、effort 能力检查；
  失败保留旧 route，返回 typed error。
- resume 优先级：显式 launch/initialize > session pending > session last_used >
  `header.profile` > config profiles.active > config default。
- 缺失 route/credential/profile 时：历史可读、banner、禁用发送、打开 picker，
  绝不静默换模型。
- session format 升到 v5，旧日志从最近 `RequestHeader` 推导 last_used；
  旧 reader 拒绝未来版本。

Provider 管理也必须是共享 API/intent：`provider_catalog`、`mutate_provider`、
`test_provider`、`set_credential`、`clear_credential`、`set_default_model`、
`set_fallback`。配置写入要 revisioned/locked/保留注释；TUI 和 GUI 共用同一
setter，不能在 TUI 里直接改 TOML。

## TUI 交互设计

- Shell：context bar + session rail + chat + inspector + composer + hint bar；
  80x24 折叠为 overlay，40x12 保留 chat/composer。
- Overlay 用显式 stack，不再用一堆 `*_open` bool；render 顺序和 input 顺序一致。
- Focus：显式 `FocusScope`/`FocusId`/Tab 顺序；活动焦点可留在 renderer，GUI 用
  native focus 映射到同一个 `FocusId`。
- HitMap：每帧带 `frame_id`/layout generation，resize/scroll/overlay 后不拿旧
  map 做 hit-test；每个 region 带 `ActionRef`（含绑定的 approval/session/card
  id），点击和键盘走同一个 ActionId。
- Mouse：click = 同 region press+release；drag 进入选择；双击选词/激活；hover
  只改样式和 wheel target；右键默认不做菜单（终端常是粘贴）；提供
  `/mouse off` 和 Shift 绕过。
- Composer：多行编辑、attachment chips、model/effort/permission chips、
  `/` 补全、`@` mention、send/stop、queue；所有 chip 可点也可键盘。
- Transcript：每条消息/工具卡有 focusable action bar（复制、展开、重试、fork、
  打开 diff/full result）；hover 不是唯一入口。
- Model picker：Alt+M（不要用 Ctrl+M，终端会当 Enter）、F9 fallback、header
  chip、`/model` 同一入口；provider 分组、搜索、recents、current/pending、
  unavailable/credential/context 状态。
- Provider manager：Settings > Providers，add/edit/remove、model catalog、
  credential 写入（write-only）、test connection、first-run checklist。
- 通知：toast + notification center，按 approval/question/model switch/
  fallback/job/MCP/plugin/error 分类，有 dedupe、TTL、quiet mode。
- 设计 token：语义色 `canvas/surface/border/text/muted/accent/success/warning/
  danger/focus/selection`，dark/light/mono/high-contrast；不直接写 150+ 个
  `Color::` 字面量；mono/高对比不能只靠颜色表达状态。

## 路线图

先做可见的 V3a，再做共享 kernel/GUI：

1. V3a-01 provider/model catalog + config 迁移。
2. V3a-02 session selection、router、pending 状态机、session v5。
3. V3a-03 TUI model/effort picker + context chip + 最小 overlay/focus/hit map。
4. V3a-04 provider manager + first-run credential。
5. V3a-05 clickable composer/transcript action bar/session rail。
6. V3a-06 action/命令 registry + palette + 快捷键冲突检测。
7. V3a-07 daily-driver 验收：启动→配置 provider→切换模型→发送→审批→resume。

V3b 再做 `aox-ui` kernel 提取、完整组件/焦点/hit 框架、Activity/Extensions/
通知/主题/i18n/无障碍、SDK/ACP parity 和 GUI headless contract。

当前进度：V3b-02 已完成（单一 Surface 栈、逻辑 FocusManager、版本化 hit map、
共享 Button/Dialog/Tabs/Table/Toast 模型、model picker 迁入 `aox-ui`）；
V3b-03 已完成（Activity 合并任务/作业/计划/队列，Extensions 合并 MCP/插件/
市场，通知中心与 toast，破坏性操作确认框，行内错误卡片，由 action catalog
生成的可搜索帮助，空会话首跑清单）；V3b-04 已完成（语义色 token、dark/light/
mono/high-contrast、`[ui] theme/plain`、locale 覆盖与伪 locale 测试、CJK
输入渲染；主题仍在 buffer 边界应用）；V3b-05 已完成（SDK 的 models/list、
models/select、models/default/set、session/model/get 与模型变更通知，ACP 的
model/reasoning_effort configOptions 与 configId 分发，旧 initialize/set_mode
行为保留；默认模型写入保留注释的 `[provider.default]`）；V3b-06 已完成
（`SurfaceView`/`HeadlessSurface` 无渲染适配、TUI 与 headless 视图一致性
测试、单交互前端策略 FrontendRegistry、aox-gui 仅依赖 aox-ui/aox-api 的
依赖门禁；会话驻留仍在 TUI host，待 GUI 实现时迁移）。V3a-04/V3a-07 也已
补齐（Provider 面板新增提供商/模型、保留注释的配置写入、Ctrl+D 设默认模型、
全 surface × 双语 × 四主题 × 两种尺寸的渲染矩阵；切换导致上下文超限时失败
关闭并提示先 /compact，不做隐式压缩）。

V3 明确不做：GUI 产品实现、`Turn` 级 override、模型可见的切换提示、跨 provider
subagent、多前端 prompt lease、远程模型发现、完整 golden 矩阵。这些都留到后
续，但当前文档保留接口位置。

## 验收底线

- 没有 TUI-only 的 provider/model/action 逻辑；`aox-gui` 只依赖
  `aox-ui`/`aox-api`。
- 每个可见动作都有键盘路径；点击和键盘产生同一个 intent。
- 模型切换在 idle/streaming/tool batch/queue/restart 下都有确定行为。
- 缺失 route/credential 可恢复，不静默 fallback。
- Session JSONL 仍是唯一真相；UI 状态可重建。
- 关键测试：catalog/config 迁移、switch state machine、v1-v4→v5 fixture、
  hit/focus/click parity、provider literal/dependency gates。
