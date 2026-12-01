//! Best-effort session index for list and header reads.
//!
//! Entries are keyed by file length and modification time. A missing or
//! malformed index only costs a rescan; it is never the source of truth.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use aox_session::{SessionHeader, SessionSummary};
use aox_types::SessionId;
use serde::{Deserialize, Serialize};

pub(crate) const INDEX_FILE: &str = "session-index.json";
const INDEX_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FileStamp {
    len: u64,
    modified_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct IndexEntry {
    header_stamp: FileStamp,
    header: SessionHeader,
    events_file: String,
    events_stamp: Option<FileStamp>,
    summary: Option<SessionSummary>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct SessionIndex {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    sessions: BTreeMap<String, IndexEntry>,
    #[serde(skip)]
    dirty: bool,
    #[serde(skip)]
    root: PathBuf,
}

impl SessionIndex {
    pub(crate) fn load(root: &Path) -> Self {
        let path = root.join(INDEX_FILE);
        let mut index = std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str::<Self>(&text).ok())
            .filter(|index| index.version == INDEX_VERSION)
            .unwrap_or_default();
        index.version = INDEX_VERSION;
        index.root = root.to_path_buf();
        index.dirty = false;
        index
    }

    pub(crate) fn save(&self) {
        if !self.dirty {
            return;
        }
        let Ok(data) = serde_json::to_vec(self) else {
            return;
        };
        let path = self.root.join(INDEX_FILE);
        let temporary = self.root.join(format!(".{INDEX_FILE}.tmp"));
        if std::fs::write(&temporary, data).is_err() {
            return;
        }
        let _ = std::fs::rename(&temporary, path);
    }

    pub(crate) fn header(&self, dir: &Path, id: SessionId) -> Option<SessionHeader> {
        let entry = self.sessions.get(&id.to_string())?;
        let stamp = stamp(&dir.join("header.json"))?;
        (stamp == entry.header_stamp).then(|| entry.header.clone())
    }

    pub(crate) fn summary(&self, dir: &Path, header: &SessionHeader) -> Option<SessionSummary> {
        let entry = self.sessions.get(&header.id.to_string())?;
        let header_stamp = stamp(&dir.join("header.json"))?;
        if header_stamp != entry.header_stamp {
            return None;
        }
        let events_path = dir.join(&entry.events_file);
        let events_stamp = stamp(&events_path);
        if entry.events_file != events_name(dir, header.version)
            || events_stamp != entry.events_stamp
        {
            return None;
        }
        entry.summary.clone()
    }

    pub(crate) fn record_header(&mut self, dir: &Path, header: &SessionHeader) {
        let Some(header_stamp) = stamp(&dir.join("header.json")) else {
            return;
        };
        let events_file = events_name(dir, header.version);
        let events_stamp = stamp(&dir.join(&events_file));
        let entry = IndexEntry {
            header_stamp,
            header: header.clone(),
            events_file,
            events_stamp,
            summary: None,
        };
        self.sessions.insert(header.id.to_string(), entry);
        self.dirty = true;
    }

    pub(crate) fn record(&mut self, dir: &Path, header: &SessionHeader, summary: &SessionSummary) {
        let Some(header_stamp) = stamp(&dir.join("header.json")) else {
            return;
        };
        let events_file = events_name(dir, header.version);
        let events_stamp = stamp(&dir.join(&events_file));
        self.sessions.insert(
            header.id.to_string(),
            IndexEntry {
                header_stamp,
                header: header.clone(),
                events_file,
                events_stamp,
                summary: Some(summary.clone()),
            },
        );
        self.dirty = true;
    }

    pub(crate) fn retain(&mut self, seen: &[SessionId]) {
        let before = self.sessions.len();
        self.sessions
            .retain(|id, _| seen.iter().any(|seen| seen.to_string() == *id));
        self.dirty |= self.sessions.len() != before;
    }
}

fn events_name(_dir: &Path, version: u32) -> String {
    crate::events_filename(version)
}

fn stamp(path: &Path) -> Option<FileStamp> {
    let metadata = std::fs::metadata(path).ok()?;
    let modified = metadata.modified().ok()?;
    let modified_ms = modified.duration_since(UNIX_EPOCH).ok()?.as_millis() as i64;
    Some(FileStamp {
        len: metadata.len(),
        modified_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_change_when_a_file_changes() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("file");
        std::fs::write(&path, b"one").unwrap();
        let first = stamp(&path).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&path, b"two-longer").unwrap();
        let second = stamp(&path).unwrap();
        assert_ne!(first, second);
    }

    #[test]
    fn a_malformed_index_loads_empty() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join(INDEX_FILE), b"not json").unwrap();
        let index = SessionIndex::load(temp.path());
        assert!(index.sessions.is_empty());
    }
}
