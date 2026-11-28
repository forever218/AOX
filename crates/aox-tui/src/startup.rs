use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use aox_api::{CoreSettings, ErrorCode, Notice, SessionId};
use aox_config::{AoxConfig, ConfigSources};

use crate::launch::LaunchArgs;

pub fn load_config(args: &LaunchArgs, include_project: bool) -> Result<AoxConfig> {
    if let Some(path) = &args.config {
        if !path.exists() {
            bail!(
                "{}",
                Notice::new(
                    ErrorCode::ConfigError,
                    format!("config file not found: {}", path.display()),
                )
                .text()
            );
        }
    }
    let project = Path::new(".aox/config.toml");
    let mut sources = ConfigSources {
        user: user_config(),
        project: (include_project && project.exists()).then(|| project.to_path_buf()),
        flag: args.config.clone(),
        environment: environment(),
        ..ConfigSources::default()
    };
    if let Some(locale) = &args.locale {
        sources.launch.insert("locale".to_string(), locale.clone());
    }
    AoxConfig::load(&sources)
        .map(|(config, _)| config)
        .map_err(|error| {
            anyhow::anyhow!(
                "{}",
                Notice::new(ErrorCode::ConfigError, error.to_string()).text()
            )
        })
}

pub fn core_settings(config: &AoxConfig, workspace: PathBuf) -> CoreSettings {
    CoreSettings::from_config(config, workspace)
}

pub fn session_id(value: Option<&str>) -> Result<Option<SessionId>> {
    value
        .map(|value| value.parse::<SessionId>())
        .transpose()
        .map_err(|error| {
            anyhow::anyhow!(
                "{}",
                Notice::new(
                    ErrorCode::InvalidInput,
                    format!("invalid session id: {error}")
                )
                .text()
            )
        })
}

fn environment() -> BTreeMap<String, String> {
    std::env::vars().collect()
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
