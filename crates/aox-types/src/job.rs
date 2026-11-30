use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::ErrorCode;
use crate::id::JobId;

/// Maximum live jobs one core may keep running at once.
pub const DEFAULT_MAX_ACTIVE_JOBS: usize = 10;
/// Live output kept in memory per job, in UTF-8 bytes.
pub const JOB_RING_BYTES: usize = 256 * 1024;
/// Output kept in memory after a job settles, in UTF-8 bytes.
pub const JOB_SETTLED_BYTES: usize = 16 * 1024;
/// Largest complete completion notice that carries output inline.
pub const JOB_INLINE_BYTES: usize = 2 * 1024;
/// Wait used by `job_output` when `wait` is set without a timeout.
pub const DEFAULT_JOB_WAIT_MS: u64 = 30_000;
/// Hard cap on a model-supplied job wait.
pub const MAX_JOB_WAIT_MS: u64 = 600_000;
/// Longest label line quoted in a completion notice.
pub const JOB_LABEL_MAX_CHARS: usize = 120;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Running,
    Stopping,
    Completed,
    Killed,
    Failed,
}

impl JobStatus {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Stopping => "stopping",
            Self::Completed => "completed",
            Self::Killed => "killed",
            Self::Failed => "failed",
        }
    }

    #[must_use]
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Killed | Self::Failed)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobChannel {
    Stdout,
    Stderr,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct JobChunk {
    pub at: u64,
    pub text: String,
    pub channel: JobChannel,
    #[serde(default, skip_serializing_if = "is_false")]
    pub gap_before: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct JobOutputInfo {
    /// Offset the next appended byte starts at.
    pub total: u64,
    /// Offset of the oldest retained byte; greater than zero after eviction.
    pub earliest: u64,
    /// Complete-stream files the job keeps, when the spill could be opened.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spill_paths: Vec<String>,
}

/// Read-only projection of one background job.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct JobView {
    pub id: JobId,
    pub kind: String,
    pub label: String,
    pub status: JobStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub started_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<i64>,
    pub output: JobOutputInfo,
}

impl JobView {
    /// The one-line qualifier shown beside the status.
    #[must_use]
    pub fn status_detail(&self) -> Option<&str> {
        self.progress.as_deref().or(self.detail.as_deref())
    }

    /// `[status: running, 3/10]`, or `[status: completed, exit code: 0]`.
    #[must_use]
    pub fn status_line(&self) -> String {
        match self.status_detail() {
            Some(detail) => format!("[status: {}, {detail}]", self.status.as_str()),
            None => format!("[status: {}]", self.status.as_str()),
        }
    }

    /// The first non-empty line of the label, bounded for a notice.
    #[must_use]
    pub fn label_line(&self) -> String {
        let line = self
            .label
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("background job");
        truncate_chars(line, crate::job::JOB_LABEL_MAX_CHARS)
    }
}

/// One consuming read. `chunks` are the bytes appended since the model cursor.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JobRead {
    pub chunks: Vec<JobChunk>,
    pub lossy: bool,
    pub job: JobView,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum JobKillOutcome {
    Requested,
    AlreadyFinished,
}

impl JobKillOutcome {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Requested => "cancellation-requested",
            Self::AlreadyFinished => "already-finished",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JobError {
    pub code: ErrorCode,
    pub message: String,
}

impl JobError {
    #[must_use]
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for JobError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.message)
    }
}

impl std::error::Error for JobError {}

fn is_false(value: &bool) -> bool {
    !*value
}

fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut truncated = text.chars().take(limit).collect::<String>();
    truncated.push('…');
    truncated
}

/// Renders one consuming read: stdout first, then every stderr chunk in one
/// marked section. Lost bytes end the read with the spill location.
#[must_use]
pub fn render_job_delta(chunks: &[JobChunk], lossy: bool, spill_paths: &[String]) -> String {
    let out = chunks
        .iter()
        .filter(|chunk| chunk.channel == JobChannel::Stdout)
        .map(|chunk| chunk.text.as_str())
        .collect::<String>();
    let err = chunks
        .iter()
        .filter(|chunk| chunk.channel == JobChannel::Stderr)
        .map(|chunk| chunk.text.as_str())
        .collect::<String>();
    let mut body = out;
    if !err.is_empty() {
        if !body.is_empty() && !body.ends_with('\n') {
            body.push('\n');
        }
        body.push_str("[stderr]\n");
        body.push_str(&err);
    }
    let gap = lossy || chunks.iter().any(|chunk| chunk.gap_before);
    if !gap {
        return body;
    }
    let full = if spill_paths.is_empty() {
        "(unavailable)".to_string()
    } else {
        spill_paths.join(", ")
    };
    if !body.is_empty() && !body.ends_with('\n') {
        body.push('\n');
    }
    body.push_str(&format!(
        "[some output was dropped from memory; full output: {full}]"
    ));
    body
}
