use serde::Serialize;

use crate::state::canonical_project;

#[derive(Clone, Debug, Serialize)]
pub struct SkillView {
    pub name: String,
    pub description: String,
    pub path: String,
    pub model_invocable: bool,
    pub user_invocable: bool,
    pub allowed_tools: Vec<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CommandView {
    pub name: String,
    pub description: String,
    pub aliases: Vec<String>,
    pub hint: Option<String>,
    pub kind: String,
}

/// Lists discovered skills. Project skills require a trusted workspace.
#[tauri::command(rename_all = "snake_case")]
pub fn skills_list(project: String, _trusted: bool) -> Result<Vec<SkillView>, String> {
    let project = canonical_project(&project)?;
    let trusted = aox_api::default_trust_store().is_some_and(|store| store.is_trusted(&project));
    let registry = aox_skills::SkillRegistry::discover(&project, trusted);
    Ok(registry
        .known_skills()
        .into_iter()
        .map(|skill| {
            let model_invocable = skill.model_invocable();
            SkillView {
                name: skill.name,
                description: skill.description,
                path: skill.path.display().to_string(),
                model_invocable,
                user_invocable: skill.user_invocable,
                allowed_tools: skill.allowed_tools,
                model: skill.model,
                effort: skill.effort,
            }
        })
        .collect())
}

/// Lists built-in, user, project, and skill-backed slash commands. Project
/// command files are only loaded for a trusted workspace.
#[tauri::command(rename_all = "snake_case")]
pub fn commands_list(project: String, _trusted: bool) -> Result<Vec<CommandView>, String> {
    let project = canonical_project(&project)?;
    let trusted = aox_api::default_trust_store().is_some_and(|store| store.is_trusted(&project));
    let skill_roots = aox_api::plugin_skill_roots();
    let registry = aox_commands::CommandRegistry::discover_with_contributions(
        &project,
        trusted,
        &[],
        &skill_roots,
    );
    Ok(registry
        .commands()
        .iter()
        .map(|command| CommandView {
            name: command.name.clone(),
            description: command.description.clone(),
            aliases: command.aliases.clone(),
            hint: command.hint().map(ToString::to_string),
            kind: command_kind(&command.action).to_string(),
        })
        .collect())
}

fn command_kind(action: &aox_commands::CommandAction) -> &'static str {
    match action {
        aox_commands::CommandAction::Prompt(_) => "prompt",
        aox_commands::CommandAction::Panel(_) => "panel",
        aox_commands::CommandAction::Local(local) => match local {
            aox_commands::LocalCommand::Builtin(_) => "builtin",
            aox_commands::LocalCommand::Skill { .. } => "skill",
            aox_commands::LocalCommand::McpPrompt { .. } => "mcp",
        },
    }
}
