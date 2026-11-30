//! v3 adds the context-snapshot event. A v2 log cannot contain one, so events
//! pass through unchanged; the version bump makes an older binary refuse the
//! generation instead of rejecting an unknown event as corruption.

use aox_session::SessionHeader;
use serde_json::Value;

use super::MigrationStep;

pub(crate) fn step() -> MigrationStep {
    MigrationStep {
        name: "v2_to_v3_context_snapshot",
        from: 2,
        to: 3,
        apply,
    }
}

fn apply(_header: &mut SessionHeader, _events: &mut [Value]) -> Result<(), String> {
    Ok(())
}
