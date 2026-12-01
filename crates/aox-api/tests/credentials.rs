use std::collections::BTreeMap;
use std::sync::Arc;

use aox_api::{provider_adapter, CoreHandle, CoreSettings};
use aox_credentials::{CredentialProvider, CredentialRef, MemoryCredentialStore};
use tempfile::TempDir;

fn reference(name: &str) -> CredentialRef {
    CredentialRef::new(name).unwrap()
}

#[test]
fn stored_keys_and_header_references_resolve() {
    let store = Arc::new(MemoryCredentialStore::new());
    store
        .set(&reference("AOX_TEST_STORED_API_KEY"), "sk-stored-value")
        .unwrap();
    store
        .set(&reference("AOX_TEST_HEADER_TOKEN"), "header-secret")
        .unwrap();
    let settings = CoreSettings {
        provider: "openai".to_string(),
        model: "gpt-4o-mini".to_string(),
        api_key_env: Some("AOX_TEST_STORED_API_KEY".to_string()),
        provider_headers: BTreeMap::from([(
            "X-Aox-Token".to_string(),
            "${credential:AOX_TEST_HEADER_TOKEN}".to_string(),
        )]),
        credentials: Some(store.clone()),
        ..CoreSettings::default()
    };
    assert!(provider_adapter(&settings).is_ok());

    let missing = CoreSettings {
        api_key_env: Some("AOX_TEST_MISSING_API_KEY".to_string()),
        ..settings.clone()
    };
    let Err(error) = provider_adapter(&missing) else {
        panic!("a missing stored key must fail");
    };
    let error = error.to_string();
    assert!(error.contains("AOX_TEST_MISSING_API_KEY"));
    assert!(!error.contains("sk-stored-value"));

    let mut broken = settings.clone();
    broken.provider_headers = BTreeMap::from([(
        "X-Aox-Token".to_string(),
        "${credential:AOX_TEST_MISSING_HEADER}".to_string(),
    )]);
    let Err(error) = provider_adapter(&broken) else {
        panic!("a missing header reference must fail");
    };
    let error = error.to_string();
    assert!(error.contains("AOX_TEST_MISSING_HEADER"));
    assert!(!error.contains("header-secret"));
}

#[test]
fn diagnostics_report_stored_credentials_without_values() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().to_path_buf();
    std::env::remove_var("AOX_TEST_STORED_DIAGNOSTIC_KEY");
    let store = Arc::new(MemoryCredentialStore::new());
    store
        .set(
            &reference("AOX_TEST_STORED_DIAGNOSTIC_KEY"),
            "stored-secret-diagnostic-value",
        )
        .unwrap();
    let settings = CoreSettings {
        workspace: workspace.clone(),
        provider: "mock".to_string(),
        api_key_env: Some("AOX_TEST_STORED_DIAGNOSTIC_KEY".to_string()),
        credentials: Some(store),
        ..CoreSettings::default()
    };
    let core = CoreHandle::open_local(
        temp.path().join("sessions"),
        None,
        workspace.to_string_lossy(),
        &settings,
    )
    .unwrap();
    assert!(core.diagnostics().credential_present);
    let export = core.export_diagnostics();
    assert!(export.contains("AOX_TEST_STORED_DIAGNOSTIC_KEY"));
    assert!(!export.contains("stored-secret-diagnostic-value"));
    core.shutdown().unwrap();
}
