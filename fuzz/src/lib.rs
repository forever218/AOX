//! Shared fuzz entry points for libFuzzer targets and the stable runner.
#![forbid(unsafe_code)]

pub fn parse_event(data: &[u8]) {
    let _ = serde_json::from_slice::<aox_session::SessionEvent>(data);
}

pub fn parse_rule(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    let _ = aox_policy::PermissionRule::parse(
        aox_policy::PermissionRuleSource::User,
        aox_policy::PermissionBehavior::Allow,
        &text,
    );
}
