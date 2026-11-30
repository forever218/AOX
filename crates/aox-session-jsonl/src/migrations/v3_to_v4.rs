//! v4 adds the client-only delivery and workspace-change events. A v3 log
//! cannot contain one, so events pass through unchanged; the version bump
//! makes an older binary refuse the generation instead of rejecting an unknown
//! event as corruption.

use aox_session::SessionHeader;
use serde_json::Value;

use super::MigrationStep;

pub(crate) fn step() -> MigrationStep {
    MigrationStep {
        name: "v3_to_v4_presentation_events",
        from: 3,
        to: 4,
        apply,
    }
}

fn apply(_header: &mut SessionHeader, _events: &mut [Value]) -> Result<(), String> {
    Ok(())
}
