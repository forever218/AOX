//! Test-only historical generation. It proves the migration chain without
//! bumping the released format version.

use aox_session::SessionHeader;
use serde_json::Value;

use super::MigrationStep;

pub(crate) fn step() -> MigrationStep {
    MigrationStep {
        name: "v0_to_v1",
        from: 0,
        to: 1,
        apply,
    }
}

fn apply(_header: &mut SessionHeader, events: &mut [Value]) -> Result<(), String> {
    for event in events.iter_mut() {
        let data = event
            .get_mut("data")
            .and_then(Value::as_object_mut)
            .ok_or_else(|| "event has no data object".to_string())?;
        if data.get("type").and_then(Value::as_str) != Some("text_message") {
            continue;
        }
        data.insert("type".to_string(), Value::from("user_message"));
        let payload = data
            .get_mut("data")
            .and_then(Value::as_object_mut)
            .ok_or_else(|| "text_message data is not an object".to_string())?;
        payload.remove("legacy_echo");
    }
    Ok(())
}
