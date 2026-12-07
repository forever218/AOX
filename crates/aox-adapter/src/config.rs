use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use aox_api::{CoreSettings, McpServerConfig, SandboxMode, TrustStore};
use aox_config::{AoxConfig, ConfigSources};
use serde_json::Value;

pub struct Loader {
    pub config_path: Option<PathBuf>,
    pub trust_store: Option<TrustStore>,
    pub process_cwd: PathBuf,
    pub trust_project: bool,
}

impl Loader {
    pub fn trusted(&self, cwd: &Path) -> bool {
        self.trust_store
            .as_ref()
            .is_some_and(|store| store.is_trusted(cwd))
            || (self.trust_project && aox_api::trust::same_workspace(cwd, &self.process_cwd))
    }

    pub fn config_sources(&self, cwd: &Path, trusted: bool) -> ConfigSources {
        let project = cwd.join(".aox/config.toml");
        ConfigSources {
            user: user_config(),
            project: (trusted && project.exists()).then_some(project),
            flag: self.config_path.clone(),
            environment: std::env::vars().collect(),
            ..ConfigSources::default()
        }
    }

    pub fn load(&self, cwd: &Path) -> Result<(AoxConfig, bool), String> {
        let trusted = self.trusted(cwd);
        let sources = self.config_sources(cwd, trusted);
        let (config, _) =
            AoxConfig::load(&sources).map_err(|error| format!("config error: {error}"))?;
        Ok((config, trusted))
    }

    pub fn settings(&self, config: &AoxConfig, cwd: &Path, trusted: bool) -> CoreSettings {
        let mut settings = CoreSettings::from_config(config, cwd.to_path_buf());
        settings.trust_project = trusted;
        settings.launch_cwd = Some(cwd.to_path_buf());
        settings.trust_store = self.trust_store.clone();
        settings.config_sources = Some(self.config_sources(cwd, trusted));
        settings.user_config_path = self
            .config_path
            .clone()
            .or_else(aox_config::default_user_config_path);
        settings
    }

    pub fn session_root(&self, config: &AoxConfig, cwd: &Path) -> PathBuf {
        let root = Path::new(&config.session.root);
        if root.is_absolute() {
            root.to_path_buf()
        } else {
            cwd.join(root)
        }
    }
}

pub fn apply_mcp_servers(
    settings: &mut CoreSettings,
    servers: Option<&Value>,
    transport_label: &str,
) -> Result<(), String> {
    let Some(servers) = servers else {
        return Ok(());
    };
    if servers.is_null() {
        return Ok(());
    }
    let Some(servers) = servers.as_array() else {
        return Err("mcpServers must be an array".to_string());
    };
    for server in servers {
        let Some(server) = server.as_object() else {
            return Err("mcpServers entries must be objects".to_string());
        };
        let name = server
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| "MCP server name is required".to_string())?;
        if settings
            .mcp_servers
            .iter()
            .any(|existing| existing.name == name)
        {
            return Err(format!("MCP server name is already configured: {name}"));
        }
        let kind = server
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("stdio");
        if kind == "http" {
            if ["command", "args", "env", "cwd"]
                .iter()
                .any(|field| server.get(*field).is_some())
            {
                return Err(format!(
                    "MCP server {name} HTTP transport cannot include stdio fields"
                ));
            }
            let url = server
                .get("url")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("MCP server {name} url is required"))?;
            let headers = string_map(server.get("headers"), name, "headers")?;
            let mut runtime = McpServerConfig::new(name, "")
                .with_url(url.to_string())
                .with_fail_on_startup(true)
                .with_startup_timeout(std::time::Duration::from_secs(30));
            runtime.headers = headers;
            runtime
                .validate()
                .map_err(|error| format!("MCP server {name}: {error}"))?;
            settings.mcp_servers.push(runtime);
            continue;
        }
        if kind != "stdio" {
            return Err(format!(
                "unsupported {transport_label} MCP transport: {kind}"
            ));
        }
        let command = server
            .get("command")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("MCP server {name} command is required"))?;
        if !Path::new(command).is_absolute() {
            return Err(format!(
                "MCP server {name} command must be an absolute path"
            ));
        }
        let args = string_array(server.get("args"), name, "args")?;
        let env = string_map(server.get("env"), name, "env")?;
        let sandbox = match server.get("sandbox") {
            None | Some(Value::Null) => Some(SandboxMode::ReadOnly),
            Some(Value::String(value)) => match value.as_str() {
                "off" => None,
                "read-only" | "read_only" => Some(SandboxMode::ReadOnly),
                "workspace-write" | "workspace_write" => Some(SandboxMode::WorkspaceWrite),
                "danger-full-access" | "danger_full_access" => {
                    return Err(format!(
                        "MCP server {name} cannot use danger-full-access sandboxing"
                    ))
                }
                other => {
                    return Err(format!(
                        "MCP server {name} has an unsupported sandbox mode: {other}"
                    ))
                }
            },
            Some(_) => return Err(format!("MCP server {name} sandbox must be a string")),
        };
        let mut runtime = McpServerConfig::new(name, command)
            .with_args(args)
            .with_env(env)
            .with_fail_on_startup(true);
        runtime = runtime.with_startup_timeout(std::time::Duration::from_secs(30));
        if let Some(sandbox) = sandbox {
            runtime = runtime.with_sandbox(sandbox);
        }
        settings.mcp_servers.push(runtime);
    }
    Ok(())
}

fn string_array(value: Option<&Value>, name: &str, field: &str) -> Result<Vec<String>, String> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    if value.is_null() {
        return Ok(Vec::new());
    }
    let Some(items) = value.as_array() else {
        return Err(format!("MCP server {name} {field} must be an array"));
    };
    items
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_string)
                .ok_or_else(|| format!("MCP server {name} {field} entries must be strings"))
        })
        .collect()
}

fn string_map(
    value: Option<&Value>,
    name: &str,
    field: &str,
) -> Result<BTreeMap<String, String>, String> {
    let Some(value) = value else {
        return Ok(BTreeMap::new());
    };
    if value.is_null() {
        return Ok(BTreeMap::new());
    }
    let Some(map) = value.as_object() else {
        return Err(format!("MCP server {name} {field} must be an object"));
    };
    map.iter()
        .map(|(key, value)| {
            value
                .as_str()
                .map(|value| (key.clone(), value.to_string()))
                .ok_or_else(|| format!("MCP server {name} {field}.{key} must be a string"))
        })
        .collect()
}

fn user_config() -> Option<PathBuf> {
    for variable in ["HOME", "USERPROFILE"] {
        let Some(home) = std::env::var_os(variable) else {
            continue;
        };
        let path = PathBuf::from(home).join(".config/aox/config.toml");
        if path.exists() {
            return Some(path);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn http_mcp_servers_accept_urls_and_headers() {
        let mut settings = CoreSettings::default();
        apply_mcp_servers(
            &mut settings,
            Some(&json!([{
                "name": "remote",
                "type": "http",
                "url": "https://example.com/mcp",
                "headers": {"X-Aox": "one"}
            }])),
            "ACP",
        )
        .unwrap();
        assert_eq!(settings.mcp_servers.len(), 1);
        let server = &settings.mcp_servers[0];
        assert_eq!(server.name, "remote");
        assert_eq!(server.url.as_deref(), Some("https://example.com/mcp"));
        assert!(server.command.is_empty());
        assert_eq!(server.headers.get("X-Aox").map(String::as_str), Some("one"));
        assert!(server.fail_on_startup);
    }

    #[test]
    fn http_mcp_servers_reject_stdio_fields_and_cleartext_urls() {
        let mut settings = CoreSettings::default();
        let error = apply_mcp_servers(
            &mut settings,
            Some(&json!([{
                "name": "remote",
                "type": "http",
                "url": "https://example.com/mcp",
                "env": {"TOKEN": "value"}
            }])),
            "ACP",
        )
        .unwrap_err();
        assert!(error.contains("stdio fields"));

        let error = apply_mcp_servers(
            &mut settings,
            Some(&json!([{
                "name": "remote",
                "type": "http",
                "url": "http://example.com/mcp",
                "headers": {"Authorization": "Bearer token"}
            }])),
            "ACP",
        )
        .unwrap_err();
        assert!(error.contains("https"));
    }

    #[test]
    fn unsupported_transports_and_duplicate_names_fail() {
        let mut settings = CoreSettings::default();
        let error = apply_mcp_servers(
            &mut settings,
            Some(&json!([{"name": "legacy", "type": "sse", "url": "https://example.com/sse"}])),
            "ACP",
        )
        .unwrap_err();
        assert!(error.contains("unsupported ACP MCP transport: sse"));

        let servers = json!([{
            "name": "remote",
            "type": "http",
            "url": "https://example.com/mcp"
        }]);
        apply_mcp_servers(&mut settings, Some(&servers), "ACP").unwrap();
        let error = apply_mcp_servers(&mut settings, Some(&servers), "ACP").unwrap_err();
        assert!(error.contains("already configured"));
    }
}
