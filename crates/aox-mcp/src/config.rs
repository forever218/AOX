use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use aox_sandbox::SandboxMode;
use aox_types::SessionId;
use thiserror::Error;

pub const DEFAULT_TOOL_TIMEOUT: Duration = Duration::from_secs(60);
pub const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
pub const DEFAULT_MAX_INSTRUCTION_BYTES: usize = 32_768;
pub const DEFAULT_OAUTH_TIMEOUT: Duration = Duration::from_secs(600);
pub const DEFAULT_OAUTH_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Explicit OAuth client options for a Streamable HTTP server. Passive
/// connections never open a browser; the host starts an authorization attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OAuthConfig {
    /// A pre-registered client ID; absent uses dynamic client registration.
    pub client_id: Option<String>,
    /// Environment variable holding a confidential client's secret.
    pub client_secret_env: Option<String>,
    /// Requested scopes. A 401 step-up may add the server-required scopes.
    pub scopes: Vec<String>,
    /// Authorization-server metadata base; absent discovers it from the MCP URL.
    pub authorization_server: Option<String>,
    /// RFC 8707 resource indicator; defaults to the MCP endpoint.
    pub resource: Option<String>,
    /// Fixed loopback callback port; zero or absent picks a free port.
    pub redirect_port: Option<u16>,
    pub authorization_timeout: Duration,
    pub request_timeout: Duration,
    /// Grant file; the host default lives beside the MCP approval store.
    pub store_path: Option<PathBuf>,
}

impl Default for OAuthConfig {
    fn default() -> Self {
        Self {
            client_id: None,
            client_secret_env: None,
            scopes: Vec::new(),
            authorization_server: None,
            resource: None,
            redirect_port: None,
            authorization_timeout: DEFAULT_OAUTH_TIMEOUT,
            request_timeout: DEFAULT_OAUTH_REQUEST_TIMEOUT,
            store_path: None,
        }
    }
}

impl OAuthConfig {
    fn validate(&self, name: &str) -> Result<(), ConfigError> {
        if let Some(client_id) = &self.client_id {
            if client_id.trim().is_empty()
                || client_id.len() > 512
                || client_id.chars().any(char::is_control)
            {
                return Err(ConfigError::Invalid(format!(
                    "MCP server {name}: invalid OAuth client id"
                )));
            }
        }
        if let Some(variable) = &self.client_secret_env {
            if variable.is_empty()
                || variable.len() > 128
                || variable.contains('=')
                || variable.chars().any(char::is_control)
            {
                return Err(ConfigError::Invalid(format!(
                    "MCP server {name}: invalid OAuth client secret variable"
                )));
            }
        }
        if self.scopes.len() > 32 {
            return Err(ConfigError::Invalid(format!(
                "MCP server {name}: too many OAuth scopes"
            )));
        }
        for scope in &self.scopes {
            if scope.is_empty()
                || scope.len() > 256
                || scope
                    .chars()
                    .any(|character| character.is_control() || character.is_whitespace())
            {
                return Err(ConfigError::Invalid(format!(
                    "MCP server {name}: invalid OAuth scope"
                )));
            }
        }
        for url in [&self.authorization_server, &self.resource]
            .into_iter()
            .flatten()
        {
            crate::oauth::validate_oauth_url(url)
                .map_err(|message| ConfigError::Invalid(format!("MCP server {name}: {message}")))?;
        }
        if let Some(port) = self.redirect_port {
            if port == 0 {
                return Err(ConfigError::Invalid(format!(
                    "MCP server {name}: OAuth redirect port must be non-zero when set"
                )));
            }
        }
        if self.authorization_timeout.is_zero()
            || self.authorization_timeout > Duration::from_secs(1_800)
        {
            return Err(ConfigError::Invalid(format!(
                "MCP server {name}: invalid OAuth authorization timeout"
            )));
        }
        if self.request_timeout.is_zero() {
            return Err(ConfigError::Invalid(format!(
                "MCP server {name}: invalid OAuth request timeout"
            )));
        }
        Ok(())
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct ServerConfig {
    pub name: String,
    /// Stdio executable. Empty for a Streamable HTTP server.
    pub command: String,
    /// Streamable HTTP endpoint. Mutually exclusive with `command`.
    pub url: Option<String>,
    /// Extra HTTP headers. Values are never logged.
    pub headers: BTreeMap<String, String>,
    /// Environment variable holding a bearer token for HTTP.
    pub auth_token_env: Option<String>,
    /// Explicit OAuth for HTTP servers; conflicts with a static bearer token.
    pub oauth: Option<OAuthConfig>,
    /// Keep this server's tools out of the request until `load_tools` admits them.
    pub on_demand: bool,
    /// Durable intent: whether the server should be running.
    pub enabled: bool,
    pub max_retries: u32,
    pub retry_backoff: Duration,
    /// Configured servers must be digest-approved before they start. Plugin
    /// servers are already bound by their install digest.
    pub requires_approval: bool,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: Option<PathBuf>,
    pub tool_timeout: Duration,
    pub startup_timeout: Duration,
    pub fail_on_startup: bool,
    pub max_instruction_bytes: usize,
    pub sandbox: Option<SandboxMode>,
    /// The owning session, stamped by the manager for sandbox audit.
    pub session: Option<SessionId>,
    pub enable_tools: bool,
    pub enable_resources: bool,
    pub enable_prompts: bool,
    pub enable_instructions: bool,
}

impl ServerConfig {
    #[must_use]
    pub fn new(name: impl Into<String>, command: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            command: command.into(),
            url: None,
            headers: BTreeMap::new(),
            auth_token_env: None,
            oauth: None,
            on_demand: false,
            enabled: true,
            max_retries: 2,
            retry_backoff: Duration::from_millis(250),
            requires_approval: false,
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: None,
            tool_timeout: DEFAULT_TOOL_TIMEOUT,
            startup_timeout: DEFAULT_STARTUP_TIMEOUT,
            fail_on_startup: false,
            max_instruction_bytes: DEFAULT_MAX_INSTRUCTION_BYTES,
            sandbox: None,
            session: None,
            enable_tools: true,
            enable_resources: true,
            enable_prompts: true,
            enable_instructions: true,
        }
    }

    #[must_use]
    pub fn with_url(mut self, url: impl Into<String>) -> Self {
        self.command.clear();
        self.url = Some(url.into());
        self
    }

    #[must_use]
    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.insert(name.into(), value.into());
        self
    }

    #[must_use]
    pub fn with_auth_token_env(mut self, variable: impl Into<String>) -> Self {
        self.auth_token_env = Some(variable.into());
        self
    }

    #[must_use]
    pub fn with_oauth(mut self, oauth: OAuthConfig) -> Self {
        self.oauth = Some(oauth);
        self
    }

    #[must_use]
    pub fn with_on_demand(mut self, on_demand: bool) -> Self {
        self.on_demand = on_demand;
        self
    }

    #[must_use]
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    #[must_use]
    pub fn with_retries(mut self, retries: u32, backoff: Duration) -> Self {
        self.max_retries = retries;
        self.retry_backoff = backoff;
        self
    }

    #[must_use]
    pub fn with_args(mut self, args: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.args = args.into_iter().map(Into::into).collect();
        self
    }

    #[must_use]
    pub fn with_env(mut self, env: BTreeMap<String, String>) -> Self {
        self.env = env;
        self
    }

    #[must_use]
    pub fn with_cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    #[must_use]
    pub fn with_tool_timeout(mut self, timeout: Duration) -> Self {
        self.tool_timeout = timeout;
        self
    }

    #[must_use]
    pub fn with_startup_timeout(mut self, timeout: Duration) -> Self {
        self.startup_timeout = timeout;
        self
    }

    #[must_use]
    pub fn with_fail_on_startup(mut self, fail: bool) -> Self {
        self.fail_on_startup = fail;
        self
    }

    #[must_use]
    pub fn with_max_instruction_bytes(mut self, bytes: usize) -> Self {
        self.max_instruction_bytes = bytes;
        self
    }

    #[must_use]
    pub fn with_session(mut self, session: Option<SessionId>) -> Self {
        self.session = session;
        self
    }

    #[must_use]
    pub fn with_sandbox(mut self, mode: SandboxMode) -> Self {
        self.sandbox = Some(mode);
        self
    }

    fn validate_http(&self) -> Result<(), ConfigError> {
        let name = &self.name;
        let Some(url) = self.url.as_deref() else {
            return Ok(());
        };
        if url.len() > 2_048 || url.chars().any(char::is_whitespace) {
            return Err(ConfigError::Invalid(format!(
                "MCP server {name}: invalid HTTP URL"
            )));
        }
        let parsed = reqwest::Url::parse(url).map_err(|error| {
            ConfigError::Invalid(format!("MCP server {name}: invalid HTTP URL: {error}"))
        })?;
        if !matches!(parsed.scheme(), "http" | "https" | "ws" | "wss") {
            return Err(ConfigError::Invalid(format!(
                "MCP server {name}: remote URL must use http, https, ws, or wss"
            )));
        }
        let cleartext = matches!(parsed.scheme(), "http" | "ws");
        let loopback = parsed.host_str().is_some_and(|host| {
            host.eq_ignore_ascii_case("localhost")
                || host
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|address| address.is_loopback())
        });
        let sensitive_header = self.headers.keys().any(|key| {
            matches!(
                key.to_ascii_lowercase().as_str(),
                "authorization" | "proxy-authorization" | "cookie"
            )
        });
        if cleartext && !loopback && (self.auth_token_env.is_some() || sensitive_header) {
            return Err(ConfigError::Invalid(format!(
                "MCP server {name}: bearer tokens and sensitive headers require https or wss"
            )));
        }
        if let Some(oauth) = &self.oauth {
            if self.auth_token_env.is_some() {
                return Err(ConfigError::Invalid(format!(
                    "MCP server {name}: OAuth and a static bearer token are mutually exclusive"
                )));
            }
            if self
                .headers
                .keys()
                .any(|key| key.eq_ignore_ascii_case("authorization"))
            {
                return Err(ConfigError::Invalid(format!(
                    "MCP server {name}: OAuth and an Authorization header are mutually exclusive"
                )));
            }
            if !matches!(parsed.scheme(), "http" | "https") {
                return Err(ConfigError::Invalid(format!(
                    "MCP server {name}: OAuth requires an http or https MCP URL"
                )));
            }
            if cleartext && !loopback {
                return Err(ConfigError::Invalid(format!(
                    "MCP server {name}: OAuth requires https except on loopback"
                )));
            }
            oauth.validate(name)?;
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(ConfigError::Invalid(format!(
                "MCP server {name}: HTTP URL must not contain credentials"
            )));
        }
        if !self.args.is_empty() || !self.env.is_empty() || self.cwd.is_some() {
            return Err(ConfigError::Invalid(format!(
                "MCP server {name}: args, env, and cwd apply only to stdio servers"
            )));
        }
        if self.sandbox.is_some() {
            return Err(ConfigError::Invalid(format!(
                "MCP server {name}: sandbox applies only to stdio servers"
            )));
        }
        if self.headers.len() > 32 {
            return Err(ConfigError::Invalid(format!(
                "MCP server {name}: too many HTTP headers"
            )));
        }
        for (key, value) in &self.headers {
            if key.is_empty()
                || key.len() > 128
                || key
                    .chars()
                    .any(|character| character.is_control() || matches!(character, ':' | ' '))
                || value.len() > 8_192
                || value.chars().any(|character| character.is_control())
            {
                return Err(ConfigError::Invalid(format!(
                    "MCP server {name}: invalid HTTP header {key:?}"
                )));
            }
        }
        if let Some(variable) = &self.auth_token_env {
            if variable.is_empty()
                || variable.len() > 128
                || variable.contains('=')
                || variable.chars().any(char::is_control)
            {
                return Err(ConfigError::Invalid(format!(
                    "MCP server {name}: invalid auth token variable"
                )));
            }
        }
        if self.max_retries > 5 {
            return Err(ConfigError::Invalid(format!(
                "MCP server {name}: at most 5 retries are allowed"
            )));
        }
        if self.retry_backoff > Duration::from_secs(30) {
            return Err(ConfigError::Invalid(format!(
                "MCP server {name}: retry backoff is too large"
            )));
        }
        Ok(())
    }

    #[must_use]
    pub fn with_tool_surface(mut self, enabled: bool) -> Self {
        self.enable_tools = enabled;
        self
    }

    #[must_use]
    pub fn with_resource_surface(mut self, enabled: bool) -> Self {
        self.enable_resources = enabled;
        self
    }

    #[must_use]
    pub fn with_prompt_surface(mut self, enabled: bool) -> Self {
        self.enable_prompts = enabled;
        self
    }

    #[must_use]
    pub fn with_instruction_surface(mut self, enabled: bool) -> Self {
        self.enable_instructions = enabled;
        self
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        let name = &self.name;
        if name.is_empty() || name.len() > 32 {
            return Err(ConfigError::InvalidName(name.clone()));
        }
        if !name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || matches!(character, '_' | '-'))
            || name.contains("__")
            || name.starts_with('_')
            || name.ends_with('_')
        {
            return Err(ConfigError::InvalidName(name.clone()));
        }
        let has_url = self
            .url
            .as_deref()
            .is_some_and(|url| !url.trim().is_empty());
        let has_command = !self.command.trim().is_empty();
        if has_url == has_command {
            return Err(ConfigError::Invalid(format!(
                "MCP server {name}: set exactly one of command or url"
            )));
        }
        if !has_url && self.command.contains('\0') {
            return Err(ConfigError::Invalid(format!(
                "MCP server {name}: command contains NUL"
            )));
        }
        if has_url {
            self.validate_http()?;
        } else if !self.headers.is_empty()
            || self.auth_token_env.is_some()
            || self.oauth.is_some()
            || self.max_retries != 2
        {
            return Err(ConfigError::Invalid(format!(
                "MCP server {name}: HTTP options require a url"
            )));
        }
        for arg in &self.args {
            if arg.contains('\0') {
                return Err(ConfigError::Invalid(format!(
                    "MCP server {name}: argument contains NUL"
                )));
            }
        }
        for (key, value) in &self.env {
            if key.is_empty() || key.contains('=') || key.contains('\0') {
                return Err(ConfigError::Invalid(format!(
                    "MCP server {name}: invalid environment name {key:?}"
                )));
            }
            if value.contains('\0') {
                return Err(ConfigError::Invalid(format!(
                    "MCP server {name}: environment value for {key} contains NUL"
                )));
            }
        }
        if self.tool_timeout.is_zero() {
            return Err(ConfigError::Invalid(format!(
                "MCP server {name}: tool timeout must be positive"
            )));
        }
        if self.startup_timeout.is_zero() {
            return Err(ConfigError::Invalid(format!(
                "MCP server {name}: startup timeout must be positive"
            )));
        }
        if self.max_instruction_bytes == 0 {
            return Err(ConfigError::Invalid(format!(
                "MCP server {name}: instruction byte limit must be positive"
            )));
        }
        if self.sandbox == Some(SandboxMode::DangerFullAccess) {
            return Err(ConfigError::Invalid(format!(
                "MCP server {name}: danger-full-access is not allowed for MCP sandboxing"
            )));
        }
        if let Some(cwd) = &self.cwd {
            if cwd.as_os_str().is_empty() || cwd.to_string_lossy().contains('\0') {
                return Err(ConfigError::Invalid(format!(
                    "MCP server {name}: invalid working directory"
                )));
            }
        }
        Ok(())
    }
}

impl std::fmt::Debug for ServerConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ServerConfig")
            .field("name", &self.name)
            .field("command", &self.command)
            .field("url", &self.url)
            .field("header_keys", &self.headers.keys().collect::<Vec<_>>())
            .field("auth_token_env", &self.auth_token_env)
            .field("oauth", &self.oauth.is_some())
            .field("on_demand", &self.on_demand)
            .field("enabled", &self.enabled)
            .field("max_retries", &self.max_retries)
            .field("retry_backoff", &self.retry_backoff)
            .field("requires_approval", &self.requires_approval)
            .field("tool_timeout", &self.tool_timeout)
            .field("startup_timeout", &self.startup_timeout)
            .field("fail_on_startup", &self.fail_on_startup)
            .field("sandbox", &self.sandbox)
            .field("session", &self.session)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum ConfigError {
    #[error("invalid MCP server name: {0}")]
    InvalidName(String),
    #[error("{0}")]
    Invalid(String),
}

/// Expand `${credential:NAME}` placeholders from the process environment.
/// Missing values fail closed, and resolved values never enter a diagnostic.
pub(crate) fn expand_templates(input: &str) -> Result<String, String> {
    let mut output = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("${credential:") {
        output.push_str(&rest[..start]);
        let after = &rest[start + "${credential:".len()..];
        let Some(end) = after.find('}') else {
            return Err("unterminated credential template".to_string());
        };
        let name = &after[..end];
        if name.is_empty()
            || name.len() > 128
            || name
                .chars()
                .any(|character| character.is_control() || character.is_whitespace())
        {
            return Err("invalid credential template name".to_string());
        }
        let value = std::env::var(name).map_err(|_| format!("credential {name} is not set"))?;
        if value.contains('\0') {
            return Err(format!("credential {name} contains NUL"));
        }
        output.push_str(&value);
        rest = &after[end + 1..];
    }
    output.push_str(rest);
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_templates_expand_and_fail_closed() {
        std::env::set_var("AOX_MCP_TEMPLATE_TEST", "secret");
        assert_eq!(
            expand_templates("x ${credential:AOX_MCP_TEMPLATE_TEST} y").unwrap(),
            "x secret y"
        );
        assert!(expand_templates("${credential:AOX_MCP_MISSING_TEST_XYZ}").is_err());
        assert!(expand_templates("${credential:}").is_err());
        std::env::remove_var("AOX_MCP_TEMPLATE_TEST");
    }

    #[test]
    fn oauth_requires_a_url_and_conflicts_with_static_auth() {
        let oauth = OAuthConfig::default();
        assert!(ServerConfig::new("stdio", "cmd")
            .with_oauth(oauth.clone())
            .validate()
            .is_err());
        let mut config = ServerConfig::new("http", "")
            .with_url("https://example.com/mcp")
            .with_oauth(oauth.clone());
        assert!(config.validate().is_ok());
        config.auth_token_env = Some("TOKEN".to_string());
        assert!(config.validate().is_err());
        let config = ServerConfig::new("http", "")
            .with_url("http://example.com/mcp")
            .with_oauth(oauth);
        assert!(config.validate().is_err());
    }
}
