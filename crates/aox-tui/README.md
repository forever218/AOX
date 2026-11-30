# aox-tui

Ratatui TUI and the `aox` binary. It loads user/project/flag/environment/
launch configuration, opens or resumes a JSONL session, and renders a virtual
transcript with tool/diff cards, approval and question modals, a scrollable
Markdown plan review, a goal status line and `/goal` command, a Ctrl+B
background-job roster, an F7 schedule roster, a multiline composer, the
session picker, a command palette, settings/diagnostics, and crash-recovery
reports. Composer `@path` tokens are stored as content-addressed image or file
references; no inline image bytes or local paths enter the session log. F1 help, F2 sessions, F3 diagnostics, F4 settings, and Ctrl+K commands
are the primary surfaces; Alt+Enter/Ctrl+J insert newlines in the composer. The
shell execution path still fails closed until an OS sandbox backend lands.
