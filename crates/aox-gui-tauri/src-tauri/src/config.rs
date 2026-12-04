use std::path::{Path, PathBuf};

use aox_api::{CoreSettings, TrustStore};
use aox_config::{AoxConfig, ConfigSources, UiTheme};
use aox_types::ModelSelection;

pub struct LoadedConfig {
    pub config: AoxConfig,
    pub trusted: bool,
    pub trust_store: Option<TrustStore>,
}

pub fn load_for(project: &Path) -> Result<LoadedConfig, String> {
    let trust_store = aox_api::default_trust_store();
    let trusted = trust_store
        .as_ref()
        .is_some_and(|store| store.is_trusted(project));
    let project_config = project.join(".aox").join("config.toml");
    let sources = ConfigSources {
        user: user_config(),
        project: (trusted && project_config.exists()).then_some(project_config),
        flag: None,
        environment: std::env::vars().collect(),
        ..ConfigSources::default()
    };
    let (config, _) = AoxConfig::load(&sources).map_err(|error| error.to_string())?;
    Ok(LoadedConfig {
        config,
        trusted,
        trust_store,
    })
}

#[must_use]
pub fn core_settings(loaded: &LoadedConfig, project: &Path) -> CoreSettings {
    let mut settings = CoreSettings::from_config(&loaded.config, project.to_path_buf());
    settings.trust_project = loaded.trusted;
    settings.launch_cwd = Some(project.to_path_buf());
    settings.trust_store = loaded.trust_store.clone();
    settings
}

#[must_use]
pub fn session_root(config: &AoxConfig, project: &Path) -> PathBuf {
    let root = Path::new(&config.session.root);
    if root.is_absolute() {
        root.to_path_buf()
    } else {
        project.join(root)
    }
}

#[must_use]
pub fn default_model(config: &AoxConfig) -> ModelSelection {
    if let Some(route) = &config.provider.default {
        ModelSelection {
            provider: route.provider.clone(),
            model: route.model.clone(),
            reasoning_effort: route.reasoning_effort.clone(),
        }
    } else {
        ModelSelection {
            provider: config.provider.name.clone(),
            model: config.provider.model.clone(),
            reasoning_effort: config.agent.reasoning_effort.clone(),
        }
    }
}

#[must_use]
pub fn theme_mode(config: &AoxConfig) -> &'static str {
    match config.ui.theme {
        UiTheme::Dark => "dark",
        UiTheme::Light => "light",
        UiTheme::Auto => "system",
        UiTheme::Mono | UiTheme::HighContrast => "dark",
    }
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

    #[test]
    fn relative_session_root_is_resolved_against_the_project() {
        let mut config = AoxConfig::default();
        config.session.root = "sessions".to_string();
        assert_eq!(
            session_root(&config, Path::new("project")),
            PathBuf::from("project").join("sessions")
        );
    }

    #[test]
    fn absolute_session_root_is_kept() {
        let mut config = AoxConfig::default();
        let absolute = std::env::temp_dir().join("aox-gui-sessions");
        config.session.root = absolute.to_string_lossy().to_string();
        assert_eq!(session_root(&config, Path::new("project")), absolute);
    }

    #[test]
    fn legacy_route_is_the_default_model() {
        let config = AoxConfig::default();
        let selection = default_model(&config);
        assert_eq!(selection.provider, config.provider.name);
        assert_eq!(selection.model, config.provider.model);
    }
}
