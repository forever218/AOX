use aox_session::{system_digest, tools_digest};
use aox_types::ToolSchema;
use serde_json::json;

#[test]
fn digests_are_stable_hex_and_track_changes() {
    let tool = ToolSchema::new("echo", "echo", json!({"type": "object"}));
    assert_eq!(system_digest("system"), system_digest("system"));
    assert_ne!(system_digest("system"), system_digest("other"));
    assert_eq!(system_digest("system").len(), 64);

    let one = vec![tool.clone()];
    let two = vec![tool.clone()];
    assert_eq!(tools_digest(&one), tools_digest(&two));
    let mut changed = tool.clone();
    changed.description = "changed".to_string();
    assert_ne!(tools_digest(&[tool]), tools_digest(&[changed]));
}
