use std::collections::BTreeMap;

use aox_api::{CoreHandle, CoreSettings};
use aox_config::{AoxConfig, ProfileDefinition, ProfilesSettings};
use tempfile::TempDir;

fn workspace(temp: &TempDir) -> std::path::PathBuf {
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(workspace.join(".aox/skills/alpha")).unwrap();
    std::fs::write(
        workspace.join(".aox/skills/alpha/SKILL.md"),
        "---\nname: alpha\ndescription: Alpha skill\n---\nBody\n",
    )
    .unwrap();
    workspace
}

fn profiles(definition: ProfileDefinition) -> ProfilesSettings {
    ProfilesSettings {
        active: Some("focused".to_string()),
        definitions: BTreeMap::from([("focused".to_string(), definition)]),
    }
}

#[test]
fn open_applies_and_persists_a_capability_profile() {
    let temp = TempDir::new().unwrap();
    let workspace = workspace(&temp);
    let settings = CoreSettings {
        workspace: workspace.clone(),
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        trust_project: true,
        profiles: profiles(ProfileDefinition {
            patches: vec!["policy.manual".to_string()],
            skills: Some(vec!["alpha".to_string()]),
            agents: Some(vec!["review".to_string()]),
            ..Default::default()
        }),
        profile: Some("focused".to_string()),
        ..CoreSettings::default()
    };
    let root = temp.path().join("sessions");
    let core = CoreHandle::open_local(&root, None, workspace.to_string_lossy(), &settings).unwrap();
    let id = core.session_id();
    assert_eq!(core.assembly().profile.as_deref(), Some("focused"));
    assert_eq!(
        core.assembly().skill_selection,
        Some(vec!["alpha".to_string()])
    );
    assert_eq!(core.diagnostics().permission_mode, "default");
    core.shutdown().unwrap();
    let header = aox_session_jsonl::JsonlSessionStore::new(&root)
        .header(id)
        .unwrap();
    assert_eq!(header.profile.as_deref(), Some("focused"));
}

#[test]
fn an_unknown_capability_ref_fails_before_a_session_is_created() {
    let temp = TempDir::new().unwrap();
    let workspace = workspace(&temp);
    let settings = CoreSettings {
        workspace: workspace.clone(),
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        trust_project: true,
        profiles: profiles(ProfileDefinition {
            patches: Vec::new(),
            skills: Some(vec!["missing".to_string()]),
            ..Default::default()
        }),
        profile: Some("focused".to_string()),
        ..CoreSettings::default()
    };
    let root = temp.path().join("sessions");
    let error = CoreHandle::open_local(&root, None, workspace.to_string_lossy(), &settings)
        .err()
        .expect("unknown skill must fail the open");
    assert!(
        error.to_string().contains("unknown selected skill"),
        "{error}"
    );
    let session_dirs = std::fs::read_dir(&root)
        .map(|entries| entries.filter_map(Result::ok).count())
        .unwrap_or(0);
    assert_eq!(session_dirs, 0, "no session may be created on failure");
}

#[test]
fn a_profile_can_remove_all_skills_and_agents() {
    let temp = TempDir::new().unwrap();
    let workspace = workspace(&temp);
    let settings = CoreSettings {
        workspace: workspace.clone(),
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        trust_project: true,
        profiles: profiles(ProfileDefinition {
            patches: Vec::new(),
            skills: Some(Vec::new()),
            agents: Some(Vec::new()),
            ..Default::default()
        }),
        profile: Some("focused".to_string()),
        ..CoreSettings::default()
    };
    let root = temp.path().join("sessions");
    let core = CoreHandle::open_local(&root, None, workspace.to_string_lossy(), &settings).unwrap();
    assert_eq!(core.assembly().skill_selection, Some(Vec::new()));
    core.shutdown().unwrap();
}

#[test]
fn config_with_a_capability_profile_parses() {
    let temp = TempDir::new().unwrap();
    let user = temp.path().join("user.toml");
    std::fs::write(
        &user,
        "[profiles]\nactive = \"focused\"\n\n[profiles.definitions.focused]\nplugins = []\nskills = [\"alpha\"]\n",
    )
    .unwrap();
    let (config, _) = AoxConfig::load(&aox_config::ConfigSources {
        user: Some(user),
        ..aox_config::ConfigSources::default()
    })
    .unwrap();
    let focused = &config.profiles.definitions["focused"];
    assert_eq!(focused.plugins, Some(Vec::new()));
    assert_eq!(focused.skills, Some(vec!["alpha".to_string()]));
}
