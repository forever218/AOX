# P8-05b General Plugin Host

Date: 2026-11-27. Scope: the data-only plugin manifest, install registry,
capability grants, digest checks, and the MCP-backed host in `crates/aox-plugin`.
This is an API-only installation surface. It adds no CLI subcommand, no TUI
install dialog, no hooks, skills, commands, or in-process code loading.

## Why a host on top of MCP

ADR-011 chooses out-of-process JSON-RPC as the only dynamic plugin mechanism.
A general plugin manifest must not become a second execution model: it names a
native executable and a set of declared surfaces, then the existing
`aox-mcp` supervisor owns startup, timeouts, process-tree shutdown, protocol
bounds, `sampling`/`roots`/`elicitation` server-request gates, and policy
integration. A plugin tool is an MCP tool named
`mcp__<plugin-id>__<tool>` and enters the normal deny-first approval pipeline.

Manifest data is never an authority grant. Installation, enablement, and the
capability grant are separate explicit decisions.

## Manifest

A plugin directory contains `plugin.json` and one native `.exe` entrypoint:

```json
{
  "schema_version": 1,
  "id": "example-plugin",
  "name": "Example plugin",
  "version": "1.0.0",
  "entrypoint": "example.exe",
  "args": [],
  "env": {"EXAMPLE_TOKEN": "explicit"},
  "capabilities": {"tools": true, "resources": false, "instructions": true},
  "sandbox": "read-only"
}
```

- `schema_version` must be `1` or `2`; unknown fields are rejected.
- `id` is `[a-z0-9_-]{1,64}`, has no `__`, and has no leading or trailing `_`,
  so `mcp__<id>` scopes cannot cross plugin boundaries.
- `version` is strict semver, at most 64 characters.
- `entrypoint` is relative, traversal-free, a regular file inside the plugin
  root, and a native `.exe` on Windows. It is optional for a contribution-only
  schema v2 plugin and required when `tools`, `resources`, or `instructions`
  are declared.
- `capabilities` defaults to false. A plugin must declare at least one surface;
  `prompts` is accepted as a legacy alias for `instructions`.
- `sandbox` is `read-only` by default, `workspace-write`, or `off`. `off` is
  never granted without an explicit acknowledgement.
- `env` values are explicit manifest data passed to the process. They are not a
  secret store; a future slice should accept environment names and resolve
  values from the user's environment instead of storing them in the manifest.

Schema version 2 adds `api_version` and contribution references:

```json
{
  "schema_version": 2,
  "api_version": 1,
  "id": "example-contrib",
  "name": "Example contributions",
  "version": "1.0.0",
  "capabilities": {"commands": true, "prompt_sections": true},
  "contributions": {
    "commands": ["commands/review.md"],
    "prompt_sections": ["prompts/context.md"]
  }
}
```

- `api_version` is required in v2 and must not exceed `PLUGIN_API_VERSION` (1);
  a newer plugin is rejected with `IncompatibleApi`. Version 1 implies API 1.
- `contributions` accepts `commands` (`*.md`), `skills` (directories with
  `SKILL.md`), `agents` (`*.md`), `hooks` (`*.json`), `lsp` (`*.json`), and
  `prompt_sections` (`*.md`). References are relative, traversal-free, inside
  the plugin root, at most 64 per kind and 192 total. Prompt sections are
  bounded to 8 KiB each and 32 KiB total.
- Every reference kind requires its capability and vice versa. Grants mirror
  the six surfaces, default off, and cannot exceed the manifest.
- Consumers are wired at runtime assembly. Command files become prompt
  commands; skill directories join the catalog below user/project roots; agent
  files join the preset catalog; prompt sections become bounded, framed
  instruction context items; hook files are one `HookConfig` object or an array;
  LSP files are one `LspServerSettings` object named by the file stem. Plugin
  hooks and LSP servers execute at user trust, like user-config hooks and LSP
  servers, and should be granted only to trusted plugins. Plugin LSP `env`
  values are literal and may not contain `${credential:...}` references.

The manifest is hashed in canonical JSON form. New v2 fields are omitted from
the serialization when absent, so unchanged v1 manifest digests are stable.
The host also hashes the
entrypoint and a sorted tree of every regular file in the plugin directory
(path, length, contents). The tree is capped at 4,096 entries, 64 MiB total,
and 64 levels, and reparse points, non-UTF-8 paths, and non-regular files fail
closed. These digests bind helper files, not only the executable.

## Registry and lifecycle

The default registry directory is `~/.config/aox/plugins`; the record file is
`installed.json`. Mutations take an exclusive `installed.lock` and replace the
file atomically. A malformed or unsupported registry is an error, never an
empty wildcard.

| Operation | Effect |
|---|---|
| `install(manifest)` | Registers the canonical manifest path and digests; the plugin is disabled and has no grant. Reinstalling the same id with different content is a conflict. |
| `enable(id, grant)` | Re-hashes the source and requires the grant to be a subset of the manifest's declared surfaces and sandbox. |
| `disable(id)` | Clears the grant and stops future loads. A running process is not killed by the registry. |
| `uninstall(id)` | Requires the plugin to be disabled; removes the registry entry. The source directory is not deleted. |

`install` is install-by-reference: it does not copy or sign the source tree.
Every `load`/`enable`/startup re-hashes the source, so a changed manifest,
executable, helper file, or tree fails closed. A same-user process can race
between the digest check and `CreateProcess`; this is the same-user boundary,
not an isolation guarantee.

## Product surface

`aox-api` exposes `PluginView`, `PluginSurfaceView`, `PluginContributionView`,
and `McpServerView`. Plugin views are built by re-hashing each installed record
(`PluginRegistry::verify`), so digest failures appear per row instead of failing
the list. Views never carry environment values or entrypoint paths, and errors
are redacted and bounded.

The TUI `/plugin` panel lists plugins and MCP servers. Keys: Up/Down select,
`e` enable, `d` disable, `u` uninstall, `i` type a manifest path to install,
`r` refresh, Esc close. The grant editor uses `[`/`]` to move between tools,
resources, instructions, commands, skills, agents, hooks, LSP, prompt sections,
and the sandbox; Space toggles the focused surface (the sandbox cycles
read-only → workspace-write → off), and `g` applies the grant through
`enable_plugin_with_surfaces`, which still requires a subset of the manifest.
`e` grants every declared surface; an unsandboxed plugin needs the explicit
editor grant. An installed plugin stays disabled. The API also offers
default-registry helpers for the product binary and `_in` variants for tests
and embedders.

The TUI, ACP, and SDK startup path reads only enabled records and appends their
validated MCP configs plus granted commands/skills/agents/hooks/LSP/prompt
sections to the core settings. A registry or digest failure is logged and the
TUI starts without plugin configs; a plugin whose process starts but fails its
handshake is listed in the MCP diagnostics line. The `PluginHost` API remains
fail-closed and refuses to start if any requested plugin fails. Installation
and enablement are available through the Rust API and the TUI panels. The
`[plugins]` section selects a local or HTTPS marketplace index, Ed25519
signature verification (`trusted_keys`, `allowed_publishers`, `require_signature`),
strict mode, and the orphan version bound; `/discover` installs exact versions.
There is deliberately no `--plugin-install` flag, project-scoped enablement,
or model-facing install tool.

`PluginHost::start` starts trusted plugins through `McpManager`, injects
`AOX_PLUGIN_ID` and `AOX_PLUGIN_ROOT`, filters tools/resources/instructions by
the grant, and uses the same sandbox helper and no-fallback rules as MCP.

## Security properties

- A repository cannot install, enable, or grant a plugin; plugin state is
  user-level only. `aox-api` (`plugin_contrib::apply_scoped`) never loads
  `<workspace>/.aox/plugins/installed.json` even when `trust_project == true`
  (emitting a diagnostic notice if a project-scoped registry exists), and
  `.aox/config.toml` cannot set `plugins` security/trust keys
  (`market_index`, `market_strict`, `market_require_signature`,
  `market_allow_http`, `market_allow_private_urls`, `trusted_keys`,
  `allowed_publishers`).
- A plugin cannot expand its own capabilities: the grant is checked against the
  manifest, and the host exposes only granted surfaces.
- `read-only` is the default; a grant cannot be looser than the manifest, and
  `off` requires `allow_unsandboxed`.
- Sandboxed plugins must be absolute native `.exe` files; batch launchers,
  missing helpers, and cwd escapes fail closed with no unsandboxed fallback.
- Instructions and prompt sections are exposed only when the manifest and grant
  declare them; they are bounded, escaped, and framed as untrusted Plugin
  context, never a system prompt.
- Plugin-contributed hooks and LSP servers are code execution at user trust.
  They run unsandboxed like user-config hooks/LSP servers, so the grant is a
  capability decision. Plugin LSP env values are literal and cannot resolve
  credential references.
- Registry parsing is strict and fail-closed; duplicate or unknown fields are
  rejected by the manifest and grant deserializers.

## Divergences from the references

Claude Code plugins contribute commands, skills, agents, hooks, MCP servers, and
LSP; AOX consumes the same six data surfaces plus MCP tools/resources/
instructions, with plugin content below user/project precedence. Claude Code has
project/local scopes and managed policy; AOX is user-level only. DSH plugins run in-process under Cordis and can carry build
scripts; AOX rejects in-process execution and uses out-of-process JSON-RPC.

A local or HTTPS marketplace index with exact-version install, Ed25519
signature verification (`trusted_keys`, `allowed_publishers`,
`require_signature`), rollback, and orphan collection is implemented.
Automatic background updates and version-range resolution remain deferred
(DEFER-03), whereas Claude Code ships plugin marketplaces with an update flow
and DeepSeek Harness has `plugin-market` and `plugin-manager` packages with
install/update operations.

## Tests

`crates/aox-plugin/tests/plugin.rs` covers disabled install, digest and tree
tampering, enabled-state lifecycle, grant subset and unsandboxed
acknowledgement, manifest/path rejection, strict registry failure, filtered
host tools, injected identity, v2 API negotiation, contribution refs and
prompt bounds, grant-filtered contributions, skill/body checks, and
contribution tampering. `tests/corpus/p8-05b-v1.json` is a versioned
offline manifest corpus. The `aox-plugin-fixture` binary is test-only.

## Residual risks

- The registry is same-user state. A process with the user's file permissions
  can replace the source tree and race startup; digest checks detect drift but
  are not a same-user boundary.
- Detached Ed25519 manifest signatures (`publisher_key`, `signature`) prove
  publisher authenticity when paired with `trusted_keys` / `allowed_publishers`;
  SHA-256 tree digests continue to bind entrypoint and asset contents.
- Direct `install` remains install-by-reference and leaves the source directory
  mutable. The L4 market path copies each version into a registry-owned
  package directory and verifies declared digests before replacing the active
  entry; direct installs do not get that quarantine copy.
- A plugin is trusted code once started. The MCP sandbox confines writes only;
  reads, network, and same-user IPC remain available. A plugin can also read
  the workspace and its own manifest env values.
- A registry edit while a session is running affects the next startup, not the
  already-running process. Disable does not kill a live plugin.
- There is no per-workspace grant. The market path provides digest-bound and
  signature-verified installs, updates, and rollback, and the TUI `/plugin`
  panel exposes a per-surface grant editor (`e` grants all declared surfaces;
  unsandboxed plugins still require explicit acknowledgement).
