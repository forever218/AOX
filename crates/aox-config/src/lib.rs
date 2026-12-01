use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use aox_types::PermissionMode;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AoxConfig {
    #[serde(default)]
    pub provider: ProviderConfig,
    #[serde(default)]
    pub agent: AgentSettings,
    #[serde(default)]
    pub permissions: PermissionSettings,
    #[serde(default)]
    pub tools: ToolSettings,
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
}

/// One resolved profile: its name and ordered patch ids.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfilePlan {
    pub name: String,
    pub patches: Vec<String>,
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
    if definition.patches.is_empty() {
        return Err(ConfigError {
            origin: ConfigSource::User,
            key: format!("profiles.definitions.{name}.patches"),
            message: "a profile must name at least one patch".to_string(),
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
    Ok(Some(ProfilePlan {
        name,
        patches: definition.patches.clone(),
    }))
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PluginSettings {
    /// Local plugin market index. Relative paths resolve against the working directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market_index: Option<String>,
    /// Require declared digests and confine sources to the index directory.
    #[serde(default)]
    pub market_strict: bool,
    /// Versions kept per plugin by orphan collection, including the active one.
    #[serde(default = "default_plugin_versions")]
    pub keep_versions: usize,
}

fn default_plugin_versions() -> usize {
    5
}

impl Default for PluginSettings {
    fn default() -> Self {
        Self {
            market_index: None,
            market_strict: false,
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

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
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
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AgentSettings {
    /// Turns one submitted activity may run; 0 means unlimited.
    #[serde(default)]
    pub max_turns: u32,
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
}

impl Default for AgentSettings {
    fn default() -> Self {
        Self {
            max_turns: 0,
            max_steps: default_max_steps(),
            max_retries: default_max_retries(),
            reasoning_effort: None,
            max_output_tokens: None,
            idle_timeout_ms: default_idle_timeout_ms(),
            fallback_model: None,
            fallback_provider: None,
            fallback_base_url: None,
            fallback_api_key_env: None,
            system_prompt: None,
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
}

impl Default for PermissionSettings {
    fn default() -> Self {
        Self {
            mode: default_permission_mode(),
            allow: Vec::new(),
            deny: Vec::new(),
            auto: AutoSettings::default(),
        }
    }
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
pub struct UiSettings {
    #[serde(default = "default_locale")]
    pub locale: String,
    #[serde(default)]
    pub notifications: NotificationMode,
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

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            locale: default_locale(),
            notifications: NotificationMode::Bell,
        }
    }
}

fn default_provider() -> String {
    "mock".to_string()
}

fn default_model() -> String {
    "mock-1".to_string()
}

fn default_max_steps() -> u32 {
    8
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
    if !matches!(
        normalized.as_str(),
        "off" | "low" | "medium" | "high" | "max"
    ) {
        return Err(serde::de::Error::custom(
            "reasoning_effort must be off, low, medium, high, or max",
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
    if let Some(path) = std::env::var_os(POLICY_FILE_ENV) {
        return Some(PathBuf::from(path));
    }
    std::env::var_os("PROGRAMDATA")
        .map(PathBuf::from)
        .map(|root| root.join("AOX").join("policy.toml"))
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

#[derive(Clone, Debug, Default)]
pub struct UserSettingsPatch {
    pub provider: Option<String>,
    pub model: Option<String>,
    /// Empty string removes the configured variable name.
    pub api_key_env: Option<String>,
    pub permission_mode: Option<PermissionMode>,
    pub locale: Option<String>,
    pub notifications: Option<NotificationMode>,
}

/// Rewrites selected keys in a TOML config file. Unknown keys are preserved,
/// comments are not; the file is replaced atomically.
pub fn update_user_config(
    path: &std::path::Path,
    patch: &UserSettingsPatch,
) -> Result<(), ConfigError> {
    let mut root = if path.exists() {
        let text = fs::read_to_string(path).map_err(|error| ConfigError {
            origin: ConfigSource::User,
            key: "config".to_string(),
            message: error.to_string(),
        })?;
        toml::from_str::<toml::Value>(&text).map_err(|error| ConfigError {
            origin: ConfigSource::User,
            key: "config".to_string(),
            message: error.to_string(),
        })?
    } else {
        toml::Value::Table(toml::map::Map::new())
    };
    let table = root.as_table_mut().ok_or_else(|| ConfigError {
        origin: ConfigSource::User,
        key: "config".to_string(),
        message: "configuration root must be a table".to_string(),
    })?;
    if let Some(provider) = &patch.provider {
        if provider.trim().is_empty() {
            return Err(ConfigError {
                origin: ConfigSource::User,
                key: "provider.name".to_string(),
                message: "provider must not be empty".to_string(),
            });
        }
        set_toml(
            table,
            &["provider", "name"],
            toml::Value::String(provider.clone()),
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
        set_toml(
            table,
            &["provider", "model"],
            toml::Value::String(model.clone()),
        );
    }
    if let Some(variable) = &patch.api_key_env {
        if variable.is_empty() {
            if let Some(provider) = table
                .get_mut("provider")
                .and_then(toml::Value::as_table_mut)
            {
                provider.remove("api_key_env");
            }
        } else {
            set_toml(
                table,
                &["provider", "api_key_env"],
                toml::Value::String(variable.clone()),
            );
        }
    }
    if let Some(mode) = patch.permission_mode {
        set_toml(
            table,
            &["permissions", "mode"],
            toml::Value::String(mode.as_str().to_string()),
        );
    }
    if let Some(locale) = &patch.locale {
        set_toml(
            table,
            &["ui", "locale"],
            toml::Value::String(locale.clone()),
        );
    }
    if let Some(notifications) = patch.notifications {
        let value = match notifications {
            NotificationMode::Off => "off",
            NotificationMode::Bell => "bell",
            NotificationMode::Osc => "osc",
            NotificationMode::Title => "title",
            NotificationMode::All => "all",
        };
        set_toml(
            table,
            &["ui", "notifications"],
            toml::Value::String(value.to_string()),
        );
    }
    let text = toml::to_string_pretty(&root).map_err(|error| ConfigError {
        origin: ConfigSource::User,
        key: "config".to_string(),
        message: error.to_string(),
    })?;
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

fn set_toml(table: &mut toml::map::Map<String, toml::Value>, path: &[&str], value: toml::Value) {
    let (last, rest) = path.split_last().expect("non-empty path");
    let mut current = table;
    for segment in rest {
        if !current.contains_key(*segment) {
            current.insert(
                (*segment).to_string(),
                toml::Value::Table(toml::map::Map::new()),
            );
        }
        let Some(next) = current
            .get_mut(*segment)
            .and_then(toml::Value::as_table_mut)
        else {
            return;
        };
        current = next;
    }
    current.insert((*last).to_string(), value);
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
        Ok((config, origins))
    }

    #[must_use]
    pub fn schema() -> serde_json::Value {
        serde_json::to_value(schemars::schema_for!(AoxConfig)).unwrap_or_default()
    }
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
    if let Some(mode) = permissions
        .and_then(|permissions| permissions.get("mode"))
        .and_then(toml::Value::as_str)
    {
        if matches!(mode, "bypass_permissions" | "accept_edits" | "auto") {
            return Err(project_error(
                "permissions.mode",
                "project config cannot relax the permission mode",
            ));
        }
    }
    if table
        .get("session")
        .and_then(toml::Value::as_table)
        .and_then(|session| session.get("retention_days"))
        .is_some()
    {
        return Err(project_error(
            "session.retention_days",
            "project config cannot set session retention; move it to user config or --config",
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
