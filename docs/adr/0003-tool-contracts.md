# ADR-003: Split tool contracts

## Decision

Tools are split into `ToolSpec` (model-visible schema), `ToolRuntime`
(execution), `ToolPolicy` (permission self-check), and `ToolPresenter`
(UI-neutral cards).

## Consequences

Model schemas never leak execution details. Frontends render presenter output
and do not import tool internals.

## Rejected

One large tool object that owns schema, execution, and rendering.
