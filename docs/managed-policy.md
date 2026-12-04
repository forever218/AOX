# Managed Policy

Date: 2026-11-28. Status: implemented for Windows v1.

A managed policy is a read-only deny/ask layer whose rules outrank every user,
project, local, session, and launch rule. It is intended for an organization
that controls the machine or the deployment directory, not for the user's own
configuration.

## Location

Resolution order:

1. `AOX_POLICY_FILE`, when set.
2. `%PROGRAMDATA%\AOX\policy.toml` on Windows.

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

Rules use the same parser as every other permission source. `deny` produces a
deny decision even when a user or project rule allows the same tool. A managed
`ask` requires approval in every mode, including `bypassPermissions`; bypass
still skips ordinary user ask rules. A malformed rule is a configuration
error, never an ignored rule.

`[modes]` locks are optional and default to `true`. When `allow_auto` or
`allow_bypass` is false, configuration, resume, reload, the settings panel,
the SDK, and ACP clamp the requested mode to `default` and cannot enter the
locked mode. The diagnostics panel reports which mode is locked and names the
policy source.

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
- On a future Unix backend the default path is not implemented; set
  `AOX_POLICY_FILE` explicitly until the platform contract is extended.
