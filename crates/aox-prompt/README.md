# aox-prompt

Prompt sections and assembly

`ContextSource` supplies host-owned items such as project instructions, skills,
and MCP instructions. `render_context_snapshot` joins provider facts and source
items into one framed meta message, or into a delta of new, changed, and removed
items, under a per-item and total byte budget.
