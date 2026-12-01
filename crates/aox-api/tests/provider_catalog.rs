use aox_api::catalog::{ModelStatus, ProviderStatus};
use aox_api::CoreSettings;
use aox_config::{AoxConfig, ConfigSources};
use tempfile::TempDir;

fn load(body: &str) -> (AoxConfig, TempDir) {
    let temp = TempDir::new().unwrap();
    let user = temp.path().join("user.toml");
    std::fs::write(&user, body).unwrap();
    let (config, _) = AoxConfig::load(&ConfigSources {
        user: Some(user),
        ..ConfigSources::default()
    })
    .unwrap();
    (config, temp)
}

#[test]
fn named_default_route_reaches_the_runtime_settings_and_catalog() {
    let (config, temp) = load(
        r#"
[provider.default]
provider = "work"
model = "sonnet"

[providers.work]
kind = "anthropic"
display_name = "Work"
credential = "WORK_KEY"

[providers.work.models.sonnet]
model = "claude-sonnet-5-5"
context_window = 200000
max_output_tokens = 16000
reasoning_efforts = ["low", "medium", "high"]
"#,
    );
    let settings = CoreSettings::from_config(&config, temp.path().to_path_buf());
    assert_eq!(settings.provider, "anthropic");
    assert_eq!(settings.model, "claude-sonnet-5-5");
    assert_eq!(settings.api_key_env.as_deref(), Some("WORK_KEY"));
    let catalog = settings.provider_catalog.expect("named catalog");
    let default = catalog.default.as_ref().unwrap();
    assert_eq!(default.provider, "work");
    assert_eq!(default.model, "sonnet");
    let provider = &catalog.providers[0];
    assert_eq!(provider.status, ProviderStatus::CredentialMissing);
    assert_eq!(provider.models[0].status, ModelStatus::Unavailable);
}

#[test]
fn an_invalid_named_catalog_is_reported_on_settings() {
    let (config, temp) = load(
        r#"
[providers.work]
kind = "anthropic"
credential = "WORK_KEY"

[providers.work.models.sonnet]
model = "claude-sonnet-5-5"
context_window = 200000
"#,
    );
    let settings = CoreSettings::from_config(&config, temp.path().to_path_buf());
    assert!(settings.provider_catalog.is_none());
    assert!(settings
        .provider_catalog_error
        .as_deref()
        .is_some_and(|error| error.contains("provider.default")));
}
