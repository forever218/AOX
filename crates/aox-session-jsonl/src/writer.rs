use std::io::Write;

use aox_session::SessionEvent;

use crate::StoreError;

pub(crate) fn write_event(writer: &mut impl Write, event: &SessionEvent) -> Result<(), StoreError> {
    serde_json::to_writer(&mut *writer, event)
        .map_err(|error| StoreError::Format(error.to_string()))?;
    writer.write_all(b"\n")?;
    Ok(())
}
