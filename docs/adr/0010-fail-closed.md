# ADR-010: Fail closed by default

## Decision

Tools default to non-concurrent, non-read-only, and approval-required.
Unavailable sandbox or approval denies. Unknown required events refuse the log.
Provider errors are classified rather than guessed.

## Consequences

Every permissive behavior is an explicit opt-in. Security fixtures cover deny,
ask, bypass, symlink, UNC, device paths, and shell bypasses.

## Rejected

Permissive defaults that rely on callers to opt out.
