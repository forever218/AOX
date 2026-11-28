use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileReadRecord {
    pub digest: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, Default)]
pub struct FileState {
    records: BTreeMap<String, FileReadRecord>,
}

impl FileState {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_read(&mut self, path: &Path, digest: String, bytes: u64) {
        self.records
            .insert(path_key(path), FileReadRecord { digest, bytes });
    }

    pub fn check_write(
        &self,
        path: &Path,
        current_digest: Option<&str>,
    ) -> Result<(), FileStateError> {
        if !path.exists() {
            return Ok(());
        }
        let Some(record) = self.records.get(&path_key(path)) else {
            return Err(FileStateError::NotRead);
        };
        if current_digest != Some(record.digest.as_str()) {
            return Err(FileStateError::Stale);
        }
        Ok(())
    }

    pub fn mark_written(&mut self, path: &Path, digest: String, bytes: u64) {
        self.record_read(path, digest, bytes);
    }

    #[must_use]
    pub fn is_read(&self, path: &Path) -> bool {
        self.records.contains_key(&path_key(path))
    }
}

/// Computes the stable content digest used by read-before-write staleness checks.
pub fn digest_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Streams a file into a SHA-256 digest without retaining its contents.
pub fn digest_file(path: &Path) -> std::io::Result<(String, u64)> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    let mut bytes = 0u64;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        bytes = bytes.saturating_add(read as u64);
    }
    Ok((
        hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
        bytes,
    ))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum FileStateError {
    #[error("file has not been read yet; read it before writing")]
    NotRead,
    #[error("file changed since it was read; read it again before writing")]
    Stale,
}

pub type SharedFileState = Arc<Mutex<FileState>>;

fn path_key(path: &Path) -> String {
    path.canonicalize()
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .to_string()
}
