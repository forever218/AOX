# ADR-012: Auto mode supersedes the approval-required default

## Status

Accepted for V2 (2026-12-01). Supersedes the approval-required default in
ADR-010. ADR-004's deny-first ordering and closed approval outcomes, and
ADR-010's fail-closed behavior, remain in force.

## Context

ADR-010 said tools default to non-concurrent, non-read-only, and
approval-required. V1 kept that default, so ordinary workspace-bounded calls
could prompt unless a rule allowed them. The V2 product requirement (V2-08) is
that tools stop defaulting to `ask` while the deny-first pipeline stays ahead
of every automated decision. The implementation ships `PermissionMode::Auto` as the
default in `crates/aox-config`, with `mode = "default"` as the explicit manual
mode and `[permissions.auto] enabled = false` or `AOX_AUTO_MODE=off` as the
deployment kill switch.

## Decision

The default permission posture is Auto, not approval-required.

- Auto is not bypass. Deny rules, protected paths, plan mode, policy
  self-checks, content rules, safety checks, open-world and unknown-destructive
  checks, and the deterministic gray-zone classifier all run before an allow.
- Only ordinary workspace-bounded calls are auto-allowed. Open-world and
  unknown destructive tools still ask; a critical classifier result denies.
- Three consecutive or twenty total Auto denials switch the session to asking
  for the rest of the session.
- `AllowedOnce` remains the only approving outcome. Every approval and
  every gray-zone decision writes an audit event (`PermissionModeChanged`,
  `PolicyDecided`), and project configuration still cannot relax the mode.
- `default` remains the manual mode; `accept_edits`, `bypass_permissions`, and
  `dont_ask` remain explicit user-selected modes rather than defaults.

## Consequences

- "Every tool defaults to approval-required" is no longer true. The posture now
  rests on deny-first policy, protected paths, the sandbox write boundary, the
  deterministic classifier, denial tracking, and audit events instead of a
  universal human prompt.
- Auto does not widen sandbox enforcement. Reads, network, and same-user IPC
  remain unconfined on the Windows backend, and MCP/plugin tools remain
  open-world and approval-gated.
- The classifier is a heuristic over tool name, input, cwd, and workspace. An
  opaque shell command or a same-user path swap can change effect after the
  decision; denial limits and the manual kill switch bound repeated risk but are
  not a guarantee.
- Tests must cover the Auto default, manual opt-in, kill switch, denial
  thresholds, rejection of project-config relaxation, and the audit records.

## References

- ADR-004: Deny-first policy and closed approval
- ADR-010: Fail closed by default (approval-required default superseded here)
- D-74 in `docs/aox-implementation/02-reference-divergences.md`
- `docs/p8-classifier.md` and `docs/architecture.md`, "Tools, policy, and
  sandbox"
- `crates/aox-types/src/decision.rs`, `crates/aox-config/src/lib.rs`,
  `crates/aox-policy/src/engine.rs`, and `crates/aox-policy/src/classifier.rs`
- V2-06, V2-08, and V2-45 in `docs/v2-task-list.md`
