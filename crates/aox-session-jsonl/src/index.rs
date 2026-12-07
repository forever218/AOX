//! Best-effort session index for list and header reads.
//!
//! Entries are keyed by file length and modification time. A missing or
//! malformed index only costs a rescan; it is never the source of truth.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use aox_session::{SessionHeader, SessionSummary};
use aox_types::SessionId;
use serde::{Deserialize, Serialize};

pub(crate) const INDEX_FILE: &str = "session-index.json";
const INDEX_LOCK_FILE: &str = "session-index.lock";
const INDEX_VERSION: u32 = 2;
static NEXT_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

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
    #[serde(default)]
    has_error: Option<bool>,
    #[serde(default)]
    tools: Option<Vec<String>>,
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
    future_version_seen: bool,
    #[serde(skip)]
    root: PathBuf,
}

struct IndexLockGuard {
    file: File,
}

impl Drop for IndexLockGuard {
    fn drop(&mut self) {
        let _ = fs2::FileExt::unlock(&self.file);
    }
}

fn acquire_shared_lock(root: &Path) -> Option<IndexLockGuard> {
    let lock_path = root.join(INDEX_LOCK_FILE);
    let file = File::open(&lock_path).ok()?;
    fs2::FileExt::lock_shared(&file).ok()?;
    Some(IndexLockGuard { file })
}

fn acquire_exclusive_lock(root: &Path) -> Option<IndexLockGuard> {
    let lock_path = root.join(INDEX_LOCK_FILE);
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .ok()?;
    fs2::FileExt::lock_exclusive(&file).ok()?;
    Some(IndexLockGuard { file })
}

impl SessionIndex {
    pub(crate) fn load(root: &Path) -> Self {
        let mut future_version_seen = false;
        let mut index = if root.exists() {
            let _lock = acquire_shared_lock(root);
            let path = root.join(INDEX_FILE);
            match std::fs::read_to_string(path).ok() {
                Some(text) => {
                    let parsed_version = serde_json::from_str::<serde_json::Value>(&text)
                        .ok()
                        .and_then(|value| value.get("version").and_then(serde_json::Value::as_u64))
                        .and_then(|version| u32::try_from(version).ok());
                    if parsed_version.is_some_and(|version| version > INDEX_VERSION) {
                        future_version_seen = true;
                        Self::default()
                    } else {
                        serde_json::from_str::<Self>(&text)
                            .ok()
                            .filter(|index| index.version == INDEX_VERSION)
                            .unwrap_or_default()
                    }
                }
                None => Self::default(),
            }
        } else {
            Self::default()
        };
        index.version = INDEX_VERSION;
        index.root = root.to_path_buf();
        index.dirty = false;
        index.future_version_seen = future_version_seen;
        index
    }

    pub(crate) fn save(&self) {
        if !self.dirty || self.future_version_seen {
            return;
        }
        let Ok(data) = serde_json::to_vec(self) else {
            return;
        };
        let Some(_lock) = acquire_exclusive_lock(&self.root) else {
            return;
        };
        let path = self.root.join(INDEX_FILE);
        let seq = NEXT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let temporary = self
            .root
            .join(format!(".{INDEX_FILE}.{}.{seq}.tmp", std::process::id()));
        let write_result = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&temporary)
            .and_then(|mut file| {
                file.write_all(&data)?;
                file.sync_all()
            });
        if write_result.is_err() {
            let _ = std::fs::remove_file(&temporary);
            return;
        }
        if std::fs::rename(&temporary, &path).is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
    }

    pub(crate) fn header(&self, dir: &Path, id: SessionId) -> Option<SessionHeader> {
        if dir.join("deleting").exists() {
            return None;
        }
        let entry = self.sessions.get(&id.to_string())?;
        if entry.header.format != "aox-session"
            || entry.header.version > aox_session::CURRENT_FORMAT_VERSION
            || entry.header.id != id
        {
            return None;
        }
        let stamp = stamp(&dir.join("header.json"))?;
        (stamp == entry.header_stamp).then(|| entry.header.clone())
    }

    pub(crate) fn summary(&self, dir: &Path, header: &SessionHeader) -> Option<SessionSummary> {
        if dir.join("deleting").exists()
            || header.format != "aox-session"
            || header.version > aox_session::CURRENT_FORMAT_VERSION
        {
            return None;
        }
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

    pub(crate) fn query_hints(
        &self,
        dir: &Path,
        summary: &SessionSummary,
    ) -> Option<(Option<bool>, Option<&[String]>)> {
        let entry = self.sessions.get(&summary.id.to_string())?;
        if entry.events_file != events_name(dir, summary.format_version) {
            return None;
        }
        let events_stamp = stamp(&dir.join(&entry.events_file));
        if events_stamp != entry.events_stamp {
            return None;
        }
        Some((entry.has_error, entry.tools.as_deref()))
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
            has_error: None,
            tools: None,
        };
        self.sessions.insert(header.id.to_string(), entry);
        self.dirty = true;
    }

    pub(crate) fn record(
        &mut self,
        dir: &Path,
        header: &SessionHeader,
        summary: &SessionSummary,
        has_error: bool,
        tools: Vec<String>,
    ) {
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
                has_error: Some(has_error),
                tools: Some(tools),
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

    #[test]
    fn concurrent_saves_and_loads_never_corrupt_or_leave_temp_files() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().to_path_buf();
        let threads = (0..6)
            .map(|idx| {
                let root = root.clone();
                std::thread::spawn(move || {
                    for iter in 0..8 {
                        let mut index = SessionIndex::load(&root);
                        let header = SessionHeader::new(format!("E:/work/{idx}/{iter}"));
                        let summary = SessionSummary {
                            id: header.id,
                            created_at: 1,
                            updated_at: 2,
                            cwd: header.cwd.clone(),
                            parent: None,
                            title: None,
                            message_count: 1,
                            bytes: 10,
                            origin: aox_session::SessionOrigin::User,
                            format_version: aox_session::CURRENT_FORMAT_VERSION,
                            delegation_depth: 0,
                            interpretable: true,
                            model: None,
                            archived: false,
                            pinned: false,
                        };
                        let dir = root.join(header.id.to_string());
                        std::fs::create_dir_all(&dir).unwrap();
                        std::fs::write(dir.join("header.json"), b"{}").unwrap();
                        index.record(&dir, &header, &summary, false, vec!["read_file".into()]);
                        index.save();
                    }
                })
            })
            .collect::<Vec<_>>();
        for handle in threads {
            handle.join().unwrap();
        }
        let loaded = SessionIndex::load(&root);
        assert!(!loaded.sessions.is_empty());
        let stray_tmps = std::fs::read_dir(&root)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| name.ends_with(".tmp"))
            })
            .count();
        assert_eq!(stray_tmps, 0);
    }
}
