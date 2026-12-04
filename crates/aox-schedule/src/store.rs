use std::fs::OpenOptions;
use std::path::{Path, PathBuf};

use aox_types::{
    ErrorCode, MessageId, ScheduleDeliveryReceipt, ScheduleDeliveryRecord, ScheduleError,
    ScheduleStatus, ScheduleTarget, ScheduleTiming, ScheduleView, SCHEDULE_HISTORY_DAYS,
    SCHEDULE_HISTORY_RECORDS,
};
use fs2::FileExt;
use serde::{Deserialize, Serialize};

use crate::timing::format_instant;

const STORE_VERSION: u32 = 1;

/// A delivery reserved before it is attempted, so a retry reuses the same
/// message identity and the target inbox can deduplicate it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct PendingDelivery {
    pub occurrence_at_ms: i64,
    pub message_id: MessageId,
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

/// Takes the store's lifetime owner lock. A second process fails closed
/// instead of loading and firing the same durable tasks twice.
pub(crate) fn acquire_lock(path: &Path) -> Result<std::fs::File, ScheduleError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            ScheduleError::new(
                ErrorCode::ScheduleStore,
                format!("cannot create {}: {error}", parent.display()),
            )
        })?;
    }
    let lock_path = path.with_extension("lock");
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|error| {
            ScheduleError::new(
                ErrorCode::ScheduleStore,
                format!("cannot open {}: {error}", lock_path.display()),
            )
        })?;
    file.try_lock_exclusive().map_err(|error| {
        ScheduleError::new(
            ErrorCode::ScheduleStore,
            format!(
                "another process owns the schedule store {}: {error}",
                path.display()
            ),
        )
    })?;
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
