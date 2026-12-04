# 托管策略

日期：2026-11-28。状态：Windows v1 已实现。

托管策略是一层只读的拒绝/询问规则，优先级高于用户、项目、本地、会话和启动
规则。它面向控制机器或部署目录的组织，而不是用户自己的配置。

## 位置

解析顺序：

1. 设置了 `AOX_POLICY_FILE` 时使用该路径。
2. Windows 上使用 `%PROGRAMDATA%\AOX\policy.toml`。

两者都不可用或文件不存在时策略为空。AOX 从不创建或修改该文件。

## 格式

```toml
[permissions]
deny = ["shell(rm -rf *)", "mcp__browser"]
ask = ["write_file", "shell(git push*)"]

[modes]
allow_bypass = false
allow_auto = false
```

规则与其他权限来源使用同一个解析器。`deny` 即使用户或项目规则允许同一工具
也会拒绝；托管 `ask` 在所有模式下都要求审批，包括 `bypassPermissions`；
bypass 仍会跳过普通用户 ask 规则。格式错误的规则是配置错误，绝不会被静默
忽略。

`[modes]` 锁定可选且默认为 `true`。当 `allow_auto` 或 `allow_bypass` 为
false 时，配置、恢复、重新加载、设置面板、SDK 和 ACP 都会把请求的模式收敛
到 `default`，无法进入被锁定的模式。诊断面板会显示锁定项和策略来源。

JSON Schema 位于 [../schemas/managed-policy.schema.json](../schemas/managed-policy.schema.json)。

## 优先级与来源

`PermissionRuleSource::Policy` 优先级为 6，高于 `Launch`（5）和其他所有来源。
策略引擎先判断拒绝规则，因此策略层不会被后续的允许规则覆盖。诊断界面显示
解析后的文件路径（或 `none`）和托管规则数量。

## 重新加载

在 TUI 诊断面板按 `r` 重新加载。请求进入 core 队列，在下一个回合适用时生效；
core 空闲时立即生效。运行中的回合继续使用开始时的规则，因此重新加载不会在
工具调用中途改变授权。

解析或 I/O 失败时保留原有规则并报告错误，绝不会应用部分策略。启动时策略文件
存在但无法解析会使 core 直接失败（fail closed）。

## 限制

- 策略层只能拒绝或要求审批，不能授予工具。
- 没有签名/真实性校验，也没有自动文件监视；重新加载是显式操作。
- 未来 Unix 后端尚未实现默认路径；在平台契约扩展前请显式设置
  `AOX_POLICY_FILE`。
