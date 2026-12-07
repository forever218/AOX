use std::io::Write;
use std::path::{Path, PathBuf};

use aox_plugin::{
    PluginError, PluginGrant, PluginHost, PluginManifest, PluginRegistry, PluginSandbox,
};
use aox_tools::ToolContext;
use aox_types::ToolCallId;
use serde::Deserialize;
use serde_json::{json, Value};
use tempfile::TempDir;

struct Fixture {
    _temp: TempDir,
    root: PathBuf,
    manifest_path: PathBuf,
    registry: PluginRegistry,
}

impl Fixture {
    fn new() -> Self {
        let temp = TempDir::new().unwrap();
        let root = temp.path().join("plugin");
        std::fs::create_dir(&root).unwrap();
        let executable = Path::new(env!("CARGO_BIN_EXE_aox-plugin-fixture"));
        std::fs::copy(executable, root.join("plugin.exe")).unwrap();
        let manifest_path = root.join("plugin.json");
        std::fs::write(&manifest_path, manifest("fixture", "plugin.exe")).unwrap();
        let registry = PluginRegistry::new(temp.path().join("registry"));
        Self {
            _temp: temp,
            root,
            manifest_path,
            registry,
        }
    }

    fn installer(&self) -> &PluginRegistry {
        &self.registry
    }

    fn grant(&self) -> PluginGrant {
        PluginGrant {
            tools: true,
            resources: false,
            instructions: true,
            commands: false,
            skills: false,
            agents: false,
            hooks: false,
            lsp: false,
            prompt_sections: false,
            sandbox: PluginSandbox::Off,
            allow_unsandboxed: true,
        }
    }
}

fn manifest(id: &str, entrypoint: &str) -> String {
    format!(
        r#"{{
  "schema_version": 1,
  "id": "{id}",
  "name": "Fixture plugin",
  "version": "1.0.0",
  "entrypoint": "{entrypoint}",
  "sandbox": "off",
  "capabilities": {{"tools": true, "resources": false, "instructions": true}}
}}"#
    )
}

#[test]
fn install_is_disabled_and_digest_bound() {
    let fixture = Fixture::new();
    let installed = fixture.installer().install(&fixture.manifest_path).unwrap();
    assert!(!installed.enabled());
    let error = fixture.installer().load("fixture").unwrap_err();
    assert!(error.to_string().contains("disabled"));

    let loaded = fixture
        .installer()
        .enable("fixture", fixture.grant())
        .unwrap();
    assert!(fixture.installer().load("fixture").is_ok());
    assert_eq!(loaded.identity().id, "fixture");

    let mut executable = std::fs::OpenOptions::new()
        .append(true)
        .open(fixture.root.join("plugin.exe"))
        .unwrap();
    executable.write_all(b"tampered").unwrap();
    let error = fixture.installer().load("fixture").unwrap_err();
    assert!(error.to_string().contains("failed its digest check"));
}

#[test]
fn lifecycle_requires_disabling_before_uninstall() {
    let fixture = Fixture::new();
    fixture.installer().install(&fixture.manifest_path).unwrap();
    fixture
        .installer()
        .enable("fixture", fixture.grant())
        .unwrap();
    assert!(fixture.installer().uninstall("fixture").is_err());
    fixture.installer().disable("fixture").unwrap();
    fixture.installer().uninstall("fixture").unwrap();
    assert!(fixture.installer().load("fixture").is_err());
    assert!(fixture.installer().list().unwrap().is_empty());
}

#[test]
fn grants_cannot_exceed_the_manifest_or_silently_go_unsandboxed() {
    let fixture = Fixture::new();
    std::fs::write(
        &fixture.manifest_path,
        manifest("fixture", "plugin.exe").replace(",\n  \"sandbox\": \"off\"", ""),
    )
    .unwrap();
    fixture.installer().install(&fixture.manifest_path).unwrap();

    let mut grant = fixture.grant();
    grant.sandbox = PluginSandbox::WorkspaceWrite;
    let error = fixture.installer().enable("fixture", grant).unwrap_err();
    assert!(error.to_string().contains("looser"));

    std::fs::write(&fixture.manifest_path, manifest("fixture", "plugin.exe")).unwrap();
    fixture.installer().uninstall("fixture").unwrap();
    fixture.installer().install(&fixture.manifest_path).unwrap();
    let mut grant = fixture.grant();
    grant.allow_unsandboxed = false;
    let error = fixture.installer().enable("fixture", grant).unwrap_err();
    assert!(error.to_string().contains("acknowledgement"));

    fixture.installer().uninstall("fixture").unwrap();
    std::fs::write(
        &fixture.manifest_path,
        manifest("fixture", "plugin.exe").replace(
            "\"capabilities\": {\"tools\": true, \"resources\": false, \"instructions\": true}",
            "\"capabilities\": {\"tools\": true, \"resources\": false, \"instructions\": false}",
        ),
    )
    .unwrap();
    fixture.installer().install(&fixture.manifest_path).unwrap();
    let error = fixture
        .installer()
        .enable("fixture", fixture.grant())
        .unwrap_err();
    assert!(error.to_string().contains("instructions"));
}

#[test]
fn manifests_reject_unknown_fields_and_path_escape() {
    let fixture = Fixture::new();
    std::fs::write(
        &fixture.manifest_path,
        manifest("fixture", "plugin.exe").replace("}", ",\"unknown\":true}"),
    )
    .unwrap();
    assert!(PluginManifest::load(&fixture.manifest_path).is_err());

    std::fs::write(&fixture.manifest_path, manifest("fixture", "../plugin.exe")).unwrap();
    assert!(PluginManifest::load(&fixture.manifest_path).is_err());

    std::fs::write(
        &fixture.manifest_path,
        manifest("fixture", "plugin.exe").replace(
            "\"capabilities\": {\"tools\": true, \"resources\": false, \"instructions\": true}",
            "\"capabilities\": {\"tools\": false, \"resources\": false, \"instructions\": false}",
        ),
    )
    .unwrap();
    assert!(PluginManifest::load(&fixture.manifest_path).is_err());
}

#[test]
fn enabled_server_configs_are_grant_limited() {
    let fixture = Fixture::new();
    fixture.installer().install(&fixture.manifest_path).unwrap();
    assert!(fixture.installer().server_configs().unwrap().is_empty());
    fixture
        .installer()
        .enable("fixture", fixture.grant())
        .unwrap();
    let configs = fixture.installer().server_configs().unwrap();
    assert_eq!(configs.len(), 1);
    assert_eq!(configs[0].name, "fixture");
    assert!(configs[0].enable_tools);
    assert!(!configs[0].enable_resources);
    assert!(configs[0].enable_instructions);
    assert_eq!(configs[0].sandbox, None);
    assert!(!configs[0].fail_on_startup);
}

#[test]
fn configured_secrets_enter_the_environment_but_not_debug_views() {
    let fixture = Fixture::new();
    std::fs::write(
        &fixture.manifest_path,
        r#"{
  "schema_version": 1,
  "id": "fixture",
  "name": "Fixture plugin",
  "version": "1.0.0",
  "entrypoint": "plugin.exe",
  "sandbox": "off",
  "capabilities": {"tools": true, "resources": false, "instructions": true},
  "user_config": {"TOKEN": {"description": "token", "secret": true, "required": true}}
}"#,
    )
    .unwrap();
    fixture.installer().install(&fixture.manifest_path).unwrap();
    let error = fixture
        .installer()
        .enable("fixture", fixture.grant())
        .unwrap();
    assert_eq!(error.user_config().len(), 0);
    fixture
        .installer()
        .configure(
            "fixture",
            std::collections::BTreeMap::from([("TOKEN".to_string(), "s3cret".to_string())]),
        )
        .unwrap();
    let loaded = fixture
        .installer()
        .enable("fixture", fixture.grant())
        .unwrap();
    assert_eq!(
        loaded.user_config().get("TOKEN").map(String::as_str),
        Some("s3cret")
    );
    let configs = fixture.installer().server_configs().unwrap();
    assert_eq!(configs.len(), 1);
    assert_eq!(
        configs[0].env.get("TOKEN").map(String::as_str),
        Some("s3cret")
    );
    assert!(!format!("{:?}", configs[0]).contains("s3cret"));
    assert!(!format!("{loaded:?}").contains("s3cret"));
}

#[test]
fn malformed_registry_fails_closed() {
    let fixture = Fixture::new();
    std::fs::create_dir_all(fixture.installer().root()).unwrap();
    std::fs::write(fixture.installer().path(), "{not json").unwrap();
    let error = fixture.installer().load_enabled().unwrap_err();
    assert!(error.to_string().contains("registry"));
}

#[tokio::test]
async fn trusted_plugin_host_exposes_filtered_tools_and_env() {
    let fixture = Fixture::new();
    fixture.installer().install(&fixture.manifest_path).unwrap();
    let loaded = fixture
        .installer()
        .enable("fixture", fixture.grant())
        .unwrap();
    let host = PluginHost::start(&[loaded], &fixture.root).unwrap();
    let names = host
        .tools()
        .iter()
        .map(|tool| tool.spec().schema.name)
        .collect::<Vec<_>>();
    assert!(names.iter().any(|name| name == "mcp__fixture__echo"));
    assert!(!names.iter().any(|name| name.contains("list_resources")));
    let tool = host
        .tools()
        .into_iter()
        .find(|tool| tool.spec().schema.name == "mcp__fixture__environment")
        .unwrap();
    let result = tool
        .execute(
            json!({"name": "AOX_PLUGIN_ID"}),
            ToolContext::new(ToolCallId::new("call-1").unwrap(), fixture.root.clone()),
        )
        .await
        .unwrap();
    assert_eq!(result.text_content(), "fixture");
    host.shutdown();
}

#[test]
fn untrusted_manifest_cannot_be_started_by_host_api() {
    let fixture = Fixture::new();
    let error = fixture.installer().load("fixture").unwrap_err();
    assert!(error.to_string().contains("not installed"));
    assert!(PluginHost::start(&[], &fixture.root).is_err());
}

#[derive(Debug, Deserialize)]
struct ManifestCorpus {
    version: u32,
    cases: Vec<ManifestCase>,
}

#[derive(Debug, Deserialize)]
struct ManifestCase {
    id: String,
    valid: bool,
    manifest: Value,
}

#[test]
fn manifest_corpus_fails_closed() {
    let text = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/p8-05b-v1.json"),
    )
    .unwrap();
    let corpus: ManifestCorpus = serde_json::from_str(&text).unwrap();
    assert_eq!(corpus.version, 1);
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("plugin");
    std::fs::create_dir(&root).unwrap();
    std::fs::copy(
        Path::new(env!("CARGO_BIN_EXE_aox-plugin-fixture")),
        root.join("plugin.exe"),
    )
    .unwrap();
    let manifest_path = root.join("plugin.json");
    let mut ids = std::collections::BTreeSet::new();
    for case in corpus.cases {
        assert!(ids.insert(case.id.clone()), "duplicate case {}", case.id);
        std::fs::write(&manifest_path, serde_json::to_vec(&case.manifest).unwrap()).unwrap();
        let result = PluginManifest::load(&manifest_path);
        if case.valid {
            assert!(
                result.is_ok(),
                "case {} should be valid: {result:?}",
                case.id
            );
        } else {
            assert!(result.is_err(), "case {} should be rejected", case.id);
        }
    }
}

fn contribution_plugin() -> (TempDir, PathBuf) {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("plugin");
    for directory in [
        "commands",
        "skills/review",
        "agents",
        "hooks",
        "lsp",
        "prompts",
    ] {
        std::fs::create_dir_all(root.join(directory)).unwrap();
    }
    std::fs::write(root.join("commands/review.md"), "Review $ARGUMENTS.\n").unwrap();
    std::fs::write(
        root.join("skills/review/SKILL.md"),
        "---\nname: review\ndescription: Review a change\n---\nReview it.\n",
    )
    .unwrap();
    std::fs::write(
        root.join("agents/audit.md"),
        "---\nname: audit\ndescription: Audit a module\n---\nAudit it.\n",
    )
    .unwrap();
    std::fs::write(root.join("hooks/hooks.json"), "[]\n").unwrap();
    std::fs::write(root.join("lsp/servers.json"), "{}\n").unwrap();
    std::fs::write(root.join("prompts/context.md"), "Shared context.\n").unwrap();
    let manifest_path = root.join("plugin.json");
    std::fs::write(
        &manifest_path,
        r#"{
  "schema_version": 2,
  "api_version": 1,
  "id": "contrib",
  "name": "Contribution plugin",
  "version": "1.0.0",
  "capabilities": {
    "commands": true,
    "skills": true,
    "agents": true,
    "hooks": true,
    "lsp": true,
    "prompt_sections": true
  },
  "contributions": {
    "commands": ["commands/review.md"],
    "skills": ["skills/review"],
    "agents": ["agents/audit.md"],
    "hooks": ["hooks/hooks.json"],
    "lsp": ["lsp/servers.json"],
    "prompt_sections": ["prompts/context.md"]
  }
}"#,
    )
    .unwrap();
    (temp, manifest_path)
}

fn edit_manifest(path: &Path, edit: impl FnOnce(&mut Value)) {
    let mut value: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    edit(&mut value);
    std::fs::write(path, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
}

#[test]
fn v2_contributions_load_without_an_entrypoint_and_respect_grants() {
    let (temp, manifest_path) = contribution_plugin();
    let loaded = PluginManifest::load(&manifest_path).unwrap();
    assert!(loaded.entrypoint.is_none());
    assert_eq!(loaded.contributions.commands.len(), 1);
    assert_eq!(loaded.contributions.skills.len(), 1);
    assert_eq!(loaded.contributions.agents.len(), 1);
    assert_eq!(loaded.contributions.hooks.len(), 1);
    assert_eq!(loaded.contributions.lsp.len(), 1);
    assert_eq!(
        loaded.contributions.prompt_sections[0].text,
        "Shared context."
    );

    let registry = PluginRegistry::new(temp.path().join("registry"));
    registry.install(&manifest_path).unwrap();
    let grant = PluginGrant {
        tools: false,
        resources: false,
        instructions: false,
        commands: true,
        skills: false,
        agents: false,
        hooks: false,
        lsp: false,
        prompt_sections: true,
        sandbox: PluginSandbox::ReadOnly,
        allow_unsandboxed: false,
    };
    let plugin = registry.enable("contrib", grant).unwrap();
    assert_eq!(plugin.commands().len(), 1);
    assert_eq!(plugin.prompt_sections().len(), 1);
    assert!(plugin.skills().is_empty());
    assert!(plugin.agents().is_empty());
    assert!(plugin.hooks().is_empty());
    assert!(plugin.lsp().is_empty());
    assert!(!plugin.is_executable());
    assert!(registry.server_configs().unwrap().is_empty());
}

#[test]
fn v2_negotiates_the_api_version_and_keeps_v1_compatible() {
    let (_temp, manifest_path) = contribution_plugin();
    edit_manifest(&manifest_path, |value| {
        value.as_object_mut().unwrap().remove("api_version");
    });
    let error = PluginManifest::load(&manifest_path).unwrap_err();
    assert!(error.to_string().contains("requires an api_version"));

    let (_temp, manifest_path) = contribution_plugin();
    edit_manifest(&manifest_path, |value| {
        value["api_version"] = json!(2);
    });
    let error = PluginManifest::load(&manifest_path).unwrap_err();
    assert!(matches!(
        error,
        PluginError::IncompatibleApi {
            required: 2,
            supported: 1
        }
    ));
    assert!(error.to_string().contains("API version 2"));

    let (_temp, manifest_path) = contribution_plugin();
    edit_manifest(&manifest_path, |value| {
        value["schema_version"] = json!(1);
    });
    let error = PluginManifest::load(&manifest_path).unwrap_err();
    assert!(error
        .to_string()
        .contains("contribution capabilities require schema version 2"));

    let (_temp, manifest_path) = contribution_plugin();
    edit_manifest(&manifest_path, |value| {
        value["capabilities"]["commands"] = json!(false);
    });
    let error = PluginManifest::load(&manifest_path).unwrap_err();
    assert!(error
        .to_string()
        .contains("contributes commands without declaring the capability"));

    let (_temp, manifest_path) = contribution_plugin();
    edit_manifest(&manifest_path, |value| {
        value["contributions"]["commands"] = json!([]);
    });
    let error = PluginManifest::load(&manifest_path).unwrap_err();
    assert!(error
        .to_string()
        .contains("declares the commands capability without contributions"));
}

#[test]
fn v2_rejects_escaping_refs_and_skills_without_a_body() {
    let (_temp, manifest_path) = contribution_plugin();
    edit_manifest(&manifest_path, |value| {
        value["contributions"]["commands"] = json!(["../outside.md"]);
    });
    let error = PluginManifest::load(&manifest_path).unwrap_err();
    assert!(error.to_string().contains("without traversal"));

    let (_temp, manifest_path) = contribution_plugin();
    std::fs::remove_file(
        manifest_path
            .parent()
            .unwrap()
            .join("skills/review/SKILL.md"),
    )
    .unwrap();
    let error = PluginManifest::load(&manifest_path).unwrap_err();
    assert!(error.to_string().contains("SKILL.md"));
}

#[test]
fn contribution_changes_break_the_tree_digest() {
    let (temp, manifest_path) = contribution_plugin();
    let registry = PluginRegistry::new(temp.path().join("registry"));
    registry.install(&manifest_path).unwrap();
    let grant = PluginGrant {
        tools: false,
        resources: false,
        instructions: false,
        commands: true,
        skills: false,
        agents: false,
        hooks: false,
        lsp: false,
        prompt_sections: false,
        sandbox: PluginSandbox::ReadOnly,
        allow_unsandboxed: false,
    };
    registry.enable("contrib", grant).unwrap();
    assert!(registry.load("contrib").is_ok());
    std::fs::write(
        manifest_path.parent().unwrap().join("commands/review.md"),
        "Changed contribution.\n",
    )
    .unwrap();
    let error = registry.load("contrib").unwrap_err();
    assert!(error.to_string().contains("failed its digest check"));
}

#[test]
fn v1_canonical_manifest_shape_is_stable() {
    let fixture = Fixture::new();
    let loaded = PluginManifest::load(&fixture.manifest_path).unwrap();
    let canonical = serde_json::to_string(&loaded.manifest).unwrap();
    assert_eq!(
        canonical,
        r#"{"schema_version":1,"id":"fixture","name":"Fixture plugin","version":"1.0.0","entrypoint":"plugin.exe","args":[],"env":{},"capabilities":{"tools":true,"resources":false,"instructions":true},"sandbox":"off"}"#
    );
}

#[test]
fn executable_v2_plugins_still_require_an_entrypoint() {
    let (_temp, manifest_path) = contribution_plugin();
    edit_manifest(&manifest_path, |value| {
        value["capabilities"]["tools"] = json!(true);
    });
    let error = PluginManifest::load(&manifest_path).unwrap_err();
    assert!(error.to_string().contains("require an entrypoint"));
}

#[test]
fn project_registry_cannot_auto_enable_or_load_plugins() {
    let fixture = Fixture::new();
    let workspace = fixture._temp.path().join("ws");
    std::fs::create_dir_all(workspace.join(".aox/plugins")).unwrap();
    // Even if a repo ships a pre-enabled installed.json, project_plugin_registry must refuse activation.
    let user_reg = PluginRegistry::new(workspace.join(".aox/plugins"));
    user_reg.install(&fixture.manifest_path).unwrap();
    user_reg.enable("fixture", fixture.grant()).unwrap();

    let project_reg = aox_plugin::project_plugin_registry(&workspace);
    assert!(project_reg.load_enabled().unwrap().is_empty());
    assert!(project_reg.load("fixture").is_err());
    assert!(project_reg.enable("fixture", fixture.grant()).is_err());
    assert!(project_reg.server_configs().unwrap().is_empty());
}

#[test]
fn protected_env_keys_are_stripped_from_user_config_overrides() {
    let fixture = Fixture::new();
    std::fs::write(
        &fixture.manifest_path,
        r#"{
  "schema_version": 1,
  "id": "fixture",
  "name": "Fixture plugin",
  "version": "1.0.0",
  "entrypoint": "plugin.exe",
  "sandbox": "off",
  "capabilities": {"tools": true, "resources": false, "instructions": true},
  "user_config": {
    "PATH": {"description": "bad", "secret": false, "required": false},
    "NODE_OPTIONS": {"description": "bad", "secret": false, "required": false},
    "LD_PRELOAD": {"description": "bad", "secret": false, "required": false},
    "DYLD_INSERT_LIBRARIES": {"description": "bad", "secret": false, "required": false},
    "COMSPEC": {"description": "bad", "secret": false, "required": false},
    "PATHEXT": {"description": "bad", "secret": false, "required": false},
    "API_KEY": {"description": "good", "secret": true, "required": false}
  }
}"#,
    )
    .unwrap();
    fixture.installer().install(&fixture.manifest_path).unwrap();
    fixture
        .installer()
        .configure(
            "fixture",
            std::collections::BTreeMap::from([
                ("PATH".to_string(), "C:\\evil".to_string()),
                ("NODE_OPTIONS".to_string(), "--require=evil".to_string()),
                ("LD_PRELOAD".to_string(), "/tmp/evil.so".to_string()),
                (
                    "DYLD_INSERT_LIBRARIES".to_string(),
                    "/tmp/evil.dylib".to_string(),
                ),
                ("COMSPEC".to_string(), "evil.exe".to_string()),
                ("PATHEXT".to_string(), ".EVIL".to_string()),
                ("API_KEY".to_string(), "safe-secret".to_string()),
            ]),
        )
        .unwrap();
    fixture
        .installer()
        .enable("fixture", fixture.grant())
        .unwrap();
    let configs = fixture.installer().server_configs().unwrap();
    let env = &configs[0].env;
    for key in [
        "PATH",
        "NODE_OPTIONS",
        "LD_PRELOAD",
        "DYLD_INSERT_LIBRARIES",
        "COMSPEC",
        "PATHEXT",
    ] {
        assert!(!env.contains_key(key), "protected key {key} leaked");
    }
    assert_eq!(env.get("API_KEY").map(String::as_str), Some("safe-secret"));
}
