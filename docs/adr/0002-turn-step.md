# ADR-002: Turn and step state machine

## Decision

A turn contains zero or more steps. A step is one model request plus its tool
batch. `TurnEndReason` and step outcomes are explicit closed enums.

## Consequences

Cancellation and retry have durable boundaries. A turn can end as completed,
interrupted, aborted, blocked, errored, max-tokens, max-turns, or forked.

## Rejected

A flat `while tool_calls` loop with implicit state.
