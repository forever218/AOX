# Architecture Decision Records

These files are the canonical English ADRs. The implementation checklist
(Section 5) adds acceptance checkpoints, and the Chinese summary is in
[`docs/zh-CN/adr.md`](../zh-CN/adr.md).

- [ADR-001: Session log is the only source of truth](0001-event-log.md)
- [ADR-002: Turn/step state machine](0002-turn-step.md)
- [ADR-003: Split tool contracts](0003-tool-contracts.md)
- [ADR-004: Deny-first policy and closed approval](0004-deny-first.md)
- [ADR-005: Capability seams via traits](0005-capability-seams.md)
- [ADR-006: One core, TUI first, native GUI second](0006-single-core-tui-gui.md)
- [ADR-007: English-only source, localized UI](0007-i18n.md)
- [ADR-008: Minimal comments](0008-minimal-comments.md)
- [ADR-009: No runtime configuration code](0009-no-runtime-eval.md)
- [ADR-010: Fail-closed defaults everywhere](0010-fail-closed.md)
- [ADR-011: Dynamic plugins use out-of-process JSON-RPC](0011-dynamic-plugins.md)
- [ADR-012: Auto default supersedes approval-required](0012-auto-default-supersedes-approval.md)
- [ADR-013: Product non-goals for the TUI surface](0013-product-non-goals.md)

Intentional behavioral differences from the reference implementations (D-15
interactive trust, D-18 subagent scope, D-20 Windows partial sandbox, D-21
reduced ambient authority) are recorded in
[`02-reference-divergences.md`](../aox-implementation/02-reference-divergences.md).

P8 work covers the MCP client, one dynamic plugin mechanism (WASM or
out-of-process JSON-RPC, chosen in a P8 ADR), the ACP/SDK automation adapters,
remote sessions, and an auto permission classifier. MCP, ACP, SDK, and the P8-05 plugin security model are implemented; remote
sessions (P8-04 skipped) and the classifier remain open. Linux and macOS sandbox backends remain deferred;
they fail closed today.
