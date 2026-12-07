use std::time::{Duration, Instant};

use aox_api::{CoreHandle, SettingValue, SettingsError};

fn value(view: &aox_api::SettingsView, key: &str) -> SettingValue {
    view.settings
        .iter()
        .find(|setting| setting.key == key)
        .unwrap_or_else(|| panic!("missing {key}"))
        .value
        .clone()
}

#[test]
fn settings_expose_agent_and_compaction_values() {
    let core = CoreHandle::mock().unwrap();
    let view = core.settings_view();
    assert!(view
        .settings
        .iter()
        .any(|setting| setting.key == "agent.max_steps"));
    assert_eq!(value(&view, "agent.max_steps"), SettingValue::Integer(100));
    assert_eq!(value(&view, "agent.max_retries"), SettingValue::Integer(4));
    assert_eq!(value(&view, "agent.system_prompt"), SettingValue::Null);
    assert!(matches!(
        value(&view, "compaction.enabled"),
        SettingValue::Bool(_)
    ));
    core.shutdown().unwrap();
}

#[test]
fn settings_update_at_runtime_and_validate_ranges() {
    let core = CoreHandle::mock().unwrap();
    let view = core
        .update_setting("agent.max_steps", SettingValue::Integer(3))
        .unwrap();
    assert_eq!(value(&view, "agent.max_steps"), SettingValue::Integer(3));
    assert_eq!(core.agent_options().max_steps, 3);

    core.update_setting(
        "agent.system_prompt",
        SettingValue::Text("You are terse.".to_string()),
    )
    .unwrap();
    assert_eq!(
        core.agent_options().prompt_override.as_deref(),
        Some("You are terse.")
    );
    core.update_setting("compaction.retain_percent", SettingValue::Integer(50))
        .unwrap();
    assert_eq!(core.agent_options().compaction.retain_percent, 50);

    core.update_setting("agent.max_steps", SettingValue::Integer(0))
        .unwrap();
    assert_eq!(core.agent_options().max_steps, 0);
    let error = core
        .update_setting("agent.max_steps", SettingValue::Integer(-1))
        .unwrap_err();
    assert!(matches!(error, SettingsError::Invalid { .. }));
    assert_eq!(core.agent_options().max_steps, 0);
    let error = core
        .update_setting("missing.key", SettingValue::Null)
        .unwrap_err();
    assert!(matches!(error, SettingsError::UnknownKey(_)));
    core.shutdown().unwrap();
}

#[test]
fn permission_mode_is_adjustable_through_the_settings_view() {
    let core = CoreHandle::mock().unwrap();
    core.update_setting("permissions.mode", SettingValue::Enum("plan".to_string()))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let view = core.settings_view();
        if value(&view, "permissions.mode") == SettingValue::Enum("plan".to_string()) {
            break;
        }
        assert!(Instant::now() < deadline, "permission mode was not applied");
        std::thread::sleep(Duration::from_millis(10));
    }
    core.shutdown().unwrap();
}
