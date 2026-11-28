# ADR-004: Deny-first policy and closed approval

## Decision

Permission rules use deny > ask > allow. Approval outcomes are closed:
`allowed_once`, `rejected`, `cancelled`, or `unavailable`. Only
`allowed_once` grants execution.

## Consequences

Unknown outcomes and policy failures deny. Bypass mode still runs safety
checks; it only changes which approval prompts are required.

## Rejected

Open-ended approval answers and implicit allow on unavailable providers.
