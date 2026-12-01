use aox_config::{
    resolve_catalog, AoxConfig, ConfigSource, ConfigSources, ProviderAuth, RouteSelectionConfig,
};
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
fn legacy_provider_synthesizes_a_catalog_route() {
    let (config, _temp) = load(
        r#"
[provider]
name = "anthropic"
model = "claude-sonnet-5-5"
context_window = 200000
"#,
    );
    let plan = resolve_catalog(&config).unwrap();
    assert!(plan.legacy);
    assert_eq!(plan.default.model, "claude-sonnet-5-5");
    let provider = &plan.providers[&plan.default.provider];
    assert_eq!(provider.kind, "anthropic");
    assert_eq!(provider.auth, ProviderAuth::Credential);
    assert_eq!(
        provider.models["claude-sonnet-5-5"].context_window,
        Some(200_000)
    );
}

#[test]
fn named_catalog_resolves_default_and_fallback() {
    let (config, _temp) = load(
        r#"
[provider.default]
provider = "work"
model = "sonnet"

[provider.fallback]
provider = "local"
model = "coder"

[providers.work]
kind = "anthropic"
display_name = "Work"
credential = "WORK_KEY"

[providers.work.models.sonnet]
model = "claude-sonnet-5-5"
context_window = 200000
max_output_tokens = 16000
image_input = true
reasoning_efforts = ["low", "medium", "high"]
default_reasoning = "medium"

[providers.local]
kind = "openai-compatible"
auth = "none"
base_url = "http://127.0.0.1:8000/v1"

[providers.local.models.coder]
model = "qwen3-coder"
context_window = 131072
"#,
    );
    let plan = resolve_catalog(&config).unwrap();
    assert!(!plan.legacy);
    assert_eq!(
        plan.default,
        RouteSelectionConfig {
            provider: "work".to_string(),
            model: "sonnet".to_string(),
            reasoning_effort: None,
        }
    );
    assert_eq!(plan.fallback.unwrap().provider, "local");
    assert_eq!(plan.providers["local"].auth, ProviderAuth::None);
    assert_eq!(
        plan.providers["work"].models["sonnet"].image_input,
        Some(true)
    );
}

#[test]
fn named_catalog_without_default_fails_closed() {
    let (config, _temp) = load(
        r#"
[providers.work]
kind = "anthropic"
credential = "WORK_KEY"

[providers.work.models.sonnet]
model = "claude-sonnet-5-5"
context_window = 200000
"#,
    );
    let error = resolve_catalog(&config).unwrap_err();
    assert!(error.message.contains("provider.default"), "{error}");
}

#[test]
fn custom_models_require_an_explicit_context_window() {
    let (config, _temp) = load(
        r#"
[provider.default]
provider = "local"
model = "unknown"

[providers.local]
kind = "openai-compatible"
auth = "none"

[providers.local.models.unknown]
model = "not-in-the-catalog"
"#,
    );
    let error = resolve_catalog(&config).unwrap_err();
    assert!(error.message.contains("context_window"), "{error}");
}

#[test]
fn project_config_cannot_redirect_a_route() {
    let temp = TempDir::new().unwrap();
    let project = temp.path().join("project.toml");
    for body in [
        "[provider]\nname = \"anthropic\"\n",
        "[providers.work]\nkind = \"anthropic\"\ncredential = \"KEY\"\n",
        "[agent]\nfallback_provider = \"openai\"\nfallback_model = \"gpt\"\n",
        "[profiles]\nactive = \"review\"\n",
    ] {
        std::fs::write(&project, body).unwrap();
        let error = AoxConfig::load(&ConfigSources {
            project: Some(project.clone()),
            ..ConfigSources::default()
        })
        .unwrap_err();
        assert_eq!(error.origin, ConfigSource::Project, "{error}");
    }
}

#[test]
fn legacy_fallback_is_synthesized() {
    let (config, _temp) = load(
        r#"
[provider]
name = "anthropic"
model = "claude-sonnet-5-5"
context_window = 200000

[agent]
fallback_provider = "openai"
fallback_model = "gpt-5"
fallback_base_url = "https://example.invalid/v1"
"#,
    );
    let plan = resolve_catalog(&config).unwrap();
    let fallback = plan.fallback.unwrap();
    assert_eq!(plan.providers[&fallback.provider].kind, "openai");
    assert_eq!(fallback.model, "gpt-5");
}
