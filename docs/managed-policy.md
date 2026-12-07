# Managed Policy

Date: 2026-12-04. Status: implemented (Windows & Unix policy paths).

A managed policy is a read-only deny/ask layer whose rules outrank every user,
project, local, session, and launch rule. It is intended for an organization
that controls the machine or the deployment directory, not for the user's own
configuration.

## Location

Resolution order:

1. `AOX_POLICY_FILE`, when set and non-empty.
2. `%PROGRAMDATA%\AOX\policy.toml` on Windows, or `/etc/aox/policy.toml` on Unix.

When neither resolves, or the file does not exist, the policy is empty. AOX
never creates or edits this file.

## Format

```toml
[permissions]
deny = ["shell(rm -rf *)", "mcp__browser"]
ask = ["write_file", "shell(git push*)"]

[modes]
allow_bypass = false
allow_auto = false
```

Rules use the same parser as every other permission source. `PermissionMode`
values in configuration and RPC payloads accept canonical `snake_case`
(`"auto"`, `"default"`, `"accept_edits"`, `"plan"`, `"bypass_permissions"`,
`"dont_ask"`) as well as `camelCase` and `kebab-case` spellings (`"acceptEdits"`,
`"accept-edits"`, `"bypassPermissions"`, `"bypass-permissions"`, `"dontAsk"`,
`"dont-ask"`, `"manual"`, `"ask"`).

`deny` produces a deny decision even when a user or project rule allows the same
tool. A managed `ask` rule (whether tool-level or content-scoped) and write-only
`SafetyVerdict::AskProtected` (writes touching protected paths) require approval
in every mode, including `bypass_permissions` (`bypassPermissions`); bypass
still skips ordinary user `ask` rules (both tool-level and content-scoped) and
read-only `AskProtected`. A `PermissionRequest` hook cannot override a managed
`Policy` `ask` rule or a `SafetyVerdict::AskProtected` prompt on either the
original or hook-rewritten `updatedInput` path. A malformed rule is a
configuration error, never an ignored rule.

`[modes]` locks are optional and default to `true`. When `allow_auto` or
`allow_bypass` is false, configuration, resume, reload, the settings panel,
the SDK, and ACP clamp the requested mode to `default` (emitting an explicit
diagnostic/error notice) and cannot enter the locked mode. The diagnostics panel
reports which mode is locked and names the policy source.

Separately, `bypass_permissions` requires explicit acknowledgement via
`[permissions.bypass] acknowledged = true` in user config, `AOX_ALLOW_BYPASS=1`
(or `true`/`yes`/`on`), or interactive confirmation (`try_set_permission_mode_acknowledged` /
`update_setting_with_bypass_ack`, which persists `permissions.mode` and
`permissions.bypass.acknowledged` to user config). Unacknowledged bypass mode at
startup or session resume is clamped to `default` with an explicit notice
rather than downgraded silently, and project `.aox/config.toml` cannot set
`permissions.bypass` or `permissions.auto`.

The JSON Schema artifact is [schemas/managed-policy.schema.json](schemas/managed-policy.schema.json).

## Precedence and origins

`PermissionRuleSource::Policy` has priority 6, above `Launch` (5) and all other
sources. The policy engine always evaluates deny rules before allow rules, so
the policy layer cannot be overridden by a later allow. Diagnostics shows the
resolved file path (or `none`) and the number of managed rules.

## Reload

The TUI diagnostics panel reloads the file when `r` is pressed. The request is
queued to the core and applied at the next turn boundary, or immediately while
the core is idle. A running turn keeps the rules it started with, so a reload
can never change authorization halfway through a tool call.

A parse or I/O failure leaves the previous rules active and reports the error;
the running session is never left with a partially applied policy. Core startup
fails closed if a policy file exists but cannot be parsed.

## Limits

- The policy layer can deny or require approval; it cannot grant tools.
- There is no signature or authenticity check and no automatic filesystem
  watcher; reload is explicit.
