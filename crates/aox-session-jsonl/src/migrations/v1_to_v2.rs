//! v2 adds runtime-state events only; a v1 log cannot contain them. Events
//! pass through unchanged because their bytes and sequence numbers are the
//! durable identity, and a folded runtime state falls back to the header.

use aox_session::SessionHeader;
use serde_json::Value;

use super::MigrationStep;

pub(crate) fn step() -> MigrationStep {
    MigrationStep {
        name: "v1_to_v2_runtime_state",
        from: 1,
        to: 2,
        apply,
    }
}

fn apply(_header: &mut SessionHeader, _events: &mut [Value]) -> Result<(), String> {
    Ok(())
}
