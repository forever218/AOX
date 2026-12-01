# Changelog

All notable changes to AOX are recorded in this file. The format follows
[Keep a Changelog 1.1.0](https://keepachangelog.com/en/1.1.0/), and versions
follow [Semantic Versioning 2.0.0](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.0] - TBD (proposed)

The V2 line. `0.2.0` adds the V2 feature set and changes two defaults, while
keeping ACP v1, the SDK JSON-RPC surfaces, plugin API v1, and readable older
session logs working. Session format advances to v4; older logs migrate on a
write open. Release steps, signing status, and the reproducibility statement
are in [docs/release.md](docs/release.md); surface compatibility is in
[docs/release-compatibility.md](docs/release-compatibility.md).

### Added

**P0 Foundations (V2-01 to V2-08)**
- Session format v2 with durable working-directory, additional-directory,
  permission-mode-change, and policy-decision events, projections for each, and
  an adjacent v1-to-v2 migration that preserves event count, order, and
  sequence numbers; later format steps extend the same log through v3 and v4.
- A working-directory service shared by `/cd`, `/add-dir`, the directory
  picker, ACP `additionalDirectories`/`session/set_working_directory`, and SDK
  `session/working-directory/get`/`set`, while the recorded project origin
  stays anchored for trust, storage, MCP approvals, LSP, skills, instructions,
  and memory.
- Auto as the default permission mode, with deny rules, protected paths, Plan
  mode, self-checks, content and safety asks, and open-world MCP evaluated
  before the Auto decision; the deterministic risk classifier runs only in the
  Auto gray zone, records `PolicyDecided`, and hands back to human prompting
  after repeated denials.
- Live permission-mode enforcement and presets shared by the TUI, ACP, and SDK,
  including durable mode changes that survive resume.

**P1 Core fusion (V2-09 to V2-20)**
- A closed query-loop recovery protocol for compaction, output escalation,
  bounded output resume, truncate retry, and typed final failures.
- Tool contracts with declared capabilities, output-schema validation, canonical
  structured results, per-tool result limits, streaming admission of
  concurrency-safe calls, ordered result commit, cancellation of shell
  siblings, deferred `tool_search`, per-step admission, and durable
  `ToolResultReplaced` governance.
- Request normalization, tool-pair repair, session-chain metadata, one durable
  continuation for an interrupted turn, and cache-safe compaction with a
  preserved segment and discovered-tool restoration.
- A durable context and attachment channel with full/delta snapshots, budgets,
  resume dedup, and invalidation on moves and compaction; checkpoint flushes
  before provider dispatch and tool bodies; per-call sandbox policy with
  fail-closed unsupported dimensions; a runtime builder and provider registry
  shared by the TUI, ACP, SDK, and tests; and dynamic tool-set history events.

**P2 Product depth (V2-21 to V2-41)**
- Structured `ask_user` questions through the TUI, SDK, and ACP; Plan mode and
  `exit_plan_mode`; goals with durable revisions and round limits; background
  jobs with cursors, spill, notices, and kill-on-shutdown; durable schedules
  with catch-up; content-addressed attachments; and deliverables plus per-turn
  workspace-change cards.
- MCP OAuth with PKCE, elicitation, manager controls, on-demand tools, an
  opt-in per-session browser preset, and a plugin marketplace with digest-bound
  install, update, and rollback.
- Skills with conditional activation and forked context; the hooks event bus;
  typed commands and panels; subagent output schemas and an out-of-process ACP
  provider; durable teams and mailbox; deeper TUI interaction; a DPAPI-backed
  credential store; ACP and SDK parity; observability, cost, and audit views;
  and incremental request assembly with a session index.
- Named profiles over ordered patch layers with a durable per-session profile
  selection.

**P3 Hardening/release (V2-48)**
- Release engineering for the V2 line: this changelog, a compatibility matrix,
  tag-time gates, exact shipped-binary packaging, a packaged TUI boot smoke,
  SHA-256 manifests, SBOM and notices, and provenance assets. The remaining P3
  items V2-42 to V2-47 are still TODO in
  [docs/v2-task-list.md](docs/v2-task-list.md) and are not claimed here.

### Changed

- Auto is the default permission mode; `Default` remains the explicit manual
  mode (D-74).
- Working-directory changes are per-session data and never call process-wide
  `chdir`; trust, session storage, MCP approval history, LSP startup, skills,
  project instructions, memory, and the session origin stay anchored to the
  session's recorded origin (D-73).
- MCP tool annotations may only widen safe capabilities; destructive and
  open-world hints never lower the conservative defaults.
- The current session format is v4. Write opens migrate older logs; older
  binaries refuse a newer generation instead of interpreting it.
- The tag workflow now runs the full gates, performs tag checks, packages only
  the shipped binaries, and attaches checksums, SBOM, notices, and provenance.
- Configuration gains `[profiles]` and the browser preset field
  `[mcp.servers.<name>].preset`; both are optional.

### Fixed

- Includes the prepared 0.1.1 fixes when that patch is rolled into 0.2.0: the
  disposed-projection ordering fix, the benchmark sub-millisecond floor, and
  the Windows sandbox protected-path hardening.
- The packaged TUI is booted in a real Windows console before an archive is
  written, so a package that cannot create a session fails the release.
- Packaging verifies the exact set of shipped executables and rejects an
  unexpected binary in the staging directory.

### Security

- Each shell and MCP stdio call carries a per-call sandbox policy; a missing
  backend or an unenforceable read, network, IPC, or root dimension fails
  closed. The Windows helper rejects boundaries it cannot enforce.
- Secrets resolve through credential references backed by user-scoped DPAPI and
  stay out of prompts, logs, traces, and exports; MCP OAuth uses PKCE, dynamic
  client registration, refresh, and step-up.
- Plugin manifests are data-only and fail closed: digest binding, dependency
  closure, no-broader-than-manifest grants, enterprise strict mode, and secret
  user configuration are enforced.
- Hook deny decisions precede allow decisions, and a hook allow cannot
  override a policy deny or ask.

### Version rationale

`0.2.0` is the recommended version for the V2 line.

- It is not `0.1.2`: the line adds features and changes defaults.
- It is not `1.0.0`: cross-platform lanes, the expanded quality bar,
  performance-budget enforcement, the documentation-claims gate, external
  evidence, and the V2 acceptance matrix (V2-42 to V2-47) remain open, so a
  stability promise would be premature.
- Under Semantic Versioning 2.0.0, a `0.x` minor release may include breaking
  changes. This release avoids removing ACP v1, SDK methods, plugin API v1,
  manifest v1, or the ability to read older session logs on a write open.

## [0.1.1] - TBD (prepared 2026-11-29)

Patch release prepared at commit `98564d8`; publication status is tracked in
[docs/release.md](docs/release.md). Do not retag a V2 commit as `v0.1.1`.

### Fixed

- Disposed-projection ordering.
- Benchmark sub-millisecond floor.
- Windows sandbox protected-path hardening.

[Unreleased]: https://github.com/forever218/AOX/compare/v0.1.0...HEAD
[0.2.0]: https://github.com/forever218/AOX/compare/v0.1.0...v0.2.0
[0.1.1]: https://github.com/forever218/AOX/compare/v0.1.0...v0.1.1
