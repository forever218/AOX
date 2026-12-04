//! Ordered profile capability composition over the assembled settings.

use std::collections::BTreeSet;

use aox_config::ProfileCapabilities;
use aox_hooks::HookConfig;
use aox_lsp::LspServerConfig;
use aox_mcp::ServerConfig;

use crate::plugin_contrib::{self, PluginContribution};
use crate::{CoreError, CoreSettings, ProfileSelection};

pub(crate) struct ResolvedCapabilities {
    pub contributions: Vec<PluginContribution>,
    pub mcp_servers: Vec<ServerConfig>,
    pub hooks: Vec<HookConfig>,
    pub lsp_servers: Vec<LspServerConfig>,
    pub selection: ProfileSelection,
}

pub(crate) fn resolve(
    settings: &CoreSettings,
    capabilities: &ProfileCapabilities,
) -> Result<ResolvedCapabilities, CoreError> {
    let all_plugin_mcp = settings
        .plugin_contributions
        .iter()
        .flat_map(|plugin| plugin.mcp_servers.iter().map(|server| server.name.clone()))
        .collect::<BTreeSet<_>>();
    let all_plugin_lsp = settings
        .plugin_contributions
        .iter()
        .flat_map(|plugin| plugin.lsp.iter().map(|server| server.name.clone()))
        .collect::<BTreeSet<_>>();
    let contributions = select_plugins(settings, capabilities.plugins.as_deref())?;

    let config_mcp = settings
        .mcp_servers
        .iter()
        .filter(|server| !all_plugin_mcp.contains(&server.name))
        .cloned()
        .collect::<Vec<_>>();
    let selected_mcp = contributions
        .iter()
        .flat_map(|plugin| plugin.mcp_servers.iter().cloned())
        .collect::<Vec<_>>();
    let mcp_servers = match capabilities.mcp_servers.as_deref() {
        None => config_mcp
            .iter()
            .cloned()
            .chain(selected_mcp.iter().cloned())
            .collect(),
        Some(wanted) => select_by_name(wanted, &config_mcp, &selected_mcp, "MCP server")?,
    };

    let config_lsp = settings
        .lsp_servers
        .iter()
        .filter(|server| !all_plugin_lsp.contains(&server.name))
        .cloned()
        .collect::<Vec<_>>();
    let selected_lsp = contributions
        .iter()
        .flat_map(|plugin| plugin.lsp.iter().cloned())
        .collect::<Vec<_>>();
    let lsp_servers = config_lsp
        .iter()
        .cloned()
        .chain(selected_lsp.iter().cloned())
        .collect();

    let config_hooks = settings
        .hooks
        .iter()
        .filter(|hook| {
            hook.id
                .as_deref()
                .is_none_or(|id| !id.starts_with("plugin:"))
        })
        .cloned()
        .collect::<Vec<_>>();
    let plugin_hooks = contributions
        .iter()
        .flat_map(|plugin| plugin.hooks.iter().cloned())
        .collect::<Vec<_>>();
    let hooks = match capabilities.hooks.as_deref() {
        None => config_hooks
            .iter()
            .cloned()
            .chain(plugin_hooks.iter().cloned())
            .collect(),
        Some(wanted) => select_hooks(wanted, &config_hooks, &plugin_hooks)?,
    };

    if let Some(selection) = &capabilities.skills {
        let roots = contributions
            .iter()
            .flat_map(|plugin| plugin.skill_roots.iter().cloned())
            .collect::<Vec<_>>();
        aox_skills::SkillRegistry::discover_selected(
            &settings.workspace,
            settings.trust_project,
            &roots,
            Some(selection),
        )
        .map_err(CoreError::Config)?;
    }
    if let Some(selection) = &capabilities.agents {
        let files = contributions
            .iter()
            .flat_map(|plugin| plugin.agent_files.iter().cloned())
            .collect::<Vec<_>>();
        aox_subagent::AgentCatalog::discover_selected(
            &settings.workspace,
            settings.trust_project,
            &files,
            Some(selection),
        )
        .map_err(CoreError::Config)?;
    }

    Ok(ResolvedCapabilities {
        contributions,
        mcp_servers,
        hooks,
        lsp_servers,
        selection: ProfileSelection {
            plugins: capabilities.plugins.clone(),
            mcp_servers: capabilities.mcp_servers.clone(),
            hooks: capabilities.hooks.clone(),
            skills: capabilities.skills.clone(),
            agents: capabilities.agents.clone(),
        },
    })
}

pub(crate) fn apply(settings: &mut CoreSettings, resolved: ResolvedCapabilities) {
    settings.mcp_servers = resolved.mcp_servers;
    settings.hooks = resolved.hooks;
    settings.lsp_servers = resolved.lsp_servers;
    settings.profile_selection = resolved.selection;
    plugin_contrib::apply_flattened(settings, &resolved.contributions);
}

fn select_plugins(
    settings: &CoreSettings,
    wanted: Option<&[String]>,
) -> Result<Vec<PluginContribution>, CoreError> {
    let Some(wanted) = wanted else {
        return Ok(settings.plugin_contributions.clone());
    };
    let mut selected = Vec::with_capacity(wanted.len());
    for id in wanted {
        if let Some(plugin) = settings
            .plugin_contributions
            .iter()
            .find(|plugin| plugin.plugin_id == *id)
        {
            selected.push(plugin.clone());
            continue;
        }
        if let Some(state) = settings.plugin_states.iter().find(|state| state.id == *id) {
            if !state.enabled {
                return Err(CoreError::Config(format!(
                    "profile selects disabled plugin: {id}"
                )));
            }
            if !state.loaded {
                return Err(CoreError::Config(format!(
                    "profile selects plugin {id}, which failed to load: {}",
                    state.error.as_deref().unwrap_or("unknown load failure")
                )));
            }
        }
        return Err(CoreError::Config(format!(
            "profile selects unknown plugin: {id}"
        )));
    }
    Ok(selected)
}

fn select_by_name<T>(
    wanted: &[String],
    config_items: &[T],
    plugin_items: &[T],
    kind: &str,
) -> Result<Vec<T>, CoreError>
where
    T: Clone + HasName,
{
    let mut selected = Vec::with_capacity(wanted.len());
    for name in wanted {
        let matches = config_items
            .iter()
            .chain(plugin_items)
            .filter(|item| item.name() == name)
            .cloned()
            .collect::<Vec<_>>();
        match matches.len() {
            0 => {
                return Err(CoreError::Config(format!(
                    "profile selects unknown {kind}: {name}"
                )))
            }
            1 => selected.push(matches.into_iter().next().expect("one match")),
            _ => {
                return Err(CoreError::Config(format!(
                    "profile {kind} selection is ambiguous: {name}"
                )))
            }
        }
    }
    Ok(selected)
}

fn select_hooks(
    wanted: &[String],
    config_hooks: &[HookConfig],
    plugin_hooks: &[HookConfig],
) -> Result<Vec<HookConfig>, CoreError> {
    let mut selected = Vec::with_capacity(wanted.len());
    for id in wanted {
        let (candidates, kind) = if id.starts_with("plugin:") {
            (plugin_hooks, "plugin hook")
        } else {
            (config_hooks, "config hook")
        };
        let matches = candidates
            .iter()
            .filter(|hook| hook.id.as_deref() == Some(id.as_str()))
            .cloned()
            .collect::<Vec<_>>();
        match matches.len() {
            0 => {
                return Err(CoreError::Config(format!(
                    "profile selects unknown {kind}: {id}"
                )))
            }
            1 => selected.push(matches.into_iter().next().expect("one match")),
            _ => {
                return Err(CoreError::Config(format!(
                    "profile hook selection is ambiguous: {id}"
                )))
            }
        }
    }
    Ok(selected)
}

trait HasName {
    fn name(&self) -> &str;
}

impl HasName for ServerConfig {
    fn name(&self) -> &str {
        &self.name
    }
}

impl HasName for LspServerConfig {
    fn name(&self) -> &str {
        &self.name
    }
}
