# aox-plugin

Data-only plugin manifests, a digest-bound install registry, capability grants,
and an MCP-backed host for AOX. This is the P8-05b library surface; it adds no
product CLI subcommands, no `[plugins]` config section, and no hooks, skills, or
in-process code loading.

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

- `id` is `[a-z0-9_-]{1,64}`, with no `__` and no leading/trailing `_`.
- `version` is strict semver.
- `entrypoint` is relative, traversal-free, and a native `.exe` on Windows.
- Unknown fields, extra capabilities, oversized manifests, reparse points, and
  non-native entrypoints fail closed.
- `capabilities` defaults to false; a plugin must declare at least one surface.
  `prompts` is accepted as a legacy alias for `instructions`.
- `sandbox` defaults to `read-only`. `workspace-write` and `off` require an
  explicit grant, and `off` also requires `allow_unsandboxed`.

The host hashes the canonical manifest, the entrypoint, and a sorted tree of
regular files (path, length, contents). The tree is limited to 4,096 entries,
64 MiB, and 64 levels.

## Registry and lifecycle

`PluginRegistry` uses `installed.json` under `~/.config/aox/plugins` by default.
Installation records a canonical source path and is disabled by default.
`enable` requires a `PluginGrant` no broader than the manifest; `disable` clears
the grant; `uninstall` requires the plugin to be disabled. Mutations use an
exclusive lock and atomic replacement; malformed registry JSON is an error, not
an empty wildcard.

Install is by reference. Every load re-hashes the source, so a changed
manifest, executable, helper file, or tree fails closed. The source is not
copied, signed, or quarantined; a same-user process can race the digest check
and process creation.

`server_configs()` returns enabled plugins as ordinary `aox-mcp` server configs;
the TUI uses it at startup. A registry/digest failure is logged and plugin
configs are skipped; a process that starts but fails its handshake is shown in
MCP status. `PluginHost::start` is the stricter embedding API and fails closed
if any requested plugin cannot start.

## Host

`PluginHost::start` starts trusted plugins through `McpManager`, injects
`AOX_PLUGIN_ID` and `AOX_PLUGIN_ROOT`, filters tools/resources/instructions by
the grant, and uses the same sandbox helper and no-fallback rules as MCP.
Plugin tools enter the normal deny-first policy pipeline as
`mcp__<plugin-id>__<tool>`.

## Tests

`tests/plugin.rs` covers disabled install, digest and tree tampering, lifecycle,
grant narrowing, unsandboxed acknowledgement, manifest/path rejection, strict
registry failure, filtered host tools, and injected identity.
`tests/corpus/p8-05b-v1.json` is a versioned manifest corpus. The
`aox-plugin-fixture` binary is test-only.

## Limits

There is no TUI install/enable dialog, marketplace, signature, publisher trust,
update/rollback, project-scoped grant, or CPU/network confinement. The MCP
sandbox is write confinement only. See `docs/p8-plugin-host.md`.
