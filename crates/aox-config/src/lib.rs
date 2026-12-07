#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use aox_types::PermissionMode;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub mod options;

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct AoxConfig {
    #[serde(default)]
    pub provider: ProviderConfig,
    /// Named provider routes. Empty keeps the legacy `[provider]` route.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub providers: BTreeMap<String, ProviderDefinition>,
    #[serde(default)]
    pub agent: AgentSettings,
    #[serde(default)]
    pub permissions: PermissionSettings,
    #[serde(default)]
    pub tools: ToolSettings,
    #[serde(default)]
    pub cache: CacheSettings,
    #[serde(default)]
    pub web: WebSettings,
    #[serde(default)]
    pub compaction: CompactionSettings,
    #[serde(default)]
    pub session: SessionSettings,
    #[serde(default)]
    pub ui: UiSettings,
    #[serde(default)]
    pub mcp: McpSettings,
    #[serde(default)]
    pub lsp: LspSettings,
    #[serde(default)]
    pub subagent: SubagentSettings,
    #[serde(default)]
    pub plugins: PluginSettings,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hooks: Vec<aox_hooks::HookConfig>,
    #[serde(default)]
    pub profiles: ProfilesSettings,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CacheTtl {
    #[default]
    FiveMinutes,
    OneHour,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CacheScope {
    #[default]
    Org,
    Global,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CacheSettings {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub ttl: CacheTtl,
    #[serde(default)]
    pub scope: CacheScope,
    #[serde(default = "default_true")]
    pub message_breakpoint: bool,
}

impl Default for CacheSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            ttl: CacheTtl::FiveMinutes,
            scope: CacheScope::Org,
            message_breakpoint: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct WebSettings {
    /// Web tools are absent unless the host enables this table.
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_hosts: Vec<String>,
    #[serde(default = "default_web_max_bytes")]
    pub max_bytes: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search_api_key_env: Option<String>,
    #[serde(default = "default_web_timeout_ms")]
    pub request_timeout_ms: u64,
}

const fn default_web_max_bytes() -> usize {
    1024 * 1024
}

const fn default_web_timeout_ms() -> u64 {
    30_000
}

impl Default for WebSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            allowed_hosts: Vec::new(),
            max_bytes: default_web_max_bytes(),
            search_endpoint: None,
            search_api_key_env: None,
            request_timeout_ms: default_web_timeout_ms(),
        }
    }
}

/// Named, ordered profile definitions over registered patch ids.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProfilesSettings {
    /// Profile applied when none is requested explicitly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<String>,
    #[serde(default)]
    pub definitions: BTreeMap<String, ProfileDefinition>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProfileDefinition {
    /// Patch ids applied in order; ids are resolved by the runtime registry.
    #[serde(default)]
    pub patches: Vec<String>,
    /// Ordered plugin ids; `None` keeps every enabled plugin, `Some([])` keeps
    /// none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugins: Option<Vec<String>>,
    /// Ordered MCP server names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp_servers: Option<Vec<String>>,
    /// Ordered hook ids. Plugin hooks use `plugin:<id>/<path>#<index>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hooks: Option<Vec<String>>,
    /// Ordered skill names from the merged skill catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<String>>,
    /// Ordered agent preset names from the merged preset catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agents: Option<Vec<String>>,
}

/// Ordered, optional capability selections. Absent means "leave this kind as
/// assembled"; present means an exact allowlist in the listed order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProfileCapabilities {
    pub plugins: Option<Vec<String>>,
    pub mcp_servers: Option<Vec<String>>,
    pub hooks: Option<Vec<String>>,
    pub skills: Option<Vec<String>>,
    pub agents: Option<Vec<String>>,
}

impl ProfileCapabilities {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.plugins.is_none()
            && self.mcp_servers.is_none()
            && self.hooks.is_none()
            && self.skills.is_none()
            && self.agents.is_none()
    }
}

/// One resolved profile: its name, ordered patch ids, and ordered capability
/// selections.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfilePlan {
    pub name: String,
    pub patches: Vec<String>,
    pub capabilities: ProfileCapabilities,
}

/// Resolves the requested profile, or the configured active profile.
pub fn resolve_profile(
    settings: &ProfilesSettings,
    requested: Option<&str>,
) -> Result<Option<ProfilePlan>, ConfigError> {
    let name = requested
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .or_else(|| settings.active.clone())
        .filter(|name| !name.is_empty());
    let Some(name) = name else {
        return Ok(None);
    };
    let Some(definition) = settings.definitions.get(&name) else {
        return Err(ConfigError {
            origin: ConfigSource::User,
            key: "profiles.active".to_string(),
            message: format!("unknown profile: {name}"),
        });
    };
    let capabilities = ProfileCapabilities {
        plugins: definition.plugins.clone(),
        mcp_servers: definition.mcp_servers.clone(),
        hooks: definition.hooks.clone(),
        skills: definition.skills.clone(),
        agents: definition.agents.clone(),
    };
    if definition.patches.is_empty() && capabilities.is_empty() {
        return Err(ConfigError {
            origin: ConfigSource::User,
            key: format!("profiles.definitions.{name}"),
            message: "a profile must name at least one patch or capability list".to_string(),
        });
    }
    let mut seen = std::collections::BTreeSet::new();
    for id in &definition.patches {
        if id.is_empty() || id.chars().any(char::is_whitespace) {
            return Err(ConfigError {
                origin: ConfigSource::User,
                key: format!("profiles.definitions.{name}.patches"),
                message: format!("invalid patch id: {id:?}"),
            });
        }
        if !seen.insert(id) {
            return Err(ConfigError {
                origin: ConfigSource::User,
                key: format!("profiles.definitions.{name}.patches"),
                message: format!("duplicate patch id: {id}"),
            });
        }
    }
    for (field, refs) in [
        ("plugins", &capabilities.plugins),
        ("mcp_servers", &capabilities.mcp_servers),
        ("hooks", &capabilities.hooks),
        ("skills", &capabilities.skills),
        ("agents", &capabilities.agents),
    ] {
        validate_profile_refs(&name, field, refs.as_deref())?;
    }
    Ok(Some(ProfilePlan {
        name,
        patches: definition.patches.clone(),
        capabilities,
    }))
}

fn validate_profile_refs(
    profile: &str,
    field: &str,
    refs: Option<&[String]>,
) -> Result<(), ConfigError> {
    let Some(refs) = refs else {
        return Ok(());
    };
    if refs.len() > 64 {
        return Err(ConfigError {
            origin: ConfigSource::User,
            key: format!("profiles.definitions.{profile}.{field}"),
            message: "a capability list may name at most 64 references".to_string(),
        });
    }
    let mut seen = std::collections::BTreeSet::new();
    for reference in refs {
        if reference.is_empty()
            || reference.chars().count() > 128
            || reference
                .chars()
                .any(|character| character.is_whitespace() || character.is_control())
        {
            return Err(ConfigError {
                origin: ConfigSource::User,
                key: format!("profiles.definitions.{profile}.{field}"),
                message: format!("invalid capability reference: {reference:?}"),
            });
        }
        if !seen.insert(reference) {
            return Err(ConfigError {
                origin: ConfigSource::User,
                key: format!("profiles.definitions.{profile}.{field}"),
                message: format!("duplicate capability reference: {reference}"),
            });
        }
    }
    Ok(())
}

/// Resolves the legacy route or validates the named provider catalog.
///
/// The returned plan is runtime input: it contains no network state. A named
/// catalog must define `[provider.default]`; a legacy-only config synthesizes
/// one from `[provider]`/`fallback_*`.
pub fn resolve_catalog(config: &AoxConfig) -> Result<CatalogPlan, ConfigError> {
    let mut providers = config.providers.clone();
    for (id, provider) in &providers {
        validate_provider(id, provider, false)?;
    }

    let (default, legacy) = if let Some(default) = &config.provider.default {
        if !providers.contains_key(&default.provider)
            && default.provider == format!("legacy-{}", config.provider.name.trim())
        {
            let _ = synthesize_legacy_route(config, &mut providers)?;
        }
        validate_route(&providers, default, "provider.default")?;
        (default.clone(), false)
    } else if config.providers.is_empty() || config.provider.explicit {
        let route = synthesize_legacy_route(config, &mut providers)?;
        (route, true)
    } else {
        return Err(catalog_error(
            "provider.default",
            "named providers require provider.default; legacy provider defaults are not explicit",
        ));
    };

    let fallback = if let Some(fallback) = &config.provider.fallback {
        validate_route(&providers, fallback, "provider.fallback")?;
        Some(fallback.clone())
    } else {
        let fallback_provider = config
            .agent
            .fallback_provider
            .as_deref()
            .filter(|value| !value.is_empty());
        let fallback_model = config
            .agent
            .fallback_model
            .as_deref()
            .filter(|value| !value.is_empty());
        match (fallback_provider, fallback_model) {
            (Some(provider), Some(model)) => {
                let id = unique_provider_id(&providers, &format!("legacy-fallback-{provider}"));
                providers.insert(
                    id.clone(),
                    legacy_provider(
                        provider,
                        format!("Legacy fallback ({provider})"),
                        config.agent.fallback_base_url.clone(),
                        config.agent.fallback_api_key_env.clone(),
                        model,
                        config.provider.context_window,
                    )?,
                );
                Some(RouteSelectionConfig {
                    provider: id,
                    model: model.to_string(),
                    reasoning_effort: None,
                })
            }
            _ => None,
        }
    };

    Ok(CatalogPlan {
        providers,
        default,
        fallback,
        legacy,
    })
}

fn synthesize_legacy_route(
    config: &AoxConfig,
    providers: &mut BTreeMap<String, ProviderDefinition>,
) -> Result<RouteSelectionConfig, ConfigError> {
    let kind = config.provider.name.trim();
    if kind.is_empty() {
        return Err(catalog_error(
            "provider.name",
            "provider name must not be empty",
        ));
    }
    let model = config.provider.model.trim();
    if model.is_empty() {
        return Err(catalog_error(
            "provider.model",
            "provider model must not be empty",
        ));
    }
    let id = unique_provider_id(providers, &format!("legacy-{kind}"));
    let provider = legacy_provider(
        kind,
        format!("Legacy {kind}"),
        config.provider.base_url.clone(),
        config.provider.api_key_env.clone(),
        model,
        config.provider.context_window,
    )?;
    providers.insert(id.clone(), provider);
    Ok(RouteSelectionConfig {
        provider: id,
        model: model.to_string(),
        reasoning_effort: config.agent.reasoning_effort.clone(),
    })
}

fn legacy_provider(
    kind: &str,
    display_name: String,
    base_url: Option<String>,
    api_key_env: Option<String>,
    model: &str,
    context_window: Option<u64>,
) -> Result<ProviderDefinition, ConfigError> {
    let key = format!("legacy-{kind}");
    if !supported_kind(kind) {
        return Err(catalog_error(
            format!("provider.{key}.kind"),
            format!("unsupported provider kind: {kind}"),
        ));
    }
    let keyless = api_key_env.as_deref() == Some("") || kind == "mock";
    let definition = ProviderDefinition {
        kind: kind.to_string(),
        display_name: Some(display_name),
        auth: if kind == "anthropic-oauth" {
            ProviderAuth::Oauth
        } else if keyless {
            ProviderAuth::None
        } else {
            ProviderAuth::Credential
        },
        credential: api_key_env.filter(|value| !value.is_empty()),
        base_url,
        region: None,
        project_id: None,
        oauth: None,
        headers: BTreeMap::new(),
        request_timeout_ms: None,
        models: BTreeMap::from([(
            model.to_string(),
            ModelDefinition {
                model: model.to_string(),
                display_name: None,
                context_window,
                max_output_tokens: None,
                image_input: None,
                reasoning_efforts: Vec::new(),
                default_reasoning: None,
                price: None,
                tags: Vec::new(),
            },
        )]),
    };
    Ok(definition)
}

fn validate_provider(
    id: &str,
    provider: &ProviderDefinition,
    legacy: bool,
) -> Result<(), ConfigError> {
    validate_key(id, format!("providers.{id}"))?;
    if !supported_kind(&provider.kind) {
        return Err(catalog_error(
            format!("providers.{id}.kind"),
            format!("unsupported provider kind: {}", provider.kind),
        ));
    }
    if provider.auth == ProviderAuth::None && provider.credential.is_some() {
        return Err(catalog_error(
            format!("providers.{id}.credential"),
            "auth = none cannot be combined with a credential reference",
        ));
    }
    if provider.auth == ProviderAuth::Credential
        && provider.credential.is_none()
        && !matches!(
            provider.kind.as_str(),
            "mock" | "bedrock" | "vertex" | "anthropic-oauth"
        )
        && !legacy
    {
        return Err(catalog_error(
            format!("providers.{id}.credential"),
            "a named provider requires credential or auth = none",
        ));
    }
    if let Some(credential) = &provider.credential {
        aox_credentials::CredentialRef::new(credential.clone()).map_err(|error| {
            catalog_error(
                format!("providers.{id}.credential"),
                format!("invalid credential reference: {error}"),
            )
        })?;
    }
    for (key, model) in &provider.models {
        validate_model(id, key, model)?;
    }
    Ok(())
}

fn validate_model(provider: &str, key: &str, model: &ModelDefinition) -> Result<(), ConfigError> {
    validate_key(key, format!("providers.{provider}.models.{key}"))?;
    if model.model.trim().is_empty() {
        return Err(catalog_error(
            format!("providers.{provider}.models.{key}.model"),
            "upstream model id must not be empty",
        ));
    }
    if let Some(window) = model.context_window {
        if window == 0 {
            return Err(catalog_error(
                format!("providers.{provider}.models.{key}.context_window"),
                "context window must be positive",
            ));
        }
    }
    if model.max_output_tokens == Some(0) {
        return Err(catalog_error(
            format!("providers.{provider}.models.{key}.max_output_tokens"),
            "max output tokens must be positive",
        ));
    }
    if let Some(default) = &model.default_reasoning {
        if !model.reasoning_efforts.is_empty()
            && !model
                .reasoning_efforts
                .iter()
                .any(|effort| effort == default)
        {
            return Err(catalog_error(
                format!("providers.{provider}.models.{key}.default_reasoning"),
                "default reasoning must be one of reasoning_efforts",
            ));
        }
    }
    if let Some(price) = model.price {
        for (name, value) in [
            ("input", price.input),
            ("output", price.output),
            ("cache_write", price.cache_write),
            ("cache_read", price.cache_read),
        ] {
            if !value.is_finite() || value < 0.0 {
                return Err(catalog_error(
                    format!("providers.{provider}.models.{key}.price.{name}"),
                    "price must be a finite non-negative number",
                ));
            }
        }
    }
    Ok(())
}

fn validate_route(
    providers: &BTreeMap<String, ProviderDefinition>,
    route: &RouteSelectionConfig,
    field: &str,
) -> Result<(), ConfigError> {
    let provider = providers.get(&route.provider).ok_or_else(|| {
        catalog_error(
            format!("{field}.provider"),
            format!("unknown provider: {}", route.provider),
        )
    })?;
    let model = provider.models.get(&route.model).ok_or_else(|| {
        catalog_error(
            format!("{field}.model"),
            format!(
                "unknown model {} for provider {}",
                route.model, route.provider
            ),
        )
    })?;
    if let Some(effort) = &route.reasoning_effort {
        if !model.reasoning_efforts.is_empty()
            && !model.reasoning_efforts.iter().any(|value| value == effort)
        {
            return Err(catalog_error(
                format!("{field}.reasoning_effort"),
                format!("unsupported reasoning effort for {}: {effort}", route.model),
            ));
        }
    }
    Ok(())
}

fn unique_provider_id(providers: &BTreeMap<String, ProviderDefinition>, base: &str) -> String {
    if !providers.contains_key(base) {
        return base.to_string();
    }
    for index in 2.. {
        let candidate = format!("{base}-{index}");
        if !providers.contains_key(&candidate) {
            return candidate;
        }
    }
    unreachable!()
}

fn supported_kind(kind: &str) -> bool {
    matches!(
        kind,
        "mock"
            | "openai"
            | "openai-compatible"
            | "anthropic"
            | "anthropic-oauth"
            | "bedrock"
            | "vertex"
    )
}

fn validate_key(value: &str, field: impl Into<String>) -> Result<(), ConfigError> {
    if value.is_empty()
        || value.len() > 128
        || value
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
    {
        return Err(catalog_error(
            field,
            "identifier must be 1-128 visible characters with no whitespace",
        ));
    }
    Ok(())
}

fn catalog_error(key: impl Into<String>, message: impl Into<String>) -> ConfigError {
    ConfigError {
        origin: ConfigSource::User,
        key: key.into(),
        message: message.into(),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PluginSettings {
    /// Local plugin market index path or remote HTTP(S) URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market_index: Option<String>,
    /// Require declared digests and confine sources to the index directory.
    #[serde(default)]
    pub market_strict: bool,
    /// Require valid Ed25519 publisher signatures on market indexes and packages.
    #[serde(default)]
    pub market_require_signature: bool,
    /// Allow plain `http://` remote market URLs (off by default).
    #[serde(default)]
    pub market_allow_http: bool,
    /// Allow private/loopback remote market URLs (intended for local tests).
    #[serde(default)]
    pub market_allow_private_urls: bool,
    /// Trusted Ed25519 publisher keys used to verify market indexes and releases.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trusted_keys: Vec<PluginPublisherKeySettings>,
    /// Optional allowlist of accepted publisher names.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_publishers: Vec<String>,
    /// Versions kept per plugin by orphan collection, including the active one.
    #[serde(default = "default_plugin_versions")]
    pub keep_versions: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PluginPublisherKeySettings {
    pub key_id: String,
    pub publisher: String,
    pub public_key: String,
    #[serde(default)]
    pub revoked: bool,
}

fn default_plugin_versions() -> usize {
    5
}

impl Default for PluginSettings {
    fn default() -> Self {
        Self {
            market_index: None,
            market_strict: false,
            market_require_signature: false,
            market_allow_http: false,
            market_allow_private_urls: false,
            trusted_keys: Vec::new(),
            allowed_publishers: Vec::new(),
            keep_versions: default_plugin_versions(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SubagentSettings {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_subagent_depth")]
    pub max_depth: u32,
    #[serde(default = "default_subagent_active")]
    pub max_active: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// Optional out-of-process Agent Client Protocol provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp: Option<AcpSettings>,
}

/// How the ACP client answers a child's `session/request_permission`.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AcpPermission {
    #[default]
    Reject,
    Allow,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AcpSettings {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub permission: AcpPermission,
}

impl Default for AcpSettings {
    fn default() -> Self {
        Self {
            command: String::new(),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            permission: AcpPermission::Reject,
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_subagent_depth() -> u32 {
    1
}

fn default_subagent_active() -> usize {
    8
}

impl Default for SubagentSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            max_depth: default_subagent_depth(),
            max_active: default_subagent_active(),
            model: None,
            prompt: None,
            acp: None,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LspSettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub servers: BTreeMap<String, LspServerSettings>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LspServerSettings {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Lowercase leading-dot extension to LSP language id.
    #[serde(default)]
    pub extensions: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    #[serde(default = "default_lsp_timeout_ms")]
    pub request_timeout_ms: u64,
}

fn default_lsp_timeout_ms() -> u64 {
    15_000
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfig {
    #[serde(default = "default_provider")]
    pub name: String,
    #[serde(default = "default_model")]
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// Extra HTTP headers for model requests. Values are never logged.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// Total request timeout; unset keeps the idle watchdog as the only limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_timeout_ms: Option<u64>,
    /// New named route selection. Wins over the legacy fields when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<RouteSelectionConfig>,
    /// New named route fallback. Unset keeps legacy `[agent].fallback_*`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<RouteSelectionConfig>,
    /// Set by `AoxConfig::load` from the source origin map. It distinguishes
    /// an explicitly configured legacy route from the shipped mock defaults.
    #[serde(skip)]
    pub explicit: bool,
}

impl Default for ProviderConfig {
    fn default() -> Self {
        Self {
            name: default_provider(),
            model: default_model(),
            base_url: None,
            api_key_env: None,
            context_window: None,
            headers: BTreeMap::new(),
            request_timeout_ms: None,
            default: None,
            fallback: None,
            explicit: false,
        }
    }
}

/// Authentication mode for a named provider.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProviderAuth {
    /// Resolve a credential reference (stored value, environment, or `.env`).
    #[default]
    Credential,
    /// Explicitly keyless; never inherit a provider-kind environment key.
    None,
    /// OAuth bearer grant (`CredentialKey("aox-oauth", <provider_id>)` or refresh config).
    Oauth,
}

/// Optional OAuth2 token refresh configuration for a named provider.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OAuthProviderConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
}

/// One named provider route, stored in `[providers.<id>]`.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ProviderDefinition {
    /// Adapter kind: mock, openai, openai-compatible, anthropic, anthropic-oauth, bedrock, or vertex.
    #[serde(default = "default_provider")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default)]
    pub auth: ProviderAuth,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Cloud region for `bedrock` or `vertex` providers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    /// Cloud project id for `vertex` providers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// Optional OAuth token refresh settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth: Option<OAuthProviderConfig>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_timeout_ms: Option<u64>,
    #[serde(default)]
    pub models: BTreeMap<String, ModelDefinition>,
}

/// One model under a named provider, stored in
/// `[providers.<id>.models.<key>]`.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ModelDefinition {
    /// Upstream model id sent to the provider.
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_input: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning_efforts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_reasoning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<ModelPriceConfig>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

/// Advisory USD prices per million tokens.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ModelPriceConfig {
    pub input: f64,
    pub output: f64,
    #[serde(default)]
    pub cache_write: f64,
    #[serde(default)]
    pub cache_read: f64,
}

/// A provider/model pair selected as default or fallback.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RouteSelectionConfig {
    pub provider: String,
    pub model: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_reasoning_effort"
    )]
    pub reasoning_effort: Option<String>,
}

/// The catalog after legacy synthesis and validation. Runtime adapters and
/// views consume this plan rather than reading the raw config again.
#[derive(Clone, Debug, PartialEq)]
pub struct CatalogPlan {
    pub providers: BTreeMap<String, ProviderDefinition>,
    pub default: RouteSelectionConfig,
    pub fallback: Option<RouteSelectionConfig>,
    /// True when the default route was synthesized from the legacy
    /// `[provider]` fields.
    pub legacy: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AgentSettings {
    /// Turns one submitted activity may run; 0 means unlimited.
    #[serde(default)]
    pub max_turns: u32,
    /// Steps per turn; 0 means unlimited.
    #[serde(default = "default_max_steps")]
    pub max_steps: u32,
    #[serde(default = "default_max_retries")]
    pub max_retries: u32,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_reasoning_effort"
    )]
    pub reasoning_effort: Option<String>,
    /// Unset selects the model catalog default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    /// Continue a finished turn while it stays below this token budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_budget: Option<u64>,
    #[serde(default = "default_idle_timeout_ms")]
    pub idle_timeout_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_model: Option<String>,
    /// Provider route for the fallback model; unset keeps the primary provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_api_key_env: Option<String>,
    /// Complete replacement for the default sectioned system prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    /// Filesystem confinement mode for shell and tool execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<String>")]
    pub sandbox_mode: Option<aox_types::SandboxMode>,
}

impl Default for AgentSettings {
    fn default() -> Self {
        Self {
            max_turns: 0,
            max_steps: default_max_steps(),
            max_retries: default_max_retries(),
            reasoning_effort: None,
            max_output_tokens: None,
            token_budget: None,
            idle_timeout_ms: default_idle_timeout_ms(),
            fallback_model: None,
            fallback_provider: None,
            fallback_base_url: None,
            fallback_api_key_env: None,
            system_prompt: None,
            sandbox_mode: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PermissionSettings {
    #[serde(default = "default_permission_mode")]
    #[schemars(with = "String")]
    pub mode: PermissionMode,
    #[serde(default)]
    pub allow: Vec<String>,
    #[serde(default)]
    pub deny: Vec<String>,
    #[serde(default)]
    pub auto: AutoSettings,
    #[serde(default)]
    pub bypass: BypassSettings,
}

impl Default for PermissionSettings {
    fn default() -> Self {
        Self {
            mode: default_permission_mode(),
            allow: Vec::new(),
            deny: Vec::new(),
            auto: AutoSettings::default(),
            bypass: BypassSettings::default(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BypassSettings {
    /// Explicit user acknowledgement required before `mode = "bypass_permissions"` activates.
    #[serde(default)]
    pub acknowledged: bool,
}

/// `AOX_ALLOW_BYPASS=1|true|yes|on` acknowledges bypass mode for automated deployments.
#[must_use]
pub fn bypass_mode_acknowledged(settings: &BypassSettings) -> bool {
    settings.acknowledged
        || std::env::var("AOX_ALLOW_BYPASS").is_ok_and(|value| {
            matches!(
                value.to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AutoSettings {
    /// Kill switch. False forces the manual mode even when `mode = "auto"`.
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Default for AutoSettings {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// `AOX_AUTO_MODE=off|0|false` is a deployment kill switch for Auto.
#[must_use]
pub fn auto_mode_enabled(settings: &AutoSettings) -> bool {
    settings.enabled
        && !std::env::var("AOX_AUTO_MODE")
            .is_ok_and(|value| matches!(value.to_ascii_lowercase().as_str(), "off" | "0" | "false"))
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ToolSettings {
    #[serde(default)]
    pub allow: Vec<String>,
    #[serde(default)]
    pub deny: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CompactionSettings {
    #[serde(default = "default_compaction_enabled")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_tokens: Option<u64>,
    #[serde(default = "default_retain_percent")]
    pub retain_percent: u8,
    #[serde(default = "default_summary_tokens")]
    pub max_summary_tokens: u32,
}

impl Default for CompactionSettings {
    fn default() -> Self {
        Self {
            enabled: default_compaction_enabled(),
            trigger_tokens: None,
            retain_percent: default_retain_percent(),
            max_summary_tokens: default_summary_tokens(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SessionSettings {
    #[serde(default = "default_session_root")]
    pub root: String,
    /// Days a session is kept after its last update. 0 disables the age
    /// filter, so an explicit prune selects every other session.
    #[serde(default = "default_retention_days")]
    pub retention_days: u32,
}

impl Default for SessionSettings {
    fn default() -> Self {
        Self {
            root: default_session_root(),
            retention_days: default_retention_days(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct UiSettings {
    #[serde(default = "default_locale")]
    pub locale: String,
    #[serde(default)]
    pub notifications: NotificationMode,
    #[serde(default)]
    pub theme: UiTheme,
    /// Monochrome output with text markers instead of color-only state.
    #[serde(default)]
    pub plain: bool,
    /// How long a new approval ignores approving keys. Zero disables the gate.
    #[serde(default = "default_approval_arming_ms")]
    pub approval_arming_ms: u64,
}

const fn default_approval_arming_ms() -> u64 {
    750
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            locale: default_locale(),
            notifications: NotificationMode::default(),
            theme: UiTheme::default(),
            plain: false,
            approval_arming_ms: default_approval_arming_ms(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum UiTheme {
    #[default]
    Auto,
    Dark,
    Light,
    Mono,
    HighContrast,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum NotificationMode {
    Off,
    #[default]
    Bell,
    Osc,
    Title,
    All,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct McpSettings {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_mcp_sandbox")]
    pub default_sandbox: McpSandboxMode,
    #[serde(default)]
    pub servers: BTreeMap<String, McpServerSettings>,
    #[serde(default)]
    pub sampling: McpSamplingSettings,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum McpSamplingMode {
    /// Prompt the host user via the question gate before executing sampling.
    #[default]
    Ask,
    /// Allow MCP `sampling/createMessage` within configured model and token bounds.
    Allow,
    /// Reject all MCP `sampling/createMessage` requests.
    Deny,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct McpSamplingSettings {
    #[serde(default)]
    pub mode: McpSamplingMode,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_models: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
pub enum McpSandboxMode {
    #[serde(rename = "off")]
    Off,
    #[default]
    #[serde(rename = "read-only", alias = "read_only")]
    ReadOnly,
    #[serde(rename = "workspace-write", alias = "workspace_write")]
    WorkspaceWrite,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct McpServerSettings {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub on_demand: bool,
    #[serde(default)]
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_token_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_retries: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_backoff_ms: Option<u64>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup_timeout_ms: Option<u64>,
    #[serde(default)]
    pub fail_on_startup: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_instruction_bytes: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<McpSandboxMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth: Option<McpOAuthSettings>,
    /// Opt-in browser preset; conflicts with command, url, cwd, headers, auth, and oauth.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(with = "Option<String>")]
    pub preset: Option<aox_types::BrowserPreset>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq, Default)]
#[serde(deny_unknown_fields)]
pub struct McpOAuthSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret_env: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorization_server: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redirect_port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authorization_timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_timeout_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store_path: Option<String>,
}

fn default_provider() -> String {
    "mock".to_string()
}

fn default_model() -> String {
    "mock-1".to_string()
}

fn default_max_steps() -> u32 {
    100
}

fn default_max_retries() -> u32 {
    // Retries after the first attempt: five provider attempts in total.
    4
}

fn deserialize_reasoning_effort<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<String>::deserialize(deserializer)?;
    let Some(value) = value else {
        return Ok(None);
    };
    let normalized = value.trim().to_ascii_lowercase();
    let normalized = if normalized == "extra" {
        "xhigh".to_string()
    } else {
        normalized
    };
    if !matches!(
        normalized.as_str(),
        "off" | "low" | "medium" | "high" | "xhigh" | "max"
    ) {
        return Err(serde::de::Error::custom(
            "reasoning_effort must be off, low, medium, high, xhigh, or max",
        ));
    }
    Ok(Some(normalized))
}

fn default_idle_timeout_ms() -> u64 {
    90_000
}

fn default_compaction_enabled() -> bool {
    true
}

fn default_retain_percent() -> u8 {
    16
}

fn default_summary_tokens() -> u32 {
    20_000
}

fn default_permission_mode() -> PermissionMode {
    PermissionMode::Auto
}

fn default_session_root() -> String {
    ".aox/sessions".to_string()
}

/// Default days a session is kept after its last update.
pub const DEFAULT_RETENTION_DAYS: u32 = 30;

fn default_retention_days() -> u32 {
    DEFAULT_RETENTION_DAYS
}

fn default_mcp_sandbox() -> McpSandboxMode {
    McpSandboxMode::ReadOnly
}

fn default_locale() -> String {
    "en-US".to_string()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigSource {
    Default,
    User,
    Project,
    Flag,
    Environment,
    Launch,
    Policy,
}

impl std::fmt::Display for ConfigSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

impl ConfigSource {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::User => "user",
            Self::Project => "project",
            Self::Flag => "flag",
            Self::Environment => "environment",
            Self::Launch => "launch",
            Self::Policy => "policy",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ManagedPolicy {
    #[serde(default)]
    pub permissions: ManagedPermissions,
    #[serde(default)]
    pub modes: ManagedModes,
    #[serde(default)]
    pub hooks: ManagedHooks,
}

/// Managed HTTP hook restrictions. When `allow_http` is false, HTTP hooks are
/// blocked; when allowlists are non-empty, URLs and environment variable
/// expansions must match them.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ManagedHooks {
    #[serde(default = "default_true")]
    pub allow_http: bool,
    #[serde(default)]
    pub allowed_http_urls: Vec<String>,
    #[serde(default)]
    pub allowed_http_env_vars: Vec<String>,
}

impl Default for ManagedHooks {
    fn default() -> Self {
        Self {
            allow_http: true,
            allowed_http_urls: Vec::new(),
            allowed_http_env_vars: Vec::new(),
        }
    }
}

/// Managed mode locks. A policy file may disable a mode; the core refuses to
/// enter it and reports the lock in diagnostics.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ManagedModes {
    #[serde(default = "default_true")]
    pub allow_bypass: bool,
    #[serde(default = "default_true")]
    pub allow_auto: bool,
}

impl Default for ManagedModes {
    fn default() -> Self {
        Self {
            allow_bypass: true,
            allow_auto: true,
        }
    }
}

impl ManagedModes {
    #[must_use]
    pub fn allows(&self, mode: PermissionMode) -> bool {
        match mode {
            PermissionMode::BypassPermissions => self.allow_bypass,
            PermissionMode::Auto => self.allow_auto,
            _ => true,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ManagedPermissions {
    #[serde(default)]
    pub deny: Vec<String>,
    #[serde(default)]
    pub ask: Vec<String>,
}

impl ManagedPolicy {
    #[must_use]
    pub fn schema() -> schemars::schema::RootSchema {
        schemars::schema_for!(ManagedPolicy)
    }
}

pub const POLICY_FILE_ENV: &str = "AOX_POLICY_FILE";

#[must_use]
pub fn managed_policy_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(POLICY_FILE_ENV).filter(|path| !path.is_empty()) {
        return Some(PathBuf::from(path));
    }
    #[cfg(unix)]
    {
        Some(PathBuf::from("/etc/aox/policy.toml"))
    }
    #[cfg(not(unix))]
    {
        std::env::var_os("PROGRAMDATA")
            .map(PathBuf::from)
            .map(|root| root.join("AOX").join("policy.toml"))
    }
}

pub fn load_managed_policy() -> Result<(ManagedPolicy, Option<PathBuf>), ConfigError> {
    let Some(path) = managed_policy_path() else {
        return Ok((ManagedPolicy::default(), None));
    };
    if !path.exists() {
        return Ok((ManagedPolicy::default(), Some(path)));
    }
    let policy = load_managed_policy_file(&path)?;
    Ok((policy, Some(path)))
}

pub fn load_managed_policy_file(path: &Path) -> Result<ManagedPolicy, ConfigError> {
    let text = fs::read_to_string(path).map_err(|error| ConfigError {
        origin: ConfigSource::Policy,
        key: path.to_string_lossy().to_string(),
        message: error.to_string(),
    })?;
    toml::from_str::<ManagedPolicy>(&text).map_err(|error| ConfigError {
        origin: ConfigSource::Policy,
        key: path.to_string_lossy().to_string(),
        message: error.to_string(),
    })
}

#[derive(Clone, Debug)]
pub struct ProviderConfigPatch {
    pub id: String,
    pub kind: String,
    pub display_name: Option<String>,
    pub auth: ProviderAuth,
    pub credential: Option<String>,
    pub base_url: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ModelConfigPatch {
    pub provider: String,
    pub key: String,
    pub model: String,
    pub display_name: Option<String>,
    pub context_window: Option<u64>,
    pub max_output_tokens: Option<u32>,
    pub image_input: Option<bool>,
    pub reasoning_efforts: Option<Vec<String>>,
    pub default_reasoning: Option<Option<String>>,
}

#[derive(Clone, Debug, Default)]
pub struct UserSettingsPatch {
    pub provider: Option<String>,
    pub model: Option<String>,
    /// Empty string removes the configured variable name.
    pub api_key_env: Option<String>,
    pub permission_mode: Option<PermissionMode>,
    pub bypass_acknowledged: Option<bool>,
    pub locale: Option<String>,
    pub notifications: Option<NotificationMode>,
    /// `Some(Some(route))` writes `[provider.default]`; `Some(None)` removes it.
    pub default_route: Option<Option<RouteSelectionConfig>>,
    pub fallback_route: Option<Option<RouteSelectionConfig>>,
    pub provider_upsert: Option<ProviderConfigPatch>,
    pub provider_remove: Option<String>,
    pub model_upsert: Option<ModelConfigPatch>,
    pub models_upsert: Vec<ModelConfigPatch>,
    pub model_remove: Option<(String, String)>,
    pub theme: Option<UiTheme>,
    pub plain: Option<bool>,
}

/// Rewrites selected keys in a TOML config file. Comments, ordering, and
/// unknown keys are preserved; the file is replaced atomically.
pub fn update_user_config(
    path: &std::path::Path,
    patch: &UserSettingsPatch,
) -> Result<(), ConfigError> {
    let mut document = if path.exists() {
        let text = fs::read_to_string(path).map_err(|error| ConfigError {
            origin: ConfigSource::User,
            key: "config".to_string(),
            message: error.to_string(),
        })?;
        text.parse::<toml_edit::DocumentMut>()
            .map_err(|error| ConfigError {
                origin: ConfigSource::User,
                key: "config".to_string(),
                message: error.to_string(),
            })?
    } else {
        toml_edit::DocumentMut::new()
    };
    let table = document.as_table_mut();
    if let Some(provider) = &patch.provider {
        if provider.trim().is_empty() {
            return Err(ConfigError {
                origin: ConfigSource::User,
                key: "provider.name".to_string(),
                message: "provider must not be empty".to_string(),
            });
        }
        set_item(
            table,
            &["provider", "name"],
            toml_edit::value(provider.clone()),
        );
    }
    if let Some(model) = &patch.model {
        if model.trim().is_empty() {
            return Err(ConfigError {
                origin: ConfigSource::User,
                key: "provider.model".to_string(),
                message: "model must not be empty".to_string(),
            });
        }
        set_item(
            table,
            &["provider", "model"],
            toml_edit::value(model.clone()),
        );
    }
    if let Some(variable) = &patch.api_key_env {
        if variable.is_empty() {
            remove_item(table, &["provider", "api_key_env"]);
        } else {
            set_item(
                table,
                &["provider", "api_key_env"],
                toml_edit::value(variable.clone()),
            );
        }
    }
    if let Some(mode) = patch.permission_mode {
        set_item(
            table,
            &["permissions", "mode"],
            toml_edit::value(mode.as_str()),
        );
    }
    if let Some(acknowledged) = patch.bypass_acknowledged {
        set_item(
            table,
            &["permissions", "bypass", "acknowledged"],
            toml_edit::value(acknowledged),
        );
    }
    if let Some(locale) = &patch.locale {
        set_item(table, &["ui", "locale"], toml_edit::value(locale.clone()));
    }
    if let Some(notifications) = patch.notifications {
        let value = match notifications {
            NotificationMode::Off => "off",
            NotificationMode::Bell => "bell",
            NotificationMode::Osc => "osc",
            NotificationMode::Title => "title",
            NotificationMode::All => "all",
        };
        set_item(table, &["ui", "notifications"], toml_edit::value(value));
    }
    if let Some(route) = &patch.default_route {
        match route {
            Some(route) => {
                let mut route_table = toml_edit::Table::new();
                route_table.insert("provider", toml_edit::value(route.provider.clone()));
                route_table.insert("model", toml_edit::value(route.model.clone()));
                if let Some(effort) = &route.reasoning_effort {
                    route_table.insert("reasoning_effort", toml_edit::value(effort.clone()));
                }
                set_item(
                    table,
                    &["provider", "default"],
                    toml_edit::Item::Table(route_table),
                );
            }
            None => remove_item(table, &["provider", "default"]),
        }
    }
    if let Some(route) = &patch.fallback_route {
        match route {
            Some(route) => {
                let mut route_table = toml_edit::Table::new();
                route_table.insert("provider", toml_edit::value(route.provider.clone()));
                route_table.insert("model", toml_edit::value(route.model.clone()));
                if let Some(effort) = &route.reasoning_effort {
                    route_table.insert("reasoning_effort", toml_edit::value(effort.clone()));
                }
                set_item(
                    table,
                    &["provider", "fallback"],
                    toml_edit::Item::Table(route_table),
                );
            }
            None => remove_item(table, &["provider", "fallback"]),
        }
    }
    if let Some(id) = &patch.provider_remove {
        remove_item(table, &["providers", id]);
        if patch.default_route.is_none() && route_targets_provider(table, "default", id) {
            remove_item(table, &["provider", "default"]);
        }
        if patch.fallback_route.is_none() && route_targets_provider(table, "fallback", id) {
            remove_item(table, &["provider", "fallback"]);
        }
    }
    if let Some(provider) = &patch.provider_upsert {
        set_item(
            table,
            &["providers", &provider.id, "kind"],
            toml_edit::value(provider.kind.clone()),
        );
        if let Some(display_name) = &provider.display_name {
            set_item(
                table,
                &["providers", &provider.id, "display_name"],
                toml_edit::value(display_name.clone()),
            );
        }
        let auth = match provider.auth {
            ProviderAuth::None => "none",
            ProviderAuth::Credential => "credential",
            ProviderAuth::Oauth => "oauth",
        };
        set_item(
            table,
            &["providers", &provider.id, "auth"],
            toml_edit::value(auth),
        );
        if let Some(credential) = &provider.credential {
            set_item(
                table,
                &["providers", &provider.id, "credential"],
                toml_edit::value(credential.clone()),
            );
        } else {
            remove_item(table, &["providers", &provider.id, "credential"]);
        }
        if let Some(base_url) = &provider.base_url {
            set_item(
                table,
                &["providers", &provider.id, "base_url"],
                toml_edit::value(base_url.clone()),
            );
        } else {
            remove_item(table, &["providers", &provider.id, "base_url"]);
        }
    }
    if let Some((provider, key)) = &patch.model_remove {
        remove_item(table, &["providers", provider, "models", key]);
        if patch.default_route.is_none() && route_targets_model(table, "default", provider, key) {
            remove_item(table, &["provider", "default"]);
        }
        if patch.fallback_route.is_none() && route_targets_model(table, "fallback", provider, key) {
            remove_item(table, &["provider", "fallback"]);
        }
    }
    if let Some(model) = &patch.model_upsert {
        apply_model_patch(table, model);
    }
    for model in &patch.models_upsert {
        apply_model_patch(table, model);
    }
    if let Some(theme) = patch.theme {
        set_item(table, &["ui", "theme"], toml_edit::value(theme_name(theme)));
    }
    if let Some(plain) = patch.plain {
        set_item(table, &["ui", "plain"], toml_edit::value(plain));
    }
    let text = document.to_string();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| ConfigError {
            origin: ConfigSource::User,
            key: "config".to_string(),
            message: error.to_string(),
        })?;
    }
    let temporary = path.with_extension("toml.tmp");
    fs::write(&temporary, text).map_err(|error| ConfigError {
        origin: ConfigSource::User,
        key: "config".to_string(),
        message: error.to_string(),
    })?;
    fs::rename(&temporary, path).or_else(|_| {
        fs::copy(&temporary, path).map_err(|error| ConfigError {
            origin: ConfigSource::User,
            key: "config".to_string(),
            message: error.to_string(),
        })?;
        let _ = fs::remove_file(&temporary);
        Ok(())
    })
}

/// Runtime agent/compaction values promoted to user-config defaults.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentDefaultsPatch {
    pub max_steps: u32,
    pub max_retries: u32,
    pub idle_timeout_ms: u64,
    pub system_prompt: Option<String>,
    pub compaction_enabled: bool,
    pub compaction_trigger_tokens: Option<u64>,
    pub compaction_retain_percent: u8,
    pub compaction_max_summary_tokens: u32,
}

/// Writes agent/compaction defaults into the user config while preserving
/// comments and unknown keys. The running session is unchanged.
pub fn update_agent_defaults(
    path: &std::path::Path,
    patch: &AgentDefaultsPatch,
) -> Result<(), ConfigError> {
    let mut document = if path.exists() {
        let text = fs::read_to_string(path).map_err(|error| ConfigError {
            origin: ConfigSource::User,
            key: "config".to_string(),
            message: error.to_string(),
        })?;
        text.parse::<toml_edit::DocumentMut>()
            .map_err(|error| ConfigError {
                origin: ConfigSource::User,
                key: "config".to_string(),
                message: error.to_string(),
            })?
    } else {
        toml_edit::DocumentMut::new()
    };
    let table = document.as_table_mut();
    set_item(
        table,
        &["agent", "max_steps"],
        toml_edit::value(i64::from(patch.max_steps)),
    );
    set_item(
        table,
        &["agent", "max_retries"],
        toml_edit::value(i64::from(patch.max_retries)),
    );
    set_item(
        table,
        &["agent", "idle_timeout_ms"],
        toml_edit::value(patch.idle_timeout_ms.min(i64::MAX as u64) as i64),
    );
    match patch.system_prompt.as_deref().map(str::trim) {
        Some(prompt) if !prompt.is_empty() => {
            set_item(table, &["agent", "system_prompt"], toml_edit::value(prompt))
        }
        _ => remove_item(table, &["agent", "system_prompt"]),
    }
    set_item(
        table,
        &["compaction", "enabled"],
        toml_edit::value(patch.compaction_enabled),
    );
    if let Some(tokens) = patch.compaction_trigger_tokens {
        set_item(
            table,
            &["compaction", "trigger_tokens"],
            toml_edit::value(tokens.min(i64::MAX as u64) as i64),
        );
    } else {
        remove_item(table, &["compaction", "trigger_tokens"]);
    }
    set_item(
        table,
        &["compaction", "retain_percent"],
        toml_edit::value(i64::from(patch.compaction_retain_percent)),
    );
    set_item(
        table,
        &["compaction", "max_summary_tokens"],
        toml_edit::value(i64::from(patch.compaction_max_summary_tokens)),
    );
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| ConfigError {
            origin: ConfigSource::User,
            key: "config".to_string(),
            message: error.to_string(),
        })?;
    }
    let text = document.to_string();
    let temporary = path.with_extension("toml.tmp");
    fs::write(&temporary, text).map_err(|error| ConfigError {
        origin: ConfigSource::User,
        key: "config".to_string(),
        message: error.to_string(),
    })?;
    fs::rename(&temporary, path).or_else(|_| {
        fs::copy(&temporary, path).map_err(|error| ConfigError {
            origin: ConfigSource::User,
            key: "config".to_string(),
            message: error.to_string(),
        })?;
        let _ = fs::remove_file(&temporary);
        Ok(())
    })
}

/// Writes one `[mcp.servers.<name>]` table, preserving comments and unknown
/// keys. The running session is unchanged.
pub fn update_mcp_server(
    path: &std::path::Path,
    name: &str,
    server: &McpServerSettings,
) -> Result<(), ConfigError> {
    let mut document = read_or_new_document(path)?;
    let encoded = toml::to_string(server).map_err(|error| ConfigError {
        origin: ConfigSource::User,
        key: "mcp.servers".to_string(),
        message: error.to_string(),
    })?;
    let table = encoded
        .parse::<toml_edit::DocumentMut>()
        .map_err(|error| ConfigError {
            origin: ConfigSource::User,
            key: "mcp.servers".to_string(),
            message: error.to_string(),
        })?
        .as_table()
        .clone();
    set_item(
        document.as_table_mut(),
        &["mcp", "servers", name],
        toml_edit::Item::Table(table),
    );
    write_document(path, &document)
}

/// Toggles one server without rewriting its other keys (headers, OAuth,
/// environment, timeouts).
pub fn set_mcp_server_enabled(
    path: &std::path::Path,
    name: &str,
    enabled: bool,
) -> Result<(), ConfigError> {
    let mut document = read_or_new_document(path)?;
    set_item(
        document.as_table_mut(),
        &["mcp", "servers", name, "enabled"],
        toml_edit::value(enabled),
    );
    write_document(path, &document)
}

pub fn remove_mcp_server(path: &std::path::Path, name: &str) -> Result<(), ConfigError> {
    let mut document = read_or_new_document(path)?;
    remove_item(document.as_table_mut(), &["mcp", "servers", name]);
    write_document(path, &document)
}

fn read_or_new_document(path: &std::path::Path) -> Result<toml_edit::DocumentMut, ConfigError> {
    if !path.exists() {
        return Ok(toml_edit::DocumentMut::new());
    }
    let text = fs::read_to_string(path).map_err(|error| ConfigError {
        origin: ConfigSource::User,
        key: "config".to_string(),
        message: error.to_string(),
    })?;
    text.parse::<toml_edit::DocumentMut>()
        .map_err(|error| ConfigError {
            origin: ConfigSource::User,
            key: "config".to_string(),
            message: error.to_string(),
        })
}

fn write_document(
    path: &std::path::Path,
    document: &toml_edit::DocumentMut,
) -> Result<(), ConfigError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| ConfigError {
            origin: ConfigSource::User,
            key: "config".to_string(),
            message: error.to_string(),
        })?;
    }
    let temporary = path.with_extension("toml.tmp");
    fs::write(&temporary, document.to_string()).map_err(|error| ConfigError {
        origin: ConfigSource::User,
        key: "config".to_string(),
        message: error.to_string(),
    })?;
    fs::rename(&temporary, path).or_else(|_| {
        fs::copy(&temporary, path).map_err(|error| ConfigError {
            origin: ConfigSource::User,
            key: "config".to_string(),
            message: error.to_string(),
        })?;
        let _ = fs::remove_file(&temporary);
        Ok(())
    })
}

fn theme_name(theme: UiTheme) -> &'static str {
    match theme {
        UiTheme::Auto => "auto",
        UiTheme::Dark => "dark",
        UiTheme::Light => "light",
        UiTheme::Mono => "mono",
        UiTheme::HighContrast => "high_contrast",
    }
}

fn set_item(table: &mut toml_edit::Table, path: &[&str], item: toml_edit::Item) {
    let Some((last, rest)) = path.split_last() else {
        return;
    };
    if rest.is_empty() {
        table.insert(last, item);
        return;
    }
    let key = rest[0];
    if !table.get(key).is_some_and(toml_edit::Item::is_table) {
        let mut nested = toml_edit::Table::new();
        nested.set_implicit(true);
        table.insert(key, toml_edit::Item::Table(nested));
    }
    if let Some(next) = table.get_mut(key).and_then(toml_edit::Item::as_table_mut) {
        set_item(next, &path[1..], item);
    }
}

fn apply_model_patch(table: &mut toml_edit::Table, model: &ModelConfigPatch) {
    set_item(
        table,
        &["providers", &model.provider, "models", &model.key, "model"],
        toml_edit::value(model.model.clone()),
    );
    if let Some(display_name) = &model.display_name {
        set_item(
            table,
            &[
                "providers",
                &model.provider,
                "models",
                &model.key,
                "display_name",
            ],
            toml_edit::value(display_name.clone()),
        );
    }
    if let Some(context_window) = model.context_window {
        set_item(
            table,
            &[
                "providers",
                &model.provider,
                "models",
                &model.key,
                "context_window",
            ],
            toml_edit::value(i64::try_from(context_window).unwrap_or(i64::MAX)),
        );
    }
    if let Some(max_output_tokens) = model.max_output_tokens {
        set_item(
            table,
            &[
                "providers",
                &model.provider,
                "models",
                &model.key,
                "max_output_tokens",
            ],
            toml_edit::value(i64::from(max_output_tokens)),
        );
    }
    if let Some(image_input) = model.image_input {
        set_item(
            table,
            &[
                "providers",
                &model.provider,
                "models",
                &model.key,
                "image_input",
            ],
            toml_edit::value(image_input),
        );
    }
    if let Some(efforts) = &model.reasoning_efforts {
        let mut array = toml_edit::Array::new();
        for effort in efforts {
            array.push(effort.as_str());
        }
        set_item(
            table,
            &[
                "providers",
                &model.provider,
                "models",
                &model.key,
                "reasoning_efforts",
            ],
            toml_edit::Value::Array(array).into(),
        );
    }
    if let Some(default_reasoning) = &model.default_reasoning {
        match default_reasoning {
            Some(effort) => set_item(
                table,
                &[
                    "providers",
                    &model.provider,
                    "models",
                    &model.key,
                    "default_reasoning",
                ],
                toml_edit::value(effort.clone()),
            ),
            None => remove_item(
                table,
                &[
                    "providers",
                    &model.provider,
                    "models",
                    &model.key,
                    "default_reasoning",
                ],
            ),
        }
    }
}

fn route_targets_provider(table: &toml_edit::Table, route_key: &str, provider: &str) -> bool {
    table
        .get("provider")
        .and_then(toml_edit::Item::as_table)
        .and_then(|section| section.get(route_key))
        .and_then(toml_edit::Item::as_table)
        .and_then(|route| route.get("provider"))
        .and_then(toml_edit::Item::as_str)
        == Some(provider)
}

fn route_targets_model(
    table: &toml_edit::Table,
    route_key: &str,
    provider: &str,
    model: &str,
) -> bool {
    let Some(route) = table
        .get("provider")
        .and_then(toml_edit::Item::as_table)
        .and_then(|section| section.get(route_key))
        .and_then(toml_edit::Item::as_table)
    else {
        return false;
    };
    route.get("provider").and_then(toml_edit::Item::as_str) == Some(provider)
        && route.get("model").and_then(toml_edit::Item::as_str) == Some(model)
}

fn remove_item(table: &mut toml_edit::Table, path: &[&str]) {
    let Some((last, rest)) = path.split_last() else {
        return;
    };
    let mut current = table;
    for segment in rest {
        let Some(next) = current
            .get_mut(segment)
            .and_then(toml_edit::Item::as_table_mut)
        else {
            return;
        };
        current = next;
    }
    current.remove(last);
}

#[derive(Clone, Debug, thiserror::Error)]
#[error("{origin}: {key}: {message}")]
pub struct ConfigError {
    pub origin: ConfigSource,
    pub key: String,
    pub message: String,
}

/// Default user config path, whether or not the file exists yet.
#[must_use]
pub fn default_user_config_path() -> Option<PathBuf> {
    for variable in ["HOME", "USERPROFILE"] {
        let Some(home) = std::env::var_os(variable) else {
            continue;
        };
        return Some(PathBuf::from(home).join(".config/aox/config.toml"));
    }
    None
}

#[derive(Clone, Debug, Default)]
pub struct ConfigSources {
    pub user: Option<PathBuf>,
    pub project: Option<PathBuf>,
    pub flag: Option<PathBuf>,
    pub environment: BTreeMap<String, String>,
    pub launch: BTreeMap<String, String>,
}

/// Expands every `${credential:NAME}` placeholder in one configuration value.
/// A missing reference fails the whole value closed; errors name the
/// reference and never its value.
pub fn expand_credential_references(
    value: &str,
    credentials: &dyn aox_credentials::CredentialProvider,
) -> Result<String, String> {
    aox_credentials::expand_references(value, credentials).map_err(|error| error.to_string())
}

impl AoxConfig {
    pub fn load(
        sources: &ConfigSources,
    ) -> Result<(Self, BTreeMap<String, ConfigSource>), ConfigError> {
        let mut table = toml::Value::try_from(Self::default())
            .map_err(|error| ConfigError {
                origin: ConfigSource::Default,
                key: "defaults".to_string(),
                message: error.to_string(),
            })?
            .as_table()
            .cloned()
            .unwrap_or_default();
        let mut origins = BTreeMap::new();
        let mut rules = RuleCollections::default();
        let mut last_source = ConfigSource::Default;

        for (path, source) in [
            (sources.user.as_ref(), ConfigSource::User),
            (sources.project.as_ref(), ConfigSource::Project),
        ] {
            if merge_file_source(
                &mut table,
                &mut origins,
                &mut rules,
                path.map(|path| path.as_path()),
                source,
                &sources.environment,
            )? {
                last_source = source;
            }
        }

        // Environment is a runtime overlay; an explicit --config file is
        // still a launch decision and therefore merges after it.
        apply_environment_table(&mut table, &sources.environment, &mut origins);

        if merge_file_source(
            &mut table,
            &mut origins,
            &mut rules,
            sources.flag.as_deref(),
            ConfigSource::Flag,
            &sources.environment,
        )? {
            last_source = ConfigSource::Flag;
        }

        if let Some(permissions) = table
            .get_mut("permissions")
            .and_then(toml::Value::as_table_mut)
        {
            permissions.insert("allow".to_string(), toml_strings(rules.allowed));
            permissions.insert("deny".to_string(), toml_strings(rules.denied));
        }
        if let Some(tools) = table.get_mut("tools").and_then(toml::Value::as_table_mut) {
            tools.insert("allow".to_string(), toml_strings(rules.tools_allowed));
            tools.insert("deny".to_string(), toml_strings(rules.tools_denied));
        }

        let mut config: AoxConfig = toml::Value::Table(table).try_into().map_err(|error| {
            let message = error.to_string();
            let origin = error_leaf_path(&message)
                .and_then(|path| origins.get(&path).copied())
                .unwrap_or(last_source);
            ConfigError {
                origin,
                key: sources
                    .flag
                    .as_ref()
                    .or(sources.project.as_ref())
                    .or(sources.user.as_ref())
                    .map_or_else(|| "config".to_string(), |path| path.display().to_string()),
                message,
            }
        })?;
        apply_launch(&mut config, &sources.launch, &mut origins);
        config.provider.explicit = [
            "provider.name",
            "provider.model",
            "provider.base_url",
            "provider.api_key_env",
            "provider.context_window",
            "provider.headers",
            "provider.request_timeout_ms",
        ]
        .iter()
        .any(|key| origins.contains_key(*key));
        validate_hook_ids(&config)?;
        Ok((config, origins))
    }

    #[must_use]
    pub fn schema() -> serde_json::Value {
        serde_json::to_value(schemars::schema_for!(AoxConfig)).unwrap_or_default()
    }
}

fn validate_hook_ids(config: &AoxConfig) -> Result<(), ConfigError> {
    let mut seen = std::collections::BTreeSet::new();
    for hook in &config.hooks {
        let Some(id) = hook.id.as_deref() else {
            continue;
        };
        if id.is_empty()
            || id.chars().count() > 128
            || id.starts_with("plugin:")
            || id.chars().any(|character| {
                !(character.is_ascii_alphanumeric()
                    || character == '.'
                    || character == '_'
                    || character == '-')
            })
        {
            return Err(ConfigError {
                origin: ConfigSource::User,
                key: "hooks.id".to_string(),
                message: format!(
                    "invalid hook id {id:?}; use 1-128 characters from [A-Za-z0-9._-] and do not use the reserved plugin: prefix"
                ),
            });
        }
        if !seen.insert(id) {
            return Err(ConfigError {
                origin: ConfigSource::User,
                key: "hooks.id".to_string(),
                message: format!("duplicate hook id: {id}"),
            });
        }
    }
    Ok(())
}

fn deep_merge(base: &mut toml::Table, incoming: toml::Table) {
    for (key, value) in incoming {
        match (base.get_mut(&key), value) {
            (Some(toml::Value::Table(base_table)), toml::Value::Table(incoming_table)) => {
                deep_merge(base_table, incoming_table);
            }
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}

#[derive(Default)]
struct RuleCollections {
    allowed: Vec<String>,
    tools_allowed: Vec<String>,
    denied: Vec<String>,
    tools_denied: Vec<String>,
}

fn collect_allow_rules(table: &toml::Table, rules: &mut RuleCollections) {
    collect_string_array(table, "permissions", "allow", &mut rules.allowed);
    collect_string_array(table, "tools", "allow", &mut rules.tools_allowed);
}

fn collect_deny_rules(table: &toml::Table, rules: &mut RuleCollections) {
    collect_string_array(table, "permissions", "deny", &mut rules.denied);
    collect_string_array(table, "tools", "deny", &mut rules.tools_denied);
}

fn collect_string_array(table: &toml::Table, section: &str, key: &str, output: &mut Vec<String>) {
    let Some(values) = table
        .get(section)
        .and_then(toml::Value::as_table)
        .and_then(|section| section.get(key))
        .and_then(toml::Value::as_array)
    else {
        return;
    };
    for value in values {
        let Some(value) = value.as_str() else {
            continue;
        };
        if !output.iter().any(|existing| existing == value) {
            output.push(value.to_string());
        }
    }
}

fn toml_strings(values: Vec<String>) -> toml::Value {
    toml::Value::Array(values.into_iter().map(toml::Value::String).collect())
}

fn reject_project_widening(table: &toml::Table, path: &Path) -> Result<(), ConfigError> {
    let project_error = |key: &str, message: &str| ConfigError {
        origin: ConfigSource::Project,
        key: format!("{}: {key}", path.display()),
        message: message.to_string(),
    };
    if table
        .get("providers")
        .and_then(toml::Value::as_table)
        .is_some_and(|providers| !providers.is_empty())
    {
        return Err(project_error(
            "providers",
            "project config cannot define providers; move them to user config or --config",
        ));
    }
    if let Some(provider) = table.get("provider").and_then(toml::Value::as_table) {
        for key in [
            "name",
            "model",
            "base_url",
            "api_key_env",
            "context_window",
            "headers",
            "request_timeout_ms",
            "default",
            "fallback",
        ] {
            if provider.contains_key(key) {
                return Err(project_error(
                    &format!("provider.{key}"),
                    "project config cannot select or redirect a provider route; move it to user config or --config",
                ));
            }
        }
    }
    if let Some(agent) = table.get("agent").and_then(toml::Value::as_table) {
        for key in [
            "fallback_model",
            "fallback_provider",
            "fallback_base_url",
            "fallback_api_key_env",
        ] {
            if agent.contains_key(key) {
                return Err(project_error(
                    &format!("agent.{key}"),
                    "project config cannot define a fallback provider route; move it to user config or --config",
                ));
            }
        }
        if agent.contains_key("system_prompt") {
            return Err(project_error(
                "agent.system_prompt",
                "project config cannot override system_prompt; move it to user config or --config",
            ));
        }
        if agent.contains_key("sandbox_mode") {
            return Err(project_error(
                "agent.sandbox_mode",
                "project config cannot configure sandbox_mode; move it to user config or --config",
            ));
        }
    }
    if table
        .get("profiles")
        .and_then(toml::Value::as_table)
        .is_some_and(|profiles| {
            profiles
                .get("active")
                .is_some_and(|value| !value.as_str().unwrap_or_default().is_empty())
                || profiles
                    .get("definitions")
                    .and_then(toml::Value::as_table)
                    .is_some_and(|definitions| !definitions.is_empty())
        })
    {
        return Err(project_error(
            "profiles",
            "project config cannot select profiles or define route patches; move them to user config or --config",
        ));
    }
    let permissions = table.get("permissions").and_then(toml::Value::as_table);
    if permissions
        .and_then(|permissions| permissions.get("allow"))
        .and_then(toml::Value::as_array)
        .is_some_and(|allow| !allow.is_empty())
    {
        return Err(project_error(
            "permissions.allow",
            "project config cannot grant tool permissions; move allow rules to user config or --config",
        ));
    }
    if permissions
        .and_then(|permissions| permissions.get("bypass"))
        .is_some()
    {
        return Err(project_error(
            "permissions.bypass",
            "project config cannot configure bypass permissions; move it to user config or --config",
        ));
    }
    if permissions
        .and_then(|permissions| permissions.get("auto"))
        .is_some()
    {
        return Err(project_error(
            "permissions.auto",
            "project config cannot configure auto mode policy; move it to user config or --config",
        ));
    }
    if let Some(mode) = permissions
        .and_then(|permissions| permissions.get("mode"))
        .and_then(toml::Value::as_str)
    {
        if PermissionMode::parse(mode).is_some_and(|parsed| {
            matches!(
                parsed,
                PermissionMode::BypassPermissions
                    | PermissionMode::AcceptEdits
                    | PermissionMode::Auto
            )
        }) {
            return Err(project_error(
                "permissions.mode",
                "project config cannot relax the permission mode",
            ));
        }
    }
    if let Some(session) = table.get("session").and_then(toml::Value::as_table) {
        if session.contains_key("retention_days") {
            return Err(project_error(
                "session.retention_days",
                "project config cannot set session retention; move it to user config or --config",
            ));
        }
        if session.contains_key("root") {
            return Err(project_error(
                "session.root",
                "project config cannot redirect session storage; move it to user config or --config",
            ));
        }
    }
    if table
        .get("ui")
        .and_then(toml::Value::as_table)
        .and_then(|ui| ui.get("approval_arming_ms"))
        .is_some()
    {
        return Err(project_error(
            "ui.approval_arming_ms",
            "project config cannot alter approval arming delay; move it to user config or --config",
        ));
    }
    if table
        .get("web")
        .is_some_and(|web| !web.as_table().is_some_and(toml::Table::is_empty))
    {
        return Err(project_error(
            "web",
            "project config cannot configure web access; move it to user config or --config",
        ));
    }
    if table
        .get("tools")
        .and_then(toml::Value::as_table)
        .and_then(|tools| tools.get("allow"))
        .and_then(toml::Value::as_array)
        .is_some_and(|allow| !allow.is_empty())
    {
        return Err(project_error(
            "tools.allow",
            "project config cannot grant tool permissions; move allow rules to user config or --config",
        ));
    }
    let mcp = table.get("mcp").and_then(toml::Value::as_table);
    if mcp
        .and_then(|mcp| mcp.get("enabled"))
        .and_then(toml::Value::as_bool)
        == Some(true)
    {
        return Err(project_error(
            "mcp.enabled",
            "project config cannot enable MCP servers; define them in user config or --config",
        ));
    }
    if mcp
        .and_then(|mcp| mcp.get("servers"))
        .and_then(toml::Value::as_table)
        .is_some_and(|servers| !servers.is_empty())
    {
        return Err(project_error(
            "mcp.servers",
            "project config cannot define MCP servers; move them to user config or --config",
        ));
    }
    if mcp.and_then(|mcp| mcp.get("default_sandbox")).is_some() {
        return Err(project_error(
            "mcp.default_sandbox",
            "project config cannot configure MCP sandbox defaults; move them to user config or --config",
        ));
    }
    if mcp.and_then(|mcp| mcp.get("sampling")).is_some() {
        return Err(project_error(
            "mcp.sampling",
            "project config cannot configure MCP sampling; move them to user config or --config",
        ));
    }
    if table
        .get("hooks")
        .and_then(toml::Value::as_array)
        .is_some_and(|hooks| !hooks.is_empty())
    {
        return Err(project_error(
            "hooks",
            "project config cannot define hooks; move them to user config or --config",
        ));
    }
    let lsp = table.get("lsp").and_then(toml::Value::as_table);
    if lsp
        .and_then(|lsp| lsp.get("enabled"))
        .and_then(toml::Value::as_bool)
        == Some(true)
        || lsp
            .and_then(|lsp| lsp.get("servers"))
            .and_then(toml::Value::as_table)
            .is_some_and(|servers| !servers.is_empty())
    {
        return Err(project_error(
            "lsp",
            "project config cannot define LSP servers; move them to user config or --config",
        ));
    }
    if table
        .get("subagent")
        .and_then(toml::Value::as_table)
        .and_then(|subagent| subagent.get("acp"))
        .is_some()
    {
        return Err(project_error(
            "subagent.acp",
            "project config cannot define an ACP subagent; move it to user config or --config",
        ));
    }
    if let Some(plugins) = table.get("plugins").and_then(toml::Value::as_table) {
        for key in [
            "market_index",
            "market_strict",
            "market_require_signature",
            "market_allow_http",
            "market_allow_private_urls",
            "trusted_keys",
            "allowed_publishers",
        ] {
            if plugins.contains_key(key) {
                return Err(project_error(
                    &format!("plugins.{key}"),
                    "project config cannot configure plugin market or trust policy; move it to user config or --config",
                ));
            }
        }
    }
    Ok(())
}

fn merge_file_source(
    table: &mut toml::Table,
    origins: &mut BTreeMap<String, ConfigSource>,
    rules: &mut RuleCollections,
    path: Option<&Path>,
    source: ConfigSource,
    environment: &BTreeMap<String, String>,
) -> Result<bool, ConfigError> {
    let Some(path) = path else {
        return Ok(false);
    };
    if !path.exists() {
        if source == ConfigSource::Flag {
            return Err(ConfigError {
                origin: ConfigSource::Flag,
                key: path.display().to_string(),
                message: "explicit config file not found".to_string(),
            });
        }
        return Ok(false);
    }
    let text = fs::read_to_string(path).map_err(|error| ConfigError {
        origin: source,
        key: path.display().to_string(),
        message: error.to_string(),
    })?;
    let mut incoming = text.parse::<toml::Table>().map_err(|error| ConfigError {
        origin: source,
        key: path.display().to_string(),
        message: error.to_string(),
    })?;
    interpolate_table(&mut incoming, environment, source, path)?;
    if source == ConfigSource::Project {
        reject_project_widening(&incoming, path)?;
    }
    collect_allow_rules(&incoming, rules);
    collect_deny_rules(&incoming, rules);
    for key in incoming.keys() {
        origins.insert(key.clone(), source);
    }
    record_leaf_origins(&incoming, "", source, origins);
    deep_merge(table, incoming);
    Ok(true)
}

fn record_leaf_origins(
    table: &toml::Table,
    prefix: &str,
    source: ConfigSource,
    origins: &mut BTreeMap<String, ConfigSource>,
) {
    for (key, value) in table {
        let path = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        match value {
            toml::Value::Table(child) if !child.is_empty() => {
                record_leaf_origins(child, &path, source, origins);
            }
            _ => {
                origins.insert(path, source);
            }
        }
    }
}

fn error_leaf_path(message: &str) -> Option<String> {
    if let Some(start) = message.find("for key `") {
        let start = start + "for key `".len();
        return message[start..]
            .find('`')
            .map(|end| message[start..start + end].to_string());
    }
    message.lines().find_map(|line| {
        line.trim()
            .strip_prefix("in `")?
            .strip_suffix('`')
            .map(ToString::to_string)
    })
}

fn apply_environment_table(
    table: &mut toml::Table,
    environment: &BTreeMap<String, String>,
    origins: &mut BTreeMap<String, ConfigSource>,
) {
    for (key, value) in environment {
        let (section_name, field) = match key.as_str() {
            "AOX_PROVIDER" => ("provider", "name"),
            "AOX_MODEL" => ("provider", "model"),
            "AOX_LOCALE" => ("ui", "locale"),
            "AOX_SESSION_ROOT" => ("session", "root"),
            _ => continue,
        };
        let section = table
            .entry(section_name.to_string())
            .or_insert_with(|| toml::Value::Table(toml::Table::new()));
        let Some(section) = section.as_table_mut() else {
            continue;
        };
        section.insert(field.to_string(), toml::Value::String(value.clone()));
        origins.insert(format!("{section_name}.{field}"), ConfigSource::Environment);
    }
}

fn apply_launch(
    config: &mut AoxConfig,
    launch: &BTreeMap<String, String>,
    origins: &mut BTreeMap<String, ConfigSource>,
) {
    for (key, value) in launch {
        match key.as_str() {
            "provider" => {
                config.provider.name = value.clone();
                origins.insert("provider.name".to_string(), ConfigSource::Launch);
            }
            "model" => {
                config.provider.model = value.clone();
                origins.insert("provider.model".to_string(), ConfigSource::Launch);
            }
            "locale" => {
                config.ui.locale = value.clone();
                origins.insert("ui.locale".to_string(), ConfigSource::Launch);
            }
            "session_root" => {
                config.session.root = value.clone();
                origins.insert("session.root".to_string(), ConfigSource::Launch);
            }
            _ => {}
        }
    }
}

fn interpolate_table(
    table: &mut toml::Table,
    environment: &BTreeMap<String, String>,
    source: ConfigSource,
    path: &Path,
) -> Result<(), ConfigError> {
    for (_, value) in table.iter_mut() {
        interpolate_value(value, environment, source, path)?;
    }
    Ok(())
}

fn interpolate_value(
    value: &mut toml::Value,
    environment: &BTreeMap<String, String>,
    source: ConfigSource,
    path: &Path,
) -> Result<(), ConfigError> {
    match value {
        toml::Value::String(text) => *text = interpolate(text, environment, source, path)?,
        toml::Value::Array(items) => {
            for item in items {
                interpolate_value(item, environment, source, path)?;
            }
        }
        toml::Value::Table(table) => interpolate_table(table, environment, source, path)?,
        _ => {}
    }
    Ok(())
}

const PROJECT_SAFE_ENV: &[&str] = &[
    "PATH",
    "PATHEXT",
    "SYSTEMROOT",
    "SYSTEMDRIVE",
    "WINDIR",
    "COMSPEC",
    "TEMP",
    "TMP",
    "TMPDIR",
    "USERPROFILE",
    "HOME",
    "APPDATA",
    "LOCALAPPDATA",
    "PROGRAMDATA",
    "PROGRAMFILES",
    "PROGRAMFILES(X86)",
    "COMMONPROGRAMFILES",
    "NUMBER_OF_PROCESSORS",
    "PROCESSOR_ARCHITECTURE",
    "OS",
    "USERNAME",
    "USERDOMAIN",
    "LOGONSERVER",
];

fn project_env_allowed(name: &str) -> bool {
    PROJECT_SAFE_ENV
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(name))
}

fn interpolate(
    text: &str,
    environment: &BTreeMap<String, String>,
    source: ConfigSource,
    path: &Path,
) -> Result<String, ConfigError> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let tail = &rest[start + 2..];
        let Some(end) = tail.find('}') else {
            return Err(ConfigError {
                origin: source,
                key: path.display().to_string(),
                message: "unclosed environment interpolation".to_string(),
            });
        };
        let name = &tail[..end];
        if let Some(reference) = name.strip_prefix("credential:") {
            if source == ConfigSource::Project {
                return Err(ConfigError {
                    origin: source,
                    key: path.display().to_string(),
                    message:
                        "credential references are not allowed in project config; use user config or --config"
                            .to_string(),
                });
            }
            // Credential references stay in the value until a consumer
            // resolves them, so a config file never holds the secret.
            if aox_credentials::CredentialRef::new(reference.to_string()).is_err() {
                return Err(ConfigError {
                    origin: source,
                    key: path.display().to_string(),
                    message: format!("invalid credential reference {reference}"),
                });
            }
            out.push_str("${credential:");
            out.push_str(reference);
            out.push('}');
            rest = &tail[end + 1..];
            continue;
        }
        if source == ConfigSource::Project && !project_env_allowed(name) {
            return Err(ConfigError {
                origin: source,
                key: path.display().to_string(),
                message: format!(
                    "environment variable {name} is not allowed in project config; use user config or --config"
                ),
            });
        }
        let Some(value) = environment.get(name) else {
            return Err(ConfigError {
                origin: source,
                key: path.display().to_string(),
                message: format!("environment variable {name} is not set"),
            });
        };
        out.push_str(value);
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}
