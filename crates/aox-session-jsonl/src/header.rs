use std::fs;
use std::io::Write;
use std::path::Path;

use aox_session::{SessionHeader, CURRENT_FORMAT_VERSION};

use crate::StoreError;

pub(crate) fn write(dir: &Path, header: &SessionHeader) -> Result<(), StoreError> {
    let text = serde_json::to_string_pretty(header)
        .map_err(|error| StoreError::Format(error.to_string()))?;
    fs::write(dir.join("header.json"), text)?;
    Ok(())
}

/// Publishes a new header without exposing a partially written file. A
/// migration writes the event generation first and commits it by naming it
/// here; a crash before the rename leaves the previous header authoritative.
pub(crate) fn write_atomic(dir: &Path, header: &SessionHeader) -> Result<(), StoreError> {
    let text = serde_json::to_string_pretty(header)
        .map_err(|error| StoreError::Format(error.to_string()))?;
    let path = dir.join("header.json");
    let temp = dir.join("header.json.tmp");
    let result = (|| -> Result<(), StoreError> {
        let mut file = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&temp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, &path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

pub(crate) fn read(dir: &Path) -> Result<SessionHeader, StoreError> {
    if dir.join("deleting").exists() {
        return Err(StoreError::Format(format!(
            "session is being deleted (session: {})",
            dir.display()
        )));
    }
    let text = fs::read_to_string(dir.join("header.json"))?;
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|error| StoreError::Format(error.to_string()))?;
    let format = value.get("format").and_then(serde_json::Value::as_str);
    if format != Some("aox-session") {
        return Err(StoreError::Format(format!(
            "unexpected session format '{}'",
            format.unwrap_or("<missing>")
        )));
    }
    // A future header need not satisfy this build's structural checks, so its
    // version is classified before deserialization.
    let version = value
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .and_then(|version| u32::try_from(version).ok())
        .ok_or_else(|| StoreError::Format("session header has no version".to_string()))?;
    if version > CURRENT_FORMAT_VERSION {
        return Err(StoreError::FutureFormat {
            version,
            current: CURRENT_FORMAT_VERSION,
            path: dir.to_path_buf(),
        });
    }
    let header: SessionHeader =
        serde_json::from_value(value).map_err(|error| StoreError::Format(error.to_string()))?;
    if header.version != version {
        return Err(StoreError::Format(
            "session header version changed during decoding".to_string(),
        ));
    }
    Ok(header)
}
