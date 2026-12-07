use std::fs::OpenOptions;
use std::path::{Path, PathBuf};

use aox_types::{
    ErrorCode, MessageId, ScheduleDeliveryReceipt, ScheduleDeliveryRecord, ScheduleError,
    ScheduleStatus, ScheduleTarget, ScheduleTiming, ScheduleView, SessionId, SCHEDULE_HISTORY_DAYS,
    SCHEDULE_HISTORY_RECORDS,
};
use fs2::FileExt;
use serde::{Deserialize, Serialize};

use crate::timing::format_instant;

const STORE_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ScheduleOpenMode {
    #[default]
    Exclusive,
    TakeoverIfStale,
    ReadOnly,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ScheduleOwner {
    pub pid: u32,
    pub started_at_ms: i64,
}

/// A delivery reserved before it is attempted, so a retry reuses the same
/// message identity and target session identity and the inbox can deduplicate it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct PendingDelivery {
    pub occurrence_at_ms: i64,
    pub message_id: MessageId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_session_id: Option<SessionId>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct StoredTask {
    pub id: aox_types::ScheduleId,
    pub title: String,
    pub prompt: String,
    pub timing: ScheduleTiming,
    pub target: ScheduleTarget,
    pub status: ScheduleStatus,
    pub scheduled_at_ms: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_delivery: Option<ScheduleDeliveryReceipt>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub delivery_history: Vec<ScheduleDeliveryRecord>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub earlier_records_unavailable: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub earlier_records_pruned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// The next time the delivery floor permits a retry of the same
    /// occurrence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_at_ms: Option<i64>,
    /// An occurrence whose delivery failed. Automatic ticks never retry it;
    /// only `run_now` or the next natural occurrence does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_occurrence_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_delivery: Option<PendingDelivery>,
}

impl StoredTask {
    pub fn view(&self) -> ScheduleView {
        ScheduleView {
            id: self.id,
            title: self.title.clone(),
            prompt: self.prompt.clone(),
            timing: self.timing.clone(),
            target: self.target.clone(),
            status: self.status,
            scheduled_at_ms: self.scheduled_at_ms,
            scheduled_at: format_instant(self.scheduled_at_ms),
            created_at_ms: self.created_at_ms,
            updated_at_ms: self.updated_at_ms,
            last_delivery: self.last_delivery.clone(),
            delivery_count: self.delivery_history.len(),
            last_error: self.last_error.clone(),
        }
    }

    /// Appends one acknowledged delivery and prunes it to the configured bounds.
    pub fn record_delivery(
        &mut self,
        receipt: ScheduleDeliveryReceipt,
        history_days: i64,
        history_records: usize,
    ) {
        let record = ScheduleDeliveryRecord {
            receipt: receipt.clone(),
            prompt: self.prompt.clone(),
        };
        self.delivery_history.push(record);
        self.last_delivery = Some(receipt.clone());
        let floor = receipt.delivered_at_ms - history_days.max(1) * 86_400_000;
        let before = self.delivery_history.len();
        self.delivery_history
            .retain(|record| record.receipt.delivered_at_ms >= floor);
        if self.delivery_history.len() > history_records.max(1) {
            let excess = self.delivery_history.len() - history_records.max(1);
            self.delivery_history.drain(..excess);
        }
        if self.delivery_history.len() != before {
            self.earlier_records_pruned = true;
            self.earlier_records_unavailable = true;
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct StoreFile {
    version: u32,
    tasks: Vec<StoredTask>,
}

pub(crate) fn owner_path(path: &Path) -> PathBuf {
    path.with_extension("owner.json")
}

pub(crate) fn read_owner(path: &Path) -> Option<ScheduleOwner> {
    let bytes = std::fs::read(owner_path(path)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub(crate) fn remove_owner(path: &Path) {
    let _ = std::fs::remove_file(owner_path(path));
}

fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    if pid == std::process::id() {
        return true;
    }
    #[cfg(target_os = "linux")]
    {
        Path::new(&format!("/proc/{pid}")).exists()
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .is_ok_and(|status| status.success())
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .is_ok_and(|out| {
                if !out.status.success() {
                    return true;
                }
                let stdout = String::from_utf8_lossy(&out.stdout);
                stdout.contains(&format!("\"{pid}\""))
            })
    }
}

fn open_lock_file(lock_path: &Path) -> Result<std::fs::File, ScheduleError> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_path)
        .map_err(|error| {
            ScheduleError::new(
                ErrorCode::ScheduleStore,
                format!("cannot open {}: {error}", lock_path.display()),
            )
        })
}

fn owner_conflict(path: &Path, error: impl std::fmt::Display) -> ScheduleError {
    let owner_detail = read_owner(path)
        .map(|owner| {
            format!(
                " (owner pid {}, started_at_ms {})",
                owner.pid, owner.started_at_ms
            )
        })
        .unwrap_or_default();
    ScheduleError::new(
        ErrorCode::ScheduleStore,
        format!(
            "another process owns the schedule store {}{owner_detail}: {error}",
            path.display()
        ),
    )
}

/// Takes the store's lifetime owner lock. A second process fails closed
/// instead of loading and firing the same durable tasks twice.
pub(crate) fn acquire_lock(
    path: &Path,
    mode: ScheduleOpenMode,
    started_at_ms: i64,
) -> Result<std::fs::File, ScheduleError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            ScheduleError::new(
                ErrorCode::ScheduleStore,
                format!("cannot create {}: {error}", parent.display()),
            )
        })?;
    }
    let lock_path = path.with_extension("lock");
    let mut file = open_lock_file(&lock_path)?;
    if let Err(error) = file.try_lock_exclusive() {
        if mode != ScheduleOpenMode::TakeoverIfStale {
            return Err(owner_conflict(path, error));
        }
        if let Some(owner) = read_owner(path) {
            if is_pid_alive(owner.pid) {
                return Err(owner_conflict(path, error));
            }
        }
        drop(file);
        let stale_path = lock_path.with_extension(format!("lock.stale.{}", std::process::id()));
        if std::fs::rename(&lock_path, &stale_path).is_ok() {
            let _ = std::fs::remove_file(&stale_path);
        } else {
            let _ = std::fs::remove_file(&lock_path);
        }
        file = open_lock_file(&lock_path)?;
        if let Err(retry_error) = file.try_lock_exclusive() {
            return Err(owner_conflict(path, retry_error));
        }
    }
    if let Some(owner) = read_owner(path) {
        if mode == ScheduleOpenMode::Exclusive && is_pid_alive(owner.pid) {
            return Err(owner_conflict(path, "owner marker is still active"));
        }
        remove_owner(path);
    }
    let owner = ScheduleOwner {
        pid: std::process::id(),
        started_at_ms,
    };
    if let Ok(bytes) = serde_json::to_vec(&owner) {
        let _ = std::fs::write(owner_path(path), bytes);
    }
    Ok(file)
}

pub(crate) fn load(path: &Path) -> Result<Vec<StoredTask>, ScheduleError> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(ScheduleError::new(
                ErrorCode::ScheduleStore,
                format!("cannot read {}: {error}", path.display()),
            ));
        }
    };
    let file: StoreFile = serde_json::from_slice(&bytes).map_err(|error| {
        ScheduleError::new(
            ErrorCode::ScheduleStore,
            format!("cannot parse {}: {error}", path.display()),
        )
    })?;
    if file.version != STORE_VERSION {
        return Err(ScheduleError::new(
            ErrorCode::ScheduleStore,
            format!(
                "unsupported schedule store version {} in {}",
                file.version,
                path.display()
            ),
        ));
    }
    Ok(file.tasks)
}

pub(crate) fn save(path: &Path, tasks: &[StoredTask]) -> Result<(), ScheduleError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            ScheduleError::new(
                ErrorCode::ScheduleStore,
                format!("cannot create {}: {error}", parent.display()),
            )
        })?;
    }
    let file = StoreFile {
        version: STORE_VERSION,
        tasks: tasks.to_vec(),
    };
    let bytes = serde_json::to_vec_pretty(&file).map_err(|error| {
        ScheduleError::new(
            ErrorCode::ScheduleStore,
            format!("cannot encode the schedule store: {error}"),
        )
    })?;
    let temporary = temporary_path(path);
    std::fs::write(&temporary, bytes).map_err(|error| {
        ScheduleError::new(
            ErrorCode::ScheduleStore,
            format!("cannot write {}: {error}", temporary.display()),
        )
    })?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .open(&temporary)
        .map_err(|error| {
            ScheduleError::new(
                ErrorCode::ScheduleStore,
                format!("cannot reopen {}: {error}", temporary.display()),
            )
        })?;
    let _ = file.sync_all();
    std::fs::rename(&temporary, path).map_err(|error| {
        let _ = std::fs::remove_file(&temporary);
        ScheduleError::new(
            ErrorCode::ScheduleStore,
            format!("cannot replace {}: {error}", path.display()),
        )
    })
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn temporary_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".tmp");
    PathBuf::from(name)
}

pub(crate) const DEFAULT_HISTORY_DAYS: i64 = SCHEDULE_HISTORY_DAYS;
pub(crate) const DEFAULT_HISTORY_RECORDS: usize = SCHEDULE_HISTORY_RECORDS;
