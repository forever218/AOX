//! Session-scoped file snapshots for `/rewind`. Snapshots are sidecar blobs;
//! the session log remains the source of truth for conversation state.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use aox_tools::{FileHistorySink, FileSnapshot};
use aox_types::TurnId;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize)]
struct FileRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    turn: Option<TurnId>,
    path: String,
    /// Blob digest of the bytes before the write; `None` means the file did
    /// not exist unless `before_unavailable` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    before: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    before_unavailable: bool,
    /// Digest of the bytes the tool wrote; absent on the pre-write record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    after: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, Eq, PartialEq)]
enum BeforeState {
    Pending,
    Absent,
    Stored(String),
    Unavailable,
}

#[derive(Debug)]
struct PathPlan {
    after: Option<String>,
    before: BeforeState,
}

#[derive(Debug)]
pub struct SessionFileHistory {
    root: PathBuf,
    workspace: PathBuf,
    lock: Mutex<()>,
}

impl SessionFileHistory {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>, workspace: impl Into<PathBuf>) -> Self {
        // Tool paths arrive canonicalized, so the containment check must use
        // the same form (including a Windows \\?\ prefix).
        let workspace = workspace.into();
        let workspace = workspace.canonicalize().unwrap_or(workspace);
        Self {
            root: root.into(),
            workspace,
            lock: Mutex::new(()),
        }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Restores every snapshotted file from the latest recorded turn. Returns
    /// the number of restored/deleted files.
    pub fn rewind_last_turn(&self) -> Result<usize, String> {
        self.rewind(None)
    }

    /// Restores files changed by `turn`. The caller passes the session's
    /// latest completed turn so a turn that changed nothing does not silently
    /// rewind an older one.
    pub fn rewind_turn(&self, turn: TurnId) -> Result<usize, String> {
        self.rewind(Some(turn))
    }

    fn rewind(&self, turn: Option<TurnId>) -> Result<usize, String> {
        let _guard = self.lock.lock().map_err(|error| error.to_string())?;
        let records = self.read_records()?;
        let selected = select_turn(&records, turn)?;
        let plans = plan_turn(&selected);
        let mut restores = Vec::new();
        for (path, plan) in &plans {
            if plan.before == BeforeState::Pending && plan.after.is_none() {
                continue;
            }
            let path = PathBuf::from(path);
            if !normalized(&path).starts_with(normalized(&self.workspace)) {
                return Err(format!(
                    "refusing to rewind a path outside the workspace: {}",
                    path.display()
                ));
            }
            if let Some(after) = &plan.after {
                let current = fs::read(&path).map_err(|_| {
                    format!(
                        "{} changed outside AOX since the checkpoint",
                        path.display()
                    )
                })?;
                if aox_tools::digest_bytes(&current) != *after {
                    return Err(format!(
                        "{} changed outside AOX since the checkpoint",
                        path.display()
                    ));
                }
            }
            match &plan.before {
                BeforeState::Stored(digest) => {
                    let bytes = fs::read(self.root.join("blobs").join(digest))
                        .map_err(|error| format!("{}: {error}", path.display()))?;
                    restores.push((path, Some(bytes)));
                }
                BeforeState::Absent => restores.push((path, None)),
                BeforeState::Unavailable | BeforeState::Pending => {
                    return Err(format!(
                        "{} has no pre-edit snapshot; refusing to rewind it",
                        path.display()
                    ));
                }
            }
        }
        for (path, bytes) in &restores {
            match bytes {
                Some(bytes) => atomic_write(path, bytes)
                    .map_err(|error| format!("{}: {error}", path.display()))?,
                None => match fs::remove_file(path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(format!("{}: {error}", path.display())),
                },
            }
        }
        Ok(restores.len())
    }

    fn read_records(&self) -> Result<Vec<FileRecord>, String> {
        let path = self.root.join("history.jsonl");
        let file = match fs::File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.to_string()),
        };
        let mut records = Vec::new();
        for line in BufReader::new(file).lines() {
            let line = line.map_err(|error| error.to_string())?;
            if line.trim().is_empty() {
                continue;
            }
            records.push(serde_json::from_str(&line).map_err(|error| error.to_string())?);
        }
        Ok(records)
    }
}

fn select_turn(records: &[FileRecord], turn: Option<TurnId>) -> Result<Vec<&FileRecord>, String> {
    match turn {
        Some(turn) => {
            let selected = records
                .iter()
                .rev()
                .take_while(|record| record.turn == Some(turn))
                .collect::<Vec<_>>();
            if selected.is_empty() {
                return Err("the latest turn did not change any files".to_string());
            }
            Ok(selected)
        }
        None => {
            let mut suffix = records
                .iter()
                .rev()
                .skip_while(|record| record.turn.is_none());
            let Some(first) = suffix.next() else {
                return Err("no file history turn is recorded".to_string());
            };
            let turn = first.turn;
            Ok(std::iter::once(first)
                .chain(suffix.take_while(|record| record.turn == turn))
                .collect())
        }
    }
}

fn plan_turn(selected: &[&FileRecord]) -> BTreeMap<String, PathPlan> {
    let mut plans = BTreeMap::<String, PathPlan>::new();
    // Newest first: the first after digest is what the file should contain now.
    for record in selected {
        let plan = plans
            .entry(record.path.clone())
            .or_insert_with(|| PathPlan {
                after: None,
                before: BeforeState::Pending,
            });
        if plan.after.is_none() {
            plan.after.clone_from(&record.after);
        }
        if record.before_unavailable {
            plan.before = BeforeState::Unavailable;
        }
    }
    // Oldest first: the first pre-write record is the image to restore.
    for record in selected.iter().rev() {
        if record.after.is_some() {
            continue;
        }
        let plan = plans
            .get_mut(&record.path)
            .expect("the planning pass inserted every selected path");
        if plan.before != BeforeState::Pending {
            continue;
        }
        plan.before = match &record.before {
            Some(digest) => BeforeState::Stored(digest.clone()),
            None => BeforeState::Absent,
        };
    }
    plans
}

impl SessionFileHistory {
    fn store_blob(&self, bytes: &[u8]) -> Result<String, String> {
        let digest = aox_tools::digest_bytes(bytes);
        let directory = self.root.join("blobs");
        fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
        let blob = directory.join(&digest);
        if !blob.exists() {
            atomic_write(&blob, bytes).map_err(|error| error.to_string())?;
        }
        Ok(digest)
    }

    fn append(&self, record: &FileRecord) {
        let Ok(line) = serde_json::to_string(record) else {
            return;
        };
        let _ = fs::create_dir_all(&self.root);
        let Ok(mut file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.root.join("history.jsonl"))
        else {
            return;
        };
        let _ = writeln!(file, "{line}");
    }
}

impl FileHistorySink for SessionFileHistory {
    fn record(&self, turn: Option<TurnId>, path: &Path, before: FileSnapshot<'_>) {
        let Ok(_guard) = self.lock.lock() else {
            return;
        };
        let (digest, unavailable) = match before {
            FileSnapshot::Absent => (None, false),
            FileSnapshot::Bytes(bytes) => match self.store_blob(bytes) {
                Ok(digest) => (Some(digest), false),
                Err(_) => (None, true),
            },
            FileSnapshot::Unavailable => (None, true),
        };
        self.append(&FileRecord {
            turn,
            path: path.display().to_string(),
            before: digest,
            before_unavailable: unavailable,
            after: None,
        });
    }

    fn record_after(&self, turn: Option<TurnId>, path: &Path, after: Option<&[u8]>) {
        let Ok(_guard) = self.lock.lock() else {
            return;
        };
        let digest = after.map(aox_tools::digest_bytes);
        self.append(&FileRecord {
            turn,
            path: path.display().to_string(),
            before: None,
            before_unavailable: false,
            after: digest,
        });
    }
}

fn normalized(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text))
}

fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension(format!("rewind-{}.tmp", std::process::id()));
    fs::write(&temporary, bytes)?;
    fs::rename(&temporary, path).or_else(|_| {
        fs::write(path, bytes)?;
        let _ = fs::remove_file(&temporary);
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aox_tools::{Tool, ToolContext};
    use aox_tools_builtin::{ReadFileTool, WriteFileTool};
    use serde_json::json;
    use std::sync::Arc;
    use tempfile::TempDir;

    #[tokio::test]
    async fn a_write_tool_edit_is_rewindable() {
        let temp = TempDir::new().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let file = workspace.join("main.rs");
        std::fs::write(&file, "fn old() {}").unwrap();
        let history = Arc::new(SessionFileHistory::new(
            temp.path().join("history"),
            &workspace,
        ));
        let context = ToolContext::new(aox_types::ToolCallId::new("call-1").unwrap(), &workspace)
            .with_workspace(&workspace)
            .with_session_id(aox_types::SessionId::new())
            .with_turn(TurnId::new(1))
            .with_file_history(history.clone());
        ReadFileTool
            .execute(json!({"file_path": "main.rs"}), context.clone())
            .await
            .unwrap();
        WriteFileTool
            .execute(
                json!({"file_path": "main.rs", "content": "fn new() {}"}),
                context,
            )
            .await
            .unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "fn new() {}");
        assert_eq!(history.rewind_last_turn().unwrap(), 1);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "fn old() {}");
    }

    #[test]
    fn rewind_refuses_a_file_changed_after_the_tool_wrote_it() {
        let temp = TempDir::new().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let file = workspace.join("main.rs");
        std::fs::write(&file, "old").unwrap();
        let history = SessionFileHistory::new(temp.path().join("history"), &workspace);
        history.record(Some(TurnId::new(1)), &file, FileSnapshot::Bytes(b"old"));
        std::fs::write(&file, "new").unwrap();
        history.record_after(Some(TurnId::new(1)), &file, Some(b"new"));
        std::fs::write(&file, "external").unwrap();
        let error = history.rewind_last_turn().unwrap_err();
        assert!(error.contains("changed outside AOX"), "{error}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "external");
    }

    #[test]
    fn rewind_restores_the_latest_turn_in_reverse_order() {
        let temp = TempDir::new().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let file = workspace.join("main.rs");
        std::fs::write(&file, "old").unwrap();
        let history = SessionFileHistory::new(temp.path().join("history"), &workspace);
        history.record(Some(TurnId::new(1)), &file, FileSnapshot::Bytes(b"old"));
        std::fs::write(&file, "new").unwrap();
        history.record(Some(TurnId::new(2)), &file, FileSnapshot::Bytes(b"new"));
        std::fs::write(&file, "latest").unwrap();
        assert_eq!(history.rewind_last_turn().unwrap(), 1);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
    }

    #[test]
    fn a_second_write_in_the_same_turn_uses_the_newest_digest() {
        let temp = TempDir::new().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let file = workspace.join("main.rs");
        std::fs::write(&file, "one").unwrap();
        let history = SessionFileHistory::new(temp.path().join("history"), &workspace);
        history.record(Some(TurnId::new(1)), &file, FileSnapshot::Bytes(b"one"));
        std::fs::write(&file, "two").unwrap();
        history.record_after(Some(TurnId::new(1)), &file, Some(b"two"));
        history.record(Some(TurnId::new(1)), &file, FileSnapshot::Bytes(b"two"));
        std::fs::write(&file, "three").unwrap();
        history.record_after(Some(TurnId::new(1)), &file, Some(b"three"));
        assert_eq!(history.rewind_last_turn().unwrap(), 1);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "one");
    }

    #[test]
    fn an_unavailable_before_image_refuses_without_touching_the_file() {
        let temp = TempDir::new().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let file = workspace.join("main.rs");
        std::fs::write(&file, "old").unwrap();
        let history = SessionFileHistory::new(temp.path().join("history"), &workspace);
        history.record(Some(TurnId::new(1)), &file, FileSnapshot::Unavailable);
        std::fs::write(&file, "new").unwrap();
        history.record_after(Some(TurnId::new(1)), &file, Some(b"new"));
        let error = history.rewind_last_turn().unwrap_err();
        assert!(error.contains("no pre-edit snapshot"), "{error}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
    }

    #[test]
    fn a_later_turn_without_file_changes_does_not_rewind_an_older_turn() {
        let temp = TempDir::new().unwrap();
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        let file = workspace.join("main.rs");
        std::fs::write(&file, "old").unwrap();
        let history = SessionFileHistory::new(temp.path().join("history"), &workspace);
        history.record(Some(TurnId::new(1)), &file, FileSnapshot::Bytes(b"old"));
        std::fs::write(&file, "new").unwrap();
        history.record_after(Some(TurnId::new(1)), &file, Some(b"new"));
        let error = history.rewind_turn(TurnId::new(2)).unwrap_err();
        assert!(error.contains("did not change any files"), "{error}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
    }
}
