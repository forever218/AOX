//! Versioned plugin market: index validation, dependency closure, digest-bound
//! install/update/rollback, user-config declarations, and orphan collection.
//!
//! The market copies an exact version into the registry-owned package store,
//! verifies its declared digests, and only then replaces the active registry
//! entry. A separate state file records every installed version so rollback and
//! garbage collection never depend on the remote index.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use fs2::FileExt;
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::manifest::{PluginManifest, MANIFEST_FILE, MAX_TREE_BYTES, MAX_TREE_FILES};
use crate::trust::PluginRegistry;
use crate::PluginError;

pub const MARKET_FORMAT: u32 = 1;
pub const MARKET_FILE: &str = "market.json";
pub const MARKET_STATE_FILE: &str = "market-state.json";
pub const MARKET_LOCK_FILE: &str = "market.lock";
pub const PACKAGES_DIR: &str = "packages";
pub const MAX_MARKET_BYTES: u64 = 1024 * 1024;
pub const MAX_MARKET_PLUGINS: usize = 1_000;
pub const MAX_MARKET_VERSIONS: usize = 100;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MarketPolicy {
    /// Require declared manifest and tree digests, and keep every source path
    /// under the index directory. Enterprise deployments enable this.
    pub strict: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MarketIndex {
    pub format: u32,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub plugins: Vec<MarketPlugin>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MarketPlugin {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
    pub versions: Vec<MarketVersion>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MarketVersion {
    pub version: String,
    /// Relative POSIX directory under the index directory.
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entrypoint_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<MarketDependency>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub user_config: BTreeMap<String, MarketUserConfig>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MarketDependency {
    pub id: String,
    pub version: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MarketUserConfig {
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub secret: bool,
    #[serde(default)]
    pub required: bool,
}

#[derive(Clone, Debug)]
pub struct Market {
    root: PathBuf,
    index: MarketIndex,
    policy: MarketPolicy,
}

impl Market {
    pub fn load(path: &Path, policy: MarketPolicy) -> Result<Self, PluginError> {
        let metadata = fs::metadata(path)
            .map_err(|error| PluginError::Install(format!("{}: {error}", path.display())))?;
        if !metadata.is_file() || metadata.len() > MAX_MARKET_BYTES {
            return Err(PluginError::Install(
                "market index is not a bounded regular file".to_string(),
            ));
        }
        let bytes = fs::read(path)
            .map_err(|error| PluginError::Install(format!("{}: {error}", path.display())))?;
        let mut index: MarketIndex = serde_json::from_slice(&bytes)
            .map_err(|error| PluginError::Install(format!("invalid market index: {error}")))?;
        for plugin in &mut index.plugins {
            plugin
                .versions
                .sort_by(|left, right| compare_versions(&right.version, &left.version));
        }
        let root = path
            .parent()
            .ok_or_else(|| PluginError::Install("market index has no parent".to_string()))?
            .canonicalize()
            .map_err(|error| PluginError::Install(format!("market root: {error}")))?;
        validate_index(&index, &root, policy)?;
        Ok(Self {
            root,
            index,
            policy,
        })
    }

    #[must_use]
    pub fn index(&self) -> &MarketIndex {
        &self.index
    }

    #[must_use]
    pub fn search(&self, query: &str) -> Vec<&MarketPlugin> {
        let query = query.trim().to_ascii_lowercase();
        let mut plugins = self
            .index
            .plugins
            .iter()
            .filter(|plugin| {
                if query.is_empty() {
                    return true;
                }
                plugin.id.to_ascii_lowercase().contains(&query)
                    || plugin.name.to_ascii_lowercase().contains(&query)
                    || plugin
                        .description
                        .as_deref()
                        .is_some_and(|text| text.to_ascii_lowercase().contains(&query))
                    || plugin
                        .keywords
                        .iter()
                        .any(|keyword| keyword.to_ascii_lowercase().contains(&query))
            })
            .collect::<Vec<_>>();
        plugins.sort_by(|left, right| left.id.cmp(&right.id));
        plugins
    }

    /// Resolve an exact version and its dependency closure, dependencies first.
    pub fn resolve(
        &self,
        id: &str,
        version: &str,
    ) -> Result<Vec<(String, MarketVersion)>, PluginError> {
        let mut ordered = Vec::new();
        let mut visiting = BTreeSet::new();
        let mut done = BTreeSet::new();
        self.resolve_one(id, version, &mut visiting, &mut done, &mut ordered)?;
        Ok(ordered)
    }

    fn resolve_one(
        &self,
        id: &str,
        version: &str,
        visiting: &mut BTreeSet<String>,
        done: &mut BTreeSet<String>,
        ordered: &mut Vec<(String, MarketVersion)>,
    ) -> Result<(), PluginError> {
        let key = format!("{id}@{version}");
        if done.contains(&key) {
            return Ok(());
        }
        if !visiting.insert(key.clone()) {
            return Err(PluginError::Install(format!(
                "plugin dependency cycle at {key}"
            )));
        }
        let plugin = self
            .index
            .plugins
            .iter()
            .find(|plugin| plugin.id == id)
            .ok_or_else(|| PluginError::Install(format!("market has no plugin {id}")))?;
        let version_entry = plugin
            .versions
            .iter()
            .find(|candidate| candidate.version == version)
            .ok_or_else(|| {
                PluginError::Install(format!("market plugin {id} has no version {version}"))
            })?;
        for dependency in &version_entry.dependencies {
            self.resolve_one(&dependency.id, &dependency.version, visiting, done, ordered)?;
        }
        visiting.remove(&key);
        done.insert(key);
        ordered.push((id.to_string(), version_entry.clone()));
        Ok(())
    }

    /// Install an exact version and its dependency closure into the registry.
    /// Each copied package is digest-checked before it becomes active.
    pub fn install(
        &self,
        registry: &PluginRegistry,
        id: &str,
        version: &str,
    ) -> Result<Vec<String>, PluginError> {
        let closure = self.resolve(id, version)?;
        let mut installed = Vec::new();
        for (plugin_id, version_entry) in closure {
            self.install_one(registry, &plugin_id, &version_entry)?;
            installed.push(plugin_id);
        }
        Ok(installed)
    }

    fn install_one(
        &self,
        registry: &PluginRegistry,
        id: &str,
        version: &MarketVersion,
    ) -> Result<(), PluginError> {
        let source = self.source_dir(&version.path)?;
        let target = registry
            .root()
            .join(PACKAGES_DIR)
            .join(id)
            .join(&version.version);
        if target.exists() {
            fs::remove_dir_all(&target).map_err(|error| PluginError::Install(error.to_string()))?;
        }
        copy_tree(&source, &target)?;
        let manifest_path = target.join(MANIFEST_FILE);
        let loaded = PluginManifest::load(&manifest_path)?;
        if loaded.identity.id != id || loaded.manifest.version != version.version {
            return Err(PluginError::Install(format!(
                "market package {id}@{} does not match its manifest",
                version.version
            )));
        }
        for (key, field) in &version.user_config {
            let Some(declared) = loaded.manifest.user_config.get(key) else {
                return Err(PluginError::Install(format!(
                    "market package {id}@{} declares undeclared user config {key}",
                    version.version
                )));
            };
            if declared.secret != field.secret {
                return Err(PluginError::Install(format!(
                    "market package {id}@{} disagrees about whether {key} is secret",
                    version.version
                )));
            }
        }
        verify_digest(
            id,
            "manifest",
            version.manifest_sha256.as_deref(),
            &loaded.identity.manifest_sha256,
            self.policy.strict,
        )?;
        verify_digest(
            id,
            "tree",
            version.tree_sha256.as_deref(),
            &loaded.identity.tree_sha256,
            self.policy.strict,
        )?;
        verify_digest(
            id,
            "entrypoint",
            version.entrypoint_sha256.as_deref(),
            &loaded.identity.entrypoint_sha256,
            false,
        )?;
        registry.replace(&manifest_path)?;
        let mut state = self.read_state(registry)?;
        let entry = state.plugins.entry(id.to_string()).or_default();
        entry.versions.insert(
            version.version.clone(),
            InstalledVersion {
                path: path_relative(registry.root(), &manifest_path),
                manifest_sha256: loaded.identity.manifest_sha256.clone(),
                tree_sha256: loaded.identity.tree_sha256.clone(),
                entrypoint_sha256: loaded.identity.entrypoint_sha256.clone(),
            },
        );
        entry.active = version.version.clone();
        if entry.history.last() != Some(&version.version) {
            entry.history.push(version.version.clone());
        }
        self.write_state(registry, &state)?;
        Ok(())
    }

    /// Activate the previously installed version after verifying its digests.
    pub fn rollback(&self, registry: &PluginRegistry, id: &str) -> Result<String, PluginError> {
        let mut state = self.read_state(registry)?;
        let entry = state
            .plugins
            .get_mut(id)
            .ok_or_else(|| PluginError::Install(format!("plugin {id} has no market history")))?;
        if entry.history.len() < 2 {
            return Err(PluginError::Install(format!(
                "plugin {id} has no previous version"
            )));
        }
        entry.history.pop();
        let previous =
            entry.history.last().cloned().ok_or_else(|| {
                PluginError::Install(format!("plugin {id} has no previous version"))
            })?;
        let installed = entry.versions.get(&previous).cloned().ok_or_else(|| {
            PluginError::Install(format!("plugin {id} has no record for {previous}"))
        })?;
        let manifest_path = registry.root().join(&installed.path);
        let loaded = PluginManifest::load(&manifest_path)?;
        if loaded.identity.id != id
            || loaded.manifest.version != previous
            || loaded.identity.manifest_sha256 != installed.manifest_sha256
            || loaded.identity.tree_sha256 != installed.tree_sha256
            || loaded.identity.entrypoint_sha256 != installed.entrypoint_sha256
        {
            return Err(PluginError::Untrusted {
                id: id.to_string(),
                manifest_sha256: installed.manifest_sha256,
                entrypoint_sha256: installed.entrypoint_sha256,
                tree_sha256: installed.tree_sha256,
            });
        }
        registry.replace(&manifest_path)?;
        entry.active = previous.clone();
        self.write_state(registry, &state)?;
        Ok(previous)
    }

    /// Remove versions beyond the newest `keep` while retaining the active one.
    /// Returns the removed `id@version` pairs.
    pub fn collect_orphans(
        &self,
        registry: &PluginRegistry,
        keep: usize,
    ) -> Result<Vec<String>, PluginError> {
        let keep = keep.max(1);
        let mut state = self.read_state(registry)?;
        let mut removed = Vec::new();
        for (id, entry) in &mut state.plugins {
            let mut versions = entry.versions.keys().cloned().collect::<Vec<_>>();
            versions.sort_by(|left, right| compare_versions(left, right));
            versions.reverse();
            let mut retained = BTreeSet::new();
            retained.insert(entry.active.clone());
            for version in versions {
                if retained.len() >= keep {
                    break;
                }
                retained.insert(version);
            }
            let drop = entry
                .versions
                .keys()
                .filter(|version| !retained.contains(*version))
                .cloned()
                .collect::<Vec<_>>();
            for version in drop {
                if let Some(installed) = entry.versions.remove(&version) {
                    let package = registry.root().join(PACKAGES_DIR).join(id).join(&version);
                    let _ = fs::remove_dir_all(&package);
                    let _ = installed;
                }
                entry.history.retain(|existing| existing != &version);
                removed.push(format!("{id}@{version}"));
            }
        }
        self.write_state(registry, &state)?;
        Ok(removed)
    }

    fn source_dir(&self, relative: &str) -> Result<PathBuf, PluginError> {
        let candidate = self.root.join(relative);
        let source = candidate
            .canonicalize()
            .map_err(|error| PluginError::Install(format!("{}: {error}", candidate.display())))?;
        if self.policy.strict && !source.starts_with(&self.root) {
            return Err(PluginError::Install(
                "strict market source escapes the index directory".to_string(),
            ));
        }
        if !source.is_dir() {
            return Err(PluginError::Install(
                "market source is not a directory".to_string(),
            ));
        }
        Ok(source)
    }

    fn state_path(&self, registry: &PluginRegistry) -> PathBuf {
        registry.root().join(MARKET_STATE_FILE)
    }

    fn read_state(&self, registry: &PluginRegistry) -> Result<MarketState, PluginError> {
        let path = self.state_path(registry);
        if !path.exists() {
            return Ok(MarketState::default());
        }
        let text =
            fs::read_to_string(&path).map_err(|error| PluginError::Install(error.to_string()))?;
        let state: MarketState =
            serde_json::from_str(&text).map_err(|error| PluginError::Install(error.to_string()))?;
        if state.version != 1 {
            return Err(PluginError::Install(format!(
                "unsupported market state version {}",
                state.version
            )));
        }
        Ok(state)
    }

    fn write_state(
        &self,
        registry: &PluginRegistry,
        state: &MarketState,
    ) -> Result<(), PluginError> {
        fs::create_dir_all(registry.root())
            .map_err(|error| PluginError::Install(error.to_string()))?;
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(registry.root().join(MARKET_LOCK_FILE))
            .map_err(|error| PluginError::Install(error.to_string()))?;
        lock.lock_exclusive()
            .map_err(|error| PluginError::Install(error.to_string()))?;
        let data = serde_json::to_vec_pretty(state)
            .map_err(|error| PluginError::Install(error.to_string()))?;
        let path = self.state_path(registry);
        let temporary = path.with_extension("tmp");
        fs::write(&temporary, &data).map_err(|error| PluginError::Install(error.to_string()))?;
        fs::rename(&temporary, &path).map_err(|error| PluginError::Install(error.to_string()))?;
        let _ = FileExt::unlock(&lock);
        Ok(())
    }

    /// Installed versions and the active one for a plugin, from the market state.
    #[must_use]
    pub fn installed_versions(
        &self,
        registry: &PluginRegistry,
        id: &str,
    ) -> Option<(String, Vec<String>, Vec<String>)> {
        let state = self.read_state(registry).ok()?;
        let entry = state.plugins.get(id)?;
        let mut versions = entry.versions.keys().cloned().collect::<Vec<_>>();
        versions.sort_by(|left, right| compare_versions(left, right));
        versions.reverse();
        Some((entry.active.clone(), versions, entry.history.clone()))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct MarketState {
    #[serde(default = "state_version")]
    version: u32,
    #[serde(default)]
    plugins: BTreeMap<String, MarketStateEntry>,
}

impl Default for MarketState {
    fn default() -> Self {
        Self {
            version: 1,
            plugins: BTreeMap::new(),
        }
    }
}

fn state_version() -> u32 {
    1
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct MarketStateEntry {
    #[serde(default)]
    active: String,
    #[serde(default)]
    history: Vec<String>,
    #[serde(default)]
    versions: BTreeMap<String, InstalledVersion>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct InstalledVersion {
    path: PathBuf,
    manifest_sha256: String,
    tree_sha256: String,
    entrypoint_sha256: String,
}

fn validate_index(
    index: &MarketIndex,
    root: &Path,
    policy: MarketPolicy,
) -> Result<(), PluginError> {
    if index.format != MARKET_FORMAT {
        return Err(PluginError::Install(format!(
            "unsupported market format {}",
            index.format
        )));
    }
    if index.plugins.len() > MAX_MARKET_PLUGINS {
        return Err(PluginError::Install(
            "market has too many plugins".to_string(),
        ));
    }
    let mut ids = BTreeSet::new();
    for plugin in &index.plugins {
        if !valid_id(&plugin.id) || !ids.insert(plugin.id.clone()) {
            return Err(PluginError::Install(format!(
                "invalid or duplicate market plugin id {}",
                plugin.id
            )));
        }
        if plugin.name.trim().is_empty() || plugin.versions.is_empty() {
            return Err(PluginError::Install(format!(
                "market plugin {} has no name or versions",
                plugin.id
            )));
        }
        if plugin.versions.len() > MAX_MARKET_VERSIONS {
            return Err(PluginError::Install(format!(
                "market plugin {} has too many versions",
                plugin.id
            )));
        }
        let mut versions = BTreeSet::new();
        for version in &plugin.versions {
            if Version::parse(&version.version).is_err()
                || !versions.insert(version.version.clone())
            {
                return Err(PluginError::Install(format!(
                    "market plugin {} has an invalid or duplicate version {}",
                    plugin.id, version.version
                )));
            }
            let path = Path::new(&version.path);
            if path.is_absolute()
                || path
                    .components()
                    .any(|component| !matches!(component, Component::Normal(_)))
            {
                return Err(PluginError::Install(format!(
                    "market plugin {} has an unsafe source path",
                    plugin.id
                )));
            }
            if policy.strict && version.manifest_sha256.is_none() {
                return Err(PluginError::Install(format!(
                    "strict market requires a manifest digest for {}@{}",
                    plugin.id, version.version
                )));
            }
            if policy.strict && version.tree_sha256.is_none() {
                return Err(PluginError::Install(format!(
                    "strict market requires a tree digest for {}@{}",
                    plugin.id, version.version
                )));
            }
            for digest in [
                version.manifest_sha256.as_deref(),
                version.tree_sha256.as_deref(),
                version.entrypoint_sha256.as_deref(),
            ]
            .into_iter()
            .flatten()
            {
                if !valid_digest(digest) {
                    return Err(PluginError::Install(format!(
                        "market plugin {} has an invalid digest",
                        plugin.id
                    )));
                }
            }
            for dependency in &version.dependencies {
                if !valid_id(&dependency.id) || Version::parse(&dependency.version).is_err() {
                    return Err(PluginError::Install(format!(
                        "market plugin {} has an invalid dependency",
                        plugin.id
                    )));
                }
            }
            for (key, field) in &version.user_config {
                if !valid_config_key(key) || field.description.len() > 512 {
                    return Err(PluginError::Install(format!(
                        "market plugin {} has an invalid user config field",
                        plugin.id
                    )));
                }
            }
        }
    }
    let _ = root;
    Ok(())
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.chars().all(|character| {
            character.is_ascii_lowercase()
                || character.is_ascii_digit()
                || matches!(character, '-' | '_')
        })
        && !id.contains("__")
        && !id.starts_with('_')
        && !id.ends_with('_')
}

fn valid_config_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 128
        && !key.starts_with(|character: char| character.is_ascii_digit())
        && key
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .chars()
            .all(|character| character.is_ascii_hexdigit() && !character.is_ascii_uppercase())
}

fn verify_digest(
    id: &str,
    label: &str,
    declared: Option<&str>,
    actual: &str,
    required: bool,
) -> Result<(), PluginError> {
    match declared {
        Some(declared) if declared != actual => Err(PluginError::Install(format!(
            "market plugin {id} {label} digest does not match"
        ))),
        None if required => Err(PluginError::Install(format!(
            "market plugin {id} {label} digest is required"
        ))),
        _ => Ok(()),
    }
}

fn copy_tree(source: &Path, target: &Path) -> Result<(), PluginError> {
    fs::create_dir_all(target).map_err(|error| PluginError::Install(error.to_string()))?;
    let mut files = 0usize;
    let mut bytes = 0u64;
    copy_dir(source, target, 0, &mut files, &mut bytes)
}

fn copy_dir(
    source: &Path,
    target: &Path,
    depth: usize,
    files: &mut usize,
    bytes: &mut u64,
) -> Result<(), PluginError> {
    if depth > 64 {
        return Err(PluginError::Install(
            "market package is too deep".to_string(),
        ));
    }
    for entry in fs::read_dir(source).map_err(|error| PluginError::Install(error.to_string()))? {
        let entry = entry.map_err(|error| PluginError::Install(error.to_string()))?;
        let file_type = entry
            .file_type()
            .map_err(|error| PluginError::Install(error.to_string()))?;
        let from = entry.path();
        let to = target.join(entry.file_name());
        if file_type.is_symlink() {
            return Err(PluginError::Install(
                "market packages must not contain symlinks".to_string(),
            ));
        }
        if file_type.is_dir() {
            fs::create_dir_all(&to).map_err(|error| PluginError::Install(error.to_string()))?;
            copy_dir(&from, &to, depth + 1, files, bytes)?;
        } else if file_type.is_file() {
            *files += 1;
            let size = entry
                .metadata()
                .map_err(|error| PluginError::Install(error.to_string()))?
                .len();
            *bytes = bytes.saturating_add(size);
            if *files > MAX_TREE_FILES || *bytes > MAX_TREE_BYTES {
                return Err(PluginError::Install(
                    "market package exceeds its size limits".to_string(),
                ));
            }
            fs::copy(&from, &to).map_err(|error| PluginError::Install(error.to_string()))?;
        }
    }
    Ok(())
}

fn path_relative(root: &Path, path: &Path) -> PathBuf {
    path.strip_prefix(root).unwrap_or(path).to_path_buf()
}

fn compare_versions(left: &str, right: &str) -> std::cmp::Ordering {
    match (Version::parse(left), Version::parse(right)) {
        (Ok(left), Ok(right)) => left.cmp(&right),
        _ => left.cmp(right),
    }
}

/// SHA-256 digest of a byte slice in the registry's lowercase-hex form.
#[must_use]
pub fn digest_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}
