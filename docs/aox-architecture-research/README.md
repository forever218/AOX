# AOX 架构研究：Claude Code × DeepSeek Harness

> 本目录是 AOX 项目“取两家之长”的第一步工作产出：**彻底弄懂 Claude Code 与 DeepSeek Harness 两个智能体的架构细节**，并提炼对 AOX（Rust 单一核心 + TUI/GUI 双原生前端）的架构启示。
> 成文日期：2026-11-25；分析对象：Claude Code 2.1.88（source map 恢复树）与 DeepSeek Harness v0.2.3-alpha.2。
> 2026-11-26 修订：AOX 前端方案改为 ratatui TUI + egui GUI；以实施清单 v0.2 为准。

---

## 1. 结论速览（TL;DR）

1. **两个系统在九个关键决策上已经收敛**：单一 agent 循环、会话即日志、工具是对象、工具执行是管线、权限分层 deny-first、上下文必须压缩、子代理/多代理、MCP 作为外部能力标准、多形态复用同一内核。这些是 agent harness 的“行业标准架构”，AOX 不需要重新发明。
2. **Claude Code 的强项是产品深度**：安全工程（规则引擎、Bash AST、路径全链、沙箱、企业策略）、上下文缓存纪律（系统提示词分段、附件化、压缩六道防线、session memory、memdir）、多代理产品化（任务框架、五条派生路径、teammate/邮箱/任务板）、终端 UI 渲染器级实现。注意：恢复树中没有测试/CI 证据，不能据此断言其真实质量体系。
3. **DeepSeek Harness 的强项是架构清晰度**：Cordis“一切皆插件”、事件日志为唯一真相（SessionEvent + surface op + deriveMessages）、turn/step 词汇、能力接缝三元组、工具管线的瀑布 + 单调守卫、Host/Remote/Client/UI 的严格分层、文档与质量门禁产品化，以及七层测试/benchmark 预算、三通道遥测、双语 i18n 等“隐形强项”。
4. **AOX 的建议路线**：**内核学 CC、组合学 dsh、类型学 dsh、性能学 Rust**。核心（session/agent/tools/llm/policy/prompt/memory）用粗粒度 Rust crate 做编译期骨架；能力 provider 用 trait/注册表；TUI（ratatui）与 GUI（egui）共用 `aox-api` 事件流与视图模型；动态插件留到 post-v1，再在 WASM 与 out-of-process JSON-RPC 之间二选一。
5. **首版边界**：先做 ratatui TUI + 本地 + 进程内子代理；egui GUI、远程 relay、动态插件、teammate 跨进程留到核心稳定之后。避免同时上“事件溯源 + seam + 插件化”导致的过度设计。

## 2. 文件清单

| 文件 | 内容 | 适合谁 |
|---|---|---|
| [01-调研方法与工作说明.md](./01-调研方法与工作说明.md) | 研究范围、版本锚点、规模实测、材料清单、三遍调研方法、证据与引用约定、已知局限 | 想知道“这份报告怎么来的、可信度如何”的读者 |
| [02-Claude-Code-架构详解.md](./02-Claude-Code-架构详解.md) | CC 全系统机制级拆解：定位与七种运行形态、分层、启动链、查询内核状态机、工具系统、权限与安全、上下文工程、持久化、扩展体系、终端 UI、任务与多代理、Bridge 远程、服务层与横切机制、优势与局限、对 AOX 的启示 | 想深入理解 CC 的工程师 |
| [03-DeepSeek-Harness-架构详解.md](./03-DeepSeek-Harness-架构详解.md) | dsh 全系统机制级拆解：定位与 profiles、Cordis、profile/bundle/patch、agent-loop turn/step、SessionEvent 与 surface、持久化句柄与迁移、工具管线、LLM 层、系统提示词、能力接缝、多代理、Web 客户端与 Remote、工程体系、优势与局限、对 AOX 的启示 | 想深入理解 dsh 的工程师 |
| [04-对照分析与AOX架构建议.md](./04-对照分析与AOX架构建议.md) | 两家共同收敛的架构、16 维主表 + 7 个补充维度、十个跨系统主题、逐维差异解析、两家之长提炼、AOX 目标架构（分层/契约草案/扩展策略/组合）、分阶段建议、风险清单、结论 | 做 AOX 架构决策的读者 |
| [05-附录-证据索引与核验记录.md](./05-附录-证据索引与核验记录.md) | 关键结论的源码/文档证据索引、独立核验员的核验结论、遗留问题与待确认项 | 想复核结论或继续深挖的读者 |

## 3. 推荐阅读路径

### 3.1 30 分钟建立全局直觉

1. 本 README 的 §1 结论速览。
2. `04` 的 §1（行业标准架构）、§2.1（16 维主表）与 §2.3（7 个补充维度）。
3. `04` 的 §4（AOX 目标架构）与 §7（结论）。

### 3.2 半天深入一个系统

- 读 CC：`02` 的 §0、§4、§6、§7、§11、§14。
- 读 dsh：`03` 的 §0、§4、§5、§7、§10、§12、§14。

### 3.3 面向 AOX 实施

1. `04` 的 §2.2 逐维解析、§4.2 Rust 契约草案、§5 分阶段建议、§6 风险清单。
2. `02` 的 §15（对 AOX 的启示）与 `03` 的 §15（对 AOX 的启示）。
3. `05` 的证据索引，按需回查源码/文档。

## 4. 研究对象与版本

| 项目 | 形态 | 版本/提交 | 说明 |
|---|---|---|---|
| Claude Code | TypeScript 源码恢复树 | `@anthropic-ai/claude-code@2.1.88`；仓库提交 `5c4f331`（2026-04-01） | 由发布产物 source map 恢复，非官方开源仓库；存在桩、feature flag 裁剪与恢复缺口 |
| DeepSeek Harness | TypeScript monorepo | tag `dsh-v0.2.3-alpha.2`，提交 `4b399c3`（2026-11-22） | DeepSeek AI 开源，MIT；官方明示 developer preview，会有破坏性变更 |

## 5. 方法与可信度

本次调研分三遍：

1. **文献通读**：CC 的 24 篇中文分析（22,955 行）+ dsh 的 architecture/subsystems/cordis 文档；建立全局地图与每个子系统的“必须回答”问题清单。
2. **八路并行源码深读**：按子系统切分为 8 个分析单元（CC 四路、dsh 四路），每单元通读文档 + 源码，产出统一结构的底稿（概要/定位/组件/主流程/关键机制/类型契约/取舍/优势/局限/启示/证据/缺口）。
3. **独立核验与完整性审查**：每个代码库一名核验员，抽查 10–14 条承重结论回源码核实；一名完整性批评者汇总缺口、给出 12–16 维对比框架与报告大纲；主代理抽样复核后写入本报告。

**证据分级**：

- **源码核实**：直接读过源码，标注 `path:line`；未特别标注的机制描述默认属于此级。
- **文档记载**：只见于分析/官方文档、未回源码逐行核对；集中在 CC 恢复树的缺失模块与 dsh 的生成式目录。
- **推断**：由类型、调用点或跨模块关系反推，文中显式说明。

**已知局限**：

- 静态分析，不编译、不运行、不注入探针；涉及运行期性能/竞态的结论标注“需运行验证”。
- CC 恢复树不完整：29 个占位 Markdown、18 个禁用 `.js` stub、4 个 `null` 工具，`src/ssh/*`、`src/jobs/classifier.ts`、`src/coordinator/workerAgent.ts` 等缺失或为桩；部分类型（Terminal/Continue）丢失。
- dsh 迭代极快：本报告锚定 `dsh-v0.2.3-alpha.2`，后续版本可能漂移；中文文档是成对翻译，个别术语可能滞后。
- “彻底弄懂”指机制级：职责、数据流、契约、失败语义与设计取舍；不追求逐文件、逐函数覆盖。

## 6. 关键数字

| 指标 | Claude Code | DeepSeek Harness |
|---|---:|---:|
| 源码文件 | 2,040（`src/`） | 7,327（非测试 `.ts/.tsx`） |
| 源码行数 | 554,160 | 约 1,589,663（含生成代码与类型声明） |
| 一级目录/包组 | 38 | 55 个包组 + 6 个 apps |
| workspace 包 | — | 424 个 `package.json` |
| 文档 | 24 篇（22,955 行分析） | 430 英文 + 425 中文；70 篇子系统页；1,406 篇英文 ADR |
| 最大单文件 | `screens/REPL.tsx` 7,087 行 | 客户端 `packages/client` 2,275 个 ts/tsx 文件 |

## 7. 后续工作建议

1. 以 `04` §4.2 的 Rust 契约为起点，先实现 `aox-session`（事件日志 + surface + derive_messages）与 `aox-agent`（turn/step 状态机）的骨架，用单元测试锁定语义。
2. 把 CC 的权限测试集（deny/ask/bypass/symlink/UNC/Bash AST）与 dsh 的工具管线测试（pre/guard/approval/post/block）翻译成 AOX 的表驱动测试。
3. 先做 ratatui TUI，验证 `aox-api` 的事件流与视图模型；egui GUI 在 P6 接入。
4. 动态插件、跨进程 teammate、远程 relay 作为 P8（post-v1）的独立里程碑，不进入首版关键路径。
5. 实施清单（v0.2，待评审）：[AOX Implementation Checklist](../aox-implementation/00-implementation-checklist.md)。
