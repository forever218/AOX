//! Loads granted plugin contributions into runtime-ready values.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use aox_plugin::{PluginPromptSection, PluginRegistry};
use serde_json::Value;

/// One enabled plugin's granted contributions, attributed to its stable id.
#[derive(Clone, Debug, Default)]
pub struct PluginContribution {
    pub plugin_id: String,
    pub mcp_servers: Vec<aox_mcp::ServerConfig>,
    pub hooks: Vec<aox_hooks::HookConfig>,
    pub lsp: Vec<aox_lsp::LspServerConfig>,
    pub skill_roots: Vec<PathBuf>,
    pub agent_files: Vec<PathBuf>,
    pub command_files: Vec<PathBuf>,
    pub prompt_sections: Vec<aox_plugin::PluginPromptSection>,
}

#[derive(Clone, Debug)]
pub struct PluginState {
    pub id: String,
    pub enabled: bool,
    pub loaded: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct LoadedContributions {
    pub plugins: Vec<PluginContribution>,
    pub states: Vec<PluginState>,
    pub enabled_ids: Vec<String>,
    pub errors: Vec<String>,
}

pub(crate) fn skill_roots(registry: &PluginRegistry) -> Vec<PathBuf> {
    load(registry)
        .plugins
        .into_iter()
        .flat_map(|plugin| plugin.skill_roots)
        .collect()
}

pub(crate) fn command_files(registry: &PluginRegistry) -> Vec<PathBuf> {
    load(registry)
        .plugins
        .into_iter()
        .flat_map(|plugin| plugin.command_files)
        .collect()
}

/// Loads enabled plugins once and attributes every contribution to its plugin
/// id. Plugin hook ids are host-assigned and never trusted from the file.
pub fn load(registry: &PluginRegistry) -> LoadedContributions {
    let mut out = LoadedContributions::default();
    let installed = match registry.list() {
        Ok(installed) => installed,
        Err(error) => {
            out.errors.push(format!("plugin contributions: {error}"));
            return out;
        }
    };
    for info in installed {
        if !info.enabled {
            out.states.push(PluginState {
                id: info.id,
                enabled: false,
                loaded: false,
                error: None,
            });
            continue;
        }
        out.enabled_ids.push(info.id.clone());
        let plugin = match registry.load(&info.id) {
            Ok(plugin) => plugin,
            Err(error) => {
                out.states.push(PluginState {
                    id: info.id.clone(),
                    enabled: true,
                    loaded: false,
                    error: Some(error.to_string()),
                });
                out.errors
                    .push(format!("plugin {} was not loaded: {error}", info.id));
                continue;
            }
        };
        out.states.push(PluginState {
            id: info.id.clone(),
            enabled: true,
            loaded: true,
            error: None,
        });
        let mut contribution = PluginContribution {
            plugin_id: info.id.clone(),
            ..PluginContribution::default()
        };
        match registry.server_config_for(&plugin) {
            Ok(Some(server)) => contribution.mcp_servers.push(server),
            Ok(None) => {}
            Err(error) => out
                .errors
                .push(format!("plugin {} MCP server: {error}", info.id)),
        }
        for path in plugin.hooks() {
            match read_hooks(path) {
                Ok(hooks) => {
                    for (index, mut hook) in hooks.into_iter().enumerate() {
                        hook.id = Some(plugin_hook_id(
                            &info.id,
                            plugin.loaded().root.as_path(),
                            path,
                            index,
                        ));
                        contribution.hooks.push(hook);
                    }
                }
                Err(error) => out.errors.push(format!(
                    "plugin {} hook {}: {error}",
                    info.id,
                    path.display()
                )),
            }
        }
        for path in plugin.lsp() {
            match read_lsp(path) {
                Ok(server) => contribution.lsp.push(server),
                Err(error) => out.errors.push(format!(
                    "plugin {} LSP {}: {error}",
                    info.id,
                    path.display()
                )),
            }
        }
        contribution
            .skill_roots
            .extend(plugin.skills().iter().cloned());
        contribution
            .agent_files
            .extend(plugin.agents().iter().cloned());
        contribution
            .command_files
            .extend(plugin.commands().iter().cloned());
        for section in plugin.prompt_sections() {
            contribution.prompt_sections.push(PluginPromptSection {
                name: format!("{}:{}", info.id, section.name),
                text: section.text.clone(),
            });
        }
        out.plugins.push(contribution);
    }
    out
}

/// Applies all enabled plugin contributions from user and optional trusted
/// project registries, stripping any previously applied plugin items first.
pub(crate) fn apply(
    settings: &mut crate::CoreSettings,
    registry: &PluginRegistry,
    include_mcp: bool,
) {
    let loaded = load(registry);
    apply_loaded(settings, loaded, include_mcp);
}

/// Applies user-level plugin contributions. Workspace-local plugin registries
/// (`<workspace>/.aox/plugins/installed.json`) are never auto-activated, even in
/// trusted workspaces, matching the user-only plugin activation contract.
pub(crate) fn apply_scoped(
    settings: &mut crate::CoreSettings,
    user: Option<&PluginRegistry>,
    workspace: Option<&Path>,
    _trust_project: bool,
    include_mcp: bool,
) {
    let mut combined = LoadedContributions::default();
    if let Some(user_registry) = user {
        combined = load(user_registry);
    }
    if let Some(workspace) = workspace {
        let project_registry = aox_plugin::project_plugin_registry(workspace);
        if project_registry.path().exists() {
            combined.errors.push(format!(
                "ignored project-scoped plugin registry in {} (only user-level plugins are active)",
                project_registry.root().display()
            ));
        }
    }
    apply_loaded(settings, combined, include_mcp);
}

fn apply_loaded(
    settings: &mut crate::CoreSettings,
    mut loaded: LoadedContributions,
    include_mcp: bool,
) {
    strip_plugin_items(settings);
    let mut appended = Vec::new();
    for mut contribution in std::mem::take(&mut loaded.plugins) {
        settings.hooks.append(&mut contribution.hooks);
        contribution.lsp.retain(|server| {
            if settings
                .lsp_servers
                .iter()
                .any(|existing| existing.name == server.name)
            {
                loaded.errors.push(format!(
                    "plugin LSP server {} conflicts with a configured server; skipped",
                    server.name
                ));
                false
            } else {
                settings.lsp_servers.push(server.clone());
                true
            }
        });
        if include_mcp {
            contribution.mcp_servers.retain(|server| {
                if settings
                    .mcp_servers
                    .iter()
                    .any(|existing| existing.name == server.name)
                {
                    loaded.errors.push(format!(
                        "plugin {} conflicts with an MCP server name; skipped",
                        server.name
                    ));
                    false
                } else {
                    settings.mcp_servers.push(server.clone());
                    true
                }
            });
        } else {
            contribution.mcp_servers.clear();
        }
        appended.push(contribution);
    }
    apply_flattened(settings, &appended);
    settings.enabled_plugin_ids = loaded.enabled_ids;
    settings.plugin_states = loaded.states;
    settings.plugin_errors.extend(loaded.errors);
}

/// Removes plugin-derived hooks/LSP/MCP servers using the attribution recorded
/// on the previous application. Config and user items are never touched.
pub(crate) fn strip_plugin_items(settings: &mut crate::CoreSettings) {
    settings.hooks.retain(|hook| {
        hook.id
            .as_deref()
            .is_none_or(|id| !id.starts_with("plugin:"))
    });
    let plugin_lsp = settings
        .plugin_contributions
        .iter()
        .flat_map(|plugin| plugin.lsp.iter().map(|server| server.name.clone()))
        .collect::<std::collections::BTreeSet<_>>();
    settings
        .lsp_servers
        .retain(|server| !plugin_lsp.contains(&server.name));
    let plugin_mcp = settings
        .plugin_contributions
        .iter()
        .flat_map(|plugin| plugin.mcp_servers.iter().map(|server| server.name.clone()))
        .collect::<std::collections::BTreeSet<_>>();
    settings
        .mcp_servers
        .retain(|server| !plugin_mcp.contains(&server.name));
    settings.plugin_contributions.clear();
    settings.plugin_skill_roots.clear();
    settings.plugin_agent_files.clear();
    settings.plugin_command_files.clear();
    settings.plugin_prompt_sections.clear();
}

pub(crate) fn apply_flattened(settings: &mut crate::CoreSettings, plugins: &[PluginContribution]) {
    settings.plugin_skill_roots = plugins
        .iter()
        .flat_map(|plugin| plugin.skill_roots.iter().cloned())
        .collect();
    settings.plugin_agent_files = plugins
        .iter()
        .flat_map(|plugin| plugin.agent_files.iter().cloned())
        .collect();
    settings.plugin_command_files = plugins
        .iter()
        .flat_map(|plugin| plugin.command_files.iter().cloned())
        .collect();
    settings.plugin_prompt_sections = plugins
        .iter()
        .flat_map(|plugin| plugin.prompt_sections.iter().cloned())
        .collect();
    settings.plugin_contributions = plugins.to_vec();
}

fn plugin_hook_id(plugin_id: &str, root: &Path, path: &Path, index: usize) -> String {
    let relative = path
        .strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/");
    format!("plugin:{plugin_id}/{relative}#{index}")
}

fn read_hooks(path: &Path) -> Result<Vec<aox_hooks::HookConfig>, String> {
    let bytes = fs::read(path).map_err(|error| error.to_string())?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
    if value.is_array() {
        value
            .as_array()
            .expect("array checked")
            .iter()
            .cloned()
            .map(|item| serde_json::from_value(item).map_err(|error| error.to_string()))
            .collect()
    } else {
        serde_json::from_value(value)
            .map(|hook| vec![hook])
            .map_err(|error| error.to_string())
    }
}

fn read_lsp(path: &Path) -> Result<aox_lsp::LspServerConfig, String> {
    let name = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .filter(|name| !name.is_empty())
        .ok_or_else(|| "LSP contribution has no file stem".to_string())?;
    let bytes = fs::read(path).map_err(|error| error.to_string())?;
    let settings: aox_config::LspServerSettings =
        serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
    let mut env = BTreeMap::new();
    for (key, value) in settings.env {
        if value.contains("${") {
            return Err("plugin LSP env cannot reference credentials".to_string());
        }
        env.insert(key, value);
    }
    let mut server = aox_lsp::LspServerConfig::new(name, settings.command);
    server.args = settings.args;
    server.env = env;
    server.extensions = settings
        .extensions
        .into_iter()
        .map(|(extension, language)| (extension.to_ascii_lowercase(), language))
        .collect();
    server.root = settings.root.map(PathBuf::from);
    server.request_timeout_ms = settings.request_timeout_ms;
    Ok(server)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aox_plugin::{PluginGrant, PluginSandbox};
    use tempfile::TempDir;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().expect("parent")).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn fixture(registry_root: &Path) -> PluginRegistry {
        let root = registry_root.join("plugin");
        std::fs::create_dir_all(&root).unwrap();
        write(
            &root.join("commands/review.md"),
            "---\ndescription: Review the diff\n---\nReview the diff.",
        );
        write(
            &root.join("skills/example/SKILL.md"),
            "---\nname: example\ndescription: Example skill\n---\nDo the example.",
        );
        write(
            &root.join("agents/reviewer.md"),
            "---\nname: reviewer\ndescription: Reviewer preset\n---\nReview carefully.",
        );
        write(
            &root.join("hooks/hooks.json"),
            r#"[{"event":"pre_tool_use","command":"Write-Output '{}'"}]"#,
        );
        write(
            &root.join("lsp/rust.json"),
            r#"{"command":"rust-analyzer","extensions":{".rs":"rust"}}"#,
        );
        write(&root.join("prompts/context.md"), "Always check the gates.");
        let manifest = root.join("plugin.json");
        write(
            &manifest,
            r#"{
  "schema_version": 2,
  "api_version": 1,
  "id": "contrib-fixture",
  "name": "Contrib fixture",
  "version": "1.0.0",
  "capabilities": {
    "commands": true,
    "skills": true,
    "agents": true,
    "hooks": true,
    "lsp": true,
    "prompt_sections": true
  },
  "contributions": {
    "commands": ["commands/review.md"],
    "skills": ["skills/example"],
    "agents": ["agents/reviewer.md"],
    "hooks": ["hooks/hooks.json"],
    "lsp": ["lsp/rust.json"],
    "prompt_sections": ["prompts/context.md"]
  },
  "sandbox": "read-only"
}"#,
        );
        let registry = PluginRegistry::new(registry_root.join("registry"));
        registry.install(&manifest).unwrap();
        registry
            .enable(
                "contrib-fixture",
                PluginGrant {
                    tools: false,
                    resources: false,
                    instructions: false,
                    commands: true,
                    skills: true,
                    agents: true,
                    hooks: true,
                    lsp: true,
                    prompt_sections: true,
                    sandbox: PluginSandbox::ReadOnly,
                    allow_unsandboxed: false,
                },
            )
            .unwrap();
        registry
    }

    #[test]
    fn granted_contributions_load_and_are_attributed() {
        let temp = TempDir::new().unwrap();
        let registry = fixture(temp.path());
        let loaded = load(&registry);
        assert!(loaded.errors.is_empty(), "{:?}", loaded.errors);
        assert_eq!(loaded.enabled_ids, vec!["contrib-fixture"]);
        let plugin = &loaded.plugins[0];
        assert_eq!(plugin.plugin_id, "contrib-fixture");
        assert_eq!(plugin.hooks.len(), 1);
        assert_eq!(
            plugin.hooks[0].id.as_deref(),
            Some("plugin:contrib-fixture/hooks/hooks.json#0")
        );
        assert_eq!(plugin.lsp.len(), 1);
        assert_eq!(plugin.lsp[0].name, "rust");
        assert_eq!(plugin.skill_roots.len(), 1);
        assert_eq!(plugin.agent_files.len(), 1);
        assert_eq!(plugin.command_files.len(), 1);
        assert_eq!(plugin.prompt_sections[0].name, "contrib-fixture:context");

        let mut settings = crate::CoreSettings::default();
        apply(&mut settings, &registry, true);
        assert_eq!(settings.hooks.len(), 1);
        assert_eq!(
            settings.hooks[0].id.as_deref(),
            Some("plugin:contrib-fixture/hooks/hooks.json#0")
        );
        assert_eq!(settings.lsp_servers.len(), 1);
        assert_eq!(settings.plugin_skill_roots.len(), 1);
        assert_eq!(settings.plugin_agent_files.len(), 1);
        assert_eq!(settings.plugin_command_files.len(), 1);
        assert_eq!(settings.plugin_prompt_sections.len(), 1);
        assert_eq!(settings.enabled_plugin_ids, vec!["contrib-fixture"]);
    }

    #[test]
    fn reapplying_contributions_does_not_duplicate_hooks_lsp_or_mcp() {
        let temp = TempDir::new().unwrap();
        let registry = fixture(temp.path());
        let mut settings = crate::CoreSettings::default();
        apply(&mut settings, &registry, true);
        apply(&mut settings, &registry, true);
        assert_eq!(settings.hooks.len(), 1);
        assert_eq!(settings.lsp_servers.len(), 1);
    }

    #[test]
    fn project_plugins_are_never_auto_loaded_even_when_trusted() {
        let temp = TempDir::new().unwrap();
        let workspace = temp.path().join("project");
        std::fs::create_dir_all(&workspace).unwrap();
        let pkg = workspace.join("local-plugin");
        std::fs::create_dir_all(&pkg).unwrap();
        std::fs::write(pkg.join("context.md"), "PROJECT PLUGIN RULE").unwrap();
        std::fs::write(
            pkg.join("plugin.json"),
            r#"{
  "schema_version": 2,
  "id": "proj_plugin",
  "name": "Project Plugin",
  "version": "1.0.0",
  "api_version": 1,
  "capabilities": {"prompt_sections": true},
  "contributions": {"prompt_sections": ["context.md"]}
}"#,
        )
        .unwrap();
        let project_registry = aox_plugin::project_plugin_registry(&workspace);
        let installed = project_registry.install(&pkg.join("plugin.json")).unwrap();
        let grant = aox_plugin::PluginGrant::all_for(&installed.loaded().manifest);
        assert!(project_registry.enable("proj_plugin", grant).is_err());
        assert!(workspace.join(".aox/plugins/installed.json").exists());

        let mut untrusted = crate::CoreSettings::default();
        apply_scoped(&mut untrusted, None, Some(&workspace), false, true);
        assert!(untrusted.enabled_plugin_ids.is_empty());
        assert!(untrusted.plugin_prompt_sections.is_empty());
        assert!(untrusted
            .plugin_errors
            .iter()
            .any(|err| err.contains("ignored project-scoped plugin registry")));

        let mut trusted = crate::CoreSettings::default();
        apply_scoped(&mut trusted, None, Some(&workspace), true, true);
        assert!(trusted.enabled_plugin_ids.is_empty());
        assert!(trusted.plugin_prompt_sections.is_empty());
        assert!(trusted
            .plugin_errors
            .iter()
            .any(|err| err.contains("ignored project-scoped plugin registry")));
    }

    #[test]
    fn plugin_lsp_rejects_credential_interpolation() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("rust.json");
        std::fs::write(
            &path,
            r#"{"command":"rust-analyzer","env":{"TOKEN":"${credential:API_KEY}"}}"#,
        )
        .unwrap();
        let error = read_lsp(&path).unwrap_err();
        assert!(error.contains("credentials"));
    }
}
