use aox_config::{resolve_profile, ProfilesSettings};
use std::collections::BTreeMap;

fn settings() -> ProfilesSettings {
    ProfilesSettings {
        active: Some("review".to_string()),
        definitions: BTreeMap::from([
            (
                "review".to_string(),
                aox_config::ProfileDefinition {
                    patches: vec!["tools.read-only".to_string(), "policy.manual".to_string()],
                    ..Default::default()
                },
            ),
            (
                "fast".to_string(),
                aox_config::ProfileDefinition {
                    patches: vec!["model.haiku".to_string()],
                    ..Default::default()
                },
            ),
        ]),
    }
}

#[test]
fn explicit_selection_wins_and_order_is_preserved() {
    let plan = resolve_profile(&settings(), Some("fast")).unwrap().unwrap();
    assert_eq!(plan.name, "fast");
    assert_eq!(plan.patches, vec!["model.haiku"]);
    let plan = resolve_profile(&settings(), None).unwrap().unwrap();
    assert_eq!(plan.name, "review");
    assert_eq!(plan.patches[0], "tools.read-only");
}

#[test]
fn unknown_empty_and_duplicate_profiles_fail_closed() {
    let error = resolve_profile(&settings(), Some("missing")).unwrap_err();
    assert!(error.message.contains("unknown profile"));
    let mut broken = settings();
    broken.definitions.insert(
        "empty".to_string(),
        aox_config::ProfileDefinition {
            patches: Vec::new(),
            ..Default::default()
        },
    );
    assert!(resolve_profile(&broken, Some("empty")).is_err());
    broken.definitions.insert(
        "duplicate".to_string(),
        aox_config::ProfileDefinition {
            patches: vec!["a".to_string(), "a".to_string()],
            ..Default::default()
        },
    );
    assert!(resolve_profile(&broken, Some("duplicate")).is_err());
    assert!(resolve_profile(&ProfilesSettings::default(), None)
        .unwrap()
        .is_none());
}

#[test]
fn capability_lists_parse_and_validate_absent_vs_empty() {
    let definition = aox_config::ProfileDefinition {
        patches: Vec::new(),
        plugins: Some(Vec::new()),
        skills: Some(vec!["review".to_string(), "release".to_string()]),
        ..Default::default()
    };
    let settings = ProfilesSettings {
        active: Some("focused".to_string()),
        definitions: BTreeMap::from([("focused".to_string(), definition)]),
    };
    let plan = resolve_profile(&settings, None).unwrap().unwrap();
    assert_eq!(plan.capabilities.plugins, Some(Vec::new()));
    assert_eq!(plan.capabilities.mcp_servers, None);
    assert_eq!(
        plan.capabilities.skills,
        Some(vec!["review".to_string(), "release".to_string()])
    );
}

#[test]
fn capability_only_profile_is_valid_but_a_fully_empty_profile_is_not() {
    let mut broken = settings();
    broken.definitions.insert(
        "empty".to_string(),
        aox_config::ProfileDefinition {
            patches: Vec::new(),
            plugins: None,
            mcp_servers: None,
            hooks: None,
            skills: None,
            agents: None,
        },
    );
    assert!(resolve_profile(&broken, Some("empty")).is_err());

    broken.definitions.insert(
        "cap".to_string(),
        aox_config::ProfileDefinition {
            patches: Vec::new(),
            agents: Some(vec!["review".to_string()]),
            ..Default::default()
        },
    );
    assert!(resolve_profile(&broken, Some("cap")).is_ok());
}

#[test]
fn duplicate_and_blank_capability_refs_fail_closed() {
    let mut broken = settings();
    broken.definitions.insert(
        "dupe".to_string(),
        aox_config::ProfileDefinition {
            patches: Vec::new(),
            plugins: Some(vec!["a".to_string(), "a".to_string()]),
            ..Default::default()
        },
    );
    assert!(resolve_profile(&broken, Some("dupe")).is_err());
    broken.definitions.insert(
        "blank".to_string(),
        aox_config::ProfileDefinition {
            patches: Vec::new(),
            mcp_servers: Some(vec!["  ".to_string()]),
            ..Default::default()
        },
    );
    assert!(resolve_profile(&broken, Some("blank")).is_err());
}
