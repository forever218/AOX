use aox_config::{expand_credential_references, AoxConfig, ConfigSource, ConfigSources};
use aox_credentials::{CredentialProvider, CredentialRef, MemoryCredentialStore};
use tempfile::TempDir;

#[test]
fn credential_references_survive_loading_and_resolve_on_demand() {
    let temp = TempDir::new().unwrap();
    let user = temp.path().join("user.toml");
    std::fs::write(
        &user,
        "[provider]\nheaders = { Authorization = \"Bearer ${credential:PROJECT_TOKEN}\" }\n",
    )
    .unwrap();
    let (config, _) = AoxConfig::load(&ConfigSources {
        user: Some(user),
        ..ConfigSources::default()
    })
    .unwrap();
    let template = config.provider.headers.get("Authorization").unwrap();
    assert_eq!(template, "Bearer ${credential:PROJECT_TOKEN}");
    assert!(!format!("{config:?}").contains("project-secret"));

    let store = MemoryCredentialStore::new();
    store
        .set(
            &CredentialRef::new("PROJECT_TOKEN").unwrap(),
            "project-secret",
        )
        .unwrap();
    assert_eq!(
        expand_credential_references(template, &store).unwrap(),
        "Bearer project-secret"
    );
}

#[test]
fn missing_or_invalid_references_fail_closed() {
    let store = MemoryCredentialStore::new();
    let error = expand_credential_references("${credential:MISSING}", &store).unwrap_err();
    assert!(error.contains("MISSING"));
    assert!(!error.contains("credential:"));
    assert!(expand_credential_references("${credential:bad-name}", &store).is_err());
    assert!(expand_credential_references("${credential:MISSING", &store).is_err());
}

#[test]
fn config_files_reject_malformed_credential_references() {
    let temp = TempDir::new().unwrap();
    let user = temp.path().join("user.toml");
    std::fs::write(
        &user,
        "[provider]\nheaders = { Authorization = \"${credential:bad-name}\" }\n",
    )
    .unwrap();
    let error = AoxConfig::load(&ConfigSources {
        user: Some(user),
        ..ConfigSources::default()
    })
    .unwrap_err();
    assert_eq!(error.origin, ConfigSource::User);
    assert!(error.message.contains("invalid credential reference"));
}
