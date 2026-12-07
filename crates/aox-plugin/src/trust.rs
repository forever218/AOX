use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use fs2::FileExt;
use serde::{Deserialize, Serialize};

use crate::manifest::{
    LoadedPlugin, PluginCapabilities, PluginIdentity, PluginManifest, PluginSandbox,
};
use crate::PluginError;

const REGISTRY_VERSION: u32 = 1;
const REGISTRY_FILE: &str = "installed.json";
const REGISTRY_LOCK: &str = "installed.lock";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginGrant {
    pub tools: bool,
    pub resources: bool,
    pub instructions: bool,
    #[serde(default)]
    pub commands: bool,
    #[serde(default)]
    pub skills: bool,
    #[serde(default)]
    pub agents: bool,
    #[serde(default)]
    pub hooks: bool,
    #[serde(default)]
    pub lsp: bool,
    #[serde(default)]
    pub prompt_sections: bool,
    pub sandbox: PluginSandbox,
    #[serde(default)]
    pub allow_unsandboxed: bool,
}

impl PluginGrant {
    #[must_use]
    pub fn all_for(manifest: &PluginManifest) -> Self {
        Self {
            tools: manifest.capabilities.tools,
            resources: manifest.capabilities.resources,
            instructions: manifest.capabilities.instructions,
            commands: manifest.capabilities.commands,
            skills: manifest.capabilities.skills,
            agents: manifest.capabilities.agents,
            hooks: manifest.capabilities.hooks,
            lsp: manifest.capabilities.lsp,
            prompt_sections: manifest.capabilities.prompt_sections,
            sandbox: manifest.sandbox,
            allow_unsandboxed: manifest.sandbox == PluginSandbox::Off,
        }
    }

    #[must_use]
    pub fn capabilities(self) -> PluginCapabilities {
        PluginCapabilities {
            tools: self.tools,
            resources: self.resources,
            instructions: self.instructions,
            commands: self.commands,
            skills: self.skills,
            agents: self.agents,
            hooks: self.hooks,
            lsp: self.lsp,
            prompt_sections: self.prompt_sections,
        }
    }

    fn validate(self, manifest: &PluginManifest) -> Result<(), PluginError> {
        if self.tools && !manifest.capabilities.tools {
            return Err(PluginError::Grant(
                "tools were not declared by the manifest".to_string(),
            ));
        }
        if self.resources && !manifest.capabilities.resources {
            return Err(PluginError::Grant(
                "resources were not declared by the manifest".to_string(),
            ));
        }
        if self.instructions && !manifest.capabilities.instructions {
            return Err(PluginError::Grant(
                "instructions were not declared by the manifest".to_string(),
            ));
        }
        let checks = [
            (self.commands, manifest.capabilities.commands, "commands"),
            (self.skills, manifest.capabilities.skills, "skills"),
            (self.agents, manifest.capabilities.agents, "agents"),
            (self.hooks, manifest.capabilities.hooks, "hooks"),
            (self.lsp, manifest.capabilities.lsp, "lsp"),
            (
                self.prompt_sections,
                manifest.capabilities.prompt_sections,
                "prompt sections",
            ),
        ];
        for (granted, declared, label) in checks {
            if granted && !declared {
                return Err(PluginError::Grant(format!(
                    "{label} were not declared by the manifest"
                )));
            }
        }
        if !self.tools
            && !self.resources
            && !self.instructions
            && !self.commands
            && !self.skills
            && !self.agents
            && !self.hooks
            && !self.lsp
            && !self.prompt_sections
        {
            return Err(PluginError::Grant(
                "grant enables no plugin surface".to_string(),
            ));
        }
        if self.sandbox > manifest.sandbox {
            return Err(PluginError::Grant(
                "grant sandbox is looser than the manifest".to_string(),
            ));
        }
        if self.sandbox == PluginSandbox::Off && !self.allow_unsandboxed {
            return Err(PluginError::Grant(
                "unsandboxed plugins require an explicit acknowledgement".to_string(),
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct PluginRegistry {
    root: PathBuf,
    user_only: bool,
}

impl PluginRegistry {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            user_only: false,
        }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    #[must_use]
    pub fn path(&self) -> PathBuf {
        self.root.join(REGISTRY_FILE)
    }

    /// Registers a plugin directory without enabling it. The manifest and tree
    /// are re-hashed on every load; the source directory is not copied or locked.
    pub fn install(&self, manifest: &Path) -> Result<InstalledPlugin, PluginError> {
        let loaded = PluginManifest::load(manifest)?;
        let manifest = manifest
            .canonicalize()
            .map_err(|error| PluginError::Install(error.to_string()))?;
        self.with_registry(|file| {
            if let Some(existing) = file.plugins.get_mut(&loaded.identity.id) {
                let same = existing.manifest_sha256 == loaded.identity.manifest_sha256
                    && existing.entrypoint_sha256 == loaded.identity.entrypoint_sha256
                    && existing.tree_sha256 == loaded.identity.tree_sha256;
                if !same {
                    return Err(PluginError::Conflict(format!(
                        "plugin {} is already installed with different content",
                        loaded.identity.id
                    )));
                }
                existing.manifest = manifest;
                return Ok(InstalledPlugin {
                    loaded,
                    enabled: existing.enabled,
                    grant: existing.grant,
                });
            }
            file.plugins.insert(
                loaded.identity.id.clone(),
                RegistryEntry {
                    version: loaded.manifest.version.clone(),
                    manifest,
                    manifest_sha256: loaded.identity.manifest_sha256.clone(),
                    entrypoint_sha256: loaded.identity.entrypoint_sha256.clone(),
                    tree_sha256: loaded.identity.tree_sha256.clone(),
                    enabled: false,
                    grant: None,
                    user_config: BTreeMap::new(),
                },
            );
            Ok(InstalledPlugin {
                loaded,
                enabled: false,
                grant: None,
            })
        })
    }

    /// Installs or replaces the active content of a plugin without changing its
    /// enabled state, grant, or user configuration. Market updates and
    /// rollbacks verify digests before calling this.
    pub fn replace(&self, manifest: &Path) -> Result<InstalledPlugin, PluginError> {
        let loaded = PluginManifest::load(manifest)?;
        let manifest = manifest
            .canonicalize()
            .map_err(|error| PluginError::Install(error.to_string()))?;
        self.with_registry(|file| {
            let enabled = file
                .plugins
                .get(&loaded.identity.id)
                .is_some_and(|entry| entry.enabled);
            let grant = file
                .plugins
                .get(&loaded.identity.id)
                .and_then(|entry| entry.grant);
            file.plugins.insert(
                loaded.identity.id.clone(),
                RegistryEntry {
                    version: loaded.manifest.version.clone(),
                    manifest,
                    manifest_sha256: loaded.identity.manifest_sha256.clone(),
                    entrypoint_sha256: loaded.identity.entrypoint_sha256.clone(),
                    tree_sha256: loaded.identity.tree_sha256.clone(),
                    enabled,
                    grant,
                    user_config: file
                        .plugins
                        .get(&loaded.identity.id)
                        .map(|entry| entry.user_config.clone())
                        .unwrap_or_default(),
                },
            );
            Ok(InstalledPlugin {
                loaded,
                enabled,
                grant,
            })
        })
    }

    /// Stores host-provided user configuration. Every key must be declared by
    /// the manifest; required keys must be present.
    pub fn configure(&self, id: &str, values: BTreeMap<String, String>) -> Result<(), PluginError> {
        self.with_registry(|file| {
            let entry = file
                .plugins
                .get_mut(id)
                .ok_or_else(|| PluginError::NotInstalled(id.to_string()))?;
            let loaded = load_entry(id, entry)?;
            let declared = &loaded.manifest.user_config;
            for (key, value) in &values {
                if !declared.contains_key(key) {
                    return Err(PluginError::Install(format!(
                        "plugin {id} does not declare user config {key}"
                    )));
                }
                if value.len() > 8_192 || value.contains(' ') {
                    return Err(PluginError::Install(format!(
                        "invalid value for user config {key}"
                    )));
                }
            }
            for (key, field) in declared {
                if field.required && !values.contains_key(key) {
                    return Err(PluginError::Install(format!(
                        "plugin {id} requires user config {key}"
                    )));
                }
            }
            entry.user_config = values;
            Ok(())
        })
    }

    /// Enables an installed plugin with an explicit capability grant.
    pub fn enable(&self, id: &str, grant: PluginGrant) -> Result<TrustedPlugin, PluginError> {
        if self.user_only {
            return Err(PluginError::Registry(
                "workspace-local plugin activation is disabled; install plugins in the user registry"
                    .to_string(),
            ));
        }
        self.with_registry(|file| {
            let entry = file
                .plugins
                .get_mut(id)
                .ok_or_else(|| PluginError::NotInstalled(id.to_string()))?;
            let loaded = load_entry(id, entry)?;
            grant.validate(&loaded.manifest)?;
            entry.enabled = true;
            entry.grant = Some(grant);
            Ok(TrustedPlugin {
                loaded,
                grant,
                user_config: entry.user_config.clone(),
            })
        })
    }

    pub fn disable(&self, id: &str) -> Result<(), PluginError> {
        self.with_registry(|file| {
            let entry = file
                .plugins
                .get_mut(id)
                .ok_or_else(|| PluginError::NotInstalled(id.to_string()))?;
            entry.enabled = false;
            entry.grant = None;
            Ok(())
        })
    }

    pub fn uninstall(&self, id: &str) -> Result<(), PluginError> {
        self.with_registry(|file| {
            let entry = file
                .plugins
                .get(id)
                .ok_or_else(|| PluginError::NotInstalled(id.to_string()))?;
            if entry.enabled {
                return Err(PluginError::Install(format!(
                    "plugin {id} is enabled; disable it first"
                )));
            }
            file.plugins.remove(id);
            Ok(())
        })
    }

    /// Re-hashes an installed plugin without requiring it to be enabled.
    pub fn verify(&self, id: &str) -> Result<LoadedPlugin, PluginError> {
        let file = self.read_file()?;
        let entry = file
            .plugins
            .get(id)
            .ok_or_else(|| PluginError::NotInstalled(id.to_string()))?;
        load_entry(id, entry)
    }

    pub fn load(&self, id: &str) -> Result<TrustedPlugin, PluginError> {
        if self.user_only {
            return Err(PluginError::Registry(
                "workspace-local plugin activation is disabled; install plugins in the user registry"
                    .to_string(),
            ));
        }
        let file = self.read_file()?;
        let entry = file
            .plugins
            .get(id)
            .ok_or_else(|| PluginError::NotInstalled(id.to_string()))?;
        if !entry.enabled {
            return Err(PluginError::Disabled(id.to_string()));
        }
        let grant = entry
            .grant
            .ok_or_else(|| PluginError::Disabled(id.to_string()))?;
        let loaded = load_entry(id, entry)?;
        grant.validate(&loaded.manifest)?;
        Ok(TrustedPlugin {
            loaded,
            grant,
            user_config: entry.user_config.clone(),
        })
    }

    pub fn load_enabled(&self) -> Result<Vec<TrustedPlugin>, PluginError> {
        if self.user_only {
            return Ok(Vec::new());
        }
        let file = self.read_file()?;
        let mut plugins = Vec::new();
        for (id, entry) in &file.plugins {
            if !entry.enabled {
                continue;
            }
            let grant = entry
                .grant
                .ok_or_else(|| PluginError::Disabled(id.clone()))?;
            let loaded = load_entry(id, entry)?;
            grant.validate(&loaded.manifest)?;
            plugins.push(TrustedPlugin {
                loaded,
                grant,
                user_config: entry.user_config.clone(),
            });
        }
        Ok(plugins)
    }

    pub fn list(&self) -> Result<Vec<InstalledPluginInfo>, PluginError> {
        let file = self.read_file()?;
        Ok(file
            .plugins
            .into_iter()
            .map(|(id, entry)| InstalledPluginInfo {
                id,
                version: entry.version,
                manifest: entry.manifest,
                enabled: entry.enabled,
                grant: entry.grant,
                configured_user_config: entry.user_config.keys().cloned().collect::<BTreeSet<_>>(),
            })
            .collect())
    }

    /// Returns MCP configs for enabled plugins. Registry and digest failures
    /// fail closed; a process that starts but fails its handshake is reported by
    /// the MCP status.
    pub fn server_configs(&self) -> Result<Vec<aox_mcp::ServerConfig>, PluginError> {
        let plugins = self.load_enabled()?;
        plugins
            .iter()
            .filter(|plugin| plugin.is_executable())
            .map(|plugin| {
                crate::host::server_config(
                    plugin.loaded(),
                    plugin.grant(),
                    &plugin.user_config,
                    false,
                )
            })
            .collect()
    }

    /// MCP configs paired with their owning plugin ids.
    pub fn server_configs_by_plugin(
        &self,
    ) -> Result<Vec<(String, aox_mcp::ServerConfig)>, PluginError> {
        let mut out = Vec::new();
        for plugin in self.load_enabled()? {
            if plugin.is_executable() {
                out.push((
                    plugin.identity().id.clone(),
                    crate::host::server_config(
                        plugin.loaded(),
                        plugin.grant(),
                        &plugin.user_config,
                        false,
                    )?,
                ));
            }
        }
        Ok(out)
    }

    /// MCP config for one loaded plugin, when it exposes an executable surface.
    pub fn server_config_for(
        &self,
        plugin: &TrustedPlugin,
    ) -> Result<Option<aox_mcp::ServerConfig>, PluginError> {
        if !plugin.is_executable() {
            return Ok(None);
        }
        crate::host::server_config(plugin.loaded(), plugin.grant(), &plugin.user_config, false)
            .map(Some)
    }

    pub fn is_enabled(&self, id: &str) -> Result<bool, PluginError> {
        Ok(self
            .read_file()?
            .plugins
            .get(id)
            .is_some_and(|entry| entry.enabled))
    }

    fn with_registry<T>(
        &self,
        action: impl FnOnce(&mut RegistryFile) -> Result<T, PluginError>,
    ) -> Result<T, PluginError> {
        fs::create_dir_all(&self.root).map_err(|error| {
            PluginError::Registry(format!("failed to create plugin registry: {error}"))
        })?;
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.root.join(REGISTRY_LOCK))
            .map_err(|error| {
                PluginError::Registry(format!("failed to open registry lock: {error}"))
            })?;
        lock.lock_exclusive().map_err(|error| {
            PluginError::Registry(format!("failed to lock plugin registry: {error}"))
        })?;
        let mut file = self.read_file()?;
        let result = action(&mut file)?;
        self.write_file(&file)?;
        let _ = FileExt::unlock(&lock);
        Ok(result)
    }

    fn read_file(&self) -> Result<RegistryFile, PluginError> {
        let path = self.path();
        if !path.exists() {
            return Ok(RegistryFile {
                version: REGISTRY_VERSION,
                plugins: BTreeMap::new(),
            });
        }
        let metadata = fs::symlink_metadata(&path)
            .map_err(|error| PluginError::Registry(format!("{}: {error}", path.display())))?;
        if metadata.file_type().is_symlink() {
            return Err(PluginError::Registry(
                "plugin registry must not be a symlink".to_string(),
            ));
        }
        let content = fs::read_to_string(&path)
            .map_err(|error| PluginError::Registry(format!("{}: {error}", path.display())))?;
        let file: RegistryFile = serde_json::from_str(&content)
            .map_err(|error| PluginError::Registry(format!("{}: {error}", path.display())))?;
        if file.version != REGISTRY_VERSION {
            return Err(PluginError::Registry(format!(
                "unsupported plugin registry version {}",
                file.version
            )));
        }
        Ok(file)
    }

    fn write_file(&self, file: &RegistryFile) -> Result<(), PluginError> {
        let data = serde_json::to_vec_pretty(file)
            .map_err(|error| PluginError::Registry(error.to_string()))?;
        let path = self.path();
        let temporary = self
            .root
            .join(format!("{REGISTRY_FILE}.tmp-{}", std::process::id()));
        {
            let mut f = fs::File::create(&temporary).map_err(|error| {
                PluginError::Registry(format!("failed to write registry: {error}"))
            })?;
            std::io::Write::write_all(&mut f, &data).map_err(|error| {
                PluginError::Registry(format!("failed to write registry: {error}"))
            })?;
            f.sync_all().map_err(|error| {
                PluginError::Registry(format!("failed to sync registry: {error}"))
            })?;
        }
        if let Err(error) = fs::rename(&temporary, &path) {
            let _ = fs::remove_file(&temporary);
            return Err(PluginError::Registry(format!(
                "failed to replace registry: {error}"
            )));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RegistryFile {
    #[serde(default = "registry_version")]
    version: u32,
    #[serde(default)]
    plugins: BTreeMap<String, RegistryEntry>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RegistryEntry {
    version: String,
    manifest: PathBuf,
    manifest_sha256: String,
    entrypoint_sha256: String,
    tree_sha256: String,
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    grant: Option<PluginGrant>,
    /// Host-provided values, including secrets. Never exposed through views.
    #[serde(default)]
    user_config: BTreeMap<String, String>,
}

impl std::fmt::Debug for RegistryEntry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RegistryEntry")
            .field("version", &self.version)
            .field("manifest", &self.manifest)
            .field("enabled", &self.enabled)
            .field("grant", &self.grant)
            .field(
                "user_config_keys",
                &self.user_config.keys().collect::<Vec<_>>(),
            )
            .finish_non_exhaustive()
    }
}

fn registry_version() -> u32 {
    REGISTRY_VERSION
}

fn load_entry(id: &str, entry: &RegistryEntry) -> Result<LoadedPlugin, PluginError> {
    let loaded = PluginManifest::load(&entry.manifest)?;
    if loaded.identity.id != id
        || loaded.identity.manifest_sha256 != entry.manifest_sha256
        || loaded.identity.entrypoint_sha256 != entry.entrypoint_sha256
        || loaded.identity.tree_sha256 != entry.tree_sha256
        || loaded.manifest.version != entry.version
    {
        return Err(PluginError::Untrusted {
            id: id.to_string(),
            manifest_sha256: entry.manifest_sha256.clone(),
            entrypoint_sha256: entry.entrypoint_sha256.clone(),
            tree_sha256: entry.tree_sha256.clone(),
        });
    }
    Ok(loaded)
}

#[derive(Clone, Debug)]
pub struct InstalledPlugin {
    loaded: LoadedPlugin,
    enabled: bool,
    grant: Option<PluginGrant>,
}

impl InstalledPlugin {
    #[must_use]
    pub fn loaded(&self) -> &LoadedPlugin {
        &self.loaded
    }

    #[must_use]
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    #[must_use]
    pub fn grant(&self) -> Option<PluginGrant> {
        self.grant
    }
}

#[derive(Clone, Debug)]
pub struct InstalledPluginInfo {
    pub id: String,
    pub version: String,
    pub manifest: PathBuf,
    pub enabled: bool,
    pub grant: Option<PluginGrant>,
    /// Names of configured fields; values, including secrets, stay in the registry.
    pub configured_user_config: BTreeSet<String>,
}

#[derive(Clone)]
pub struct TrustedPlugin {
    loaded: LoadedPlugin,
    grant: PluginGrant,
    user_config: BTreeMap<String, String>,
}

impl std::fmt::Debug for TrustedPlugin {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TrustedPlugin")
            .field("id", &self.loaded.identity.id)
            .field("version", &self.loaded.manifest.version)
            .field("grant", &self.grant)
            .field(
                "user_config_keys",
                &self.user_config.keys().collect::<Vec<_>>(),
            )
            .finish_non_exhaustive()
    }
}

impl TrustedPlugin {
    #[must_use]
    pub fn loaded(&self) -> &LoadedPlugin {
        &self.loaded
    }

    #[must_use]
    pub fn manifest(&self) -> &PluginManifest {
        &self.loaded.manifest
    }

    #[must_use]
    pub fn identity(&self) -> &PluginIdentity {
        &self.loaded.identity
    }

    #[must_use]
    pub fn grant(&self) -> PluginGrant {
        self.grant
    }

    /// Host-provided values for the child environment. Never log or render
    /// these values; secret fields are included.
    #[must_use]
    pub fn user_config(&self) -> &BTreeMap<String, String> {
        &self.user_config
    }

    /// True when the plugin exposes an executable MCP-backed surface.
    #[must_use]
    pub fn is_executable(&self) -> bool {
        self.loaded.entrypoint.is_some()
            && (self.grant.tools || self.grant.resources || self.grant.instructions)
    }

    #[must_use]
    pub fn commands(&self) -> &[PathBuf] {
        granted(&self.loaded.contributions.commands, self.grant.commands)
    }

    #[must_use]
    pub fn skills(&self) -> &[PathBuf] {
        granted(&self.loaded.contributions.skills, self.grant.skills)
    }

    #[must_use]
    pub fn agents(&self) -> &[PathBuf] {
        granted(&self.loaded.contributions.agents, self.grant.agents)
    }

    #[must_use]
    pub fn hooks(&self) -> &[PathBuf] {
        granted(&self.loaded.contributions.hooks, self.grant.hooks)
    }

    #[must_use]
    pub fn lsp(&self) -> &[PathBuf] {
        granted(&self.loaded.contributions.lsp, self.grant.lsp)
    }

    #[must_use]
    pub fn prompt_sections(&self) -> &[crate::PluginPromptSection] {
        if self.grant.prompt_sections {
            &self.loaded.contributions.prompt_sections
        } else {
            &[]
        }
    }
}

fn granted(paths: &[PathBuf], enabled: bool) -> &[PathBuf] {
    if enabled {
        paths
    } else {
        &[]
    }
}

#[must_use]
pub fn default_plugin_registry() -> Option<PluginRegistry> {
    for variable in ["HOME", "USERPROFILE"] {
        let Some(home) = std::env::var_os(variable) else {
            continue;
        };
        return Some(PluginRegistry::new(
            PathBuf::from(home).join(".config/aox/plugins"),
        ));
    }
    None
}

/// Returns the workspace-local plugin registry under `<workspace>/.aox/plugins`.
/// Activation is disabled on workspace-local registries; plugins are only
/// activated from the user registry.
#[must_use]
pub fn project_plugin_registry(workspace: &Path) -> PluginRegistry {
    PluginRegistry {
        root: workspace.join(".aox/plugins"),
        user_only: true,
    }
}
