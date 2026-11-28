# AOX Implementation

Planning artifacts for the AOX build.

- [../aox-task-list.md](../aox-task-list.md) — verified current task list, defects, completed baseline, skipped scope, and the six-phase plan.
- [00-implementation-checklist.md](00-implementation-checklist.md) — historical original specification; checkboxes are stale.
- [01-reference-fidelity-audit.md](01-reference-fidelity-audit.md) — pre-rebuild audit findings and the post-rebuild status of each finding.
- [02-reference-divergences.md](02-reference-divergences.md) — intentional behavioral differences and their reasons.
- [security-review-2026-11-26.md](../security-review-2026-11-26.md) — internal P7 security review, fixes, and residual risks.
- [p8-mcp-security.md](../p8-mcp-security.md) — P8 MCP trust, policy, process, and residual-risk model.
- [p8-plugin-security.md](../p8-plugin-security.md) — P8-05 plugin/MCP threat model, sandbox, and conformance corpus.
- [03-p8-reference-notes.md](03-p8-reference-notes.md) — P8 reference findings for MCP, plugins, ACP/SDK, remote, and the classifier.

Revision 0.2 records the frontend pivot: the ratatui TUI replaces the CLI
product, the P6 GUI uses egui, dynamic plugins move to a post-v1 ADR, and the
license is MIT. Revision 0.3 records the 2026-11-26 decision to skip P6 and
proceed to P7 hardening after the TUI usability baseline. Revision 0.4 records
the Windows restricted-token sandbox helper; revision 0.5 records the F5 subagent
task panel with output and stop; revision 0.6 records the Windows-only P7
hardening scope and benchmark/fuzz harnesses; revision 0.7 records the
benchmark/RSS/size snapshots, fixed-budget runner, Chinese architecture/ADR
docs, and the internal security fixes; revision 0.8 records the local stdio MCP
client and ADR-011 (out-of-process JSON-RPC plugins); revision 0.9 records the
ACP v1 automation server; revision 0.10 records the SDK adapter and the shared
`aox-adapter` framing/config layer; revision 0.11 records P8-05 project-config
narrowing, MCP hardening, the default read-only restricted-token stdio child,
and the offline security corpus; revision 0.12 records P8-05b's data-only
plugin manifest/registry/host and P8-06's offline classifier evaluation.

Status: P0 through P5 are implemented and green. The ratatui TUI is the product
surface: it consumes JSONL sessions, presents approval, tool, diff, session,
settings, and diagnostics views, streams transient deltas, and runs automatic or
overflow-triggered compaction. P5 adds trusted project instructions, project
memory recall, deterministic session memory, and in-process read-only subagents
with task notifications. P6 is skipped; P7 Windows-only hardening is implemented
with the interactive trust prompt, header context, settings trust/config hints,
Windows restricted-token shell sandbox, benchmark/RSS/size harnesses, packaging,
and an internal security review. P8 has started with a local stdio MCP client
(tools/resources, server-scoped rules, environment and process-tree limits),
ADR-011 selecting out-of-process JSON-RPC plugins, the ACP v1 and SDK
automation servers, the P8-05 plugin security model, the P8-05b data-only
plugin host, and the P8-06 offline classifier evaluation. P8-04 remote sessions
are skipped by user decision. An external security audit, Linux/macOS sandbox
backends, HTTP/OAuth MCP, a TUI plugin installer/marketplace, and live
classifier/auto mode remain open. Live provider calls require
`OPENAI_API_KEY` or `ANTHROPIC_API_KEY`; wire-level tests use local HTTP
fixtures.
