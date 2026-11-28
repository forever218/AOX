# ADR-005: Capability seams via traits

## Decision

Replaceable capabilities use a definition trait plus providers: LLM,
filesystem, shell, sandbox, approval, compaction, subagent, memory, and
presenter.

## Consequences

v1 providers are compile-time choices. Dynamic providers use only the mechanism
chosen by the post-v1 plugin ADR. Consumers depend on traits, not concrete
providers.

## Rejected

Concrete provider calls scattered through the agent loop.
