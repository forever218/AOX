use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::ErrorCode;
use crate::id::{MessageId, ScheduleId, SessionId};

/// Shortest spacing between two deliveries of one recurring task.
pub const MIN_SCHEDULE_INTERVAL_SECONDS: u64 = 60;
/// Longest accepted task title, in characters.
pub const MAX_SCHEDULE_TITLE_CHARS: usize = 120;
/// Delivery receipts older than this window are pruned when one is appended.
pub const SCHEDULE_HISTORY_DAYS: i64 = 30;
/// Newest delivery receipts retained per task.
pub const SCHEDULE_HISTORY_RECORDS: usize = 200;

/// Timing selector accepted by create and edit. Stored tasks keep the same
/// normalized value; every kind names exactly one selector.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScheduleTiming {
    /// One delivery after a positive delay from acceptance.
    After { after_seconds: u64 },
    /// One delivery at an absolute RFC 3339 instant with an offset.
    At { at: String },
    /// Recurring at a fixed interval measured from acceptance.
    Every { every_seconds: u64 },
    /// Recurring at a local wall-clock time in an IANA zone.
    Daily { time: String, time_zone: String },
    /// Recurring on selected ISO weekdays at a local wall-clock time.
    Weekly {
        time: String,
        time_zone: String,
        weekdays: Vec<u8>,
    },
    /// Five-field cron recurring in an IANA zone.
    Cron {
        expression: String,
        time_zone: String,
    },
    /// A bounded RFC 5545 RRULE with a DTSTART anchor.
    #[serde(rename = "rrule")]
    RRule { rrule: String },
}

impl ScheduleTiming {
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::After { .. } => "after",
            Self::At { .. } => "at",
            Self::Every { .. } => "every",
            Self::Daily { .. } => "daily",
            Self::Weekly { .. } => "weekly",
            Self::Cron { .. } => "cron",
            Self::RRule { .. } => "rrule",
        }
    }

    #[must_use]
    pub fn is_recurring(&self) -> bool {
        !matches!(self, Self::After { .. } | Self::At { .. })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleStatus {
    Active,
    Paused,
    Ended,
}

impl ScheduleStatus {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Ended => "ended",
        }
    }
}

/// Stored delivery destination. A `new_once` target reserves its Session id at
/// creation and keeps it; a `new` target creates a fresh Session per delivery.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScheduleTarget {
    Session {
        session_id: SessionId,
    },
    NewOnce {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
    },
    New {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
    },
}

/// Destination accepted by create and edit; the service reserves the
/// `new_once` Session id.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScheduleTargetRequest {
    Session {
        session_id: SessionId,
    },
    NewOnce {
        #[serde(default)]
        cwd: Option<String>,
    },
    New {
        #[serde(default)]
        cwd: Option<String>,
    },
}

impl ScheduleTarget {
    #[must_use]
    pub fn session_id(&self) -> Option<SessionId> {
        match self {
            Self::Session { session_id } | Self::NewOnce { session_id, .. } => Some(*session_id),
            Self::New { .. } => None,
        }
    }

    #[must_use]
    pub fn cwd(&self) -> Option<&str> {
        match self {
            Self::Session { .. } => None,
            Self::NewOnce { cwd, .. } | Self::New { cwd } => cwd.as_deref(),
        }
    }

    #[must_use]
    pub fn summary(&self) -> String {
        match self {
            Self::Session { session_id } => format!("session {session_id}"),
            Self::NewOnce { session_id, .. } => format!("new session once {session_id}"),
            Self::New { .. } => "new session each run".to_string(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ScheduleDeliveryReceipt {
    pub scheduled_at_ms: i64,
    pub delivered_at_ms: i64,
    pub message_id: MessageId,
    pub target_session_id: SessionId,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ScheduleDeliveryRecord {
    #[serde(flatten)]
    pub receipt: ScheduleDeliveryReceipt,
    pub prompt: String,
}

/// Read-only projection used by tools and the TUI.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ScheduleView {
    pub id: ScheduleId,
    pub title: String,
    pub prompt: String,
    pub timing: ScheduleTiming,
    pub target: ScheduleTarget,
    pub status: ScheduleStatus,
    pub scheduled_at_ms: i64,
    /// Canonical RFC 3339 UTC representation of `scheduled_at_ms`.
    pub scheduled_at: String,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_delivery: Option<ScheduleDeliveryReceipt>,
    pub delivery_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ScheduleCreateRequest {
    pub title: String,
    pub prompt: String,
    pub timing: ScheduleTiming,
    #[serde(default)]
    pub target: Option<ScheduleTargetRequest>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct SchedulePatch {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub timing: Option<ScheduleTiming>,
    #[serde(default)]
    pub target: Option<ScheduleTargetRequest>,
    /// `Some(false)` pauses; `Some(true)` resumes a paused task.
    #[serde(default)]
    pub active: Option<bool>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScheduleError {
    pub code: ErrorCode,
    pub message: String,
}

impl ScheduleError {
    #[must_use]
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for ScheduleError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.message)
    }
}

impl std::error::Error for ScheduleError {}

/// The fixed framing around a delivered instruction. The prompt is stored
/// verbatim and is model-visible across deliveries.
#[must_use]
pub fn schedule_reminder_text(prompt: &str) -> String {
    format!(
        "[SCHEDULE REMINDER]\nThis is a scheduled message from the user.\n\n{}",
        prompt.trim()
    )
}
