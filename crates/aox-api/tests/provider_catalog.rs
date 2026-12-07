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

fn named_mock_config(body: &[u8]) -> (AoxConfig, TempDir) {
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

#[tokio::test]
async fn selecting_a_model_is_durable_and_resumes_on_open() {
    use aox_api::{ModelSelection, SelectionError, SelectionSource};
    use aox_session::{Access, SessionEventData, SessionHandle, SessionStore};
    use aox_session_jsonl::JsonlSessionStore;

    let (config, temp) = named_mock_config(
        br#"
[provider.default]
provider = "alpha"
model = "first"

[providers.alpha]
kind = "mock"
auth = "none"

[providers.alpha.models.first]
model = "mock-1"
context_window = 200000
max_output_tokens = 8192

[providers.beta]
kind = "mock"
auth = "none"

[providers.beta.models.second]
model = "mock-2"
context_window = 200000
max_output_tokens = 8192
"#,
    );
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let sessions = temp.path().join("sessions");
    let settings = CoreSettings::from_config(&config, workspace.clone());
    let core =
        aox_api::CoreHandle::open_local(&sessions, None, workspace.to_string_lossy(), &settings)
            .unwrap();
    let id = core.session_id();
    assert!(core.selection_view().selected.is_none());

    let unknown = core
        .select_model(
            ModelSelection {
                provider: "beta".to_string(),
                model: "missing".to_string(),
                reasoning_effort: None,
            },
            SelectionSource::Tui,
        )
        .unwrap_err();
    assert!(matches!(unknown, SelectionError::UnknownModel { .. }));
    let unknown = core
        .select_model(
            ModelSelection {
                provider: "nope".to_string(),
                model: "second".to_string(),
                reasoning_effort: None,
            },
            SelectionSource::Tui,
        )
        .unwrap_err();
    assert!(matches!(unknown, SelectionError::UnknownProvider(_)));

    let selection = ModelSelection {
        provider: "beta".to_string(),
        model: "second".to_string(),
        reasoning_effort: None,
    };
    let view = core
        .select_model(selection.clone(), SelectionSource::Tui)
        .unwrap();
    assert_eq!(view.selected.as_ref().unwrap().model_key, "second");
    assert!(view.pending);
    assert!(view.last_used.is_none());

    core.submit("hello").unwrap();
    core.when_idle().await.unwrap();
    let view = core.selection_view();
    assert!(!view.pending, "{view:?}");
    assert_eq!(view.last_used.as_ref().unwrap().provider_id, "beta");
    assert_eq!(view.last_used.as_ref().unwrap().model_key, "second");
    core.shutdown().unwrap();

    let store = JsonlSessionStore::new(&sessions);
    let mut handle = store.open(id, Access::Read).unwrap();
    let events = handle.read_all().unwrap();
    let changed = events
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::ModelSelectionChanged { from, to, .. } => Some((from, to)),
            _ => None,
        })
        .expect("selection event");
    assert!(changed.0.is_none());
    assert_eq!(changed.1.model_key, "second");
    let route = events
        .iter()
        .rev()
        .find_map(|event| match &event.data {
            SessionEventData::RequestHeader { header, .. } => header.route.clone(),
            _ => None,
        })
        .expect("header route");
    assert_eq!(route.provider_id, "beta");
    assert_eq!(route.upstream_model, "mock-2");
    drop(handle);

    let core = aox_api::CoreHandle::open_local(
        &sessions,
        Some(id),
        workspace.to_string_lossy(),
        &settings,
    )
    .unwrap();
    let view = core.selection_view();
    assert_eq!(view.selected.as_ref().unwrap().model_key, "second");
    assert!(view.degraded.is_none(), "{view:?}");
    core.shutdown().unwrap();
}

#[test]
fn provider_credentials_can_be_set_and_cleared_without_a_restart() {
    use aox_api::ProviderStatus;
    use aox_credentials::MemoryCredentialStore;
    use std::sync::Arc;

    let (config, temp) = named_mock_config(
        br#"
[provider.default]
provider = "work"
model = "sonnet"

[providers.work]
kind = "anthropic"
credential = "AOX_TEST_PROVIDER_KEY"

[providers.work.models.sonnet]
model = "claude-sonnet-5-5"
context_window = 200000
"#,
    );
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut settings = CoreSettings::from_config(&config, workspace.clone());
    settings.credentials = Some(Arc::new(MemoryCredentialStore::new()));
    let core = aox_api::CoreHandle::open_local(
        temp.path().join("sessions"),
        None,
        workspace.to_string_lossy(),
        &settings,
    )
    .unwrap();
    let catalog = core.provider_catalog().expect("catalog");
    assert_eq!(
        catalog.providers[0].status,
        ProviderStatus::CredentialMissing
    );
    let catalog = core
        .set_provider_credential("work", "test-key-value")
        .unwrap()
        .expect("catalog");
    assert_eq!(catalog.providers[0].status, ProviderStatus::Ready);
    assert_eq!(
        catalog.providers[0].models[0].status,
        aox_api::ModelStatus::Available
    );
    let catalog = core
        .clear_provider_credential("work")
        .unwrap()
        .expect("catalog");
    assert_eq!(
        catalog.providers[0].status,
        ProviderStatus::CredentialMissing
    );
    let error = core.clear_provider_credential("missing").unwrap_err();
    assert_eq!(error.code, aox_api::ErrorCode::ModelNotFound);
    core.shutdown().unwrap();
}

#[test]
fn provider_test_reports_mock_routes_without_a_network_call() {
    let (config, temp) = named_mock_config(
        br#"
[provider.default]
provider = "alpha"
model = "first"

[providers.alpha]
kind = "mock"
auth = "none"

[providers.alpha.models.first]
model = "mock-1"
context_window = 200000
"#,
    );
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let settings = CoreSettings::from_config(&config, workspace.clone());
    let core = aox_api::CoreHandle::open_local(
        temp.path().join("sessions"),
        None,
        workspace.to_string_lossy(),
        &settings,
    )
    .unwrap();
    let view = core.test_provider("alpha").unwrap();
    assert!(view.reachable);
    let error = core.test_provider("missing").unwrap_err();
    assert_eq!(error.code, aox_api::ErrorCode::ModelNotFound);
    core.shutdown().unwrap();
}

#[tokio::test]
async fn default_selection_and_provider_edits_write_the_configured_file() {
    use aox_api::ModelSelection;

    let (config, temp) = named_mock_config(
        br#"
[provider.default]
provider = "alpha"
model = "first"

[providers.alpha]
kind = "mock"
auth = "none"

[providers.alpha.models.first]
model = "mock-1"
context_window = 200000

[providers.beta]
kind = "mock"
auth = "none"

[providers.beta.models.second]
model = "mock-2"
context_window = 200000
"#,
    );
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let sessions = temp.path().join("sessions");
    let user = temp.path().join("user.toml");
    let mut settings = CoreSettings::from_config(&config, workspace.clone());
    settings.user_config_path = Some(user.clone());
    let core =
        aox_api::CoreHandle::open_local(&sessions, None, workspace.to_string_lossy(), &settings)
            .unwrap();

    let route = core
        .set_default_selection(ModelSelection {
            provider: "beta".to_string(),
            model: "second".to_string(),
            reasoning_effort: None,
        })
        .unwrap();
    assert_eq!(route.provider, "beta");
    assert_eq!(route.model, "second");
    assert!(core.selection_view().selected.is_none());
    let text = std::fs::read_to_string(&user).unwrap();
    assert!(text.contains("[provider.default]"));
    assert!(text.contains("provider = \"beta\""));

    core.update_model_config(&aox_config::ModelConfigPatch {
        provider: "alpha".to_string(),
        key: "third".to_string(),
        model: "mock-3".to_string(),
        display_name: Some("Third".to_string()),
        context_window: Some(200_000),
        max_output_tokens: Some(8_192),
        ..Default::default()
    })
    .unwrap();
    let text = std::fs::read_to_string(&user).unwrap();
    assert!(text.contains("[providers.alpha.models.third]"));
    assert!(text.contains("model = \"mock-3\""));

    core.remove_provider_config("beta").unwrap();
    let text = std::fs::read_to_string(&user).unwrap();
    assert!(!text.contains("[providers.beta]"));
    assert!(text.contains("[providers.alpha.models.third]"));
    core.shutdown().unwrap();
}
