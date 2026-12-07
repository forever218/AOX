//! Data-only plugin manifests, digest-bound install registry, and an MCP-backed host.
#![forbid(unsafe_code)]

mod host;
mod manifest;
mod market;
mod signature;
mod trust;

pub use host::PluginHost;
pub use manifest::{
    LoadedPlugin, PluginCapabilities, PluginContributions, PluginIdentity, PluginManifest,
    PluginPromptSection, PluginSandbox, ResolvedContributions, UserConfigField, MANIFEST_FILE,
    MANIFEST_SCHEMA_VERSION, MANIFEST_SCHEMA_VERSION_V2, MAX_CONTRIBUTIONS_PER_KIND,
    MAX_CONTRIBUTION_REFS, MAX_ENTRYPOINT_BYTES, MAX_MANIFEST_BYTES, MAX_PROMPT_SECTIONS_BYTES,
    MAX_PROMPT_SECTION_BYTES, MAX_TREE_BYTES, MAX_TREE_FILES, PLUGIN_API_VERSION,
};
pub use market::{
    digest_bytes, Market, MarketDependency, MarketIndex, MarketPlugin, MarketPolicy,
    MarketUserConfig, MarketVersion, MARKET_FILE, MARKET_FORMAT,
};
pub use signature::{
    canonical_index_bytes, canonical_version_bytes, sign_market_index, sign_market_version,
    verify_ed25519, Ed25519Signer, TrustedPublisherKey,
};
pub use trust::{
    default_plugin_registry, project_plugin_registry, InstalledPlugin, InstalledPluginInfo,
    PluginGrant, PluginRegistry, TrustedPlugin,
};

/// Compatibility name for the API-only installer surface.
pub type PluginInstaller = PluginRegistry;

#[derive(Debug, thiserror::Error)]
pub enum PluginError {
    #[error("plugin manifest error: {0}")]
    Manifest(String),
    #[error("plugin registry error: {0}")]
    Registry(String),
    #[error("plugin install error: {0}")]
    Install(String),
    #[error("plugin grant error: {0}")]
    Grant(String),
    #[error("plugin {0} is not installed")]
    NotInstalled(String),
    #[error("plugin {0} is disabled")]
    Disabled(String),
    #[error("plugin requires API version {required}; this build supports up to {supported}")]
    IncompatibleApi { required: u32, supported: u32 },
    #[error("plugin conflict: {0}")]
    Conflict(String),
    #[error("plugin {id} failed its digest check (manifest {manifest_sha256}, entrypoint {entrypoint_sha256}, tree {tree_sha256})")]
    Untrusted {
        id: String,
        manifest_sha256: String,
        entrypoint_sha256: String,
        tree_sha256: String,
    },
    #[error("plugin host error: {0}")]
    Host(String),
}
