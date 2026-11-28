# Cross-Platform Design Contract

Date: 2026-11-28. Scope: the seams that must stay platform-neutral for a future
Unix backend. V1 ships Windows only.

## Current platform boundaries

| Concern | Seam | Windows v1 |
|---|---|---|
| Shell | `aox_tools_builtin::ShellTool` + `SandboxProvider` | PowerShell through `aox-sandbox-win`; fail closed when the helper is missing |
| Sandbox | `aox_sandbox::SandboxProvider` | restricted token + Job Object; write confinement only |
| Process tree | sandbox helper / MCP `taskkill /T /F` | whole-tree kill |
| Paths | `PolicyEngine`/`PathPolicy` and `aox_memory`/`aox_plugin` helpers | drive letters, `\\?\` canonicalization, case-insensitive comparison, ADS/device-name rejection |
| Terminal | `ratatui`/`crossterm`, notification escapes | BEL/OSC/title; no ConPTY dependency |
| Line endings | session JSONL and tool text | readers accept CRLF; writers use `\n` |
| Packaging | `aox-sandbox-win.exe` beside `aox.exe` | native `.exe` entrypoints required for plugins |

Every other crate is platform-neutral: policy decisions, tool schemas, session
events, compaction, subagents, team board, LSP/MCP framing, adapters, and the
SDK/ACP transports contain no Windows API calls.

## Adding a Unix backend

1. Implement `SandboxProvider` with an OS sandbox (seatbelt/bubblewrap). It
   must return a policy that reports its real enforcement level; an unavailable
   sandbox keeps failing closed.
2. Add a shell dialect to `ShellTool` (POSIX `sh`), reusing the same
   `ShellPolicy` parsing and approval rules.
3. Implement process-tree termination without `taskkill`; MCP already isolates
   it in the transport.
4. Keep path comparison case-sensitive on Unix; do not change `PolicyEngine`
   callers or rule syntax.
5. Packaging must resolve the sandbox helper from the executable directory and
   keep the same fail-closed behavior.

## Constraints

- No platform-specific type may appear in `aox-types`, `aox-tools`,
  `aox-session`, `aox-agent`, `aox-policy`, `aox-api`, or the ACP/SDK wire
  formats.
- A Unix backend may change process and sandbox mechanics, never policy
  semantics, tool schemas, session events, or approval ordering.
- The TUI remains the product surface; no CLI/headless mode is implied by a new
  backend.

F6-09 is a design contract only. Implementation of a Unix sandbox, shell, and
packaging remains open (see the task list).
