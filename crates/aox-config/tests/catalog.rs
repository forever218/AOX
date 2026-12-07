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
fn custom_models_may_omit_context_window_and_reject_zero() {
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
    let plan = resolve_catalog(&config).unwrap();
    assert!(plan.providers["local"].models["unknown"]
        .context_window
        .is_none());

    let (bad_config, _temp2) = load(
        r#"
[provider.default]
provider = "local"
model = "unknown"

[providers.local]
kind = "openai-compatible"
auth = "none"

[providers.local.models.unknown]
model = "not-in-the-catalog"
context_window = 0
"#,
    );
    let error = resolve_catalog(&bad_config).unwrap_err();
    assert!(
        error.message.contains("context window must be positive"),
        "{error}"
    );
}

#[test]
fn reasoning_effort_supports_xhigh_and_extra_alias_and_model_batch_patches() {
    let (config, temp) = load(
        r#"
[provider.default]
provider = "local"
model = "m1"
reasoning_effort = "extra"

[providers.local]
kind = "openai-compatible"
auth = "none"

[providers.local.models.m1]
model = "m1"
reasoning_efforts = ["low", "medium", "high", "xhigh", "max"]
default_reasoning = "xhigh"
"#,
    );
    let plan = resolve_catalog(&config).unwrap();
    assert_eq!(plan.default.reasoning_effort.as_deref(), Some("xhigh"));

    let path = temp.path().join("user.toml");
    aox_config::update_user_config(
        &path,
        &aox_config::UserSettingsPatch {
            provider_upsert: Some(aox_config::ProviderConfigPatch {
                id: "local".to_string(),
                kind: "anthropic".to_string(),
                display_name: Some("Local".to_string()),
                auth: aox_config::ProviderAuth::None,
                credential: None,
                base_url: Some("http://127.0.0.1:3425".to_string()),
            }),
            models_upsert: vec![
                aox_config::ModelConfigPatch {
                    provider: "local".to_string(),
                    key: "m1".to_string(),
                    model: "m1".to_string(),
                    image_input: Some(false),
                    reasoning_efforts: Some(vec![
                        "low".to_string(),
                        "medium".to_string(),
                        "high".to_string(),
                        "xhigh".to_string(),
                        "max".to_string(),
                    ]),
                    default_reasoning: Some(Some("xhigh".to_string())),
                    ..Default::default()
                },
                aox_config::ModelConfigPatch {
                    provider: "local".to_string(),
                    key: "m2".to_string(),
                    model: "m2".to_string(),
                    ..Default::default()
                },
            ],
            default_route: Some(Some(aox_config::RouteSelectionConfig {
                provider: "local".to_string(),
                model: "m1".to_string(),
                reasoning_effort: Some("xhigh".to_string()),
            })),
            ..Default::default()
        },
    )
    .unwrap();
    let (reloaded, _) = aox_config::AoxConfig::load(&aox_config::ConfigSources {
        user: Some(path.clone()),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(reloaded.providers["local"].models.len(), 2);
    assert_eq!(
        reloaded.providers["local"].models["m1"]
            .default_reasoning
            .as_deref(),
        Some("xhigh")
    );

    aox_config::update_user_config(
        &path,
        &aox_config::UserSettingsPatch {
            model_remove: Some(("local".to_string(), "m1".to_string())),
            ..Default::default()
        },
    )
    .unwrap();
    let (after_remove, _) = aox_config::AoxConfig::load(&aox_config::ConfigSources {
        user: Some(path),
        ..Default::default()
    })
    .unwrap();
    assert!(!after_remove.providers["local"].models.contains_key("m1"));
    assert!(after_remove.provider.default.is_none());
}

#[test]
fn legacy_default_route_remains_resolvable_alongside_named_providers() {
    let (config, _temp) = load(
        r#"
[provider]
name = "anthropic"
model = "mistral/deepseek-v4-1-flash-1017"
base_url = "http://127.0.0.1:3425"
api_key_env = "ANTHROPIC_API_KEY"
context_window = 1000000

[provider.default]
provider = "legacy-anthropic"
model = "mistral/deepseek-v4-1-flash-1017"

[providers.DS]
kind = "anthropic"
display_name = "DS"
auth = "none"
base_url = "http://127.0.0.1:3425"

[providers.DS.models."auto/deepseek-v4.1-flash-1017"]
model = "auto/deepseek-v4.1-flash-1017"
"#,
    );
    let plan = resolve_catalog(&config).unwrap();
    assert_eq!(plan.default.provider, "legacy-anthropic");
    assert!(plan.providers.contains_key("legacy-anthropic"));
    assert!(plan.providers.contains_key("DS"));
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
