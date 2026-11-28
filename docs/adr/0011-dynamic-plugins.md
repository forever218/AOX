# ADR-011: Dynamic plugins use out-of-process JSON-RPC

## Status

Accepted for P8 (2026-11-27). This chooses exactly one mechanism, as required by
ADR-005 and decision D4.

## Context

Claude Code and DeepSeek Harness take different extension routes, but neither
supplies a WASM plugin path:

- Claude Code plugins contribute commands, skills, agents, hooks, and MCP
  servers. Its plugin loader treats the plugin manifest as data and does not
  import or evaluate plugin JavaScript in the process. Code execution happens in
  spawned shells, MCP servers, and language servers.
- DeepSeek Harness uses Cordis plugins that run as trusted in-process
  TypeScript. Its own documentation says `node:vm` is not a containment
  boundary, and its bundles run outside the workspace sandbox.
- AOX already forbids runtime configuration evaluation (ADR-009) and requires
  every replaceable capability to go through a service-definition trait
  (ADR-005).

AOX needs third-party tools and context without making the Rust core load
untrusted native code or grow a second in-process runtime.

## Decision

Dynamic AOX plugins are separate processes that speak a line-delimited
JSON-RPC protocol over stdin/stdout. The manifest is data; the plugin process is
the code. The first implementation of this mechanism is the MCP stdio client in
`crates/aox-mcp`, which exposes tools and resources through the normal tool
pipeline. P8-05b adds the versioned `plugin.json` manifest and registry in
`crates/aox-plugin`; it reuses the same transport and supervisor rather than
creating a second execution path.

WASM is rejected for P8.

## Why

- **Process isolation.** A plugin cannot corrupt the core address space, and a
  crash is contained. The Windows restricted-token/Job Object machinery already
  operates on processes.
- **Language freedom.** A plugin can be Rust, Python, Node, or a shell script.
  The protocol, not an ABI, is the contract.
- **Protocol reuse.** MCP, ACP, the SDK adapter, and remote transports are all
  JSON-RPC families. One framing/supervision layer serves P8-01, P8-03, and
  P8-04.
- **No new runtime.** WASM would add a runtime, a host ABI for tools, files, and
  UI, and another size budget while still needing process isolation for network
  and subprocess effects.
- **Reviewability.** Manifests and JSON-RPC messages are data; policy, limits,
  and redaction stay in the core.

## Consequences

- Plugins have IPC latency and explicit lifecycle management: spawn, handshake,
  timeout, cancel, stdout purity, stderr capture, and process-tree shutdown.
- A plugin process is trusted code once started. It must be installed and
  configured explicitly; repository configuration is read only after workspace
  trust, and a plugin cannot approve itself.
- The implemented surface exposes tools, resources, and framed instructions,
  not UI panels, commands, or hooks. Those remain outside the versioned
  manifest and capability negotiation in this slice.
- Plugin distribution is local configuration in P8. Claude Code ships plugin
  marketplaces and an update flow, and DeepSeek Harness has `plugin-market` and
  `plugin-manager` packages with install/update operations. AOX deliberately
  defers marketplace, signature, update, and rollback support (DEFER-03); they
  are in the fusion target, not absent from the references.
- A plugin's environment is an allowlist plus explicit values; it does not
  inherit the caller's secrets.

## Prototype

`crates/aox-mcp` is the prototype of the chosen mechanism:

- stdio transport with newline JSON-RPC, `initialize`, tools, resources, and
  prompts;
- a supervised runtime thread and per-server status;
- namespaced tools in the normal policy pipeline;
- per-call timeouts, cancellation, response limits, and Windows process-tree
  termination.

`crates/aox-acp` and `crates/aox-sdk` reuse the same newline JSON-RPC framing
and configuration loader through `crates/aox-adapter`. The adapter surface is
automation-only: ACP v1 and the DSH-shaped SDK subset, not the plugin manifest.
`crates/aox-plugin` adds the general manifest, install registry, capability
grants, and digest checks on top of the MCP supervisor; install is API-only and
`aox-api` turns enabled records into ordinary MCP configs for every frontend.
Remote transport
remains a follow-up P8 slice, not a change of mechanism. The restricted-token
MCP stdio mode is implemented as an opt-in child of the same JSON-RPC
mechanism.

## Rejected alternatives

- **WASM/WASI.** Host ABI and UI integration cost; cannot host MCP servers;
  adds a runtime and a large dependency surface.
- **In-process native dynamic libraries.** Rust ABI instability, unsafe loading,
  and no crash or permission boundary.
- **`node:vm` or an embedded JavaScript runtime.** Neither is a security
  boundary, and both add a second runtime to a Rust product with no Node
  dependency.
