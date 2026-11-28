# ADR-001: Session log is the only source of truth

## Decision

The append-only `SessionEvent` log is authoritative. Model-visible history is
derived with `derive_messages()`. No mutable message list is a second source of
truth.

## Consequences

Replay, audit, fork, resume, and compaction are log operations. Projections may
cache derived state but never replace the log.

## Rejected

A primary `Vec<Message>` with a separate persistence copy.
