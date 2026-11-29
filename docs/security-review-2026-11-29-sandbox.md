# Internal Sandbox Security Review 2026-11-29

Scope: the Windows restricted-token helper (`crates/aox-sandbox-win`), its
ACLs, token construction, and the sandbox regression suite. Reviewer: an
independent read-only audit agent; this is **not** the external audit required
by F6-07.

## Findings and disposition

| # | Severity | Finding | Disposition |
|---|---|---|---|
| 1 | High | The `.aox`/`.git` deny ACE used only `FILE_GENERIC_WRITE`; the inherited grant included `DELETE` and `FILE_DELETE_CHILD`, so a sandboxed child could delete or rename the control directories and their contents. | Fixed: the deny mask is `FILE_GENERIC_WRITE | DELETE | FILE_DELETE_CHILD`; regression tests delete/rename `.aox`, `.aox/sessions/*`, and `.git/*` and require failure. |
| 2 | High | No Low mandatory label or Low token integrity, so a delete authorized by a parent directory's `FILE_DELETE_CHILD` right was not blocked outside the granted roots. | Fixed: granted roots receive a Low no-write-up label; a probe restricted token is lowered to Low and must open the workspace before the real token is lowered. If the probe fails (for example a Low-blocking parent), the real token stays at medium integrity and the write restriction plus protected-path denies still apply. Tests cover outside-file deletes in read-only and workspace-write modes and cross-root deletes/renames. |
| 3 | Medium | Documentation claimed the Low label was unavailable to a standard user and that the write boundary had no escape. | Fixed: D-20 and the 2026-11-26 review now describe the Low label, the probe/fallback, and the delete routes that were found and closed. |

## Remaining limits

The sandbox runs as the same user, so a workspace ACL that grants the user
delete still lets the child exercise that right; the protected-path deny closes
the capability-SID path, not the user's own path. Reads, network, and same-user
IPC remain unconfined. A workspace below a parent
that blocks low-integrity traversal runs the child at medium integrity; the
outside-delete hardening then depends on the write-restricted token rather than
mandatory policy. The workspace ACL grant remains standing after the helper
exits. External human review is still required before claiming an audited
security posture.
