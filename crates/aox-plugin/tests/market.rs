use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use aox_plugin::{
    sign_market_index, sign_market_version, Ed25519Signer, Market, MarketDependency, MarketIndex,
    MarketPlugin, MarketPolicy, MarketUserConfig, MarketVersion, PluginGrant, PluginManifest,
    PluginRegistry, PluginSandbox, TrustedPublisherKey,
};
use serde_json::json;
use tempfile::TempDir;

struct MarketFixture {
    _temp: TempDir,
    root: PathBuf,
    registry: PluginRegistry,
}

fn manifest(id: &str, version: &str, secret: bool) -> String {
    let user_config = if secret {
        r#","user_config":{"TOKEN":{"description":"API token","secret":true,"required":true}}"#
    } else {
        ""
    };
    format!(
        r#"{{
  "schema_version": 2,
  "id": "{id}",
  "name": "{id}",
  "version": "{version}",
  "api_version": 1,
  "capabilities": {{"prompt_sections": true}},
  "contributions": {{"prompt_sections": ["prompt.md"]}}{user_config}
}}"#
    )
}

fn package(root: &Path, id: &str, version: &str, secret: bool) -> PathBuf {
    let dir = root.join(format!("{id}-{version}"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plugin.json"), manifest(id, version, secret)).unwrap();
    std::fs::write(dir.join("prompt.md"), format!("{id} {version}\n")).unwrap();
    dir
}

fn digests(dir: &Path) -> (String, String) {
    let loaded = PluginManifest::load(&dir.join("plugin.json")).unwrap();
    (
        loaded.identity.manifest_sha256.clone(),
        loaded.identity.tree_sha256.clone(),
    )
}

fn version_entry(
    root: &Path,
    id: &str,
    version: &str,
    secret: bool,
    dependencies: Vec<MarketDependency>,
) -> MarketVersion {
    let dir = package(root, id, version, secret);
    let (manifest_sha256, tree_sha256) = digests(&dir);
    MarketVersion {
        version: version.to_string(),
        path: dir.file_name().unwrap().to_string_lossy().to_string(),
        manifest_sha256: Some(manifest_sha256),
        tree_sha256: Some(tree_sha256),
        entrypoint_sha256: None,
        dependencies,
        user_config: if secret {
            BTreeMap::from([(
                "TOKEN".to_string(),
                MarketUserConfig {
                    description: "API token".to_string(),
                    secret: true,
                    required: true,
                },
            )])
        } else {
            BTreeMap::new()
        },
        ..MarketVersion::default()
    }
}

impl MarketFixture {
    fn new() -> Self {
        let temp = TempDir::new().unwrap();
        let root = temp.path().to_path_buf();
        let base = version_entry(&root, "base", "1.0.0", false, Vec::new());
        let app_100 = version_entry(
            &root,
            "app",
            "1.0.0",
            true,
            vec![MarketDependency {
                id: "base".to_string(),
                version: "1.0.0".to_string(),
            }],
        );
        let app_110 = version_entry(
            &root,
            "app",
            "1.1.0",
            true,
            vec![MarketDependency {
                id: "base".to_string(),
                version: "1.0.0".to_string(),
            }],
        );
        let app_120 = version_entry(
            &root,
            "app",
            "1.2.0",
            true,
            vec![MarketDependency {
                id: "base".to_string(),
                version: "1.0.0".to_string(),
            }],
        );
        let index = MarketIndex {
            format: 1,
            title: "Test market".to_string(),
            description: None,
            publisher: None,
            key_id: None,
            signature: None,
            plugins: vec![
                MarketPlugin {
                    id: "base".to_string(),
                    name: "Base".to_string(),
                    description: Some("Base plugin".to_string()),
                    keywords: vec!["foundation".to_string()],
                    versions: vec![base],
                },
                MarketPlugin {
                    id: "app".to_string(),
                    name: "App".to_string(),
                    description: Some("Application plugin".to_string()),
                    keywords: vec!["hello".to_string()],
                    versions: vec![app_100, app_110, app_120],
                },
            ],
        };
        std::fs::write(
            root.join("index.json"),
            serde_json::to_vec_pretty(&index).unwrap(),
        )
        .unwrap();
        let registry = PluginRegistry::new(root.join("registry"));
        Self {
            _temp: temp,
            root,
            registry,
        }
    }

    fn market(&self, strict: bool) -> Market {
        Market::load(
            &self.root.join("index.json"),
            MarketPolicy::with_strict(strict),
        )
        .unwrap()
    }

    fn grant() -> PluginGrant {
        PluginGrant {
            tools: false,
            resources: false,
            instructions: false,
            commands: false,
            skills: false,
            agents: false,
            hooks: false,
            lsp: false,
            prompt_sections: true,
            sandbox: PluginSandbox::ReadOnly,
            allow_unsandboxed: false,
        }
    }
}

#[test]
fn the_index_searches_and_resolves_dependencies_first() {
    let fixture = MarketFixture::new();
    let market = fixture.market(true);
    let results = market.search("hello");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].id, "app");
    let closure = market.resolve("app", "1.0.0").unwrap();
    let ids = closure
        .into_iter()
        .map(|(id, version)| format!("{id}@{}", version.version))
        .collect::<Vec<_>>();
    assert_eq!(ids, ["base@1.0.0", "app@1.0.0"]);
}

#[test]
fn install_update_rollback_and_digest_checks() {
    let fixture = MarketFixture::new();
    let market = fixture.market(true);
    let installed = market.install(&fixture.registry, "app", "1.0.0").unwrap();
    assert_eq!(installed, ["base", "app"]);
    assert_eq!(fixture.registry.list().unwrap().len(), 2);
    let (active, versions, _) = market.installed_versions(&fixture.registry, "app").unwrap();
    assert_eq!(active, "1.0.0");
    assert_eq!(versions, ["1.0.0"]);

    market.install(&fixture.registry, "app", "1.1.0").unwrap();
    let (active, versions, history) = market.installed_versions(&fixture.registry, "app").unwrap();
    assert_eq!(active, "1.1.0");
    assert_eq!(versions, ["1.1.0", "1.0.0"]);
    assert_eq!(history, ["1.0.0", "1.1.0"]);

    let previous = market.rollback(&fixture.registry, "app").unwrap();
    assert_eq!(previous, "1.0.0");
    let (active, _, history) = market.installed_versions(&fixture.registry, "app").unwrap();
    assert_eq!(active, "1.0.0");
    assert_eq!(history, ["1.0.0"]);

    // A tampered installed copy fails rollback after an update.
    market.install(&fixture.registry, "app", "1.1.0").unwrap();
    std::fs::write(
        fixture.root.join("registry/packages/app/1.0.0/prompt.md"),
        "tampered\n",
    )
    .unwrap();
    let error = market.rollback(&fixture.registry, "app").unwrap_err();
    assert!(error.to_string().contains("digest"), "{error}");
}

#[test]
fn a_mismatched_market_digest_is_rejected() {
    let fixture = MarketFixture::new();
    let mut index: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(fixture.root.join("index.json")).unwrap())
            .unwrap();
    index["plugins"][1]["versions"][0]["manifest_sha256"] = json!("0".repeat(64));
    std::fs::write(
        fixture.root.join("index.json"),
        serde_json::to_vec_pretty(&index).unwrap(),
    )
    .unwrap();
    let market = fixture.market(false);
    let error = market
        .install(&fixture.registry, "app", "1.0.0")
        .unwrap_err();
    assert!(error.to_string().contains("digest"), "{error}");
}

#[test]
fn strict_mode_requires_declared_digests() {
    let fixture = MarketFixture::new();
    let mut index: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(fixture.root.join("index.json")).unwrap())
            .unwrap();
    index["plugins"][0]["versions"][0]
        .as_object_mut()
        .unwrap()
        .remove("manifest_sha256");
    std::fs::write(
        fixture.root.join("index.json"),
        serde_json::to_vec_pretty(&index).unwrap(),
    )
    .unwrap();
    assert!(Market::load(
        &fixture.root.join("index.json"),
        MarketPolicy::with_strict(true),
    )
    .is_err());
    assert!(Market::load(
        &fixture.root.join("index.json"),
        MarketPolicy::with_strict(false),
    )
    .is_ok());
}

#[test]
fn dependency_cycles_are_rejected() {
    let fixture = MarketFixture::new();
    let mut index: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(fixture.root.join("index.json")).unwrap())
            .unwrap();
    index["plugins"][0]["versions"][0]["dependencies"] = json!([{"id": "app", "version": "1.0.0"}]);
    std::fs::write(
        fixture.root.join("index.json"),
        serde_json::to_vec_pretty(&index).unwrap(),
    )
    .unwrap();
    let market = fixture.market(false);
    let error = market.resolve("app", "1.0.0").unwrap_err();
    assert!(error.to_string().contains("cycle"), "{error}");
}

#[test]
fn user_config_reaches_the_child_environment_without_appearing_in_views() {
    let fixture = MarketFixture::new();
    let market = fixture.market(true);
    market.install(&fixture.registry, "app", "1.0.0").unwrap();
    fixture
        .registry
        .configure(
            "app",
            BTreeMap::from([("TOKEN".to_string(), "s3cret".to_string())]),
        )
        .unwrap();
    let info = fixture
        .registry
        .list()
        .unwrap()
        .into_iter()
        .find(|plugin| plugin.id == "app")
        .unwrap();
    assert!(info.configured_user_config.contains("TOKEN"));
    let loaded = fixture
        .registry
        .enable("app", MarketFixture::grant())
        .unwrap();
    assert_eq!(
        loaded.user_config().get("TOKEN").map(String::as_str),
        Some("s3cret")
    );
    assert!(!format!("{loaded:?}").contains("s3cret"));
}

#[test]
fn orphan_versions_are_collected_but_the_active_one_survives() {
    let fixture = MarketFixture::new();
    let market = fixture.market(true);
    for version in ["1.0.0", "1.1.0", "1.2.0"] {
        market.install(&fixture.registry, "app", version).unwrap();
    }
    let removed = market.collect_orphans(&fixture.registry, 2).unwrap();
    assert_eq!(removed, ["app@1.0.0"]);
    let (active, versions, _) = market.installed_versions(&fixture.registry, "app").unwrap();
    assert_eq!(active, "1.2.0");
    assert_eq!(versions, ["1.2.0", "1.1.0"]);
    assert!(!fixture.root.join("registry/packages/app/1.0.0").exists());
}

#[test]
fn signed_market_verifies_publisher_key_and_rejects_tampering_or_revoked_keys() {
    let fixture = MarketFixture::new();
    let signer = Ed25519Signer::from_seed(&[7u8; 32]).unwrap();
    let trusted_key = TrustedPublisherKey {
        key_id: "key-1".to_string(),
        publisher: "acme".to_string(),
        public_key: signer.public_key_base64(),
        revoked: false,
    };

    let mut index: MarketIndex =
        serde_json::from_slice(&std::fs::read(fixture.root.join("index.json")).unwrap()).unwrap();
    for plugin in &mut index.plugins {
        let id = plugin.id.clone();
        for version in &mut plugin.versions {
            sign_market_version(&id, version, "acme", "key-1", &signer);
        }
    }
    sign_market_index(&mut index, "acme", "key-1", &signer).unwrap();
    let signed_path = fixture.root.join("signed-index.json");
    std::fs::write(&signed_path, serde_json::to_vec_pretty(&index).unwrap()).unwrap();

    let policy = MarketPolicy {
        strict: true,
        require_signature: true,
        trusted_keys: vec![trusted_key.clone()],
        allowed_publishers: vec!["acme".to_string()],
        ..MarketPolicy::default()
    };
    let market = Market::load(&signed_path, policy.clone()).unwrap();
    let installed = market.install(&fixture.registry, "app", "1.0.0").unwrap();
    assert_eq!(installed, ["base", "app"]);

    // Unsigned index fails closed when signature is required.
    assert!(Market::load(&fixture.root.join("index.json"), policy.clone()).is_err());

    // Revoked key fails closed.
    let mut revoked_policy = policy.clone();
    revoked_policy.trusted_keys[0].revoked = true;
    assert!(Market::load(&signed_path, revoked_policy).is_err());

    // Disallowed publisher fails closed.
    let mut restricted_policy = policy.clone();
    restricted_policy.allowed_publishers = vec!["other-org".to_string()];
    assert!(Market::load(&signed_path, restricted_policy).is_err());

    // Tampered title fails Ed25519 signature check even after deserialization.
    let mut tampered = index;
    tampered.title = "Evil Title".to_string();
    let tampered_path = fixture.root.join("tampered-index.json");
    std::fs::write(
        &tampered_path,
        serde_json::to_vec_pretty(&tampered).unwrap(),
    )
    .unwrap();
    assert!(Market::load(&tampered_path, policy).is_err());
}

#[tokio::test]
async fn remote_http_market_fetches_verifies_updates_rolls_back_and_falls_back_offline() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let temp = TempDir::new().unwrap();
    let signer = Ed25519Signer::from_seed(&[19u8; 32]).unwrap();
    let trusted_key = TrustedPublisherKey {
        key_id: "remote-1".to_string(),
        publisher: "official".to_string(),
        public_key: signer.public_key_base64(),
        revoked: false,
    };

    let build_pkg = |version: &str, prompt_text: &str| {
        let m = manifest("remote_demo", version, false);
        let stage = temp.path().join(format!("stage-{version}"));
        std::fs::create_dir_all(&stage).unwrap();
        std::fs::write(stage.join("plugin.json"), &m).unwrap();
        std::fs::write(stage.join("prompt.md"), prompt_text).unwrap();
        let (manifest_sha256, tree_sha256) = digests(&stage);
        let mut entry = MarketVersion {
            version: version.to_string(),
            path: format!("pkgs/{version}"),
            manifest_sha256: Some(manifest_sha256),
            tree_sha256: Some(tree_sha256),
            files: vec!["plugin.json".to_string(), "prompt.md".to_string()],
            ..MarketVersion::default()
        };
        sign_market_version("remote_demo", &mut entry, "official", "remote-1", &signer);
        (m, entry)
    };

    let (m100, v100) = build_pkg("1.0.0", "prompt v1\n");
    let (m110, v110) = build_pkg("1.1.0", "prompt v2\n");
    let mut index = MarketIndex {
        format: 1,
        title: "Remote Market".to_string(),
        description: None,
        publisher: None,
        key_id: None,
        signature: None,
        plugins: vec![MarketPlugin {
            id: "remote_demo".to_string(),
            name: "Remote Demo".to_string(),
            description: Some("Signed remote plugin".to_string()),
            keywords: vec!["remote".to_string()],
            versions: vec![v100, v110],
        }],
    };
    sign_market_index(&mut index, "official", "remote-1", &signer).unwrap();
    let index_json = serde_json::to_string(&index).unwrap();

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/market/index.json"))
        .respond_with(ResponseTemplate::new(200).set_body_string(index_json))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/market/pkgs/1.0.0/plugin.json"))
        .respond_with(ResponseTemplate::new(200).set_body_string(m100))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/market/pkgs/1.0.0/prompt.md"))
        .respond_with(ResponseTemplate::new(200).set_body_string("prompt v1\n"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/market/pkgs/1.1.0/plugin.json"))
        .respond_with(ResponseTemplate::new(200).set_body_string(m110))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/market/pkgs/1.1.0/prompt.md"))
        .respond_with(ResponseTemplate::new(200).set_body_string("prompt v2\n"))
        .mount(&server)
        .await;

    let url = format!("{}/market/index.json", server.uri());
    let cache_dir = temp.path().join("cache");
    let registry = PluginRegistry::new(temp.path().join("registry"));

    // Plain http/private loopback must fail closed by default.
    let strict_default = MarketPolicy {
        strict: true,
        require_signature: true,
        trusted_keys: vec![trusted_key.clone()],
        ..MarketPolicy::default()
    };
    assert!(Market::load_remote(&url, &cache_dir, strict_default).is_err());

    let allowed_policy = MarketPolicy {
        strict: true,
        require_signature: true,
        trusted_keys: vec![trusted_key],
        allow_http: true,
        allow_private_urls: true,
        ..MarketPolicy::default()
    };
    let market = Market::load_remote(&url, &cache_dir, allowed_policy.clone()).unwrap();
    market.install(&registry, "remote_demo", "1.0.0").unwrap();
    let updated = market.update(&registry, "remote_demo").unwrap();
    assert_eq!(updated, "1.1.0");
    let rolled = market.rollback(&registry, "remote_demo").unwrap();
    assert_eq!(rolled, "1.0.0");

    // Offline cache fallback continues to verify signatures when server stops.
    drop(server);
    let offline = Market::load_remote(&url, &cache_dir, allowed_policy).unwrap();
    assert_eq!(offline.search("Remote").len(), 1);
}

#[test]
fn canonical_version_bytes_covers_dependencies_and_user_config() {
    let fixture = MarketFixture::new();
    let signer = Ed25519Signer::from_seed(&[9u8; 32]).unwrap();
    let trusted_key = TrustedPublisherKey {
        key_id: "k1".to_string(),
        publisher: "acme".to_string(),
        public_key: signer.public_key_base64(),
        revoked: false,
    };
    let mut index: MarketIndex =
        serde_json::from_slice(&std::fs::read(fixture.root.join("index.json")).unwrap()).unwrap();
    for plugin in &mut index.plugins {
        let id = plugin.id.clone();
        for version in &mut plugin.versions {
            sign_market_version(&id, version, "acme", "k1", &signer);
        }
    }
    // Mutate dependencies after signing; verification must reject it.
    index.plugins[1].versions[0]
        .dependencies
        .push(MarketDependency {
            id: "evil".to_string(),
            version: "9.9.9".to_string(),
        });
    sign_market_index(&mut index, "acme", "k1", &signer).unwrap();
    let tampered_path = fixture.root.join("tampered-deps.json");
    std::fs::write(&tampered_path, serde_json::to_vec_pretty(&index).unwrap()).unwrap();
    let policy = MarketPolicy {
        strict: true,
        require_signature: true,
        trusted_keys: vec![trusted_key],
        ..MarketPolicy::default()
    };
    assert!(Market::load(&tampered_path, policy).is_err());
}

#[test]
fn failed_reinstall_preserves_existing_installed_package() {
    let fixture = MarketFixture::new();
    let market = fixture.market(true);
    market.install(&fixture.registry, "app", "1.0.0").unwrap();
    let prompt_path = fixture.root.join("registry/packages/app/1.0.0/prompt.md");
    assert_eq!(
        std::fs::read_to_string(&prompt_path).unwrap(),
        "app 1.0.0\n"
    );

    // Corrupt source index digest and try reinstalling 1.0.0; existing package must stay intact.
    let mut index: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(fixture.root.join("index.json")).unwrap())
            .unwrap();
    index["plugins"][1]["versions"][0]["tree_sha256"] = json!("0".repeat(64));
    let bad_index = fixture.root.join("bad-index.json");
    std::fs::write(&bad_index, serde_json::to_vec_pretty(&index).unwrap()).unwrap();
    let bad_market = Market::load(&bad_index, MarketPolicy::with_strict(false)).unwrap();
    assert!(bad_market
        .install(&fixture.registry, "app", "1.0.0")
        .is_err());
    assert_eq!(
        std::fs::read_to_string(&prompt_path).unwrap(),
        "app 1.0.0\n"
    );
}
