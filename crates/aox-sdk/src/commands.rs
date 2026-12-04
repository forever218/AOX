//! Native command catalog exposure for SDK clients.

use aox_commands::{Builtin, CommandAction, CommandSpec, LocalCommand};
use serde_json::{json, Value};

/// Commands whose actions the SDK can execute without a host UI.
pub(crate) fn sdk_command(command: &CommandSpec) -> bool {
    if command.hidden {
        return false;
    }
    match &command.action {
        CommandAction::Prompt(_) => true,
        CommandAction::Local(LocalCommand::Skill { .. }) => true,
        CommandAction::Local(LocalCommand::McpPrompt { .. }) => true,
        CommandAction::Local(LocalCommand::Builtin(builtin)) => matches!(
            builtin,
            Builtin::Plan | Builtin::Goal | Builtin::Compact | Builtin::Rewind | Builtin::Cancel
        ),
        CommandAction::Panel(_) => false,
    }
}

pub(crate) fn describe(command: &CommandSpec) -> Value {
    let kind = match &command.action {
        CommandAction::Prompt(_) => "prompt",
        CommandAction::Local(LocalCommand::Skill { .. }) => "skill",
        CommandAction::Local(LocalCommand::McpPrompt { .. }) => "mcp_prompt",
        CommandAction::Local(LocalCommand::Builtin(_)) => "native",
        CommandAction::Panel(_) => "panel",
    };
    json!({
        "name": command.name,
        "description": command.description,
        "aliases": command.aliases,
        "kind": kind,
        "argumentHint": command.hint(),
        "idleOnly": command.availability == aox_commands::Availability::Idle,
    })
}
