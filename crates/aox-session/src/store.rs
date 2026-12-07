use std::path::{Path, PathBuf};

use aox_types::{ErrorCode, EventSeq, SessionId};
use serde::{Deserialize, Serialize};

use crate::event::{ModelSelectionRecord, NewSessionEvent, SessionEvent};

/// v2 adds runtime-state events (`WorkingDirectoryChanged`,
/// `PermissionModeChanged`, `PolicyDecided`) that a v1 reader cannot decode.
/// v3 adds the context snapshot, v4 the client-only `DeliverablePresented` and
/// `WorkspaceChanges` events, and v5 the durable model selection event.
pub const CURRENT_FORMAT_VERSION: u32 = 5;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionOrigin {
    #[default]
    User,
    Fork,
    Subagent,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionHeader {
    pub format: String,
    pub version: u32,
    pub id: SessionId,
    pub created_at: i64,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<SessionId>,
    #[serde(default)]
    pub seeded: bool,
    #[serde(default)]
    pub delegation_depth: u32,
    #[serde(default)]
    pub origin: SessionOrigin,
    /// Named runtime profile selected when the session was created.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

impl SessionHeader {
    #[must_use]
    pub fn new(cwd: impl Into<String>) -> Self {
        Self {
            format: "aox-session".to_string(),
            version: CURRENT_FORMAT_VERSION,
            id: SessionId::new(),
            created_at: now_millis(),
            cwd: cwd.into(),
            parent: None,
            seeded: false,
            delegation_depth: 0,
            origin: SessionOrigin::User,
            profile: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: SessionId,
    pub created_at: i64,
    pub updated_at: i64,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default)]
    pub message_count: usize,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub origin: SessionOrigin,
    /// Stored format generation this summary describes.
    #[serde(default)]
    pub format_version: u32,
    /// Legacy child logs carry origin User but a non-zero depth.
    #[serde(default)]
    pub delegation_depth: u32,
    /// False when this build cannot decode or derive the stored log.
    #[serde(default)]
    pub interpretable: bool,
    /// The durable route, or the latest request route for older logs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelSelectionRecord>,
    /// Hidden from the default conversation list; still openable.
    #[serde(default)]
    pub archived: bool,
    /// Pinned in the conversation list.
    #[serde(default)]
    pub pinned: bool,
}

impl SessionSummary {
    /// Destructive retention requires a current-format log this build can
    /// decode and derive, and a session that is not protected or in use.
    #[must_use]
    pub fn is_prunable(&self, keep: Option<SessionId>, before: Option<i64>) -> bool {
        Some(self.id) != keep
            && self.origin != SessionOrigin::Subagent
            && self.delegation_depth == 0
            && self.format_version == CURRENT_FORMAT_VERSION
            && self.interpretable
            && before.is_none_or(|cutoff| self.updated_at < cutoff)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PrunePreview {
    pub sessions: Vec<SessionSummary>,
    pub total_bytes: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access {
    Read,
    Write,
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("session store is corrupt at line {line}: {message}")]
    Corrupt { line: usize, message: String },
    #[error("session format v{version} is newer than this build (v{current}); upgrade AOX to open it (session: {path})")]
    FutureFormat {
        version: u32,
        current: u32,
        path: PathBuf,
    },
    #[error("session format v{version} has no migration path to v{current} (session: {path})")]
    NoMigrationPath {
        version: u32,
        current: u32,
        path: PathBuf,
    },
    #[error("session format v{from} could not be migrated to v{to}: {message} (session: {path})")]
    Migration {
        from: u32,
        to: u32,
        message: String,
        path: PathBuf,
    },
    #[error("session format v{version} requires migration; open the session for writing to migrate (session: {path})")]
    MigrationRequired { version: u32, path: PathBuf },
    #[error("session {0} was not found")]
    NotFound(SessionId),
    #[error("session {0} already exists")]
    AlreadyExists(SessionId),
    #[error("session is locked: {0}")]
    Locked(PathBuf),
    #[error("session was opened read-only")]
    ReadOnly,
    #[error("session handle is closed")]
    Closed,
    #[error("session handle is broken after a failed write: {0}")]
    Broken(String),
    #[error("session format is invalid: {0}")]
    Format(String),
}

impl StoreError {
    /// Stable condition code shared by the API, agent, and adapters.
    #[must_use]
    pub fn error_code(&self) -> ErrorCode {
        match self {
            Self::Io(_) => ErrorCode::SessionError,
            Self::Corrupt { .. } => ErrorCode::SessionCorrupt,
            Self::FutureFormat { .. } | Self::NoMigrationPath { .. } | Self::Format(_) => {
                ErrorCode::SessionFormatUnsupported
            }
            Self::Migration { .. } => ErrorCode::SessionMigrationFailed,
            Self::MigrationRequired { .. } => ErrorCode::SessionMigrationRequired,
            Self::NotFound(_) => ErrorCode::SessionNotFound,
            Self::AlreadyExists(_) => ErrorCode::SessionAlreadyExists,
            Self::Locked(_) => ErrorCode::SessionLocked,
            Self::ReadOnly => ErrorCode::SessionReadOnly,
            Self::Closed => ErrorCode::SessionClosed,
            Self::Broken(_) => ErrorCode::SessionBroken,
        }
    }
}

pub trait SessionHandle: Send {
    fn header(&self) -> &SessionHeader;
    fn path(&self) -> &Path;
    fn read_all(&mut self) -> Result<Vec<SessionEvent>, StoreError>;
    fn append(&mut self, events: &[NewSessionEvent]) -> Result<Vec<SessionEvent>, StoreError>;
    fn flush(&mut self) -> Result<(), StoreError>;
    fn close(&mut self) -> Result<(), StoreError>;
    fn next_seq(&self) -> EventSeq;
}

pub trait SessionStore {
    type Handle: SessionHandle;

    fn create(&self, header: SessionHeader) -> Result<Self::Handle, StoreError>;
    fn open(&self, id: SessionId, access: Access) -> Result<Self::Handle, StoreError>;
    fn list(&self) -> Result<Vec<SessionSummary>, StoreError>;
    fn delete(&self, id: SessionId) -> Result<(), StoreError>;

    /// Whether another writer currently holds the session's lock. The default
    /// store has no cross-process lock, so it is never considered in use.
    fn is_locked(&self, _id: SessionId) -> bool {
        false
    }

    /// Selects sessions whose last update is strictly older than `before`
    /// (milliseconds since the epoch). `None` disables the age filter.
    fn prune(
        &self,
        keep: Option<SessionId>,
        before: Option<i64>,
        dry_run: bool,
    ) -> Result<PrunePreview, StoreError> {
        let sessions = self
            .list()?
            .into_iter()
            .filter(|session| session.is_prunable(keep, before))
            .filter(|session| !self.is_locked(session.id))
            .collect::<Vec<_>>();
        let total_bytes = sessions
            .iter()
            .map(|session| session.bytes)
            .fold(0u64, u64::saturating_add);
        if !dry_run {
            for session in &sessions {
                match self.delete(session.id) {
                    Ok(()) | Err(StoreError::Locked(_)) | Err(StoreError::NotFound(_)) => {}
                    Err(error) => return Err(error),
                }
            }
        }
        Ok(PrunePreview {
            sessions,
            total_bytes,
        })
    }
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or_default()
}
