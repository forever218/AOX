# ADR-013: Product non-goals for the TUI surface

Date: 2026-12-02. Status: accepted.

## Context

The CC reference exposes output styles, voice input, IDE integration, Teams
pane backends, remote sessions, and a web surface. The DSH reference composes
capabilities through an in-process plugin runtime. AOX targets CC-grade
capability with as much DSH-style freedom as its architecture allows, but it
does not need to reproduce every surface.

## Decision

The following remain explicit non-goals for the v1/v2 product. Reopening any
of them requires a new ADR with an owner, a security model, and an acceptance
test.

- **Output styles and voice input.** The TUI has one prompt policy and text
  input; styles would fork the prompt contract, and voice needs a hosted
  transcription dependency.
- **A native IDE extension.** IDE integration is served through the SDK/ACP
  transports and MCP, not through an editor-specific extension maintained in
  this repository.
- **Remote session relay and a hosted control plane.** Sessions stay on the
  local machine. ACP and the SDK expose local automation; there is no relay,
  remote shell, or cloud session store.
- **Additional Teams pane backends.** AOX renders one local TUI. tmux and
  iTerm2 backends are not implemented; the single-backend limit is documented
  in `docs/cross-platform.md` and the TUI help.
- **An in-process plugin runtime.** ADR-011 stands: dynamic plugins are
  out-of-process JSON-RPC. There is no WASM host, HMR, or `vm`-style isolation.
- **A web frontend in this repository.** `aox-ui` defines the headless surface
  contract consumed by the TUI and the `aox-gui` skeleton; a web client is a
  host outside this product surface unless a future ADR reopens it.
- **MCP server mode and legacy HTTP+SSE.** AOX is an MCP client: stdio,
  Streamable HTTP, and WebSocket transports are supported, and it answers
  `sampling/createMessage` and `roots/list`. Exposing AOX's tools as an MCP
  server, or maintaining the superseded HTTP+SSE client transport, is not part
  of this product.

Capabilities that remain open in the optimization plan (web tools, notebook
input, native provider auth, plugin signing) are not closed by this ADR; they
are implementation work, not surface decisions.

## Consequences

- No output-style, voice, IDE, tmux, iTerm2, remote-relay, or web-surface code
  is expected from the current roadmap.
- Automation users use the SDK/ACP adapters; MCP and plugins remain the
  extension surfaces.
- A future request for one of these surfaces starts with an ADR and an
  explicit security review rather than an incremental feature branch.
