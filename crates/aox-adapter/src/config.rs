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

    pub fn load(&self, cwd: &Path) -> Result<(AoxConfig, bool), String> {
        let trusted = self.trusted(cwd);
        let project = cwd.join(".aox/config.toml");
        let sources = ConfigSources {
            user: user_config(),
            project: (trusted && project.exists()).then_some(project),
            flag: self.config_path.clone(),
            environment: std::env::vars().collect(),
            ..ConfigSources::default()
        };
        let (config, _) =
            AoxConfig::load(&sources).map_err(|error| format!("config error: {error}"))?;
        Ok((config, trusted))
    }

    pub fn settings(&self, config: &AoxConfig, cwd: &Path, trusted: bool) -> CoreSettings {
        let mut settings = CoreSettings::from_config(config, cwd.to_path_buf());
        settings.trust_project = trusted;
        settings.launch_cwd = Some(cwd.to_path_buf());
        settings.trust_store = self.trust_store.clone();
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
        if let Some(kind) = server.get("type").and_then(Value::as_str) {
            if kind != "stdio" {
                return Err(format!(
                    "unsupported {transport_label} MCP transport: {kind}"
                ));
            }
        }
        let name = server
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| "MCP server name is required".to_string())?;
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
        if settings
            .mcp_servers
            .iter()
            .any(|existing| existing.name == name)
        {
            return Err(format!("MCP server name is already configured: {name}"));
        }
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
