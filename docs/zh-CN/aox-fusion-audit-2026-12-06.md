# AOX 深度融合审计（2026-12-06）— 中文摘要

> 完整报告（英文）：[`docs/aox-fusion-audit-2026-12-06.md`](../aox-fusion-audit-2026-12-06.md)。
> 本文件是中文执行摘要，不重复完整证据链。

## 范围

- 仅审查 Rust 后端：workspace 中除 `aox-tui`、`aox-ui`、`aox-gui`、
  `aox-gui-tauri` 之外的 36 个 crate；`aox-acp`/`aox-sdk` 属于生产集成面，
  在范围内。
- 审查对象是工作树：`HEAD 02089c6` + 272 个未提交修改，未冻结 commit。
- 静态审查按 19 个子系统对照 `claude-code/` 与 `deepseek-harness/` 的实际
  源码；每条发现由独立验证 agent 尝试反驳。
- 运行时使用本机真实 provider（`127.0.0.1:3425`，
  `mistral/deepseek-v4-1-flash-1017`），通过 `aox-acp` 以真实用户方式驱动：
  长任务、resume、沙箱、manual/auto 权限、plan、cancel、图片、MCP、subagent、
  超长输出、spill、compaction、重试等 17 个场景。

## 结论

AOX 的“数据面”是真正融合的：单一 JSONL 会话日志、可重放投影、resume、
compaction、tool-result spill、审批/取消、MCP、子代理会话、图片附件都能在
真实模型下端到端工作。一次 41 次工具调用的自主长任务在 147 秒内建成了一个
10 个测试全部通过的 Rust 项目，close/resume 后记忆完整。

但“控制面”仍不足以支撑生产：

1. **默认 `workspace-write` 沙箱读不到 `%USERPROFILE%\.cargo\bin`**，默认配置
   下 `cargo` 对 agent 不可见，模型误判为“Rust 未安装”；文档却声称读不受限
   （D-20）。要跑 Rust 只能切到 `danger-full-access`，等于放弃沙箱。
2. **Windows shell 退出码错误**：失败命令后接一个成功语句（例如模型常用的
   `; "EXIT=$LASTEXITCODE"`）会被报告为成功；真实的长任务里 `cargo test`
   失败（exit 101）在会话中被记录为 `is_error: false, exit_code: 0`。
3. **子代理写入绕过 manual 审批并越过策略工作区**：`task` 是默认允许工具，
   preset 给 `write_file`/`edit_file` 加 Session Allow，优先级高于用户 Ask；
   实测 manual 模式下子代理无提示写出工作区，并写到 `E:\AOXaudit\` 之外。
   另外：`context: fork` 技能用根级 preset 解析，只读子代理可获得
   general-purpose 的写+shell 子代理；嵌套后台子代理在父回合结束时被杀；
   核心 panic 时子代理不会被回收。
4. **子代理审批不可用**：子代理的审批请求不会及时出现在客户端；等待 120 秒
   gate 超时后一律 `Rejected`。实测客户端明确返回 `allow_once`，子代理仍收到
   `Rejected`；请求里还没有命令输入。
5. **ACP 自动化边界有损**：`session/load` 不回放历史；config option 不是标准
   形状；阻塞/错误统一变成空 `refusal`；工具输出 4000 字符后静默截断；
   plan 审批依赖非标准扩展。
6. **策略层不透明且有洞**：Auto 把 `shell.requires_approval` 当基线信号，
   普通解释器/本地破坏性命令常被直接放行；危险模式用子串匹配（`C:\Users`
   + `Remove-Item` 即拒绝）；通配 Allow 规则可匹配整条复合命令；运行时新增
   规则没有进入正在运行的 PolicyEngine。
7. **跨回合 SurfaceCache 计数水位失步**（静态验证 critical）：`SurfaceCache`
   用事件计数而非 `EventSeq` 做水位；回合内 `InboxWriter` 追加 `InboxSpliced`
   （steer/队列写入）后，下一回合会提前重放窗口。一次 steer 会被发送两次；
   窗口中若有 `Replace` 事件，后续每个回合都以 `SESSION_DERIVE` 失败，直到
   重启。磁盘日志仍有效，坏的是进程内缓存；测试用无 appender 的 memory
   session，所以漏掉了。
8. **中型文件写不回去**：71 KB 文件读取被 50 KB 输出上限截断，`write_file`
   又要求“一次完整读取”，实测三次尝试全部失败。
9. **调度/后台任务**：cron step 用 i8 溢出可挂死/panic 核心；失败投递被推进
   而不是重试；第二个会话无法拥有宿主级 schedule store；作业管道按 8 KiB
   边界解码会破坏非 ASCII UTF-8。
10. **生命周期语义**：撤销 trust、轮换凭据、重载 catalog 都只更新视图，不更新
    已打开会话的 agent/adapter；UI 显示成功但实际未生效。撤销 trust 后仍有
    项目指令与 memory 注入，直到重开会话。
11. **测试门禁不可靠**：`cargo test --workspace` 在本机负载下 15 个 hook
    相关测试失败，单独重跑 81/81 与 19/19 通过；部分测试用 fake 代替生产
    路径。`cargo fmt` 通过。
12. **会话作用域配置没有单一权威**：TUI 在启动目录加载 project config，并复用于
    所有会话；恢复其他工作区的会话时核心只改 workspace/trust，不重载该会话
    工作区的 `.aox/config.toml`，可能丢失该项目的 deny/ask 规则。只读 attach
    还会被 `writer.lock` 挡住，无法观察正在写入的会话。

## 生产就绪判断

**当前默认配置下不能宣称可用于生产**；但核心值得加固而不是重写。优先顺序：

1. 子代理权限模型（P0，安全）。
2. Windows shell 退出码与超时语义（P0，正确性）。
3. 沙箱可用性与读边界（P0）。
4. 策略单一权威、通配/复合规则、Auto 基线（P0）。
5. ACP/SDK 协议保真（P1）。
6. 读/写/spill 预算统一、附件 token 计量（P1）。
7. 调度/后台任务修复（P1）。
8. trust/凭据/catalog/MCP 的“生效或明确失败”（P1）。
9. 测试去 flake、用真实路径替换 fake、冻结 commit（P2）。
10. 修正与代码不符的文档声明（D-18/D-20/D-60/D-74/D-106 等）（P2）。

完整英文报告包含 114 条静态发现的分系统表、2 条 critical 与 33 条 high 的
逐条证据与独立验证结论（45 条复核：35 confirmed / 9 partial / 1 refuted）、
架构分析、阻塞项清单和复现路径。
