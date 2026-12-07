//! Shared task board, dependency graph, and mailbox for cooperating agents.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::ops::{Deref, DerefMut};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use fs2::FileExt;

use aox_tools::{Tool, ToolCapabilities, ToolContext, ToolError, ToolSpec};
use aox_types::{ErrorCode, ToolResult, ToolSchema};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const MAX_TASKS: usize = 256;
pub const MAX_DEPENDENCIES: usize = 32;
pub const MAX_MESSAGES: usize = 256;
pub const MAX_BODY_CHARS: usize = 8_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamTaskStatus {
    Pending,
    InProgress,
    Completed,
}

impl TeamTaskStatus {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TeamTask {
    pub id: String,
    pub subject: String,
    pub description: String,
    pub status: TeamTaskStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(default)]
    pub dependencies: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub write_scopes: Vec<String>,
    /// Compare-and-swap token; every mutation increments it.
    pub version: u64,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamMessageKind {
    #[default]
    Message,
    PermissionRequest,
    PermissionDecision,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TeamMessage {
    pub id: u64,
    pub from: String,
    pub to: String,
    pub body: String,
    pub read: bool,
    #[serde(default)]
    pub kind: TeamMessageKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_reply_to: Option<u64>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct BoardProjection {
    pub version: u64,
    pub tasks: Vec<TeamTask>,
    pub unread: BTreeMap<String, usize>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub write_scope_warnings: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Debug, thiserror::Error, PartialEq, Eq)]
pub enum TeamError {
    #[error("invalid team request: {0}")]
    Invalid(String),
    #[error("team task {0} was not found")]
    NotFound(String),
    #[error("team task {id} changed: expected version {expected}, found {actual}")]
    Version {
        id: String,
        expected: u64,
        actual: u64,
    },
    #[error("team task {0} is not claimable: {1}")]
    Conflict(String, String),
    #[error("team attachment problem: {0}")]
    Overflow(String),
    #[error("team store problem: {0}")]
    Store(String),
}

pub trait TeamObserver: Send + Sync + std::fmt::Debug {
    fn event(&self, action: &str, payload: Value);
}

/// Wakes a local or subagent inbox when a team message is addressed to it.
pub trait MailboxWake: Send + Sync + std::fmt::Debug {
    fn wake(&self, message: &TeamMessage);
}

#[derive(Clone, Debug, Default)]
pub struct TeamHandle {
    inner: Arc<Mutex<Board>>,
    path: Option<Arc<PathBuf>>,
    store_error: Arc<Mutex<Option<String>>>,
    observer: Arc<Mutex<Option<Arc<dyn TeamObserver>>>>,
    wakes: Arc<Mutex<BTreeMap<String, Arc<dyn MailboxWake>>>>,
    leads: Arc<Mutex<BTreeSet<String>>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Board {
    #[serde(default)]
    tasks: BTreeMap<String, TeamTask>,
    #[serde(default)]
    messages: Vec<TeamMessage>,
    #[serde(default)]
    next_message: u64,
    #[serde(default)]
    version: u64,
    #[serde(default)]
    journal_seq: u64,
    #[serde(skip)]
    pending_events: Vec<BoardJournalRecord>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct BoardJournalRecord {
    seq: u64,
    event: BoardEvent,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
enum BoardEvent {
    TaskAdded {
        task: TeamTask,
    },
    DependenciesUpdated {
        id: String,
        dependencies: Vec<String>,
        version: u64,
    },
    TaskClaimed {
        id: String,
        owner: String,
        version: u64,
    },
    TaskReassigned {
        id: String,
        owner: Option<String>,
        status: TeamTaskStatus,
        version: u64,
    },
    TaskEdited {
        id: String,
        subject: Option<String>,
        description: Option<String>,
        write_scopes: Option<Vec<String>>,
        version: u64,
    },
    TaskCompleted {
        id: String,
        version: u64,
    },
    TaskReleased {
        id: String,
        version: u64,
    },
    TaskReopened {
        id: String,
        version: u64,
    },
    TaskDeleted {
        id: String,
    },
    MessageSent {
        message: TeamMessage,
    },
    MessageRead {
        id: u64,
    },
}

enum BoardAccess<'a> {
    Memory(std::sync::MutexGuard<'a, Board>),
    Durable {
        board: Board,
        path: PathBuf,
        _lock: File,
    },
}

impl Deref for BoardAccess<'_> {
    type Target = Board;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Memory(board) => board,
            Self::Durable { board, .. } => board,
        }
    }
}

impl DerefMut for BoardAccess<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match self {
            Self::Memory(board) => board,
            Self::Durable { board, .. } => board,
        }
    }
}

impl BoardAccess<'_> {
    fn commit(self) -> Result<(), TeamError> {
        match self {
            Self::Memory(_) => Ok(()),
            Self::Durable {
                mut board,
                path,
                _lock,
            } => {
                if board.pending_events.is_empty() {
                    return Ok(());
                }
                save_board(&path, &mut board)
            }
        }
    }
}

impl TeamHandle {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Opens a durable board backed by `path`. Every operation takes an
    /// exclusive file lock, reloads the board, and writes it back, so two
    /// processes and resumed sessions share one board.
    #[must_use]
    pub fn open(path: impl Into<PathBuf>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Board::default())),
            path: Some(Arc::new(path.into())),
            store_error: Arc::new(Mutex::new(None)),
            observer: Arc::new(Mutex::new(None)),
            wakes: Arc::new(Mutex::new(BTreeMap::new())),
            leads: Arc::new(Mutex::new(BTreeSet::new())),
        }
    }

    pub fn register_lead(&self, owner: &str) {
        self.leads
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(owner.to_string());
    }

    pub fn unregister_lead(&self, owner: &str) {
        self.leads
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(owner);
    }

    fn is_lead(&self, caller: &str) -> bool {
        caller == "parent"
            || caller == "coordinator"
            || self
                .leads
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .contains(caller)
    }

    pub fn set_observer(&self, observer: Arc<dyn TeamObserver>) {
        *self
            .observer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(observer);
    }

    pub fn register_wake(&self, owner: &str, wake: Arc<dyn MailboxWake>) {
        self.wakes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(owner.to_string(), wake);
    }

    pub fn unregister_wake(&self, owner: &str) {
        self.wakes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(owner);
    }

    fn wake_target(&self, message: &TeamMessage) {
        let handler = self
            .wakes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&message.to)
            .cloned();
        if let Some(handler) = handler {
            handler.wake(message);
        }
    }

    /// Replays a durable team journal from empty state into a projection.
    pub fn replay_journal(path: &Path) -> Result<BoardProjection, TeamError> {
        let journal = journal_path(path);
        let mut board = Board::default();
        replay_journal_file(&journal, &mut board)?;
        Ok(project_board(&board))
    }

    fn notify(&self, action: &str, payload: Value) {
        if let Ok(observer) = self.observer.lock() {
            if let Some(observer) = observer.as_ref() {
                observer.event(action, payload);
            }
        }
    }

    /// Consumes the last background save error, if any.
    pub fn take_store_error(&self) -> Option<String> {
        self.store_error
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }

    pub fn add(
        &self,
        id: &str,
        subject: &str,
        description: &str,
        dependencies: &[String],
    ) -> Result<TeamTask, TeamError> {
        self.add_with_scopes(id, subject, description, dependencies, &[])
    }

    pub fn add_with_scopes(
        &self,
        id: &str,
        subject: &str,
        description: &str,
        dependencies: &[String],
        write_scopes: &[String],
    ) -> Result<TeamTask, TeamError> {
        self.add_internal(Some(id), subject, description, dependencies, write_scopes)
    }

    pub fn add_auto_id(
        &self,
        subject: &str,
        description: &str,
        dependencies: &[String],
        write_scopes: &[String],
    ) -> Result<TeamTask, TeamError> {
        self.add_internal(None, subject, description, dependencies, write_scopes)
    }

    fn add_internal(
        &self,
        explicit_id: Option<&str>,
        subject: &str,
        description: &str,
        dependencies: &[String],
        write_scopes: &[String],
    ) -> Result<TeamTask, TeamError> {
        if let Some(id) = explicit_id {
            validate_task_id(id)?;
        }
        validate_text(subject, 200, "subject")?;
        if description.chars().count() > 2_000 {
            return Err(TeamError::Invalid(
                "description must be at most 2000 characters".to_string(),
            ));
        }
        let write_scopes = normalize_write_scopes(write_scopes)?;
        let mut board = self.lock()?;
        let id = match explicit_id {
            Some(id) => id.to_string(),
            None => generate_task_id(&board),
        };
        if board.tasks.contains_key(&id) {
            return Err(TeamError::Conflict(id, "task already exists".to_string()));
        }
        if board.tasks.len() >= MAX_TASKS {
            return Err(TeamError::Overflow("too many tasks".to_string()));
        }
        let dependencies = validate_dependencies(&board, &id, dependencies)?;
        let task = TeamTask {
            id: id.clone(),
            subject: subject.to_string(),
            description: description.to_string(),
            status: TeamTaskStatus::Pending,
            owner: None,
            dependencies,
            write_scopes,
            version: 1,
        };
        record_event(&mut board, BoardEvent::TaskAdded { task: task.clone() })?;
        board.commit()?;
        self.notify(
            "task_added",
            serde_json::json!({"task_id": id, "version": task.version}),
        );
        Ok(task)
    }

    pub fn set_dependencies(
        &self,
        id: &str,
        dependencies: &[String],
        expected_version: u64,
    ) -> Result<TeamTask, TeamError> {
        let mut board = self.lock()?;
        let task = board
            .tasks
            .get(id)
            .ok_or_else(|| TeamError::NotFound(id.to_string()))?;
        if task.version != expected_version {
            return Err(TeamError::Version {
                id: id.to_string(),
                expected: expected_version,
                actual: task.version,
            });
        }
        if task.status != TeamTaskStatus::Pending || task.owner.is_some() {
            return Err(TeamError::Conflict(
                id.to_string(),
                "dependencies can change only while pending and unowned".to_string(),
            ));
        }
        let dependencies = validate_dependencies(&board, id, dependencies)?;
        let next_version = board
            .tasks
            .get(id)
            .expect("checked")
            .version
            .saturating_add(1);
        record_event(
            &mut board,
            BoardEvent::DependenciesUpdated {
                id: id.to_string(),
                dependencies,
                version: next_version,
            },
        )?;
        let updated = board.tasks.get(id).expect("checked").clone();
        board.commit()?;
        self.notify(
            "task_dependencies_updated",
            serde_json::json!({"task_id": id, "version": updated.version}),
        );
        Ok(updated)
    }

    pub fn claim(
        &self,
        id: &str,
        owner: &str,
        expected_version: u64,
    ) -> Result<TeamTask, TeamError> {
        validate_owner(owner)?;
        let mut board = self.lock()?;
        let task = board
            .tasks
            .get(id)
            .ok_or_else(|| TeamError::NotFound(id.to_string()))?;
        if task.version != expected_version {
            return Err(TeamError::Version {
                id: id.to_string(),
                expected: expected_version,
                actual: task.version,
            });
        }
        if task.status != TeamTaskStatus::Pending {
            return Err(TeamError::Conflict(
                id.to_string(),
                format!("status is {}", task.status.label()),
            ));
        }
        if task.owner.is_some() {
            return Err(TeamError::Conflict(
                id.to_string(),
                "task already has an owner".to_string(),
            ));
        }
        let incomplete = task
            .dependencies
            .iter()
            .filter(|dependency| {
                board
                    .tasks
                    .get(*dependency)
                    .is_none_or(|task| task.status != TeamTaskStatus::Completed)
            })
            .cloned()
            .collect::<Vec<_>>();
        if !incomplete.is_empty() {
            return Err(TeamError::Conflict(
                id.to_string(),
                format!("dependencies are incomplete: {}", incomplete.join(", ")),
            ));
        }
        let next_version = task.version.saturating_add(1);
        record_event(
            &mut board,
            BoardEvent::TaskClaimed {
                id: id.to_string(),
                owner: owner.to_string(),
                version: next_version,
            },
        )?;
        let updated = board.tasks.get(id).expect("checked").clone();
        board.commit()?;
        self.notify(
            "task_claimed",
            serde_json::json!({"task_id": id, "owner": owner, "version": updated.version}),
        );
        Ok(updated)
    }

    pub fn complete(
        &self,
        id: &str,
        owner: &str,
        expected_version: u64,
    ) -> Result<TeamTask, TeamError> {
        let mut board = self.lock()?;
        let task = board
            .tasks
            .get(id)
            .ok_or_else(|| TeamError::NotFound(id.to_string()))?;
        if task.version != expected_version {
            return Err(TeamError::Version {
                id: id.to_string(),
                expected: expected_version,
                actual: task.version,
            });
        }
        if task.status != TeamTaskStatus::InProgress {
            return Err(TeamError::Conflict(
                id.to_string(),
                format!("status is {}", task.status.label()),
            ));
        }
        if !self.is_lead(owner) && task.owner.as_deref() != Some(owner) {
            return Err(TeamError::Conflict(
                id.to_string(),
                "only the owner or team lead may complete this task".to_string(),
            ));
        }
        let next_version = task.version.saturating_add(1);
        record_event(
            &mut board,
            BoardEvent::TaskCompleted {
                id: id.to_string(),
                version: next_version,
            },
        )?;
        let updated = board.tasks.get(id).expect("checked").clone();
        board.commit()?;
        self.notify(
            "task_completed",
            serde_json::json!({"task_id": id, "owner": owner, "version": updated.version}),
        );
        Ok(updated)
    }

    pub fn release(
        &self,
        id: &str,
        owner: &str,
        expected_version: u64,
    ) -> Result<TeamTask, TeamError> {
        let mut board = self.lock()?;
        let task = board
            .tasks
            .get(id)
            .ok_or_else(|| TeamError::NotFound(id.to_string()))?;
        if task.version != expected_version {
            return Err(TeamError::Version {
                id: id.to_string(),
                expected: expected_version,
                actual: task.version,
            });
        }
        if !self.is_lead(owner) && task.owner.as_deref() != Some(owner) {
            return Err(TeamError::Conflict(
                id.to_string(),
                "only the owner or team lead may release this task".to_string(),
            ));
        }
        let next_version = task.version.saturating_add(1);
        record_event(
            &mut board,
            BoardEvent::TaskReleased {
                id: id.to_string(),
                version: next_version,
            },
        )?;
        let updated = board.tasks.get(id).expect("checked").clone();
        board.commit()?;
        self.notify(
            "task_released",
            serde_json::json!({"task_id": id, "owner": owner, "version": updated.version}),
        );
        Ok(updated)
    }

    pub fn reassign(
        &self,
        id: &str,
        caller: &str,
        new_owner: Option<&str>,
        expected_version: u64,
    ) -> Result<TeamTask, TeamError> {
        if !self.is_lead(caller) {
            return Err(TeamError::Conflict(
                id.to_string(),
                "only the team lead may reassign tasks".to_string(),
            ));
        }
        if let Some(owner) = new_owner {
            validate_owner(owner)?;
        }
        let mut board = self.lock()?;
        let task = board
            .tasks
            .get(id)
            .ok_or_else(|| TeamError::NotFound(id.to_string()))?;
        if task.version != expected_version {
            return Err(TeamError::Version {
                id: id.to_string(),
                expected: expected_version,
                actual: task.version,
            });
        }
        if !matches!(
            task.status,
            TeamTaskStatus::Pending | TeamTaskStatus::InProgress
        ) {
            return Err(TeamError::Conflict(
                id.to_string(),
                format!("cannot reassign a {} task", task.status.label()),
            ));
        }
        let (owner, status) = if let Some(owner) = new_owner {
            let incomplete = task
                .dependencies
                .iter()
                .filter(|dependency| {
                    board
                        .tasks
                        .get(*dependency)
                        .is_none_or(|dep| dep.status != TeamTaskStatus::Completed)
                })
                .cloned()
                .collect::<Vec<_>>();
            if !incomplete.is_empty() {
                return Err(TeamError::Conflict(
                    id.to_string(),
                    format!("dependencies are incomplete: {}", incomplete.join(", ")),
                ));
            }
            (Some(owner.to_string()), TeamTaskStatus::InProgress)
        } else {
            (None, TeamTaskStatus::Pending)
        };
        let next_version = task.version.saturating_add(1);
        record_event(
            &mut board,
            BoardEvent::TaskReassigned {
                id: id.to_string(),
                owner: owner.clone(),
                status,
                version: next_version,
            },
        )?;
        let updated = board.tasks.get(id).expect("checked").clone();
        board.commit()?;
        self.notify(
            "task_reassigned",
            serde_json::json!({
                "task_id": id,
                "owner": owner,
                "status": updated.status.label(),
                "version": updated.version
            }),
        );
        Ok(updated)
    }

    pub fn edit(
        &self,
        id: &str,
        caller: &str,
        subject: Option<&str>,
        description: Option<&str>,
        write_scopes: Option<&[String]>,
        expected_version: u64,
    ) -> Result<TeamTask, TeamError> {
        if subject.is_none() && description.is_none() && write_scopes.is_none() {
            return Err(TeamError::Invalid(
                "edit requires subject, description, or write_scopes".to_string(),
            ));
        }
        if let Some(subject) = subject {
            validate_text(subject, 200, "subject")?;
        }
        if let Some(description) = description {
            if description.chars().count() > 2_000 {
                return Err(TeamError::Invalid(
                    "description must be at most 2000 characters".to_string(),
                ));
            }
        }
        let write_scopes = write_scopes.map(normalize_write_scopes).transpose()?;
        let mut board = self.lock()?;
        let task = board
            .tasks
            .get(id)
            .ok_or_else(|| TeamError::NotFound(id.to_string()))?;
        if task.version != expected_version {
            return Err(TeamError::Version {
                id: id.to_string(),
                expected: expected_version,
                actual: task.version,
            });
        }
        if !self.is_lead(caller) && task.owner.as_deref() != Some(caller) {
            return Err(TeamError::Conflict(
                id.to_string(),
                "only the owner or team lead may edit this task".to_string(),
            ));
        }
        if write_scopes.is_some() && !self.is_lead(caller) {
            return Err(TeamError::Conflict(
                id.to_string(),
                "only the team lead may change write_scopes".to_string(),
            ));
        }
        let next_version = task.version.saturating_add(1);
        record_event(
            &mut board,
            BoardEvent::TaskEdited {
                id: id.to_string(),
                subject: subject.map(ToString::to_string),
                description: description.map(ToString::to_string),
                write_scopes,
                version: next_version,
            },
        )?;
        let updated = board.tasks.get(id).expect("checked").clone();
        board.commit()?;
        self.notify(
            "task_edited",
            serde_json::json!({"task_id": id, "version": updated.version}),
        );
        Ok(updated)
    }

    pub fn reopen(
        &self,
        id: &str,
        caller: &str,
        expected_version: u64,
    ) -> Result<TeamTask, TeamError> {
        let mut board = self.lock()?;
        let task = board
            .tasks
            .get(id)
            .ok_or_else(|| TeamError::NotFound(id.to_string()))?;
        if task.version != expected_version {
            return Err(TeamError::Version {
                id: id.to_string(),
                expected: expected_version,
                actual: task.version,
            });
        }
        if !self.is_lead(caller) && task.owner.as_deref() != Some(caller) {
            return Err(TeamError::Conflict(
                id.to_string(),
                "only the owner or team lead may reopen this task".to_string(),
            ));
        }
        if task.status != TeamTaskStatus::Completed {
            return Err(TeamError::Conflict(
                id.to_string(),
                "only a completed task can be reopened".to_string(),
            ));
        }
        let next_version = task.version.saturating_add(1);
        record_event(
            &mut board,
            BoardEvent::TaskReopened {
                id: id.to_string(),
                version: next_version,
            },
        )?;
        let updated = board.tasks.get(id).expect("checked").clone();
        board.commit()?;
        self.notify(
            "task_reopened",
            serde_json::json!({"task_id": id, "version": updated.version}),
        );
        Ok(updated)
    }

    pub fn delete(
        &self,
        id: &str,
        caller: &str,
        expected_version: Option<u64>,
    ) -> Result<TeamTask, TeamError> {
        let mut board = self.lock()?;
        let task = board
            .tasks
            .get(id)
            .ok_or_else(|| TeamError::NotFound(id.to_string()))?
            .clone();
        if let Some(expected) = expected_version {
            if task.version != expected {
                return Err(TeamError::Version {
                    id: id.to_string(),
                    expected,
                    actual: task.version,
                });
            }
        }
        let can_delete = self.is_lead(caller)
            || task.owner.as_deref() == Some(caller)
            || (task.status == TeamTaskStatus::Pending && task.owner.is_none());
        if !can_delete {
            return Err(TeamError::Conflict(
                id.to_string(),
                "only the owner or team lead may delete this claimed task".to_string(),
            ));
        }
        let dependents: Vec<String> = board
            .tasks
            .values()
            .filter(|other| other.id != id && other.dependencies.iter().any(|dep| dep == id))
            .map(|other| other.id.clone())
            .collect();
        if !dependents.is_empty() {
            return Err(TeamError::Conflict(
                id.to_string(),
                format!("other tasks depend on this task: {}", dependents.join(", ")),
            ));
        }
        record_event(&mut board, BoardEvent::TaskDeleted { id: id.to_string() })?;
        board.commit()?;
        self.notify(
            "task_deleted",
            serde_json::json!({"task_id": id, "version": task.version}),
        );
        Ok(task)
    }

    #[must_use]
    pub fn tasks(&self) -> Vec<TeamTask> {
        let Ok(board) = self.lock() else {
            return Vec::new();
        };
        board.tasks.values().cloned().collect()
    }

    #[must_use]
    pub fn projection(&self) -> BoardProjection {
        let Ok(board) = self.lock() else {
            return BoardProjection::default();
        };
        project_board(&board)
    }

    /// Every message on the board, including read and permission traffic.
    #[must_use]
    pub fn messages(&self) -> Vec<TeamMessage> {
        let Ok(board) = self.lock() else {
            return Vec::new();
        };
        board.messages.clone()
    }

    pub fn send(&self, from: &str, to: &str, body: &str) -> Result<TeamMessage, TeamError> {
        validate_owner(from)?;
        validate_owner(to)?;
        validate_text(body, MAX_BODY_CHARS, "body")?;
        let mut board = self.lock()?;
        let message = push_message(&mut board, from, to, body, TeamMessageKind::Message, None)?;
        board.commit()?;
        self.notify(
            "message",
            serde_json::json!({"message_id": message.id, "from": from, "to": to}),
        );
        self.wake_target(&message);
        Ok(message)
    }

    #[must_use]
    pub fn inbox(&self, owner: &str) -> Vec<TeamMessage> {
        let Ok(board) = self.lock() else {
            return Vec::new();
        };
        board
            .messages
            .iter()
            .filter(|message| message.to == owner && !message.read)
            .cloned()
            .collect()
    }

    #[must_use]
    pub fn inbox_for(&self, owners: &[String]) -> Vec<TeamMessage> {
        let Ok(board) = self.lock() else {
            return Vec::new();
        };
        board
            .messages
            .iter()
            .filter(|message| owners.iter().any(|owner| owner == &message.to) && !message.read)
            .cloned()
            .collect()
    }

    /// Sends a permission request to the lead (`"parent"`) and returns the message id.
    pub fn request_permission(
        &self,
        from: &str,
        tool: &str,
        reason: &str,
    ) -> Result<u64, TeamError> {
        self.request_permission_to(from, "parent", tool, reason)
    }

    /// Sends a permission request to an explicit `to` target (e.g. `"parent"` or
    /// a depth-1 parent owner id) and wakes `to` after durable commit.
    pub fn request_permission_to(
        &self,
        from: &str,
        to: &str,
        tool: &str,
        reason: &str,
    ) -> Result<u64, TeamError> {
        self.request_permission_with_preview(from, to, tool, reason, None)
    }

    /// Sends a permission request with an optional tool input preview.
    pub fn request_permission_with_preview(
        &self,
        from: &str,
        to: &str,
        tool: &str,
        reason: &str,
        input_preview: Option<&serde_json::Value>,
    ) -> Result<u64, TeamError> {
        validate_owner(from)?;
        validate_owner(to)?;
        validate_text(tool, 128, "tool")?;
        let mut payload = serde_json::json!({"tool": tool, "reason": reason});
        if let (Some(map), Some(preview)) = (payload.as_object_mut(), input_preview) {
            map.insert("input_preview".to_string(), preview.clone());
        }
        let body = payload.to_string();
        let mut board = self.lock()?;
        let message = push_message(
            &mut board,
            from,
            to,
            &body,
            TeamMessageKind::PermissionRequest,
            None,
        )?;
        board.commit()?;
        self.notify(
            "permission_requested",
            serde_json::json!({"request_id": message.id, "from": from, "to": to}),
        );
        self.wake_target(&message);
        Ok(message.id)
    }

    /// Answers an unanswered permission request addressed to `responder`.
    pub fn answer_permission(
        &self,
        message_id: u64,
        responder: &str,
        allow: bool,
    ) -> Result<(), TeamError> {
        let mut board = self.lock()?;
        let request = board
            .messages
            .iter()
            .find(|message| message.id == message_id)
            .ok_or_else(|| TeamError::NotFound(message_id.to_string()))?;
        if request.kind != TeamMessageKind::PermissionRequest {
            return Err(TeamError::Conflict(
                message_id.to_string(),
                "message is not a permission request".to_string(),
            ));
        }
        if request.to != responder {
            return Err(TeamError::Conflict(
                message_id.to_string(),
                "permission request belongs to another agent".to_string(),
            ));
        }
        if board.messages.iter().any(|message| {
            message.kind == TeamMessageKind::PermissionDecision
                && message.in_reply_to == Some(message_id)
        }) {
            return Err(TeamError::Conflict(
                message_id.to_string(),
                "permission request was already answered".to_string(),
            ));
        }
        let requester = request.from.clone();
        let decision = push_message(
            &mut board,
            responder,
            &requester,
            if allow { "allow" } else { "deny" },
            TeamMessageKind::PermissionDecision,
            Some(message_id),
        )?;
        board.commit()?;
        self.notify(
            "permission_answered",
            serde_json::json!({
                "request_id": message_id,
                "from": responder,
                "to": requester,
                "status": if allow { "allowed" } else { "denied" }
            }),
        );
        self.wake_target(&decision);
        Ok(())
    }

    /// The decision for a permission request, when the lead has answered.
    #[must_use]
    pub fn permission_decision(&self, request_id: u64) -> Option<bool> {
        let Ok(board) = self.lock() else {
            return None;
        };
        board
            .messages
            .iter()
            .find(|message| {
                message.kind == TeamMessageKind::PermissionDecision
                    && message.in_reply_to == Some(request_id)
            })
            .map(|message| message.body == "allow")
    }

    pub fn mark_read(&self, owner: &str, message_id: u64) -> Result<(), TeamError> {
        let mut board = self.lock()?;
        let message = board
            .messages
            .iter()
            .find(|message| message.id == message_id)
            .ok_or_else(|| TeamError::NotFound(message_id.to_string()))?;
        if message.to != owner {
            return Err(TeamError::Conflict(
                message_id.to_string(),
                "message belongs to another agent".to_string(),
            ));
        }
        if !message.read {
            record_event(&mut board, BoardEvent::MessageRead { id: message_id })?;
        }
        board.commit()
    }

    /// Enforces `TeamTask.write_scopes` when `owner` has in-progress scoped tasks.
    pub fn check_write_scope(
        &self,
        owner: &str,
        workspace: &Path,
        path: &Path,
    ) -> Result<(), TeamError> {
        let board = self.lock()?;
        let scopes = board
            .tasks
            .values()
            .filter(|task| {
                task.status == TeamTaskStatus::InProgress
                    && task.owner.as_deref() == Some(owner)
                    && !task.write_scopes.is_empty()
            })
            .flat_map(|task| task.write_scopes.iter().cloned())
            .collect::<Vec<_>>();
        drop(board);
        if scopes.is_empty() {
            return Ok(());
        }
        let workspace_norm = canonical_or_lexical(workspace)?;
        let candidate = if path.is_absolute() {
            path.to_path_buf()
        } else {
            workspace.join(path)
        };
        let target_norm = canonical_or_lexical(&candidate)?;
        let rel = relative_within(&workspace_norm, &target_norm).ok_or_else(|| {
            TeamError::Conflict(
                owner.to_string(),
                format!(
                    "path {} is outside workspace for scoped task",
                    path.display()
                ),
            )
        })?;
        let allowed = scopes.iter().any(|scope| {
            #[cfg(windows)]
            {
                let rel_lower = rel.to_ascii_lowercase();
                let scope_lower = scope.to_ascii_lowercase();
                rel_lower == scope_lower || rel_lower.starts_with(&format!("{scope_lower}/"))
            }
            #[cfg(not(windows))]
            {
                rel == *scope || rel.starts_with(&format!("{scope}/"))
            }
        });
        if allowed {
            Ok(())
        } else {
            Err(TeamError::Conflict(
                owner.to_string(),
                format!(
                    "path {rel} is outside assigned write_scopes [{}]",
                    scopes.join(", ")
                ),
            ))
        }
    }

    fn lock(&self) -> Result<BoardAccess<'_>, TeamError> {
        let Some(path) = &self.path else {
            return Ok(BoardAccess::Memory(
                self.inner
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()),
            ));
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| TeamError::Store(error.to_string()))?;
        }
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path.with_extension("lock"))
            .map_err(|error| TeamError::Store(error.to_string()))?;
        lock.lock_exclusive()
            .map_err(|error| TeamError::Store(error.to_string()))?;
        let board = load_board(path)?;
        Ok(BoardAccess::Durable {
            board,
            path: path.as_ref().clone(),
            _lock: lock,
        })
    }
}

fn record_event(board: &mut Board, event: BoardEvent) -> Result<(), TeamError> {
    apply_board_event(board, &event)?;
    board.journal_seq = board.journal_seq.saturating_add(1);
    board.pending_events.push(BoardJournalRecord {
        seq: board.journal_seq,
        event,
    });
    Ok(())
}

fn apply_board_event(board: &mut Board, event: &BoardEvent) -> Result<(), TeamError> {
    match event {
        BoardEvent::TaskAdded { task } => {
            if board.tasks.contains_key(&task.id) {
                return Err(TeamError::Store(format!(
                    "duplicate task {} in team journal",
                    task.id
                )));
            }
            board.tasks.insert(task.id.clone(), task.clone());
            board.version = board.version.saturating_add(1);
        }
        BoardEvent::DependenciesUpdated {
            id,
            dependencies,
            version,
        } => {
            let task = board
                .tasks
                .get_mut(id)
                .ok_or_else(|| TeamError::Store(format!("unknown task {id} in team journal")))?;
            task.dependencies.clone_from(dependencies);
            task.version = *version;
            board.version = board.version.saturating_add(1);
        }
        BoardEvent::TaskClaimed { id, owner, version } => {
            let task = board
                .tasks
                .get_mut(id)
                .ok_or_else(|| TeamError::Store(format!("unknown task {id} in team journal")))?;
            task.status = TeamTaskStatus::InProgress;
            task.owner = Some(owner.clone());
            task.version = *version;
            board.version = board.version.saturating_add(1);
        }
        BoardEvent::TaskReassigned {
            id,
            owner,
            status,
            version,
        } => {
            let task = board
                .tasks
                .get_mut(id)
                .ok_or_else(|| TeamError::Store(format!("unknown task {id} in team journal")))?;
            task.owner.clone_from(owner);
            task.status = *status;
            task.version = *version;
            board.version = board.version.saturating_add(1);
        }
        BoardEvent::TaskEdited {
            id,
            subject,
            description,
            write_scopes,
            version,
        } => {
            let task = board
                .tasks
                .get_mut(id)
                .ok_or_else(|| TeamError::Store(format!("unknown task {id} in team journal")))?;
            if let Some(subject) = subject {
                task.subject.clone_from(subject);
            }
            if let Some(description) = description {
                task.description.clone_from(description);
            }
            if let Some(write_scopes) = write_scopes {
                task.write_scopes.clone_from(write_scopes);
            }
            task.version = *version;
            board.version = board.version.saturating_add(1);
        }
        BoardEvent::TaskCompleted { id, version } => {
            let task = board
                .tasks
                .get_mut(id)
                .ok_or_else(|| TeamError::Store(format!("unknown task {id} in team journal")))?;
            task.status = TeamTaskStatus::Completed;
            task.version = *version;
            board.version = board.version.saturating_add(1);
        }
        BoardEvent::TaskReleased { id, version } => {
            let task = board
                .tasks
                .get_mut(id)
                .ok_or_else(|| TeamError::Store(format!("unknown task {id} in team journal")))?;
            task.status = TeamTaskStatus::Pending;
            task.owner = None;
            task.version = *version;
            board.version = board.version.saturating_add(1);
        }
        BoardEvent::TaskReopened { id, version } => {
            let task = board
                .tasks
                .get_mut(id)
                .ok_or_else(|| TeamError::Store(format!("unknown task {id} in team journal")))?;
            task.status = TeamTaskStatus::Pending;
            task.owner = None;
            task.version = *version;
            board.version = board.version.saturating_add(1);
        }
        BoardEvent::TaskDeleted { id } => {
            if board.tasks.remove(id).is_none() {
                return Err(TeamError::Store(format!(
                    "unknown task {id} in team journal"
                )));
            }
            board.version = board.version.saturating_add(1);
        }
        BoardEvent::MessageSent { message } => {
            if !is_control_message(message.kind) {
                let ordinary_count = board
                    .messages
                    .iter()
                    .filter(|existing| !is_control_message(existing.kind))
                    .count();
                if ordinary_count >= MAX_MESSAGES {
                    if let Some(index) = board
                        .messages
                        .iter()
                        .position(|existing| !is_control_message(existing.kind) && existing.read)
                    {
                        board.messages.remove(index);
                    } else {
                        return Err(TeamError::Overflow("mailbox is full".to_string()));
                    }
                }
            }
            board.next_message = board.next_message.max(message.id);
            board.messages.push(message.clone());
            board.version = board.version.saturating_add(1);
        }
        BoardEvent::MessageRead { id } => {
            let message = board
                .messages
                .iter_mut()
                .find(|existing| existing.id == *id)
                .ok_or_else(|| TeamError::Store(format!("unknown message {id} in team journal")))?;
            message.read = true;
            board.version = board.version.saturating_add(1);
        }
    }
    Ok(())
}

fn is_control_message(kind: TeamMessageKind) -> bool {
    matches!(
        kind,
        TeamMessageKind::PermissionRequest | TeamMessageKind::PermissionDecision
    )
}

fn push_message(
    board: &mut Board,
    from: &str,
    to: &str,
    body: &str,
    kind: TeamMessageKind,
    in_reply_to: Option<u64>,
) -> Result<TeamMessage, TeamError> {
    if !is_control_message(kind) {
        let ordinary_count = board
            .messages
            .iter()
            .filter(|message| !is_control_message(message.kind))
            .count();
        if ordinary_count >= MAX_MESSAGES
            && !board
                .messages
                .iter()
                .any(|message| !is_control_message(message.kind) && message.read)
        {
            return Err(TeamError::Overflow("mailbox is full".to_string()));
        }
    }
    let next_id = board.next_message.saturating_add(1);
    let message = TeamMessage {
        id: next_id,
        from: from.to_string(),
        to: to.to_string(),
        body: body.to_string(),
        read: false,
        kind,
        in_reply_to,
    };
    record_event(
        board,
        BoardEvent::MessageSent {
            message: message.clone(),
        },
    )?;
    Ok(message)
}

#[derive(Deserialize)]
#[serde(untagged)]
enum JournalLine {
    Record(BoardJournalRecord),
    Snapshot(Board),
}

fn journal_path(path: &Path) -> PathBuf {
    path.with_extension("journal.jsonl")
}

fn load_board(path: &Path) -> Result<Board, TeamError> {
    let mut board = match fs::read(path) {
        Ok(bytes) => serde_json::from_slice::<Board>(&bytes)
            .map_err(|error| TeamError::Store(format!("team board is corrupt: {error}")))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Board::default(),
        Err(error) => return Err(TeamError::Store(error.to_string())),
    };
    replay_journal_file(&journal_path(path), &mut board)?;
    Ok(board)
}

fn replay_journal_file(journal: &Path, board: &mut Board) -> Result<(), TeamError> {
    let text = match fs::read_to_string(journal) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(TeamError::Store(error.to_string())),
    };
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match serde_json::from_str::<JournalLine>(trimmed) {
            Ok(JournalLine::Record(record)) => {
                if record.seq <= board.journal_seq {
                    continue;
                }
                if record.seq != board.journal_seq.saturating_add(1) {
                    return Err(TeamError::Store(format!(
                        "team journal sequence gap: expected {}, found {}",
                        board.journal_seq.saturating_add(1),
                        record.seq
                    )));
                }
                apply_board_event(board, &record.event)?;
                board.journal_seq = record.seq;
            }
            Ok(JournalLine::Snapshot(snapshot)) => {
                if snapshot.journal_seq > board.journal_seq
                    || (snapshot.journal_seq == 0
                        && board.journal_seq == 0
                        && snapshot.version > board.version)
                {
                    *board = snapshot;
                }
            }
            Err(error) => {
                return Err(TeamError::Store(format!(
                    "team journal is corrupt: {error}"
                )));
            }
        }
    }
    Ok(())
}

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn atomic_write_bytes(target: &Path, bytes: &[u8]) -> Result<(), TeamError> {
    use std::io::Write;
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|error| TeamError::Store(error.to_string()))?;
    }
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let temp = target.with_extension(format!("tmp.{}.{seq}", std::process::id()));
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&temp)
        .map_err(|error| TeamError::Store(error.to_string()))?;
    if let Err(error) = file
        .write_all(bytes)
        .and_then(|()| file.flush())
        .and_then(|()| file.sync_all())
    {
        drop(file);
        let _ = fs::remove_file(&temp);
        return Err(TeamError::Store(error.to_string()));
    }
    drop(file);
    fs::rename(&temp, target).map_err(|error| {
        let _ = fs::remove_file(&temp);
        TeamError::Store(error.to_string())
    })
}

fn save_board(path: &Path, board: &mut Board) -> Result<(), TeamError> {
    append_journal(path, board)?;
    let bytes =
        serde_json::to_vec_pretty(board).map_err(|error| TeamError::Store(error.to_string()))?;
    atomic_write_bytes(path, &bytes)
}

/// Appends incremental operation records to the team journal. Compacting a >2 MiB
/// journal writes one authoritative snapshot line matching `board.journal_seq`.
fn append_journal(path: &Path, board: &mut Board) -> Result<(), TeamError> {
    use std::io::Write;
    let journal = journal_path(path);
    let too_large = fs::metadata(&journal).is_ok_and(|metadata| metadata.len() > 2 * 1024 * 1024);
    if too_large {
        let line =
            serde_json::to_string(board).map_err(|error| TeamError::Store(error.to_string()))?;
        atomic_write_bytes(&journal, format!("{line}\n").as_bytes())?;
        board.pending_events.clear();
        return Ok(());
    }
    if board.pending_events.is_empty() {
        return Ok(());
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&journal)
        .map_err(|error| TeamError::Store(error.to_string()))?;
    for record in &board.pending_events {
        let line =
            serde_json::to_string(record).map_err(|error| TeamError::Store(error.to_string()))?;
        writeln!(file, "{line}").map_err(|error| TeamError::Store(error.to_string()))?;
    }
    file.flush()
        .map_err(|error| TeamError::Store(error.to_string()))?;
    file.sync_all()
        .map_err(|error| TeamError::Store(error.to_string()))?;
    board.pending_events.clear();
    Ok(())
}

fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let raw = path.to_string_lossy();
        if let Some(stripped) = raw.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{stripped}"));
        }
        if let Some(stripped) = raw.strip_prefix(r"\\?\") {
            return PathBuf::from(stripped);
        }
    }
    path
}

fn canonical_or_lexical(path: &Path) -> Result<PathBuf, TeamError> {
    if path.exists() {
        return fs::canonicalize(path)
            .map(strip_verbatim_prefix)
            .map_err(|error| {
                TeamError::Invalid(format!("invalid path {}: {error}", path.display()))
            });
    }
    let mut existing = None;
    let mut tail = Vec::new();
    let mut cursor = path;
    loop {
        if cursor.exists() {
            existing = Some(cursor.to_path_buf());
            break;
        }
        let Some(name) = cursor.file_name() else {
            break;
        };
        let name_str = name.to_string_lossy();
        if name_str == ".." {
            return Err(TeamError::Invalid(format!(
                "path traversal is not allowed: {}",
                path.display()
            )));
        }
        if name_str != "." {
            tail.push(name.to_os_string());
        }
        let Some(parent) = cursor.parent() else {
            break;
        };
        cursor = parent;
    }
    let mut base = if let Some(ancestor) = existing {
        strip_verbatim_prefix(fs::canonicalize(&ancestor).map_err(|error| {
            TeamError::Invalid(format!("invalid path {}: {error}", ancestor.display()))
        })?)
    } else {
        let mut normalized = PathBuf::new();
        for component in path.components() {
            match component {
                Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                    normalized.push(component.as_os_str());
                }
                Component::CurDir => {}
                Component::ParentDir => {
                    if !normalized.pop() {
                        return Err(TeamError::Invalid(format!(
                            "path traversal is not allowed: {}",
                            path.display()
                        )));
                    }
                }
            }
        }
        return Ok(normalized);
    };
    for segment in tail.into_iter().rev() {
        base.push(segment);
    }
    Ok(base)
}

fn relative_within(workspace: &Path, target: &Path) -> Option<String> {
    let ws_parts = workspace.components().collect::<Vec<_>>();
    let tg_parts = target.components().collect::<Vec<_>>();
    if tg_parts.len() < ws_parts.len() {
        return None;
    }
    for (left, right) in ws_parts.iter().zip(tg_parts.iter()) {
        #[cfg(windows)]
        let same = left
            .as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&right.as_os_str().to_string_lossy());
        #[cfg(not(windows))]
        let same = left == right;
        if !same {
            return None;
        }
    }
    let mut rel = Vec::new();
    for part in &tg_parts[ws_parts.len()..] {
        if let Component::Normal(segment) = part {
            rel.push(segment.to_string_lossy().to_string());
        }
    }
    Some(rel.join("/"))
}

fn normalize_write_scopes(scopes: &[String]) -> Result<Vec<String>, TeamError> {
    let mut normalized = Vec::new();
    let mut seen = BTreeSet::new();
    for raw in scopes {
        let cleaned = raw.trim().replace('\\', "/");
        let cleaned = cleaned.strip_prefix("./").unwrap_or(&cleaned);
        let cleaned = cleaned.trim_end_matches('/');
        let has_drive = cleaned
            .as_bytes()
            .get(1)
            .is_some_and(|second| *second == b':')
            && cleaned
                .as_bytes()
                .first()
                .is_some_and(|first| first.is_ascii_alphabetic());
        if cleaned.is_empty()
            || cleaned.starts_with('/')
            || has_drive
            || cleaned
                .split('/')
                .any(|segment| segment.is_empty() || segment == "." || segment == "..")
        {
            return Err(TeamError::Invalid(format!(
                "invalid workspace-relative write scope: {raw}"
            )));
        }
        let scope = cleaned.to_string();
        if seen.insert(scope.clone()) {
            normalized.push(scope);
        }
    }
    Ok(normalized)
}

fn scopes_overlap(left: &str, right: &str) -> bool {
    left == right
        || left.starts_with(&format!("{right}/"))
        || right.starts_with(&format!("{left}/"))
}

fn project_board(board: &Board) -> BoardProjection {
    let mut unread = BTreeMap::new();
    for message in &board.messages {
        if !message.read {
            *unread.entry(message.to.clone()).or_insert(0) += 1;
        }
    }
    let tasks: Vec<TeamTask> = board.tasks.values().cloned().collect();
    let mut write_scope_warnings = BTreeMap::new();
    for task in &tasks {
        if !matches!(
            task.status,
            TeamTaskStatus::Pending | TeamTaskStatus::InProgress
        ) || task.write_scopes.is_empty()
        {
            continue;
        }
        let mut overlaps = Vec::new();
        for other in &tasks {
            if other.id == task.id || other.status != TeamTaskStatus::InProgress {
                continue;
            }
            if task.write_scopes.iter().any(|left| {
                other
                    .write_scopes
                    .iter()
                    .any(|right| scopes_overlap(left, right))
            }) {
                overlaps.push(format!("write scopes overlap with {}", other.id));
            }
        }
        if !overlaps.is_empty() {
            write_scope_warnings.insert(task.id.clone(), overlaps);
        }
    }
    BoardProjection {
        version: board.version,
        tasks,
        unread,
        write_scope_warnings,
    }
}

fn generate_task_id(board: &Board) -> String {
    static TASK_SEQ: AtomicU64 = AtomicU64::new(1);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    loop {
        let seq = TASK_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = format!("task-{now:x}-{seq}");
        if !board.tasks.contains_key(&candidate) {
            return candidate;
        }
    }
}

fn validate_task_id(id: &str) -> Result<(), TeamError> {
    if id.is_empty()
        || id.len() > 64
        || !id.chars().all(|character| {
            character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-'
        })
    {
        return Err(TeamError::Invalid(
            "task id must be [a-z0-9-], 1-64 characters".to_string(),
        ));
    }
    Ok(())
}

fn validate_owner(owner: &str) -> Result<(), TeamError> {
    if owner.is_empty() || owner.len() > 64 || owner.chars().any(char::is_control) {
        return Err(TeamError::Invalid("invalid agent name".to_string()));
    }
    Ok(())
}

fn validate_text(text: &str, limit: usize, field: &str) -> Result<(), TeamError> {
    if text.trim().is_empty() || text.chars().count() > limit {
        return Err(TeamError::Invalid(format!(
            "{field} must be 1-{limit} characters"
        )));
    }
    Ok(())
}

fn validate_dependencies(
    board: &Board,
    id: &str,
    dependencies: &[String],
) -> Result<Vec<String>, TeamError> {
    if dependencies.len() > MAX_DEPENDENCIES {
        return Err(TeamError::Invalid(format!(
            "at most {MAX_DEPENDENCIES} dependencies are allowed"
        )));
    }
    let mut seen = BTreeSet::new();
    let mut validated = Vec::new();
    for dependency in dependencies {
        validate_task_id(dependency)?;
        if dependency == id {
            return Err(TeamError::Invalid(
                "a task cannot depend on itself".to_string(),
            ));
        }
        if !board.tasks.contains_key(dependency) {
            return Err(TeamError::NotFound(dependency.clone()));
        }
        if seen.insert(dependency.clone()) {
            validated.push(dependency.clone());
        }
    }
    // A cycle can only be introduced by changing an existing task's edges.
    let mut stack = validated.clone();
    let mut visited = BTreeSet::new();
    while let Some(current) = stack.pop() {
        if current == id {
            return Err(TeamError::Invalid("dependency cycle".to_string()));
        }
        if !visited.insert(current.clone()) {
            continue;
        }
        if let Some(task) = board.tasks.get(&current) {
            stack.extend(task.dependencies.iter().cloned());
        }
    }
    Ok(validated)
}

/// Model-facing board operations. `owner` is the calling agent's identity.
pub struct TeamTool {
    team: TeamHandle,
    owner: String,
    aliases: Vec<String>,
}

impl TeamTool {
    #[must_use]
    pub fn new(team: TeamHandle, owner: impl Into<String>) -> Self {
        Self {
            team,
            owner: owner.into(),
            aliases: Vec::new(),
        }
    }

    #[must_use]
    pub fn with_aliases(mut self, aliases: impl IntoIterator<Item = String>) -> Self {
        for alias in aliases {
            if !alias.is_empty() && alias != self.owner && !self.aliases.contains(&alias) {
                self.aliases.push(alias);
            }
        }
        self
    }

    fn all_owners(&self) -> Vec<String> {
        let mut owners = Vec::with_capacity(1 + self.aliases.len());
        owners.push(self.owner.clone());
        owners.extend(self.aliases.iter().cloned());
        owners
    }
}

impl Tool for TeamTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec::new(
            ToolSchema::new(
                "team",
                "Shared task board, dependency graph, and mailbox for cooperating agents. Add tasks (id is optional and auto-generated if omitted), claim with expected_version (and optional owner for leads), complete or release, delete obsolete tasks, and message other agents.",
                json!({
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "action": {
                            "type": "string",
                            "enum": ["list", "add", "set_dependencies", "claim", "complete", "release", "reassign", "edit", "reopen", "delete", "send", "inbox", "read", "approve", "deny"]
                        },
                        "id": {"type": "string", "description": "Task ID ([a-z0-9-]). Optional for 'add' (auto-generated when omitted)."},
                        "subject": {"type": "string"},
                        "description": {"type": "string"},
                        "dependencies": {"type": "array", "items": {"type": "string"}},
                        "write_scopes": {"type": "array", "items": {"type": "string"}},
                        "owner": {"type": "string", "description": "Assignee name for 'reassign' or optional owner override for 'claim' (team leads only)."},
                        "expected_version": {"type": "integer", "minimum": 1},
                        "to": {"type": "string"},
                        "body": {"type": "string"},
                        "message_id": {"type": "integer", "minimum": 1}
                    },
                    "required": ["action"]
                }),
            ),
            false,
        )
        .with_capabilities(ToolCapabilities {
            read_only: false,
            concurrency_safe: false,
            destructive: false,
            open_world: false,
        })
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let action = input.get("action").and_then(Value::as_str).ok_or_else(|| {
                ToolError::new("action is required").with_code(ErrorCode::InvalidArguments)
            })?;
            let result = match action {
                "list" => {
                    let projection = self.team.projection();
                    let text = if projection.tasks.is_empty() {
                        "No team tasks.".to_string()
                    } else {
                        projection
                            .tasks
                            .iter()
                            .map(|task| {
                                let scopes = if task.write_scopes.is_empty() {
                                    "-".to_string()
                                } else {
                                    task.write_scopes.join(",")
                                };
                                let warning = projection
                                    .write_scope_warnings
                                    .get(&task.id)
                                    .map(|warnings| format!(" warn=[{}]", warnings.join("; ")))
                                    .unwrap_or_default();
                                format!(
                                    "{} [{}] v{} owner={} deps={} scopes={} {}{}",
                                    task.id,
                                    task.status.label(),
                                    task.version,
                                    task.owner.as_deref().unwrap_or("-"),
                                    if task.dependencies.is_empty() {
                                        "-".to_string()
                                    } else {
                                        task.dependencies.join(",")
                                    },
                                    scopes,
                                    task.subject,
                                    warning
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("\n")
                    };
                    ToolResult::text(context.call_id, text, false)
                }
                "add" => {
                    let explicit_id = input
                        .get("id")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|value| !value.is_empty());
                    let subject = required_str(&input, "subject")?;
                    let description = input
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let dependencies = string_list(&input, "dependencies");
                    let write_scopes = string_list(&input, "write_scopes");
                    let task = match explicit_id {
                        Some(id) => self.team.add_with_scopes(
                            id,
                            &subject,
                            description,
                            &dependencies,
                            &write_scopes,
                        ),
                        None => self.team.add_auto_id(
                            &subject,
                            description,
                            &dependencies,
                            &write_scopes,
                        ),
                    }
                    .map_err(tool_error)?;
                    tool_json(context.call_id, &task)
                }
                "set_dependencies" => {
                    let id = required_str(&input, "id")?;
                    let version = required_version(&input)?;
                    let dependencies = string_list(&input, "dependencies");
                    let task = self
                        .team
                        .set_dependencies(&id, &dependencies, version)
                        .map_err(tool_error)?;
                    tool_json(context.call_id, &task)
                }
                "claim" => {
                    let id = required_str(&input, "id")?;
                    let version = required_version(&input)?;
                    let requested_owner = input
                        .get("owner")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|value| !value.is_empty());
                    let target_owner = match requested_owner {
                        Some(owner)
                            if owner != self.owner
                                && !self.aliases.iter().any(|alias| alias == owner) =>
                        {
                            if !self.team.is_lead(&self.owner) {
                                return Err(ToolError::new(
                                    "only the team lead may claim a task for another owner",
                                )
                                .with_code(ErrorCode::InvalidArguments));
                            }
                            owner
                        }
                        Some(owner) => owner,
                        None => self.owner.as_str(),
                    };
                    let task = self
                        .team
                        .claim(&id, target_owner, version)
                        .map_err(tool_error)?;
                    tool_json(context.call_id, &task)
                }
                "complete" => {
                    let id = required_str(&input, "id")?;
                    let version = required_version(&input)?;
                    let task = self
                        .team
                        .complete(&id, &self.owner, version)
                        .map_err(tool_error)?;
                    tool_json(context.call_id, &task)
                }
                "release" => {
                    let id = required_str(&input, "id")?;
                    let version = required_version(&input)?;
                    let task = self
                        .team
                        .release(&id, &self.owner, version)
                        .map_err(tool_error)?;
                    tool_json(context.call_id, &task)
                }
                "reassign" => {
                    let id = required_str(&input, "id")?;
                    let version = required_version(&input)?;
                    let owner = input.get("owner").and_then(Value::as_str);
                    let task = self
                        .team
                        .reassign(&id, &self.owner, owner, version)
                        .map_err(tool_error)?;
                    tool_json(context.call_id, &task)
                }
                "edit" => {
                    let id = required_str(&input, "id")?;
                    let version = required_version(&input)?;
                    let subject = input.get("subject").and_then(Value::as_str);
                    let description = input.get("description").and_then(Value::as_str);
                    let write_scopes = input
                        .get("write_scopes")
                        .is_some()
                        .then(|| string_list(&input, "write_scopes"));
                    let task = self
                        .team
                        .edit(
                            &id,
                            &self.owner,
                            subject,
                            description,
                            write_scopes.as_deref(),
                            version,
                        )
                        .map_err(tool_error)?;
                    tool_json(context.call_id, &task)
                }
                "reopen" => {
                    let id = required_str(&input, "id")?;
                    let version = required_version(&input)?;
                    let task = self
                        .team
                        .reopen(&id, &self.owner, version)
                        .map_err(tool_error)?;
                    tool_json(context.call_id, &task)
                }
                "delete" => {
                    let id = required_str(&input, "id")?;
                    let version = input.get("expected_version").and_then(Value::as_u64);
                    let task = self
                        .team
                        .delete(&id, &self.owner, version)
                        .map_err(tool_error)?;
                    tool_json(context.call_id, &task)
                }
                "send" => {
                    let to = required_str(&input, "to")?;
                    let body = required_str(&input, "body")?;
                    let message = self
                        .team
                        .send(&self.owner, &to, &body)
                        .map_err(tool_error)?;
                    tool_json(context.call_id, &message)
                }
                "inbox" => {
                    let messages = self.team.inbox_for(&self.all_owners());
                    let text = if messages.is_empty() {
                        "No unread messages.".to_string()
                    } else {
                        messages
                            .iter()
                            .map(|message| {
                                let kind = match message.kind {
                                    TeamMessageKind::Message => "",
                                    TeamMessageKind::PermissionRequest => "[permission] ",
                                    TeamMessageKind::PermissionDecision => "[decision] ",
                                };
                                format!(
                                    "{} {kind}from={} {}\n{}",
                                    message.id, message.from, message.to, message.body
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("\n\n")
                    };
                    ToolResult::text(context.call_id, text, false)
                }
                "approve" | "deny" => {
                    let message_id =
                        input
                            .get("message_id")
                            .and_then(Value::as_u64)
                            .ok_or_else(|| {
                                ToolError::new("message_id is required")
                                    .with_code(ErrorCode::InvalidArguments)
                            })?;
                    self.team
                        .answer_permission(message_id, &self.owner, action == "approve")
                        .map_err(tool_error)?;
                    ToolResult::text(
                        context.call_id,
                        format!(
                            "{} permission request {message_id}.",
                            if action == "approve" {
                                "Approved"
                            } else {
                                "Denied"
                            }
                        ),
                        false,
                    )
                }
                "read" => {
                    let message_id =
                        input
                            .get("message_id")
                            .and_then(Value::as_u64)
                            .ok_or_else(|| {
                                ToolError::new("message_id is required")
                                    .with_code(ErrorCode::InvalidArguments)
                            })?;
                    self.team
                        .mark_read(&self.owner, message_id)
                        .map_err(tool_error)?;
                    ToolResult::text(context.call_id, format!("Marked {message_id} read."), false)
                }
                other => {
                    return Err(ToolError::new(format!("unknown team action: {other}"))
                        .with_code(ErrorCode::InvalidArguments));
                }
            };
            if let Some(error) = self.team.take_store_error() {
                return Err(
                    ToolError::new(format!("team store: {error}")).with_code(ErrorCode::StoreError)
                );
            }
            Ok(result)
        })
    }
}

fn required_str(input: &Value, field: &str) -> Result<String, ToolError> {
    input
        .get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
        .ok_or_else(|| {
            ToolError::new(format!("{field} is required")).with_code(ErrorCode::InvalidArguments)
        })
}

fn required_version(input: &Value) -> Result<u64, ToolError> {
    input
        .get("expected_version")
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            ToolError::new("expected_version is required").with_code(ErrorCode::InvalidArguments)
        })
}

fn string_list(input: &Value, field: &str) -> Vec<String> {
    input
        .get(field)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn tool_error(error: TeamError) -> ToolError {
    let code = match &error {
        TeamError::Store(_) => ErrorCode::StoreError,
        _ => ErrorCode::InvalidArguments,
    };
    ToolError::new(error.to_string()).with_code(code)
}

fn tool_json<T: Serialize>(call_id: aox_types::ToolCallId, value: &T) -> ToolResult {
    let text = serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".to_string());
    ToolResult::text(call_id, text, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claims_are_cas_guarded_and_owners_complete() {
        let team = TeamHandle::new();
        let task = team.add("build", "Build it", "", &[]).unwrap();
        let first = team.claim("build", "a", task.version);
        assert!(first.is_ok());
        let second = team.claim("build", "b", task.version);
        assert!(matches!(second, Err(TeamError::Version { .. })));
        let claimed = first.unwrap();
        assert!(matches!(
            team.complete("build", "b", claimed.version),
            Err(TeamError::Conflict(_, _))
        ));
        let done = team.complete("build", "a", claimed.version).unwrap();
        assert_eq!(done.status, TeamTaskStatus::Completed);
    }

    #[test]
    fn dependencies_block_claims_and_cycles_are_rejected() {
        let team = TeamHandle::new();
        team.add("a", "A", "", &[]).unwrap();
        let b = team.add("b", "B", "", &["a".to_string()]).unwrap();
        assert!(matches!(
            team.claim("b", "x", b.version),
            Err(TeamError::Conflict(_, _))
        ));
        let a = team
            .tasks()
            .into_iter()
            .find(|task| task.id == "a")
            .unwrap();
        let claimed = team.claim("a", "x", a.version).unwrap();
        team.complete("a", "x", claimed.version).unwrap();
        let b = team
            .tasks()
            .into_iter()
            .find(|task| task.id == "b")
            .unwrap();
        assert!(team.claim("b", "x", b.version).is_ok());

        // A new task cannot create a cycle because it starts with no dependents.
        let c = team.add("c", "C", "", &["b".to_string()]).unwrap();
        team.add("e", "E", "", &["c".to_string()]).unwrap();
        let error = team.set_dependencies("c", &["e".to_string()], c.version);
        assert!(matches!(error, Err(TeamError::Invalid(_))));
    }

    #[test]
    fn mailbox_is_per_owner_and_projection_counts_unread() {
        let team = TeamHandle::new();
        team.send("a", "b", "hello").unwrap();
        team.send("a", "b", "world").unwrap();
        assert_eq!(team.inbox("b").len(), 2);
        assert!(team.inbox("c").is_empty());
        let projection = team.projection();
        assert_eq!(projection.unread["b"], 2);
        let message = team.inbox("b")[0].clone();
        team.mark_read("b", message.id).unwrap();
        assert_eq!(team.inbox("b").len(), 1);
        assert!(team.mark_read("c", message.id).is_err());
    }

    #[test]
    fn durable_boards_are_shared_by_two_handles_and_survive_reopen() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("team.json");
        let first = TeamHandle::open(&path);
        let second = TeamHandle::open(&path);
        let task = first.add("build", "Build it", "", &[]).unwrap();
        assert_eq!(second.tasks().len(), 1);
        let claimed = second.claim("build", "worker", task.version).unwrap();
        second.send("worker", "parent", "started").unwrap();
        assert_eq!(first.inbox("parent").len(), 1);
        drop(first);
        drop(second);

        let reopened = TeamHandle::open(&path);
        assert_eq!(reopened.tasks().len(), 1);
        assert_eq!(reopened.inbox("parent")[0].body, "started");
        let completed = reopened
            .complete("build", "worker", claimed.version)
            .unwrap();
        assert_eq!(completed.status, TeamTaskStatus::Completed);
    }

    #[test]
    fn a_corrupt_board_fails_closed_for_mutations() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("team.json");
        std::fs::write(&path, "not json").unwrap();
        let team = TeamHandle::open(&path);
        assert!(matches!(
            team.add("build", "Build", "", &[]),
            Err(TeamError::Store(_))
        ));
    }

    #[test]
    fn permission_requests_reach_the_lead_and_are_answered_once() {
        let team = TeamHandle::new();
        let request = team
            .request_permission("child", "write_file", "needs workspace write")
            .unwrap();
        assert_eq!(team.permission_decision(request), None);
        let inbox = team.inbox("parent");
        assert_eq!(inbox.len(), 1);
        assert_eq!(inbox[0].kind, TeamMessageKind::PermissionRequest);
        assert!(inbox[0].body.contains("write_file"));
        team.answer_permission(request, "parent", true).unwrap();
        assert_eq!(team.permission_decision(request), Some(true));
        assert!(team.answer_permission(request, "parent", false).is_err());
        assert!(team.answer_permission(request, "other", true).is_err());
        let decision = &team.inbox("child")[0];
        assert_eq!(decision.kind, TeamMessageKind::PermissionDecision);
        assert!(decision.in_reply_to == Some(request));
        assert_eq!(decision.body, "allow");
    }

    #[test]
    fn write_scopes_normalize_and_warn_on_active_overlaps() {
        let team = TeamHandle::new();
        assert!(matches!(
            team.add_with_scopes("bad1", "Bad", "", &[], &["".to_string()]),
            Err(TeamError::Invalid(_))
        ));
        assert!(matches!(
            team.add_with_scopes("bad2", "Bad", "", &[], &["/abs/path".to_string()]),
            Err(TeamError::Invalid(_))
        ));
        assert!(matches!(
            team.add_with_scopes("bad3", "Bad", "", &[], &["../escape".to_string()]),
            Err(TeamError::Invalid(_))
        ));

        let t1 = team
            .add_with_scopes(
                "t1",
                "Scope parent",
                "",
                &[],
                &["./crates\\aox-team/".to_string()],
            )
            .unwrap();
        assert_eq!(t1.write_scopes, vec!["crates/aox-team"]);
        let t2 = team
            .add_with_scopes(
                "t2",
                "Scope child",
                "",
                &[],
                &["crates/aox-team/src".to_string(), "docs/".to_string()],
            )
            .unwrap();
        assert_eq!(t2.write_scopes, vec!["crates/aox-team/src", "docs"]);

        team.claim("t1", "worker-1", t1.version).unwrap();
        let proj_pending = team.projection();
        assert!(proj_pending.write_scope_warnings.contains_key("t2"));
        assert!(!proj_pending.write_scope_warnings.contains_key("t1"));

        let t2_claimed = team.claim("t2", "worker-2", t2.version).unwrap();
        let proj_both = team.projection();
        assert_eq!(
            proj_both.write_scope_warnings["t1"],
            vec!["write scopes overlap with t2"]
        );
        assert_eq!(
            proj_both.write_scope_warnings["t2"],
            vec!["write scopes overlap with t1"]
        );

        team.complete("t2", "worker-2", t2_claimed.version).unwrap();
        assert!(team.projection().write_scope_warnings.is_empty());
    }

    #[test]
    fn reassign_edit_and_reopen_enforce_lead_ownership_and_cas() {
        let team = TeamHandle::new();
        let dep = team.add("dep", "Dep", "", &[]).unwrap();
        let t1 = team
            .add("t1", "Initial", "Body", &["dep".to_string()])
            .unwrap();

        assert!(matches!(
            team.reassign("t1", "worker-a", Some("worker-a"), t1.version),
            Err(TeamError::Conflict(_, _))
        ));
        assert!(matches!(
            team.reassign("t1", "parent", Some("worker-a"), t1.version),
            Err(TeamError::Conflict(_, _))
        ));

        let dep_claimed = team.claim("dep", "worker-b", dep.version).unwrap();
        team.complete("dep", "worker-b", dep_claimed.version)
            .unwrap();

        assert!(matches!(
            team.reassign("t1", "parent", Some("worker-a"), t1.version + 9),
            Err(TeamError::Version { .. })
        ));
        let assigned = team
            .reassign("t1", "parent", Some("worker-a"), t1.version)
            .unwrap();
        assert_eq!(assigned.owner.as_deref(), Some("worker-a"));
        assert_eq!(assigned.status, TeamTaskStatus::InProgress);

        assert!(matches!(
            team.edit("t1", "worker-b", Some("Nope"), None, None, assigned.version),
            Err(TeamError::Conflict(_, _))
        ));
        assert!(matches!(
            team.edit(
                "t1",
                "worker-a",
                None,
                None,
                Some(&["crates/aox-team".to_string()]),
                assigned.version,
            ),
            Err(TeamError::Conflict(_, _))
        ));
        let worker_edited = team
            .edit(
                "t1",
                "worker-a",
                Some("Updated"),
                Some("New desc"),
                None,
                assigned.version,
            )
            .unwrap();
        let edited = team
            .edit(
                "t1",
                "parent",
                None,
                None,
                Some(&["crates/aox-team".to_string()]),
                worker_edited.version,
            )
            .unwrap();
        assert_eq!(edited.subject, "Updated");
        assert_eq!(edited.description, "New desc");
        assert_eq!(edited.write_scopes, vec!["crates/aox-team"]);

        let done = team.complete("t1", "worker-a", edited.version).unwrap();
        assert_eq!(done.status, TeamTaskStatus::Completed);

        assert!(matches!(
            team.reopen("t1", "worker-b", done.version),
            Err(TeamError::Conflict(_, _))
        ));
        let reopened = team.reopen("t1", "parent", done.version).unwrap();
        assert_eq!(reopened.status, TeamTaskStatus::Pending);
        assert_eq!(reopened.owner, None);

        let pending_again = team
            .reassign("t1", "parent", Some("worker-b"), reopened.version)
            .unwrap();
        let unassigned = team
            .reassign("t1", "parent", None, pending_again.version)
            .unwrap();
        assert_eq!(unassigned.status, TeamTaskStatus::Pending);
        assert_eq!(unassigned.owner, None);
    }

    #[test]
    fn durable_journal_rebuilds_board_when_snapshot_is_missing_or_stale() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("team.json");
        let team = TeamHandle::open(&path);

        let t1 = team
            .add_with_scopes("t1", "Task 1", "Desc", &[], &["src".to_string()])
            .unwrap();
        let t1 = team.claim("t1", "worker", t1.version).unwrap();
        let t1 = team
            .edit("t1", "worker", Some("Task 1b"), None, None, t1.version)
            .unwrap();
        let t1 = team.complete("t1", "worker", t1.version).unwrap();
        let _t1 = team.reopen("t1", "parent", t1.version).unwrap();
        let msg = team.send("worker", "parent", "reopened").unwrap();
        team.mark_read("parent", msg.id).unwrap();
        let _msg2 = team.send("worker", "parent", "unread follow-up").unwrap();
        let req = team.request_permission("worker", "bash", "test").unwrap();
        team.answer_permission(req, "parent", true).unwrap();

        let expected = team.projection();
        drop(team);

        std::fs::remove_file(&path).unwrap();
        let replayed = TeamHandle::replay_journal(&path).unwrap();
        assert_eq!(replayed, expected);

        let reopened = TeamHandle::open(&path);
        assert_eq!(reopened.projection(), expected);
        assert_eq!(reopened.permission_decision(req), Some(true));
        drop(reopened);

        // Stale snapshot (older journal_seq) must catch up cleanly from journal.
        std::fs::write(
            &path,
            r#"{"tasks":{},"messages":[],"next_message":0,"version":0,"journal_seq":0}"#,
        )
        .unwrap();
        let caught_up = TeamHandle::open(&path);
        assert_eq!(caught_up.projection(), expected);
    }

    #[test]
    fn mailbox_wake_notifies_only_matching_recipient() {
        #[derive(Debug, Default)]
        struct Recorder(Mutex<Vec<(String, String)>>);

        impl MailboxWake for Recorder {
            fn wake(&self, message: &TeamMessage) {
                self.0
                    .lock()
                    .unwrap()
                    .push((message.to.clone(), message.body.clone()));
            }
        }

        let team = TeamHandle::new();
        let recorder = Arc::new(Recorder::default());
        team.register_wake("worker-b", recorder.clone());

        team.send("parent", "worker-a", "for-a").unwrap();
        team.send("parent", "worker-b", "for-b").unwrap();
        team.unregister_wake("worker-b");
        team.send("parent", "worker-b", "after-unregister").unwrap();

        assert_eq!(
            recorder.0.lock().unwrap().as_slice(),
            &[("worker-b".to_string(), "for-b".to_string())]
        );
    }
}

#[cfg(test)]
mod observer_tests {
    use super::*;

    #[derive(Debug, Default)]
    struct Lifecycle {
        events: Mutex<Vec<String>>,
    }

    impl TeamObserver for Lifecycle {
        fn event(&self, action: &str, _payload: Value) {
            self.events.lock().unwrap().push(action.to_string());
        }
    }

    #[test]
    fn team_mutations_emit_lifecycle_actions() {
        let team = TeamHandle::new();
        let lifecycle = Arc::new(Lifecycle::default());
        team.set_observer(lifecycle.clone());
        let task = team.add("t1", "Subject", "Description", &[]).unwrap();
        team.claim(&task.id, "owner", task.version).unwrap();
        team.complete("t1", "owner", task.version + 1).unwrap();
        team.send("owner", "parent", "done").unwrap();
        assert_eq!(
            lifecycle.events.lock().unwrap().as_slice(),
            &[
                "task_added".to_string(),
                "task_claimed".to_string(),
                "task_completed".to_string(),
                "message".to_string(),
            ]
        );
    }

    #[test]
    fn commit_failure_does_not_fire_observer_or_wake() {
        #[derive(Debug, Default)]
        struct WakeSpy(Mutex<Vec<String>>);
        impl MailboxWake for WakeSpy {
            fn wake(&self, message: &TeamMessage) {
                self.0.lock().unwrap().push(message.body.clone());
            }
        }

        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("team.json");
        std::fs::create_dir_all(&path).unwrap(); // directory at file path causes rename failure
        let team = TeamHandle::open(&path);
        let lifecycle = Arc::new(Lifecycle::default());
        let wake = Arc::new(WakeSpy::default());
        team.set_observer(lifecycle.clone());
        team.register_wake("parent", wake.clone());

        let err = team.send("worker", "parent", "hello").unwrap_err();
        assert!(matches!(err, TeamError::Store(_)));
        assert!(lifecycle.events.lock().unwrap().is_empty());
        assert!(wake.0.lock().unwrap().is_empty());
        assert!(team.take_store_error().is_none());
    }

    #[test]
    fn permission_messages_are_exempt_from_max_messages_and_wake_target() {
        #[derive(Debug, Default)]
        struct WakeSpy(Mutex<Vec<(String, TeamMessageKind)>>);
        impl MailboxWake for WakeSpy {
            fn wake(&self, message: &TeamMessage) {
                self.0
                    .lock()
                    .unwrap()
                    .push((message.to.clone(), message.kind));
            }
        }

        let team = TeamHandle::new();
        let wake = Arc::new(WakeSpy::default());
        team.register_wake("parent", wake.clone());
        team.register_wake("lead-child", wake.clone());

        for idx in 0..MAX_MESSAGES {
            team.send("worker", "other", &format!("msg-{idx}")).unwrap();
        }
        assert!(matches!(
            team.send("worker", "other", "overflow"),
            Err(TeamError::Overflow(_))
        ));

        let req_parent = team
            .request_permission("child-1", "write_file", "needs write")
            .unwrap();
        let req_hier = team
            .request_permission_to("child-2", "lead-child", "shell", "needs shell")
            .unwrap();
        team.answer_permission(req_parent, "parent", true).unwrap();
        team.answer_permission(req_hier, "lead-child", false)
            .unwrap();

        assert_eq!(team.permission_decision(req_parent), Some(true));
        assert_eq!(team.permission_decision(req_hier), Some(false));
        assert_eq!(
            wake.0.lock().unwrap().as_slice(),
            &[
                ("parent".to_string(), TeamMessageKind::PermissionRequest),
                ("lead-child".to_string(), TeamMessageKind::PermissionRequest),
            ]
        );

        // Read permission messages are never evicted by ordinary traffic.
        team.mark_read("parent", req_parent).unwrap();
        let first_ordinary = team.inbox("other")[0].id;
        team.mark_read("other", first_ordinary).unwrap();
        team.send("worker", "other", "replacement").unwrap();
        assert_eq!(team.permission_decision(req_parent), Some(true));
    }

    #[test]
    fn coordinator_and_registered_lead_can_reassign_and_complete() {
        let team = TeamHandle::new();
        let t1 = team.add("t1", "Task 1", "", &[]).unwrap();
        let assigned = team
            .reassign("t1", "coordinator", Some("worker-a"), t1.version)
            .unwrap();
        let done = team
            .complete("t1", "coordinator", assigned.version)
            .unwrap();
        assert_eq!(done.status, TeamTaskStatus::Completed);

        let reopened = team.reopen("t1", "coordinator", done.version).unwrap();
        team.register_lead("uuid-coord");
        let reassigned = team
            .reassign("t1", "uuid-coord", Some("worker-b"), reopened.version)
            .unwrap();
        let done2 = team
            .complete("t1", "uuid-coord", reassigned.version)
            .unwrap();
        assert_eq!(done2.status, TeamTaskStatus::Completed);
    }

    #[test]
    fn check_write_scope_enforces_assigned_paths() {
        let temp = tempfile::TempDir::new().unwrap();
        let ws = temp.path();
        std::fs::create_dir_all(ws.join("crates/aox-team/src")).unwrap();
        std::fs::create_dir_all(ws.join("crates/aox-team-extra/src")).unwrap();

        let team = TeamHandle::new();
        // No active tasks -> unscoped ok.
        assert!(team
            .check_write_scope("worker", ws, Path::new("crates/aox-team-extra/src/lib.rs"))
            .is_ok());

        let t1 = team
            .add_with_scopes("t1", "Scoped", "", &[], &["crates/aox-team".to_string()])
            .unwrap();
        team.claim("t1", "worker", t1.version).unwrap();

        assert!(team
            .check_write_scope("worker", ws, Path::new("crates/aox-team/src/new_file.rs"))
            .is_ok());
        assert!(team
            .check_write_scope("worker", ws, &ws.join("crates/aox-team/src/new_file.rs"))
            .is_ok());
        assert!(team
            .check_write_scope("worker", ws, Path::new("crates/aox-team-extra/src/lib.rs"))
            .is_err());
        assert!(team
            .check_write_scope("worker", ws, Path::new("../escape.rs"))
            .is_err());
    }

    #[test]
    fn journal_compaction_over_two_mib_is_atomic_and_replayable() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("team.json");
        let journal = journal_path(&path);
        let team = TeamHandle::open(&path);
        team.add("t1", "Seed", "desc", &[]).unwrap();
        // Pad journal past 2 MiB with valid snapshot line + whitespace/comment-free replayable padding.
        let existing = std::fs::read_to_string(&journal).unwrap();
        let padding = " ".repeat(2 * 1024 * 1024 + 64);
        std::fs::write(&journal, format!("{existing}{padding}\n")).unwrap();

        team.add("t2", "After Compact", "desc", &[]).unwrap();
        let compacted = std::fs::read_to_string(&journal).unwrap();
        assert!(compacted.len() < 10_000, "journal should be compacted");
        let replayed = TeamHandle::replay_journal(&path).unwrap();
        assert_eq!(replayed.tasks.len(), 2);
    }

    fn poll_ready<F: std::future::Future>(future: F) -> F::Output {
        struct NoopWake;
        impl std::task::Wake for NoopWake {
            fn wake(self: Arc<Self>) {}
        }
        let waker = std::task::Waker::from(Arc::new(NoopWake));
        let mut cx = std::task::Context::from_waker(&waker);
        let pinned = std::pin::pin!(future);
        match pinned.poll(&mut cx) {
            std::task::Poll::Ready(out) => out,
            std::task::Poll::Pending => panic!("TeamTool future suspended unexpectedly"),
        }
    }

    #[test]
    fn tool_supports_auto_id_explicit_claim_owner_and_delete() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("team.json");
        let team = TeamHandle::open(&path);
        let lead_tool = TeamTool::new(team.clone(), "parent");
        let worker_tool = TeamTool::new(team.clone(), "worker-a");
        let ctx = ToolContext::new(aox_types::ToolCallId::new("c-team").unwrap(), temp.path());

        let added = poll_ready(lead_tool.execute(
            json!({"action": "add", "subject": "Auto ID task"}),
            ctx.clone(),
        ))
        .unwrap();
        let added_json: Value = serde_json::from_str(&added.text_content()).unwrap();
        let id = added_json["id"].as_str().unwrap().to_string();
        assert!(id.starts_with("task-"), "{id}");

        let denied = poll_ready(worker_tool.execute(
            json!({
                "action": "claim",
                "id": id,
                "expected_version": 1,
                "owner": "worker-b"
            }),
            ctx.clone(),
        ));
        assert!(denied.is_err());

        let claimed = poll_ready(lead_tool.execute(
            json!({
                "action": "claim",
                "id": id,
                "expected_version": 1,
                "owner": "worker-a"
            }),
            ctx.clone(),
        ))
        .unwrap();
        let claimed_json: Value = serde_json::from_str(&claimed.text_content()).unwrap();
        assert_eq!(claimed_json["owner"], "worker-a");

        // Dependency protection prevents deleting a referenced task.
        let child = poll_ready(lead_tool.execute(
            json!({
                "action": "add",
                "id": "child-task",
                "subject": "Depends on auto",
                "dependencies": [id]
            }),
            ctx.clone(),
        ))
        .unwrap();
        assert!(!child.is_error);
        assert!(
            poll_ready(lead_tool.execute(json!({"action": "delete", "id": id}), ctx.clone()))
                .is_err()
        );

        poll_ready(lead_tool.execute(json!({"action": "delete", "id": "child-task"}), ctx.clone()))
            .unwrap();
        let deleted = poll_ready(lead_tool.execute(
            json!({"action": "delete", "id": id, "expected_version": 2}),
            ctx,
        ))
        .unwrap();
        assert!(!deleted.is_error);
        assert!(team.tasks().is_empty());

        let replayed = TeamHandle::replay_journal(&path).unwrap();
        assert!(replayed.tasks.is_empty());
    }
}
