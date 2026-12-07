use std::collections::{BTreeMap, VecDeque};
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};

pub const MAX_FILE_STATE_ENTRIES: usize = 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileReadRecord {
    pub digest: String,
    pub bytes: u64,
    pub full_read: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReadWindowRecord {
    pub digest: String,
    pub bytes: u64,
    pub offset: usize,
    pub limit: usize,
}

#[derive(Clone, Debug, Default)]
pub struct FileState {
    records: BTreeMap<String, FileReadRecord>,
    read_windows: BTreeMap<String, ReadWindowRecord>,
    covered_ranges: BTreeMap<String, (String, Vec<(usize, usize)>)>,
    order: VecDeque<String>,
}

impl FileState {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.records.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    fn touch_key(&mut self, key: &str) {
        if let Some(pos) = self.order.iter().position(|existing| existing == key) {
            self.order.remove(pos);
        }
        self.order.push_back(key.to_string());
    }

    fn evict_if_needed(&mut self, incoming_key: &str) {
        if self.records.contains_key(incoming_key) {
            return;
        }
        while self.records.len() >= MAX_FILE_STATE_ENTRIES {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.records.remove(&oldest);
            self.read_windows.remove(&oldest);
            self.covered_ranges.remove(&oldest);
        }
    }

    pub fn record_read(&mut self, path: &Path, digest: String, bytes: u64) {
        let key = path_key(path);
        self.evict_if_needed(&key);
        self.touch_key(&key);
        self.covered_ranges.remove(&key);
        self.records.insert(
            key,
            FileReadRecord {
                digest,
                bytes,
                full_read: true,
            },
        );
    }

    pub fn record_read_window(
        &mut self,
        path: &Path,
        digest: String,
        bytes: u64,
        offset: usize,
        limit: usize,
    ) {
        self.record_read_window_state(path, digest, bytes, offset, limit, false);
    }

    pub fn record_read_window_state(
        &mut self,
        path: &Path,
        digest: String,
        bytes: u64,
        offset: usize,
        limit: usize,
        full_read: bool,
    ) {
        self.record_read_coverage(path, digest, bytes, offset, limit, None, 0, full_read);
    }

    /// Records a bounded read window and accumulates covered 1-based line
    /// intervals for the current digest so multi-window reads spanning the
    /// entire file satisfy [`Self::check_write`].
    #[allow(clippy::too_many_arguments)]
    pub fn record_read_coverage(
        &mut self,
        path: &Path,
        digest: String,
        bytes: u64,
        offset: usize,
        limit: usize,
        covered: Option<(usize, usize)>,
        total_lines: usize,
        full_read: bool,
    ) {
        let key = path_key(path);
        self.evict_if_needed(&key);
        self.touch_key(&key);
        let preserve_full = self
            .records
            .get(&key)
            .is_some_and(|existing| existing.full_read && existing.digest == digest);
        let mut combined_full = full_read || preserve_full;
        if let Some((start, end)) = covered.filter(|(s, e)| *s >= 1 && *e >= *s) {
            let entry = self
                .covered_ranges
                .entry(key.clone())
                .or_insert_with(|| (digest.clone(), Vec::new()));
            if entry.0 != digest {
                entry.0 = digest.clone();
                entry.1.clear();
            }
            merge_interval(&mut entry.1, (start, end));
            if total_lines > 0 && entry.1.as_slice() == [(1, total_lines)] {
                combined_full = true;
            }
        } else if self
            .covered_ranges
            .get(&key)
            .is_some_and(|(recorded_digest, _)| recorded_digest != &digest)
        {
            self.covered_ranges.remove(&key);
        }
        self.records.insert(
            key.clone(),
            FileReadRecord {
                digest: digest.clone(),
                bytes,
                full_read: combined_full,
            },
        );
        self.read_windows.insert(
            key,
            ReadWindowRecord {
                digest,
                bytes,
                offset,
                limit,
            },
        );
    }

    #[must_use]
    pub fn is_unchanged_read(
        &self,
        path: &Path,
        current_digest: &str,
        offset: usize,
        limit: usize,
    ) -> bool {
        self.read_windows
            .get(&path_key(path))
            .is_some_and(|window| {
                window.digest == current_digest && window.offset == offset && window.limit == limit
            })
    }

    /// Invalidates surfaced read dedup entries after compaction so re-reading
    /// returns full contents while write staleness digests remain intact.
    pub fn invalidate_surfaced_reads(&mut self) {
        self.read_windows.clear();
    }

    pub fn check_write(
        &self,
        path: &Path,
        current_digest: Option<&str>,
    ) -> Result<(), FileStateError> {
        self.check_access(path, current_digest, true)
    }

    pub fn check_edit(
        &self,
        path: &Path,
        current_digest: Option<&str>,
    ) -> Result<(), FileStateError> {
        self.check_access(path, current_digest, false)
    }

    fn check_access(
        &self,
        path: &Path,
        current_digest: Option<&str>,
        require_full_read: bool,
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
        if require_full_read && !record.full_read {
            return Err(FileStateError::PartialRead);
        }
        Ok(())
    }

    pub fn mark_written(&mut self, path: &Path, digest: String, bytes: u64) {
        self.read_windows.remove(&path_key(path));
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
    #[error("only a partial window of the file was read; read the full file before overwriting")]
    PartialRead,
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

fn merge_interval(intervals: &mut Vec<(usize, usize)>, new_range: (usize, usize)) {
    intervals.push(new_range);
    intervals.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(intervals.len());
    for (start, end) in intervals.drain(..) {
        if let Some((_, prev_end)) = merged.last_mut() {
            if start <= prev_end.saturating_add(1) {
                *prev_end = (*prev_end).max(end);
                continue;
            }
        }
        merged.push((start, end));
    }
    *intervals = merged;
}
