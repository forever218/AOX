//! v5 adds the durable model-selection event. A v4 log cannot contain one, so
//! events pass through unchanged; the version bump makes an older binary
//! refuse the generation instead of rejecting an unknown event as corruption.

use aox_session::SessionHeader;
use serde_json::Value;

use super::MigrationStep;

pub(crate) fn step() -> MigrationStep {
    MigrationStep {
        name: "v4_to_v5_model_selection",
        from: 4,
        to: 5,
        apply,
    }
}

fn apply(_header: &mut SessionHeader, _events: &mut [Value]) -> Result<(), String> {
    Ok(())
}
