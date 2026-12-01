# Release Compatibility

Date: 2026-12-01. Target: the proposed AOX `0.2.0` (V2) release. This page
records intended compatibility and the rules a client or operator may rely on;
it is not a publication record. No `0.2.0` artifact is recorded as tagged or
published. Release steps are in [release.md](release.md).

## Matrix

| Surface | Version in 0.2.0 | Reads / accepts | Writes / emits | Compatibility rule |
|---|---|---|---|---|
| ACP | v1 (`protocolVersion: 1`) | ACP v1 clients; stdio JSON-RPC | ACP v1 responses plus additive AOX extensions | No ACP v2. Unknown methods fail with JSON-RPC method-not-found; clients should ignore unknown fields and notifications. |
| SDK JSON-RPC | Newline-delimited JSON-RPC 2.0; no negotiated protocol version | Clients that follow the initialize/capability contract | `serverInfo.version` names the AOX build; additive notifications and methods | Treat `capabilities` as authoritative, ignore unknown notifications and fields, and expect method-not-found for unknown requests. |
| Session log | Format v4 (`format: "aox-session"`, `version: 4`) | v1, v2, v3, and v4 logs through adjacent migrations | v4 | Write opens migrate older logs; a binary older than the log refuses a future format. Unknown non-ignorable events fail closed. |
| Plugin API | API v1 (`PLUGIN_API_VERSION = 1`) | Manifest `schema_version` 1 and 2 with `api_version` 1 or lower | Manifest v2 contributions and API v1 | Manifest v2 requires `api_version`; a newer API is rejected. API v1 behavior is unchanged from 0.1.x. |
| Plugin market | Market format 1 (`market.json`) | Local indexes with `format: 1` | Install, update, rollback, orphan collection | New in 0.2.0. Unknown fields fail closed; enterprise strict mode requires digests and confines sources. |
| Browser preset config | `[mcp.servers.<name>].preset = "playwright"` or `"chrome-devtools"` | Configs without the field (disabled) | Pinned `@playwright/mcp@0.0.80` or `chrome-devtools-mcp@1.9.0` | Opt-in and per session. Browser tools stay open-world and require approval. The field conflicts with command, URL, cwd, headers, auth, and OAuth fields. |
| Profile config | `[profiles]` with `active` and `definitions.<name>.patches`; optional `header.profile` | Configs without `[profiles]`; logs without a recorded profile | Named patch stacks and a durable per-session selection | Unknown profile names, empty or duplicate patch lists, and unknown patch ids fail closed before the session opens. A recorded profile must still have a definition. |
| Config file | TOML with optional new sections | 0.1.x configs that do not use V2-only keys | `[profiles]`, browser `preset`, plugin market settings | Configuration denies unknown fields in 0.2.0, so 0.2.0 accepts older configs. V2-only keys are not forward compatible: a 0.1.x binary was not built to accept them. |
| Platform | Windows x86_64-pc-windows-msvc, Rust 1.90.0 | Windows 10/11 with a real console for the TUI | One Windows ZIP from the release job; Unix tar.gz from `scripts/package-unix.sh` | Unix lanes compile and test with an explicitly fail-closed sandbox and are not published by the tag workflow. The release job produces no non-Windows artifact. |

The V2-48 acceptance row in
[v2-task-list.md](v2-task-list.md) names "session v2" because it was written
before V2-16 and V2-27 added formats v3 and v4. The V2 line's current session
format is v4; v2 is a migration step, not the current generation.

## Surface details

### ACP v1

`aox-acp` is a stdio JSON-RPC server. `initialize` returns `protocolVersion: 1`
and advertises text, image, and embedded-file prompts; audio is not advertised.
It supports new, list, resume, load, prompt, cancel, and close, permission
requests, permission modes and config options, and Streamable HTTP MCP
advertisement. AOX extensions are additive: `session/set_working_directory`,
`additionalDirectories`, and `session/request_user_question`. A client that
does not use an extension is unaffected; a request for an unknown method is an
error, not a silent success. There is no ACP v2 in this release.

### SDK JSON-RPC

`aox-sdk` is a newline-delimited JSON-RPC 2.0 controller on stdio. It has no
version handshake beyond `initialize`; `serverInfo.version` is the AOX build
version and `capabilities` reports `commands`, `hostHooks`, and `reload`. V2
adds working-directory get/set, native command list/dispatch/reload, host hook
callbacks, live plugin/command reload, user questions behind a client opt-in,
and the existing prompt/wait/resume/status/event stream. New methods and
notifications are additive. A client must check `capabilities` rather than
assume a method exists, ignore notification kinds and fields it does not know,
and treat an unknown request method as unsupported. The controller is trusted
local stdio with no authentication; stdout carries only protocol frames.

### Session format v4

The JSONL log remains the only message store. Format v2 added runtime-state
events and `ToolResultReplaced`; format v3 added `ContextSnapshot`; format v4
adds the client-only `DeliverablePresented` and `WorkspaceChanges` events. A
write open applies adjacent migrations (v1 to v2, v2 to v3, v3 to v4) that keep
event count, order, and sequence numbers, writes the target generation, and
rewrites `header.json` to v4. The source generation is retained, but an older
binary reads the rewritten header and refuses the session as a future format.
Back up a session directory before opening it with 0.2.0 if a downgrade may be
needed. A read-only open of an older generation reports `MigrationRequired`.
An unknown event is accepted only when marked `ignorable`; otherwise open fails
closed.

### Plugin API v1 and manifest v2

Plugins are data-only manifests with an optional executable and contributions
for commands, skills, agents, hooks, LSP servers, and prompt sections; the
executable can expose MCP-style tools, resources, and instructions. Manifest
`schema_version: 1` remains readable. `schema_version: 2`
requires `api_version`; values above `PLUGIN_API_VERSION` (1) are rejected, and
missing or zero values are rejected. Contributions need the matching capability
and a grant no broader than the manifest. Manifest v2 and plugin API v1 were
already present in 0.1.x (F4-05), so this surface is unchanged. The local
market index (`format: 1`) is new in 0.2.0 and uses the same fail-closed
unknown-field policy; 0.1.x does not understand it.

### Browser and profile configuration

Browser presets are opt-in MCP server entries. `playwright` starts
`@playwright/mcp@0.0.80`; `chrome-devtools` starts
`chrome-devtools-mcp@1.9.0`. Each session assembles its own manager and stops
the client on close. The preset disables MCP sandboxing because the browser
must leave the workspace, but every browser tool is treated as open-world and
requires approval. The preset cannot be combined with command, URL, cwd,
headers, auth, or OAuth fields.

Profiles are plain-Rust patch stacks, not executable configuration. Registered
patch ids in this release are `provider.anthropic`, `provider.openai`,
`model.sonnet`, `model.haiku`, `tools.read-only`, `policy.manual`, and
`policy.auto`. A profile can overlay provider, model, allow/deny rules, and the
permission mode. Applying records the prior settings so reverting restores them
newest first. The selected profile is written into the session header and
replayed when the definition still exists; otherwise the open fails closed.
There is no plugin runtime or Cordis-style loader.

### Configuration direction

Configuration decoding in 0.2.0 denies unknown fields in every section.
Compatibility is therefore one-way for new keys: 0.2.0 accepts a 0.1.x config
because the new sections are optional, but a 0.1.x binary was not built to
accept `[profiles]` or a browser `preset`. Keep a copy of the previous config
when testing a new build, and keep V2-only settings in a separate config file
if the same workspace is opened by both versions.

## Upgrade and downgrade

| Direction | Session log | Config | Plugin |
|---|---|---|---|
| 0.1.x to 0.2.0 | Supported; write open migrates to v4 | Supported; new sections optional | Manifest v1 and v2, API v1 |
| 0.2.0 to 0.1.x | Not supported after a write open; the header is v4 | Not supported if V2-only keys are present | Manifest v1 and v2, API v1; the 0.2.0 market index is not understood |

Downgrade safety requires a backup. The migration keeps the old event
generation file, but the header is rewritten, so restoring the session
directory from a backup is the supported rollback path. Packaging rollback and
release rollback are covered in [release.md](release.md).
