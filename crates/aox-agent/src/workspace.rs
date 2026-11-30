//! Per-turn changed-file summaries. Each `write_file` or `edit_file` target is
//! captured once before its first mutation; at turn end the captured side is
//! compared with the final content and the summary is appended as a
//! client-only event.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use aox_types::{
    display_path, TurnId, WorkspaceChangedFile, WorkspaceChangesSummary,
    MAX_WORKSPACE_CAPTURE_BYTES, MAX_WORKSPACE_CHANGED_FILES, WORKSPACE_BINARY_PROBE_BYTES,
};
use similar::{ChangeTag, TextDiff};

/// Line comparisons degrade to a bounded approximation after this long.
const DIFF_TIMEOUT: Duration = Duration::from_millis(100);

#[derive(Clone, Debug, Eq, PartialEq)]
enum Side {
    Absent,
    File(Vec<u8>),
    Oversized,
}

#[derive(Default)]
struct State {
    turn: Option<TurnId>,
    cwd: PathBuf,
    captures: BTreeMap<PathBuf, Side>,
}

/// Captures file-tool targets for the open turn. Only top-level sessions open
/// turns here; a child session's edits are not summarized as the parent's.
#[derive(Default)]
pub(crate) struct WorkspaceRecorder {
    state: Mutex<State>,
}

impl WorkspaceRecorder {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Opens a turn with fresh captures. `turn` is `None` for sessions that do
    /// not record, which also discards any previous captures.
    pub(crate) fn start(&self, turn: Option<TurnId>, cwd: &str) {
        let mut state = self.lock();
        state.turn = turn;
        state.cwd = Path::new(cwd)
            .canonicalize()
            .unwrap_or_else(|_| PathBuf::from(cwd));
        state.captures.clear();
    }

    /// Captures the target before a file tool mutates it. The first capture of
    /// a path wins, so later edits in the same turn still compare against the
    /// turn-start content.
    pub(crate) fn capture(&self, cwd: &Path, path: &str) {
        let mut state = self.lock();
        if state.turn.is_none() {
            return;
        }
        let path = Path::new(path);
        let target = if path.is_absolute() {
            path.to_path_buf()
        } else {
            cwd.join(path)
        };
        let target = canonical_target(&target);
        if state.captures.contains_key(&target) {
            return;
        }
        if let Some(side) = read_side(&target) {
            state.captures.insert(target, side);
        }
    }

    /// Closes the turn and summarizes its changed files. Returns `None` when
    /// no file changed or when no turn is open.
    pub(crate) fn finish(&self) -> Option<WorkspaceChangesSummary> {
        let mut state = self.lock();
        let turn = state.turn.take()?;
        let cwd = std::mem::take(&mut state.cwd);
        let captures = std::mem::take(&mut state.captures);
        drop(state);
        let temp = std::env::temp_dir();
        let temp = temp.canonicalize().unwrap_or(temp);
        let mut listed = Vec::new();
        for (path, before) in captures {
            if path.starts_with(&temp) && !path.starts_with(&cwd) {
                continue;
            }
            let Some(after) = read_side(&path) else {
                continue;
            };
            if before == after {
                continue;
            }
            listed.push(changed_file(&cwd, &path, &before, &after));
        }
        if listed.is_empty() {
            return None;
        }
        listed.sort_by(|left, right| left.display.cmp(&right.display));
        let total = listed.len();
        let added = listed.iter().map(|file| file.added).sum();
        let deleted = listed.iter().map(|file| file.deleted).sum();
        listed.truncate(MAX_WORKSPACE_CHANGED_FILES);
        Some(WorkspaceChangesSummary {
            turn,
            cwd: display_path(&cwd),
            files: listed,
            total,
            added,
            deleted,
        })
    }
}

fn changed_file(cwd: &Path, path: &Path, before: &Side, after: &Side) -> WorkspaceChangedFile {
    let (display, durable) = match path.strip_prefix(cwd) {
        Ok(relative) => {
            let text = slash(relative);
            (text.clone(), text)
        }
        Err(_) => {
            let text = slash(path);
            (text.clone(), text)
        }
    };
    if matches!(before, Side::Oversized) || matches!(after, Side::Oversized) {
        return WorkspaceChangedFile {
            path: durable,
            display,
            added: 0,
            deleted: 0,
            binary: false,
            oversized: true,
        };
    }
    if is_binary(before) || is_binary(after) {
        return WorkspaceChangedFile {
            path: durable,
            display,
            added: 0,
            deleted: 0,
            binary: true,
            oversized: false,
        };
    }
    let (added, deleted) = line_counts(before, after);
    WorkspaceChangedFile {
        path: durable,
        display,
        added,
        deleted,
        binary: false,
        oversized: false,
    }
}

fn is_binary(side: &Side) -> bool {
    match side {
        Side::File(bytes) => bytes
            .iter()
            .take(WORKSPACE_BINARY_PROBE_BYTES)
            .any(|byte| *byte == 0),
        Side::Absent | Side::Oversized => false,
    }
}

fn line_counts(before: &Side, after: &Side) -> (u64, u64) {
    let old = text(before);
    let new = text(after);
    let diff = TextDiff::configure()
        .timeout(DIFF_TIMEOUT)
        .diff_lines(old.as_ref(), new.as_ref());
    let mut added = 0u64;
    let mut deleted = 0u64;
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => added += 1,
            ChangeTag::Delete => deleted += 1,
            ChangeTag::Equal => {}
        }
    }
    (added, deleted)
}

fn text(side: &Side) -> std::borrow::Cow<'_, str> {
    match side {
        Side::File(bytes) => String::from_utf8_lossy(bytes),
        Side::Absent | Side::Oversized => std::borrow::Cow::Borrowed(""),
    }
}

fn read_side(path: &Path) -> Option<Side> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return None,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(Side::Absent),
        Err(_) => return None,
    }
    let file = File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_WORKSPACE_CAPTURE_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_WORKSPACE_CAPTURE_BYTES {
        Some(Side::Oversized)
    } else {
        Some(Side::File(bytes))
    }
}

fn canonical_target(path: &Path) -> PathBuf {
    if let Ok(canonical) = path.canonicalize() {
        return canonical;
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        if let Ok(parent) = parent.canonicalize() {
            return parent.join(name);
        }
    }
    path.to_path_buf()
}

fn slash(path: &Path) -> String {
    display_path(path).replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, content: &str) {
        fs::write(path, content).unwrap();
    }

    #[test]
    fn the_first_capture_of_a_turn_is_compared_with_the_final_content() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("notes.txt");
        write(&path, "one\ntwo\n");
        let recorder = WorkspaceRecorder::default();
        recorder.start(Some(TurnId::new(1)), &temp.path().to_string_lossy());
        recorder.capture(temp.path(), "notes.txt");
        write(&path, "one\nthree\nfour\n");
        recorder.capture(temp.path(), "notes.txt");
        let summary = recorder.finish().unwrap();
        assert_eq!(summary.turn, TurnId::new(1));
        assert_eq!(summary.total, 1);
        assert_eq!(summary.added, 2);
        assert_eq!(summary.deleted, 1);
        assert_eq!(summary.files[0].path, "notes.txt");
        assert_eq!(summary.files[0].display, "notes.txt");
        assert!(!summary.files[0].binary && !summary.files[0].oversized);
    }

    #[test]
    fn an_unchanged_or_uncaptured_turn_records_nothing() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("notes.txt");
        write(&path, "same\n");
        let recorder = WorkspaceRecorder::default();
        recorder.start(Some(TurnId::new(1)), &temp.path().to_string_lossy());
        recorder.capture(temp.path(), "notes.txt");
        assert!(recorder.finish().is_none());

        recorder.start(Some(TurnId::new(2)), &temp.path().to_string_lossy());
        write(&path, "changed\n");
        assert!(recorder.finish().is_none());
    }

    #[test]
    fn a_binary_side_is_listed_without_line_counts() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("image.bin");
        fs::write(&path, b"\0one").unwrap();
        let recorder = WorkspaceRecorder::default();
        recorder.start(Some(TurnId::new(1)), &temp.path().to_string_lossy());
        recorder.capture(temp.path(), "image.bin");
        fs::write(&path, b"\0two").unwrap();
        let summary = recorder.finish().unwrap();
        assert!(summary.files[0].binary);
        assert_eq!((summary.added, summary.deleted), (0, 0));
    }

    #[test]
    fn a_file_outside_the_working_directory_keeps_an_absolute_display() {
        let cwd = if cfg!(windows) {
            PathBuf::from("E:/work")
        } else {
            PathBuf::from("/work")
        };
        let path = cwd.parent().unwrap().join("other").join("outside.txt");
        let file = changed_file(&cwd, &path, &Side::Absent, &Side::File(b"one\n".to_vec()));
        assert_eq!(file.path, slash(&path));
        assert_eq!(file.path, file.display);
        assert!(Path::new(&file.path).is_absolute());
        assert_eq!((file.added, file.deleted), (1, 0));
    }

    #[test]
    fn a_new_turn_discards_previous_captures() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("notes.txt");
        write(&path, "one\n");
        let recorder = WorkspaceRecorder::default();
        recorder.start(Some(TurnId::new(1)), &temp.path().to_string_lossy());
        recorder.capture(temp.path(), "notes.txt");
        recorder.start(Some(TurnId::new(2)), &temp.path().to_string_lossy());
        write(&path, "two\n");
        assert!(recorder.finish().is_none());
    }

    #[test]
    fn a_child_session_does_not_record() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("notes.txt");
        write(&path, "one\n");
        let recorder = WorkspaceRecorder::default();
        recorder.start(None, &temp.path().to_string_lossy());
        recorder.capture(temp.path(), "notes.txt");
        write(&path, "two\n");
        assert!(recorder.finish().is_none());
    }
}
