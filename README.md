# AOX

A native Rust agent runtime with one core and two native frontends.

AOX combines the safety discipline of Claude Code with the composability of
DeepSeek Harness. The session event log is the source of truth; the ratatui TUI
is the v1 product surface and the egui GUI skeleton is deferred. See the
[Chinese quickstart](docs/zh-CN/README.md), the
[Chinese architecture overview](docs/zh-CN/architecture.md), and the
[Chinese ADR summary](docs/zh-CN/adr.md).

## Status

P0 (foundation), P1 (mock engine), P2 (tools and safety), P3 (real providers
and context), P4 (the TUI product surface), and P5 (memory and subagents) are
implemented. The P6 GUI is skipped by user decision; P7 Windows hardening is
complete apart from the open items in the checklist. P8 ecosystem work includes
a local MCP client for stdio, Streamable HTTP, and WebSocket servers, ACP v1 and SDK JSON-RPC automation adapters, the
P8-05 MCP security model, the P8-05b data-only plugin host, and the P8-06
offline classifier evaluation. P8-04 remote sessions are skipped. Every
subsystem follows the reference-first rule in [AGENTS.md](AGENTS.md): preserve
the block's observable behavior, and record intentional divergences.

The TUI opens a JSONL-backed session, loads `--config`, the user
`~/.config/aox/config.toml`, and project `.aox/config.toml`, registers the
built-in tools, and evaluates the policy engine. The OpenAI-compatible and
Anthropic Messages adapters stream text, reasoning, tool calls, and usage over
SSE. Retries honor `Retry-After`, a fallback model can take over on fallback
signals, an idle watchdog closes stalled streams, and automatic or
overflow-triggered compaction writes a user checkpoint through the session
surface. Token usage is projected into the TUI header.

The approval modal now resolves `ask` decisions with deny-by-default, allow
once, or always allow with a session rule preview; approved writes and edits run
through workspace path checks. Auto permission mode is the default; the manual,
accept-edits, plan, dont-ask, and bypass modes remain selectable, and
`[permissions.auto] enabled = false` or `AOX_AUTO_MODE=off` forces manual mode.
`/cd` (or SDK/ACP `session/working-directory/set`) moves the live directory at a
turn boundary; file tools, shell, the sandbox write root, and new subagents
follow it, the project origin still anchors trust and storage, and a directory
outside the project requires durable trust (`/cd --trust`, or the request's
`trust` flag). `/add-dir` and the directory picker add session-scoped roots with
the same read/write policy and sandbox grants; ACP `additionalDirectories` and
`CoreHandle::set_additional_directories` use the same durable list. On Windows,
shell commands run through the
`aox-sandbox-win` helper under a write-restricted token: writes and deletes are
limited to the workspace and a private temp directory, and a kill-on-close Job
Object owns the process tree. Enforcement is reported as partial because reads
and network access are not confined and the backend does not use an integrity
label. Other platforms stay fail-closed until P7 adds their backends. `ask_user`
is not advertised until the interaction seam is implemented. A live provider
smoke passed on 2026-11-29 against an Anthropic-compatible local endpoint; the
adapters are also covered with wire-level HTTP/SSE fixtures. Set
`provider.base_url` to use any OpenAI- or Anthropic-compatible endpoint.

V2 adds streaming tool admission: adapters report a completed tool block, the
leading run of read-only concurrency-safe calls starts while the response is still
streaming, and tool progress is shown live. Results still commit in tool_use
order after the durable assistant message, a failed stream discards and
reissues started calls, and a shell failure skips only later shell calls. P4
adds tool and diff cards, a height-cached virtual transcript with follow-tail
and a stable scrollback anchor, a multiline composer with visual-row wrapping,
cursor editing, history, paste, and Unicode width,
the session picker (resume, fork, age-based dry-run prune), a crash-recovery banner, a
command palette, settings and diagnostics panels, live locale switching, and
panic-safe terminal restore. `aox --resume` opens the picker; `aox --read-only`
opens an existing session without a write lock; F1 help, F2
sessions, F3 diagnostics, F4 settings, F5 tasks, and Ctrl+K commands are the
primary surfaces. F5 shows live subagent tasks with status, output, usage, and
an `s` stop action. TestBackend snapshots and latency budget tests cover the
primary screens.

P5 adds trusted project context and delegation. AOX prompts for workspace trust
at startup; `aox --trust-project` grants it non-interactively. A trusted
workspace loads its `AGENTS.md` chain, `.aox/rules`, and `.aox/memory` index;
without a trust grant those files are ignored and the diagnostics panel shows
the effective workspace trust. Project memories are recalled deterministically
by keyword, session memory is a derived ten-section digest under the session
directory, and the `task` tool delegates read-only work to an in-process child
session with its own JSONL log. Background children send one deterministic task
notification back to the parent. F5 shows the task registry, including completed
output and a stop action for running children. All child work runs on a
dedicated runtime and is cancelled on shutdown.

The TUI header shows the provider/model, workspace, session, and usage; the
settings panel shows workspace trust and the config location. The `--help`
output lists every launch flag, including `--resume`, `--read-only`, and
`--trust-project`. Set `AOX_DIAGNOSTICS_FILE` to write a redacted JSONL trace;
F3 shows runtime metrics and `x` exports a diagnostics report. `aox --version`
includes the build target, profile, and commit. Release ZIPs carry a CycloneDX
SBOM, third-party notices, BUILD-INFO, and SHA-256; see
[docs/release.md](docs/release.md) and [docs/quality.md](docs/quality.md).

P7 adds the Windows restricted-token sandbox. Build or ship
`aox-sandbox-win.exe` next to `aox.exe`; the Windows shell tool runs PowerShell
through it. The helper creates a per-workspace write SID, grants an inheritable
write ACE on the workspace and a private temp directory, and starts the child
with a write-restricted token plus a kill-on-close Job Object. Workspace ACL
changes are standing; temp grants disappear with the temp directory. This is a
partial boundary: reads, network, and some ambient delete paths remain outside
it, and the CLI reports `Partial` enforcement.

P7 hardening also gates project `.aox/config.toml` behind workspace trust, does
not replay session allow rules from untrusted logs, requires approval for git,
allowlists the shell environment, resolves PowerShell from the system directory,
and checks sandbox denial markers before treating an exit-zero command as
allowed. Benchmarks, RSS, and binary-size snapshots are in `benchmarks/`; the
internal review and residual risks are in
[`docs/security-review-2026-11-26.md`](docs/security-review-2026-11-26.md). The
fixed-budget mutation runner passed 100,000 iterations per target; libFuzzer
targets remain the CI path where LLVM/ASan is available.

P8 has started with the ecosystem pieces that do not depend on a remote
service. `crates/aox-mcp` connects stdio, Streamable HTTP, and WebSocket MCP
servers and registers their tools as `mcp__<server>__<tool>`, plus per-server resource list/read tools. MCP
tools enter the normal deny-first policy pipeline; `mcp__<server>` and
`mcp__<server>__*` rules are supported. Servers receive an allowlisted
environment plus explicit config values, and their process trees are terminated
on shutdown. Project `.aox/config.toml` cannot define or enable MCP servers,
define hooks, LSP servers, ACP subagent commands, or a plugin market, grant
allow rules, switch to bypass/accept-edits mode, or interpolate arbitrary
parent secrets; it may add deny rules. A server defaults to a restricted-token
`read-only` child; `workspace-write` pre-creates `.aox` and adds deny ACEs to
`.aox` and `.git` control paths, and `off` is an explicit opt-out. The child has
a private temp, memory/process-limited kill-on-close Job Object, and direct
stdio forwarding; missing helpers, batch launchers, and cwd escapes fail closed
with no unsandboxed fallback. The sandbox is write confinement, not read/network
isolation. Streamable HTTP and WebSocket transports, OAuth/PKCE with refresh
and step-up, prompt/resource tools, on-demand loading, and reconnect/backoff
are shipped. See
[the P8 plugin security model](docs/p8-plugin-security.md) and the mechanism
choice in [ADR-011](docs/adr/0011-dynamic-plugins.md): out-of-process JSON-RPC,
not WASM. The offline corpus is `crates/aox-mcp/tests/corpus/p8-05-v1.json`.

P8-05b adds `crates/aox-plugin`: a data-only `plugin.json`, a strict
`~/.config/aox/plugins/installed.json` registry, install/enable/disable/
uninstall lifecycle, capability grants no broader than the manifest, and
SHA-256 binding for the canonical manifest, entrypoint, and bounded plugin tree.
Installation is by reference and every load re-hashes; the TUI loads only
enabled records into ordinary MCP configs, while installation remains a Rust
API. There is no CLI install flag, `[plugins]` config section, marketplace,
signature, or in-process code loading. See
[the plugin host model](docs/p8-plugin-host.md).

P8-06 is a deterministic risk classifier in `crates/aox-policy`: versioned
signal scores tested against a corpus with fixed accuracy, deny-recall, and
critical-false-allow gates. Since V2 it is live in `auto` mode only after every
deny-first rule and safety check has passed; gray-zone decisions are recorded as
`PolicyDecided`, and repeated classifier denials switch Auto to prompting. See
[the classifier evaluation](docs/p8-classifier.md).

The separate `aox-acp` binary is an ACP v1 automation server over JSON-RPC
stdio. It creates, lists, resumes, prompts, cancels, and closes sessions; streams
committed assistant messages, reasoning, and tool lifecycle updates; and bridges
approval requests back to the ACP client with allow-once, always-allow, and
reject choices. One prompt runs per session, stdout is protocol-only, and
project configuration is loaded only after workspace trust. Prompt images and
`session/set_config_option` are supported; ACP-supplied MCP servers must use
absolute stdio commands or a Streamable HTTP URL. `session/load`, paginated
`session/list`, HTTP MCP capability advertisement, and attached user questions
are supported.

The separate `aox-sdk` binary speaks a newline-delimited JSON-RPC 2.0 protocol
shaped after the DSH SDK: `initialize` with a provider/model route,
`session/prompt` with a durable message receipt, `session/wait`,
`session/resume`, `session/working-directory/get`, and `shutdown`. It streams
every newly committed session event and whole-agent `session.status`
transitions, and can reverse an `approval/request` to the client with
allowed-once, rejected, or cancelled. Unknown SDK session names lazily create a
session; UUID names are used verbatim and other names derive a stable UUIDv5, so
resume survives a process restart. With `approvalRequests` off, approvals fail
closed. Prompt images require accompanying text; `session/working-directory/set`
is not implemented (`session/query` is), and `timeZone`, `reasoningEffort`, and
`capabilities` are validated but not applied. The
controller is trusted local stdio with no authentication; stdout carries only
protocol frames.

The JSONL session log stores the model-visible conversation verbatim so resume
replays exactly what the model saw; redaction applies to diagnostics, errors,
approval previews, request-header parameters, and non-conversation events.
Protect the session directory accordingly.

Example provider configuration:

```toml
[provider]
name = "anthropic"          # mock, openai, openai-compatible, anthropic
model = "claude-sonnet-5"
api_key_env = "ANTHROPIC_API_KEY"
# base_url = "http://127.0.0.1:3425"
context_window = 200000

[compaction]
enabled = true
retain_percent = 16
max_summary_tokens = 20000
```

Local MCP servers are configured under `[mcp]` and are off by default; see
[`examples/config.toml`](examples/config.toml). Project MCP definitions load
only after the workspace trust grant, while user config and `--config` are
trusted directly. MCP tools ask through the normal policy pipeline; rules may
target `mcp__<server>` or `mcp__<server>__*`.

The rebuild record and remaining gaps are in
[the reference-fidelity audit](docs/aox-implementation/01-reference-fidelity-audit.md).
Intentional differences are in
[the divergence record](docs/aox-implementation/02-reference-divergences.md).
The verified work list and phase plan are in
[the AOX task list](docs/aox-task-list.md); the original
[implementation checklist](docs/aox-implementation/00-implementation-checklist.md)
is retained as a historical specification.
The implementation architecture is in [docs/architecture.md](docs/architecture.md),
the closed error taxonomy in [docs/errors.md](docs/errors.md), and the
[ADR index](docs/adr/README.md).

## Build

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -p aox-tui -- --version
cargo run --release -p aox-bench -- --check benchmarks/baseline.json
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/measure-rss.ps1
```

The RSS script requires a trusted workspace (default `target\debug`) and a
release build. It measures an idle TUI and a seeded 100k-token session against
the 40 MB and 150 MB budgets. `benchmarks/size.md` records the binary-size
snapshot.

`cargo build --workspace` also builds `aox-sandbox-win.exe`, `aox-acp.exe`, and
`aox-sdk.exe`; keep the helper next to `aox.exe` (or in a sibling
`target/{debug,release}` during development) and outside the session workspace.
`cargo run -p aox-tui` builds
only the TUI, so the Windows shell fails closed until the helper is built or
packaged. Test-only MCP and stdio fixture binaries are built by the workspace
but are not packaged.

The checkout keeps build temp files under `E:\AOX\target\tmp` through
`.cargo/config.toml`. Set `CARGO_HOME=E:\AOX\target\tmp\cargo-home` as well
to keep the registry cache off the system drive.

## Packaging (Windows)

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/package.ps1
```

The script builds the release workspace, stages `aox.exe`, `aox-sandbox-win.exe`,
`aox-acp.exe`, `aox-sdk.exe`, `README.md`, `LICENSE`, `SECURITY.md`, `AGENTS.md`, `docs/`,
`config.example.toml`, and `BUILD-INFO.txt`, then writes
`dist/aox-<version>-<host>.zip` and its SHA-256 file. Keep the helper next to
`aox.exe`; Windows shell execution fails closed without it. `aox-acp.exe` and `aox-sdk.exe` are
started directly by their automation controllers, not as subcommands.
Windows packaging is the release surface. `scripts/package-unix.sh` produces an
unsigned Unix tarball for the compile/test targets; Unix has no confinement
backend and the default sandbox fails closed.

## Layout

| Path | Purpose |
|---|---|
| `crates/aox-types` | IDs, content blocks, messages, errors, decisions |
| `crates/aox-session` | Session events, surface operations, derived messages |
| `crates/aox-session-jsonl` | JSONL persistence, locking, crash recovery |
| `crates/aox-config` | Typed configuration and source precedence |
| `crates/aox-i18n` | Fluent locale loading and parity checks |
| `crates/aox-llm` | Stream protocol, assembler, mock adapter |
| `crates/aox-agent` | Turn/step loop, retry, approvals, tool batches |
| `crates/aox-tools` | Tool contracts, scopes, pipeline, scheduler, spill |
| `crates/aox-tools-builtin` | Filesystem, search, shell, job, and todo tools |
| `crates/aox-goal` | Same-session goal fold, service, projection, and commands |
| `crates/aox-jobs` | Background job registry, output ring, spill, and notices |
| `crates/aox-schedule` | Durable timed tasks, recurrence, delivery history, and catch-up |
| `crates/aox-attachment` | Content-addressed attachments, image normalization, and request projection |
| `crates/aox-policy` | Rules, modes, path/shell safety, approvals |
| `crates/aox-sandbox` | Sandbox contracts and fail-closed provider |
| `crates/aox-sandbox-win` | Windows restricted-token shell/MCP helper |
| `crates/aox-mcp` | MCP stdio/HTTP/WebSocket client, tools, resources, OAuth, and sandbox modes |
| `crates/aox-plugin` | Data-only plugin manifest, registry, grants, and host |
| `crates/aox-adapter` | Shared adapter config and JSON-RPC framing |
| `crates/aox-acp` | ACP v1 automation server binary |
| `crates/aox-sdk` | SDK JSON-RPC automation server binary |
| `crates/aox-memory` | Project instructions, memory recall, session summaries |
| `crates/aox-subagent` | In-process subagent provider and `task` tool |
| `crates/aox-api` | CoreHandle, core assembly, and frontend view models |
| `crates/aox-tui` | Ratatui TUI shell and `aox` binary |
| `crates/aox-gui` | egui GUI skeleton (P6, deferred) |
| `crates/aox-bench` | Release benchmark harness (not shipped) |
| `docs/aox-architecture-research` | Reference architecture study |
| `docs/aox-implementation` | Implementation checklist and phase gates |
| `claude-code/`, `deepseek-harness/` | Read-only references; excluded from the workspace |

## License

MIT.
