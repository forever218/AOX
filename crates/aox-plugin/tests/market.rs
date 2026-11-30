use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use aox_plugin::{
    Market, MarketDependency, MarketIndex, MarketPlugin, MarketPolicy, MarketUserConfig,
    MarketVersion, PluginGrant, PluginManifest, PluginRegistry, PluginSandbox,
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
        Market::load(&self.root.join("index.json"), MarketPolicy { strict }).unwrap()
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
        MarketPolicy { strict: true },
    )
    .is_err());
    assert!(Market::load(
        &fixture.root.join("index.json"),
        MarketPolicy { strict: false },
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
