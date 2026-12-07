//! Versioned plugin market: index validation, dependency closure, digest-bound
//! install/update/rollback, user-config declarations, and orphan collection.
//!
//! The market copies an exact version into the registry-owned package store,
//! verifies its declared digests, and only then replaces the active registry
//! entry. A separate state file records every installed version so rollback and
//! garbage collection never depend on the remote index.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use fs2::FileExt;
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::manifest::{PluginManifest, MANIFEST_FILE, MAX_TREE_BYTES, MAX_TREE_FILES};
use crate::signature::{
    canonical_index_bytes, canonical_version_bytes, verify_signed_payload, TrustedPublisherKey,
};
use crate::trust::PluginRegistry;
use crate::PluginError;

pub const MARKET_FORMAT: u32 = 1;
pub const MARKET_FILE: &str = "market.json";
pub const MARKET_STATE_FILE: &str = "market-state.json";
pub const MARKET_LOCK_FILE: &str = "market.lock";
pub const PACKAGES_DIR: &str = "packages";
pub const MAX_MARKET_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_MARKET_PLUGINS: usize = 1_000;
pub const MAX_MARKET_VERSIONS: usize = 100;
const REMOTE_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MarketPolicy {
    /// Require declared manifest and tree digests, and keep every source path
    /// under the index directory. Enterprise deployments enable this.
    pub strict: bool,
    /// Require valid Ed25519 publisher signatures on both the index and every
    /// installed plugin version.
    pub require_signature: bool,
    /// Trusted Ed25519 publisher public keys keyed by `key_id` + `publisher`.
    pub trusted_keys: Vec<TrustedPublisherKey>,
    /// Optional allowlist of accepted publisher identifiers. Empty allows any
    /// non-revoked publisher present in `trusted_keys`.
    pub allowed_publishers: Vec<String>,
    /// Allow plain `http://` remote market URLs instead of requiring HTTPS.
    pub allow_http: bool,
    /// Allow loopback/private-network remote URLs (intended for offline tests).
    pub allow_private_urls: bool,
}

impl MarketPolicy {
    #[must_use]
    pub fn with_strict(strict: bool) -> Self {
        Self {
            strict,
            ..Self::default()
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MarketIndex {
    pub format: u32,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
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

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MarketVersion {
    pub version: String,
    /// Relative POSIX directory under the index directory or remote base URL.
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entrypoint_sha256: Option<String>,
    /// Relative files to download for remote package trees. Defaults to `["plugin.json"]`
    /// when omitted on remote entries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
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
enum MarketOrigin {
    Local(PathBuf),
    Remote { base_url: reqwest::Url },
}

#[derive(Clone, Debug)]
pub struct Market {
    origin: MarketOrigin,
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
        let root = path
            .parent()
            .ok_or_else(|| PluginError::Install("market index has no parent".to_string()))?
            .canonicalize()
            .map_err(|error| PluginError::Install(format!("market root: {error}")))?;
        Self::from_bytes(&bytes, MarketOrigin::Local(root), policy)
    }

    /// Loads and verifies a remote HTTP(S) market index, caching verified bytes
    /// under `cache_dir` for offline fallback when the network is unavailable.
    pub fn load_remote(
        url: &str,
        cache_dir: &Path,
        policy: MarketPolicy,
    ) -> Result<Self, PluginError> {
        let (parsed, resolved_addrs) = validate_remote_url(url, &policy)?;
        let cache_key = digest_bytes(parsed.as_str().as_bytes());
        let cache_file = cache_dir
            .join("market-cache")
            .join(format!("{cache_key}.json"));
        let bytes = match fetch_url_bytes(&parsed, resolved_addrs, MAX_MARKET_BYTES) {
            Ok(bytes) => {
                let parsed_market = Self::from_bytes(
                    &bytes,
                    MarketOrigin::Remote {
                        base_url: base_dir_url(&parsed),
                    },
                    policy,
                )?;
                if let Some(parent) = cache_file.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                let _ = fs::write(&cache_file, &bytes);
                return Ok(parsed_market);
            }
            Err(fetch_error) => {
                if cache_file.is_file() {
                    fs::read(&cache_file).map_err(|_| fetch_error)?
                } else {
                    return Err(fetch_error);
                }
            }
        };
        Self::from_bytes(
            &bytes,
            MarketOrigin::Remote {
                base_url: base_dir_url(&parsed),
            },
            policy,
        )
    }

    /// Loads either a remote `http(s)://` URL or a local index path resolved
    /// against `workspace`.
    pub fn load_source(
        source: &str,
        workspace: &Path,
        cache_dir: &Path,
        policy: MarketPolicy,
    ) -> Result<Self, PluginError> {
        let trimmed = source.trim();
        if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
            Self::load_remote(trimmed, cache_dir, policy)
        } else {
            let path = Path::new(trimmed);
            let resolved = if path.is_absolute() {
                path.to_path_buf()
            } else {
                workspace.join(path)
            };
            Self::load(&resolved, policy)
        }
    }

    fn from_bytes(
        bytes: &[u8],
        origin: MarketOrigin,
        policy: MarketPolicy,
    ) -> Result<Self, PluginError> {
        let mut index: MarketIndex = serde_json::from_slice(bytes)
            .map_err(|error| PluginError::Install(format!("invalid market index: {error}")))?;
        let index_payload = canonical_index_bytes(&index)?;
        verify_signed_payload(
            "market index",
            index.publisher.as_deref(),
            index.key_id.as_deref(),
            index.signature.as_deref(),
            &index_payload,
            &policy,
        )?;
        validate_index(&index, &policy)?;
        for plugin in &mut index.plugins {
            plugin
                .versions
                .sort_by(|left, right| compare_versions(&right.version, &left.version));
        }
        Ok(Self {
            origin,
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
        let version_payload = canonical_version_bytes(id, version);
        verify_signed_payload(
            &format!("market plugin {id}@{}", version.version),
            version.publisher.as_deref(),
            version.key_id.as_deref(),
            version.signature.as_deref(),
            &version_payload,
            &self.policy,
        )?;
        let staging_dir = registry.root().join(".staging").join(format!(
            "{id}-{}-{}",
            version.version,
            std::process::id()
        ));
        if staging_dir.exists() {
            let _ = fs::remove_dir_all(&staging_dir);
        }
        struct StageGuard(PathBuf);
        impl Drop for StageGuard {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _stage_guard = StageGuard(staging_dir.clone());
        match &self.origin {
            MarketOrigin::Local(root) => {
                let source = self.source_dir(root, &version.path)?;
                copy_tree(&source, &staging_dir)?;
            }
            MarketOrigin::Remote { base_url } => {
                fetch_remote_package(base_url, version, &staging_dir, &self.policy)?;
            }
        }
        let staged_manifest = staging_dir.join(MANIFEST_FILE);
        let loaded = PluginManifest::load(&staged_manifest)?;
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

        let target = registry
            .root()
            .join(PACKAGES_DIR)
            .join(id)
            .join(&version.version);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|error| PluginError::Install(error.to_string()))?;
        }
        let backup = target.with_extension(format!("bak-{}", std::process::id()));
        if backup.exists() {
            let _ = fs::remove_dir_all(&backup);
        }
        let had_target = target.exists();
        if had_target {
            fs::rename(&target, &backup)
                .map_err(|error| PluginError::Install(error.to_string()))?;
        }
        if let Err(error) = fs::rename(&staging_dir, &target) {
            if had_target {
                let _ = fs::rename(&backup, &target);
            }
            return Err(PluginError::Install(error.to_string()));
        }

        let manifest_path = target.join(MANIFEST_FILE);
        let previous_state = self.read_state(registry)?;
        let mut next_state = previous_state.clone();
        let entry = next_state.plugins.entry(id.to_string()).or_default();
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
        if let Err(error) = self.write_state(registry, &next_state) {
            let _ = fs::remove_dir_all(&target);
            if had_target {
                let _ = fs::rename(&backup, &target);
            }
            return Err(error);
        }
        if let Err(error) = registry.replace(&manifest_path) {
            let _ = self.write_state(registry, &previous_state);
            let _ = fs::remove_dir_all(&target);
            if had_target {
                let _ = fs::rename(&backup, &target);
            }
            return Err(error);
        }
        if had_target {
            let _ = fs::remove_dir_all(&backup);
        }
        Ok(())
    }

    /// Updates an installed plugin to the highest semver version in this
    /// market index (and its dependency closure), returning the new version.
    pub fn update(&self, registry: &PluginRegistry, id: &str) -> Result<String, PluginError> {
        let plugin = self
            .index
            .plugins
            .iter()
            .find(|plugin| plugin.id == id)
            .ok_or_else(|| PluginError::Install(format!("market plugin {id} was not found")))?;
        let latest = plugin
            .versions
            .first()
            .ok_or_else(|| PluginError::Install(format!("market plugin {id} has no versions")))?
            .version
            .clone();
        self.install(registry, id, &latest)?;
        Ok(latest)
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
        if let Some(version_entry) = self
            .index
            .plugins
            .iter()
            .find(|plugin| plugin.id == id)
            .and_then(|plugin| {
                plugin
                    .versions
                    .iter()
                    .find(|version| version.version == previous)
            })
        {
            let payload = canonical_version_bytes(id, version_entry);
            verify_signed_payload(
                &format!("market plugin {id}@{previous}"),
                version_entry.publisher.as_deref(),
                version_entry.key_id.as_deref(),
                version_entry.signature.as_deref(),
                &payload,
                &self.policy,
            )?;
        }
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

    fn source_dir(&self, root: &Path, relative: &str) -> Result<PathBuf, PluginError> {
        let candidate = root.join(relative);
        let source = candidate
            .canonicalize()
            .map_err(|error| PluginError::Install(format!("{}: {error}", candidate.display())))?;
        if self.policy.strict && !source.starts_with(root) {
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
        let temporary = path.with_extension(format!("tmp-{}", std::process::id()));
        {
            let mut file = fs::File::create(&temporary)
                .map_err(|error| PluginError::Install(error.to_string()))?;
            std::io::Write::write_all(&mut file, &data)
                .map_err(|error| PluginError::Install(error.to_string()))?;
            file.sync_all()
                .map_err(|error| PluginError::Install(error.to_string()))?;
        }
        if let Err(error) = fs::rename(&temporary, &path) {
            let _ = fs::remove_file(&temporary);
            return Err(PluginError::Install(error.to_string()));
        }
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

fn validate_index(index: &MarketIndex, policy: &MarketPolicy) -> Result<(), PluginError> {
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
            validate_rel_path(&version.path, &plugin.id)?;
            for file in &version.files {
                validate_rel_path(file, &plugin.id)?;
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
            let version_payload = canonical_version_bytes(&plugin.id, version);
            verify_signed_payload(
                &format!("market plugin {}@{}", plugin.id, version.version),
                version.publisher.as_deref(),
                version.key_id.as_deref(),
                version.signature.as_deref(),
                &version_payload,
                policy,
            )?;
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
    Ok(())
}

fn validate_rel_path(relative: &str, id: &str) -> Result<(), PluginError> {
    if relative.is_empty() || relative.contains('\0') || relative.contains('\\') {
        return Err(PluginError::Install(format!(
            "market plugin {id} has an unsafe source path"
        )));
    }
    let path = Path::new(relative);
    if path.is_absolute()
        || path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(PluginError::Install(format!(
            "market plugin {id} has an unsafe source path"
        )));
    }
    Ok(())
}

fn validate_remote_url(
    raw: &str,
    policy: &MarketPolicy,
) -> Result<(reqwest::Url, Option<Vec<std::net::SocketAddr>>), PluginError> {
    use std::net::ToSocketAddrs;
    let url = reqwest::Url::parse(raw)
        .map_err(|error| PluginError::Install(format!("invalid market URL: {error}")))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(PluginError::Install(
            "market URL must not embed credentials".to_string(),
        ));
    }
    match url.scheme() {
        "https" => {}
        "http" if policy.allow_http => {}
        "http" => {
            return Err(PluginError::Install(
                "remote plugin market requires HTTPS unless allow_http is enabled".to_string(),
            ))
        }
        other => {
            return Err(PluginError::Install(format!(
                "unsupported market URL scheme `{other}`"
            )))
        }
    }
    let Some(host) = url.host_str() else {
        return Err(PluginError::Install(
            "market URL is missing a host".to_string(),
        ));
    };
    let normalized = aox_types::normalized_host(host);
    if policy.allow_private_urls {
        return Ok((url, None));
    }
    if normalized.eq_ignore_ascii_case("localhost")
        || normalized.ends_with(".localhost")
        || normalized.ends_with(".local")
    {
        return Err(PluginError::Install(
            "remote plugin market URL targets a private or loopback host".to_string(),
        ));
    }
    if let Ok(ip) = normalized.parse::<std::net::IpAddr>() {
        if aox_types::is_private_address(ip) {
            return Err(PluginError::Install(
                "remote plugin market URL targets a private or loopback host".to_string(),
            ));
        }
        return Ok((url, None));
    }
    let port = url
        .port_or_known_default()
        .ok_or_else(|| PluginError::Install("market URL has no known port".to_string()))?;
    let addrs = (normalized, port)
        .to_socket_addrs()
        .map_err(|error| PluginError::Install(format!("market host lookup failed: {error}")))?
        .collect::<Vec<_>>();
    if addrs.is_empty() {
        return Err(PluginError::Install(
            "market host did not resolve".to_string(),
        ));
    }
    if let Some(blocked) = addrs
        .iter()
        .find(|addr| aox_types::is_private_address(addr.ip()))
    {
        return Err(PluginError::Install(format!(
            "remote plugin market URL resolves to a private or loopback address ({})",
            blocked.ip()
        )));
    }
    Ok((url, Some(addrs)))
}

fn base_dir_url(url: &reqwest::Url) -> reqwest::Url {
    let mut base = url.clone();
    base.set_query(None);
    base.set_fragment(None);
    if !base.path().ends_with('/') {
        let parent = base
            .path()
            .rsplit_once('/')
            .map_or("/", |(prefix, _)| prefix);
        let dir = if parent.is_empty() {
            "/".to_string()
        } else {
            format!("{parent}/")
        };
        base.set_path(&dir);
    }
    base
}

fn fetch_url_bytes(
    url: &reqwest::Url,
    resolved_addrs: Option<Vec<std::net::SocketAddr>>,
    max_bytes: u64,
) -> Result<Vec<u8>, PluginError> {
    let url = url.clone();
    std::thread::spawn(move || {
        let mut builder = reqwest::blocking::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(REMOTE_TIMEOUT);
        if let Some(addrs) = &resolved_addrs {
            if let Some(host) = url.host_str() {
                builder = builder.resolve_to_addrs(host, addrs);
            }
        }
        let client = builder
            .build()
            .map_err(|error| PluginError::Install(format!("HTTP client error: {error}")))?;
        let mut response = client
            .get(url)
            .send()
            .map_err(|error| PluginError::Install(format!("market fetch failed: {error}")))?;
        if !response.status().is_success() {
            return Err(PluginError::Install(format!(
                "market fetch returned HTTP {}",
                response.status()
            )));
        }
        if let Some(len) = response.content_length() {
            if len > max_bytes {
                return Err(PluginError::Install(
                    "remote market payload exceeds size limit".to_string(),
                ));
            }
        }
        let mut out = Vec::new();
        let mut reader = (&mut response).take(max_bytes.saturating_add(1));
        reader
            .read_to_end(&mut out)
            .map_err(|error| PluginError::Install(format!("market read failed: {error}")))?;
        if out.len() as u64 > max_bytes {
            return Err(PluginError::Install(
                "remote market payload exceeds size limit".to_string(),
            ));
        }
        Ok(out)
    })
    .join()
    .map_err(|_| PluginError::Install("market fetch thread panicked".to_string()))?
}

fn fetch_remote_package(
    base_url: &reqwest::Url,
    version: &MarketVersion,
    target: &Path,
    policy: &MarketPolicy,
) -> Result<(), PluginError> {
    let dir_prefix = format!("{}/", version.path.trim_matches('/'));
    let package_base = base_url
        .join(&dir_prefix)
        .map_err(|error| PluginError::Install(format!("invalid remote package path: {error}")))?;
    let files: Vec<String> = if version.files.is_empty() {
        vec![MANIFEST_FILE.to_string()]
    } else {
        version.files.clone()
    };
    if files.len() > MAX_TREE_FILES {
        return Err(PluginError::Install(
            "remote market package exceeds file count limit".to_string(),
        ));
    }
    fs::create_dir_all(target).map_err(|error| PluginError::Install(error.to_string()))?;
    let mut total_bytes: u64 = 0;
    for rel in files {
        validate_rel_path(&rel, &version.version)?;
        let file_url = package_base
            .join(&rel)
            .map_err(|error| PluginError::Install(format!("invalid file URL {rel}: {error}")))?;
        let (_, addrs) = validate_remote_url(file_url.as_str(), policy)?;
        let remaining = MAX_TREE_BYTES.saturating_sub(total_bytes);
        if remaining == 0 {
            return Err(PluginError::Install(
                "remote market package exceeds byte limit".to_string(),
            ));
        }
        let bytes = fetch_url_bytes(&file_url, addrs, remaining)?;
        total_bytes = total_bytes.saturating_add(bytes.len() as u64);
        let dest = target.join(&rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|error| PluginError::Install(error.to_string()))?;
        }
        fs::write(&dest, &bytes).map_err(|error| PluginError::Install(error.to_string()))?;
    }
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
        if file_type.is_symlink() || is_windows_reparse_point(&from) {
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

#[cfg(windows)]
fn is_windows_reparse_point(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    fs::symlink_metadata(path)
        .map(|metadata| (metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0)
        .unwrap_or(true)
}

#[cfg(not(windows))]
fn is_windows_reparse_point(_path: &Path) -> bool {
    false
}

/// SHA-256 digest of a byte slice in the registry's lowercase-hex form.
#[must_use]
pub fn digest_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}
