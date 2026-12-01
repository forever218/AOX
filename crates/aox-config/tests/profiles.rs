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
                },
            ),
            (
                "fast".to_string(),
                aox_config::ProfileDefinition {
                    patches: vec!["model.haiku".to_string()],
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
        },
    );
    assert!(resolve_profile(&broken, Some("empty")).is_err());
    broken.definitions.insert(
        "duplicate".to_string(),
        aox_config::ProfileDefinition {
            patches: vec!["a".to_string(), "a".to_string()],
        },
    );
    assert!(resolve_profile(&broken, Some("duplicate")).is_err());
    assert!(resolve_profile(&ProfilesSettings::default(), None)
        .unwrap()
        .is_none());
}
