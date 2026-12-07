use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use aox_mcp::{McpManager, McpServerStatus, ServerConfig};
use aox_sandbox::{SandboxMode, SandboxProvider};

use crate::manifest::{LoadedPlugin, PluginSandbox};
use crate::trust::{PluginRegistry, TrustedPlugin};
use crate::PluginError;

#[derive(Clone)]
pub struct PluginHost {
    manager: McpManager,
    plugins: Vec<TrustedPlugin>,
}

impl PluginHost {
    pub fn start(plugins: &[TrustedPlugin], workspace: &Path) -> Result<Self, PluginError> {
        Self::start_with_provider(plugins, workspace, None)
    }

    pub fn start_with_provider(
        plugins: &[TrustedPlugin],
        workspace: &Path,
        sandbox: Option<Arc<dyn SandboxProvider>>,
    ) -> Result<Self, PluginError> {
        let plugins = plugins
            .iter()
            .filter(|plugin| plugin.is_executable())
            .cloned()
            .collect::<Vec<_>>();
        if plugins.is_empty() {
            return Err(PluginError::Host(
                "no executable plugins to start".to_string(),
            ));
        }
        let configs = plugins
            .iter()
            .map(|plugin| {
                server_config(plugin.loaded(), plugin.grant(), plugin.user_config(), true)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let manager = match sandbox {
            Some(provider) => McpManager::start_with_sandbox(&configs, workspace, provider),
            None => McpManager::start(&configs, workspace),
        }
        .map_err(|error| PluginError::Host(error.to_string()))?;
        Ok(Self {
            manager,
            plugins: plugins.to_vec(),
        })
    }

    pub fn start_from_registry(
        registry: &PluginRegistry,
        workspace: &Path,
    ) -> Result<Self, PluginError> {
        let plugins = registry.load_enabled()?;
        Self::start(&plugins, workspace)
    }

    #[must_use]
    pub fn tools(&self) -> Vec<Arc<dyn aox_tools::Tool>> {
        self.manager.tools()
    }

    #[must_use]
    pub fn errors(&self) -> Vec<String> {
        self.manager.errors()
    }

    #[must_use]
    pub fn plugins(&self) -> &[TrustedPlugin] {
        &self.plugins
    }

    #[must_use]
    pub fn statuses(&self) -> Vec<McpServerStatus> {
        self.manager.statuses()
    }

    #[must_use]
    pub fn instructions(&self) -> Vec<(String, String)> {
        let allowed = self
            .plugins
            .iter()
            .filter(|plugin| plugin.grant().instructions)
            .map(|plugin| plugin.identity().id.as_str())
            .collect::<BTreeSet<_>>();
        self.manager
            .instructions()
            .into_iter()
            .filter(|(name, _)| allowed.contains(name.as_str()))
            .collect()
    }

    pub fn shutdown(&self) {
        self.manager.shutdown();
    }
}

pub(crate) fn server_config(
    plugin: &LoadedPlugin,
    grant: crate::trust::PluginGrant,
    user_config: &BTreeMap<String, String>,
    fail_on_startup: bool,
) -> Result<ServerConfig, PluginError> {
    let manifest = &plugin.manifest;
    let entrypoint = plugin.entrypoint.as_ref().ok_or_else(|| {
        PluginError::Host(format!(
            "plugin {} has no executable entrypoint",
            manifest.id
        ))
    })?;
    for field in manifest.user_config.values() {
        if field.required {
            let missing = manifest
                .user_config
                .iter()
                .filter(|(key, field)| field.required && !user_config.contains_key(key.as_str()))
                .map(|(key, _)| key.as_str())
                .collect::<Vec<_>>();
            if !missing.is_empty() {
                return Err(PluginError::Host(format!(
                    "plugin {} is missing required user config: {}",
                    manifest.id,
                    missing.join(", ")
                )));
            }
            break;
        }
    }
    let expand = |value: &str| -> Result<String, PluginError> {
        let mut output = String::with_capacity(value.len());
        let mut rest = value;
        while let Some(start) = rest.find("${userConfig:") {
            output.push_str(&rest[..start]);
            let after = &rest[start + "${userConfig:".len()..];
            let Some(end) = after.find('}') else {
                return Err(PluginError::Host(
                    "unterminated userConfig template".to_string(),
                ));
            };
            let key = &after[..end];
            let Some(value) = user_config.get(key) else {
                return Err(PluginError::Host(format!(
                    "plugin {} has no user config {key}",
                    manifest.id
                )));
            };
            output.push_str(value);
            rest = &after[end + 1..];
        }
        output.push_str(rest);
        Ok(output)
    };
    let mut env = manifest
        .env
        .iter()
        .map(|(key, value)| Ok((key.clone(), expand(value)?)))
        .collect::<Result<BTreeMap<_, _>, PluginError>>()?;
    for (key, value) in user_config {
        if !is_protected_env_key(key) {
            env.insert(key.clone(), value.clone());
        }
    }
    let args = manifest
        .args
        .iter()
        .map(|argument| expand(argument))
        .collect::<Result<Vec<_>, _>>()?;
    let mut extra = BTreeMap::new();
    extra.insert("AOX_PLUGIN_ID".to_string(), manifest.id.clone());
    extra.insert(
        "AOX_PLUGIN_ROOT".to_string(),
        plugin.root.to_string_lossy().to_string(),
    );
    env.extend(extra);
    let mut config = ServerConfig::new(
        manifest.id.clone(),
        entrypoint.to_string_lossy().to_string(),
    )
    .with_args(args)
    .with_env(env)
    .with_fail_on_startup(fail_on_startup)
    .with_tool_surface(grant.tools)
    .with_resource_surface(grant.resources)
    .with_instruction_surface(grant.instructions);
    let mode = match grant.sandbox {
        PluginSandbox::ReadOnly => Some(SandboxMode::ReadOnly),
        PluginSandbox::WorkspaceWrite => Some(SandboxMode::WorkspaceWrite),
        PluginSandbox::Off => None,
    };
    if let Some(mode) = mode {
        config = config.with_sandbox(mode);
    }
    Ok(config)
}

fn is_protected_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "PATH" | "NODE_OPTIONS" | "LD_PRELOAD" | "LD_LIBRARY_PATH" | "COMSPEC" | "PATHEXT"
    ) || upper.starts_with("DYLD_")
        || upper.starts_with("AOX_")
}
