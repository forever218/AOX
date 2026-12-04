//! Shared task board, dependency graph, and mailbox for cooperating agents.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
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

#[derive(Clone, Debug, Default)]
pub struct TeamHandle {
    inner: Arc<Mutex<Board>>,
    path: Option<Arc<PathBuf>>,
    store_error: Arc<Mutex<Option<String>>>,
    observer: Arc<Mutex<Option<Arc<dyn TeamObserver>>>>,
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
}

enum BoardAccess<'a> {
    Memory(std::sync::MutexGuard<'a, Board>),
    Durable {
        board: Board,
        path: PathBuf,
        _lock: File,
        errors: Arc<Mutex<Option<String>>>,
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

impl Drop for BoardAccess<'_> {
    fn drop(&mut self) {
        if let Self::Durable {
            board,
            path,
            errors,
            ..
        } = self
        {
            if let Err(error) = save_board(path, board) {
                *errors
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(error.to_string());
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
        }
    }

    pub fn set_observer(&self, observer: Arc<dyn TeamObserver>) {
        *self
            .observer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(observer);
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
        validate_task_id(id)?;
        validate_text(subject, 200, "subject")?;
        if description.chars().count() > 2_000 {
            return Err(TeamError::Invalid(
                "description must be at most 2000 characters".to_string(),
            ));
        }
        let mut board = self.lock()?;
        if board.tasks.contains_key(id) {
            return Err(TeamError::Conflict(
                id.to_string(),
                "task already exists".to_string(),
            ));
        }
        if board.tasks.len() >= MAX_TASKS {
            return Err(TeamError::Overflow("too many tasks".to_string()));
        }
        let dependencies = validate_dependencies(&board, id, dependencies)?;
        let task = TeamTask {
            id: id.to_string(),
            subject: subject.to_string(),
            description: description.to_string(),
            status: TeamTaskStatus::Pending,
            owner: None,
            dependencies,
            version: 1,
        };
        board.version = board.version.saturating_add(1);
        board.tasks.insert(id.to_string(), task.clone());
        drop(board);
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
        let task = board.tasks.get_mut(id).expect("checked above");
        task.dependencies = dependencies;
        task.version = task.version.saturating_add(1);
        let updated = task.clone();
        board.version = board.version.saturating_add(1);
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
        let task = board.tasks.get_mut(id).expect("checked above");
        task.status = TeamTaskStatus::InProgress;
        task.owner = Some(owner.to_string());
        task.version = task.version.saturating_add(1);
        let updated = task.clone();
        board.version = board.version.saturating_add(1);
        drop(board);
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
        if task.owner.as_deref() != Some(owner) {
            return Err(TeamError::Conflict(
                id.to_string(),
                "only the owner may complete this task".to_string(),
            ));
        }
        let task = board.tasks.get_mut(id).expect("checked above");
        task.status = TeamTaskStatus::Completed;
        task.version = task.version.saturating_add(1);
        let updated = task.clone();
        board.version = board.version.saturating_add(1);
        drop(board);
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
        if task.owner.as_deref() != Some(owner) {
            return Err(TeamError::Conflict(
                id.to_string(),
                "only the owner may release this task".to_string(),
            ));
        }
        let task = board.tasks.get_mut(id).expect("checked above");
        task.status = TeamTaskStatus::Pending;
        task.owner = None;
        task.version = task.version.saturating_add(1);
        let updated = task.clone();
        board.version = board.version.saturating_add(1);
        Ok(updated)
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
        let mut unread = BTreeMap::new();
        for message in &board.messages {
            if !message.read {
                *unread.entry(message.to.clone()).or_insert(0) += 1;
            }
        }
        BoardProjection {
            version: board.version,
            tasks: board.tasks.values().cloned().collect(),
            unread,
        }
    }

    pub fn send(&self, from: &str, to: &str, body: &str) -> Result<TeamMessage, TeamError> {
        validate_owner(from)?;
        validate_owner(to)?;
        validate_text(body, MAX_BODY_CHARS, "body")?;
        let mut board = self.lock()?;
        let message = push_message(&mut board, from, to, body, TeamMessageKind::Message, None)?;
        drop(board);
        self.notify(
            "message",
            serde_json::json!({"message_id": message.id, "from": from, "to": to}),
        );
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

    /// Sends a permission request to the lead and returns the message id.
    pub fn request_permission(
        &self,
        from: &str,
        tool: &str,
        reason: &str,
    ) -> Result<u64, TeamError> {
        validate_owner(from)?;
        validate_text(tool, 128, "tool")?;
        let body = serde_json::json!({"tool": tool, "reason": reason}).to_string();
        let mut board = self.lock()?;
        let message = push_message(
            &mut board,
            from,
            "parent",
            &body,
            TeamMessageKind::PermissionRequest,
            None,
        )?;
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
        push_message(
            &mut board,
            responder,
            &requester,
            if allow { "allow" } else { "deny" },
            TeamMessageKind::PermissionDecision,
            Some(message_id),
        )?;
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
            .iter_mut()
            .find(|message| message.id == message_id)
            .ok_or_else(|| TeamError::NotFound(message_id.to_string()))?;
        if message.to != owner {
            return Err(TeamError::Conflict(
                message_id.to_string(),
                "message belongs to another agent".to_string(),
            ));
        }
        message.read = true;
        board.version = board.version.saturating_add(1);
        Ok(())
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
            errors: self.store_error.clone(),
        })
    }
}

fn push_message(
    board: &mut Board,
    from: &str,
    to: &str,
    body: &str,
    kind: TeamMessageKind,
    in_reply_to: Option<u64>,
) -> Result<TeamMessage, TeamError> {
    if board.messages.len() >= MAX_MESSAGES {
        if let Some(index) = board.messages.iter().position(|message| message.read) {
            board.messages.remove(index);
        } else {
            return Err(TeamError::Overflow("mailbox is full".to_string()));
        }
    }
    board.next_message = board.next_message.saturating_add(1);
    let message = TeamMessage {
        id: board.next_message,
        from: from.to_string(),
        to: to.to_string(),
        body: body.to_string(),
        read: false,
        kind,
        in_reply_to,
    };
    board.messages.push(message.clone());
    board.version = board.version.saturating_add(1);
    Ok(message)
}

fn journal_path(path: &Path) -> PathBuf {
    path.with_extension("journal.jsonl")
}

fn load_board(path: &Path) -> Result<Board, TeamError> {
    let snapshot = match fs::read(path) {
        Ok(bytes) => Some(
            serde_json::from_slice::<Board>(&bytes)
                .map_err(|error| TeamError::Store(format!("team board is corrupt: {error}")))?,
        ),
        Err(_) => None,
    };
    let journaled = fs::read_to_string(journal_path(path))
        .ok()
        .and_then(|text| {
            text.lines()
                .rev()
                .filter_map(|line| serde_json::from_str::<Board>(line).ok())
                .max_by_key(|board| board.version)
        });
    Ok(match (snapshot, journaled) {
        (Some(snapshot), Some(journaled)) => {
            if journaled.version >= snapshot.version {
                journaled
            } else {
                snapshot
            }
        }
        (Some(snapshot), None) => snapshot,
        (None, Some(journaled)) => journaled,
        (None, None) => Board::default(),
    })
}

fn save_board(path: &Path, board: &Board) -> Result<(), TeamError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| TeamError::Store(error.to_string()))?;
    }
    let bytes =
        serde_json::to_vec_pretty(board).map_err(|error| TeamError::Store(error.to_string()))?;
    let temp = path.with_extension(format!(
        "tmp-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    fs::write(&temp, bytes).map_err(|error| TeamError::Store(error.to_string()))?;
    if path.exists() {
        fs::remove_file(path).map_err(|error| TeamError::Store(error.to_string()))?;
    }
    fs::rename(&temp, path).map_err(|error| TeamError::Store(error.to_string()))?;
    append_journal(path, board)
}

/// Appends one complete board snapshot. The journal is replayed only when it
/// is at least as new as the snapshot; a >2 MiB journal is compacted to the
/// latest board so it cannot grow without bound.
fn append_journal(path: &Path, board: &Board) -> Result<(), TeamError> {
    let journal = journal_path(path);
    let line = serde_json::to_string(board).map_err(|error| TeamError::Store(error.to_string()))?;
    let too_large = fs::metadata(&journal).is_ok_and(|metadata| metadata.len() > 2 * 1024 * 1024);
    if too_large {
        fs::write(
            &journal,
            format!(
                "{line}
"
            ),
        )
        .map_err(|error| TeamError::Store(error.to_string()))?;
        return Ok(());
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&journal)
        .map_err(|error| TeamError::Store(error.to_string()))?;
    use std::io::Write;
    writeln!(file, "{line}").map_err(|error| TeamError::Store(error.to_string()))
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
}

impl TeamTool {
    #[must_use]
    pub fn new(team: TeamHandle, owner: impl Into<String>) -> Self {
        Self {
            team,
            owner: owner.into(),
        }
    }
}

impl Tool for TeamTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec::new(
            ToolSchema::new(
                "team",
                "Shared task board, dependency graph, and mailbox for cooperating agents. Claim a task with its current version, complete it as its owner, and message other agents.",
                json!({
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "action": {
                            "type": "string",
                            "enum": ["list", "add", "set_dependencies", "claim", "complete", "release", "send", "inbox", "read", "approve", "deny"]
                        },
                        "id": {"type": "string"},
                        "subject": {"type": "string"},
                        "description": {"type": "string"},
                        "dependencies": {"type": "array", "items": {"type": "string"}},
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
                                format!(
                                    "{} [{}] v{} owner={} deps={} {}",
                                    task.id,
                                    task.status.label(),
                                    task.version,
                                    task.owner.as_deref().unwrap_or("-"),
                                    if task.dependencies.is_empty() {
                                        "-".to_string()
                                    } else {
                                        task.dependencies.join(",")
                                    },
                                    task.subject
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("\n")
                    };
                    ToolResult::text(context.call_id, text, false)
                }
                "add" => {
                    let id = required_str(&input, "id")?;
                    let subject = required_str(&input, "subject")?;
                    let description = input
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let dependencies = string_list(&input, "dependencies");
                    let task = self
                        .team
                        .add(&id, &subject, description, &dependencies)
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
                    let task = self
                        .team
                        .claim(&id, &self.owner, version)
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
                    let messages = self.team.inbox(&self.owner);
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
    ToolError::new(error.to_string()).with_code(ErrorCode::InvalidArguments)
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
        assert_eq!(decision.in_reply_to, Some(request));
        assert_eq!(decision.body, "allow");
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
}
