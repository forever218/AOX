# Internal Security Review — 2026-11-26

Scope: P7 Windows build of AOX (P0–P5 implemented, P6 skipped). The review
covered workspace trust, project configuration, approvals, session-rule replay,
subagent notifications, path and shell policy, the Windows restricted-token
helper, sandbox result classification, and shell environment handling.

Method: two read-only adversarial audits of the relevant crate sources,
followed by maintainer verification of every reported item against the actual
call path. Findings are listed with their disposition. This is an internal
review; an independent external audit has not been completed (P7-05 remains
open).

## Fixed

- **Project config was applied before workspace trust.** The TUI loaded
  `.aox/config.toml` and copied its permission mode, allow/deny rules, provider,
  base URL, and key environment variable before the trust prompt. An untrusted
  repository could request bypass permissions or redirect provider credentials.
  The TUI now loads project config only when the workspace is trusted, including
  when trust is granted interactively; the trust text names `.aox/config.toml`.
  Untrusted runs use only user/flag/environment configuration.
- **Persisted `AllowedAlways` rules were replayed from untrusted logs.**
  Opening a session installed every historical session rule before any trust
  check, and a session header controls the workspace used by the core. Session
  rules are now replayed only when the session workspace is trusted and either
  the launch workspace is trusted or the store is outside the launch workspace.
  Direct `open_jsonl` callers remain trusted API users. A unit test covers the
  replay decision matrix.
- **An always-allow rule became active before its audit event was durable.**
  The agent added the policy rule first and appended `ApprovalDecided` second.
  If the append failed, the unlogged rule could remain active. The decision
  event is now appended first; the in-memory rule is installed only after the
  append succeeds.
- **Subagent results entered the parent as unframed user content.** Background
  results are now wrapped in `<task-notification>` markers and pass the secret
  redaction backstop before entering the parent log. The existing Plugin source
  remains for audit and view provenance.
- **The sandbox helper could run a workspace-planted `powershell.exe`.** The
  helper called `CreateProcessAsUserW` with a null application name and
  `powershell.exe` as the first argument while the current directory was the
  workspace, so the executable search could prefer a repository file. The
  helper now resolves `%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe`
  through `GetSystemDirectoryW`, passes it as `lpApplicationName`, accepts only
  `powershell.exe`, and sets `NoDefaultCurrentDirectoryInExePath=1` for the
  child environment.
- **Single-quote shell forms evaded shell rules.** The tokenizer treated `'` as
  a literal on Windows while PowerShell treats it as quoting, so a deny rule
  such as `shell(git push:*)` did not match `g'it' push`. Single quotes are now
  quoted on every platform; the deny/ask candidate set joins the resulting
  words, and regression tests cover `g'it' push` and `g"it" push`.
- **`git` was auto-approved as read-only.** Repository `.git/config` and
  attributes can execute external diff, textconv, pager, or fsmonitor
  programs. `git` was removed from the read-only allowlist; git commands now
  require approval.
- **Sandbox denial markers were ignored on exit code 0.** Classification
  returned Allowed before inspecting stderr. Denial and runner-failure markers
  are now checked first, so a command that swallows an access denial cannot be
  reported as allowed. Localized OS errors remain a residual limitation.
- **Shell children inherited the full user environment.** The shell tool
  removed a small secret denylist but passed everything else. The child now
  receives an allowlist of system, path, temp, and profile variables; API keys,
  tokens, database URLs, Docker auth, SSH agents, and similar variables are not
  forwarded.

## Verified not exploitable

- **Path-field mismatch between policy and `list_dir`/`grep`.** The report
  claimed a request could carry both `path` and `file_path`, with policy
  checking one and the tool executing the other. Both tool schemas set
  `additionalProperties: false`, and the agent validates arguments against the
  tool schema before policy evaluation. A request with a second path field is
  rejected with `INVALID_ARGUMENTS`. A regression test now covers both tools.

## Accepted residual risks

- **Single-keystroke approval.** The modal accepts `y`/`a` immediately; the
  reference 750 ms typing-idle gate is intentionally omitted (D-14). A key
  already in flight when the modal appears can approve an action. Always-allow
  is the highest-impact case; a future revision should restore an arming delay
  or require selection plus Enter.
- **Workspace-local session stores.** Session logs remain under the launch
  workspace by default. Resuming a log from an untrusted workspace can still
  present attacker-authored user and Plugin context messages to the model.
  Policy rules from that log are no longer replayed, and project config is not
  loaded, but the conversation content is inherently untrusted input.
- **Heuristic shell parsing.** The policy uses a tokenizer, not a PowerShell
  grammar. Backtick escapes, aliases, encoded commands, and other PowerShell
  constructs remain outside its model; deny/ask rules can miss such forms.
  Bypass mode still skips ordinary safety asks, so deny-rule fidelity matters.
- **Approved `git` commands can run repository helpers.** Git is no longer
  auto-approved, but a user who approves `git diff` in a hostile repository can
  still trigger configured external diff or textconv programs.
- **Windows sandbox is partial.** Reads and network are not confined; the
  workspace ACL grant is standing; localized access-denied messages are not
  recognized by the English signature list. The helper's write boundary and
  process-tree ownership were reviewed here; a later audit found protected-path
  delete and outside-delete routes, fixed on 2026-11-29 in
  [security-review-2026-11-29-sandbox.md](security-review-2026-11-29-sandbox.md).
- **Instruction display paths are not escaped.** Control characters in Unix
  file names could affect the instruction header; not reachable on the Windows
  target.

The local gates (`fmt`, clippy with warnings denied, workspace tests, rustdoc,
benchmark regression check) are the regression boundary. External review is
still required before claiming an audited security posture.
