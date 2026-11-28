# ADR-009: No runtime configuration code

## Decision

Configuration is typed data. The only interpolation is `${ENV}`.

## Consequences

No JavaScript, scripts, or expressions are evaluated from config or plugin
manifests. Manifests are data.

## Rejected

Configuration files that execute code to derive values.
