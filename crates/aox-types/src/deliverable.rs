//! Durable, client-only records of presented deliverables and per-turn
//! workspace changes. Neither type enters the model surface.

use serde::{Deserialize, Serialize};

use crate::id::{ToolCallId, TurnId};

/// Maximum files one `present` call may declare.
pub const MAX_PRESENTED_FILES: usize = 8;
/// Maximum changed files carried by one turn summary.
pub const MAX_WORKSPACE_CHANGED_FILES: usize = 500;
/// Inclusive byte cap on a captured file side.
pub const MAX_WORKSPACE_CAPTURE_BYTES: u64 = 2 * 1024 * 1024;
/// Bytes probed for a NUL byte when classifying a file as binary.
pub const WORKSPACE_BINARY_PROBE_BYTES: usize = 8_000;

/// One file declared as a final deliverable.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PresentedFile {
    /// Absolute path of the existing regular file.
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// One file changed during a turn by the agent's own file tools.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceChangedFile {
    /// Path relative to the summary's working directory, or absolute outside it.
    pub path: String,
    /// Slash-separated sort key and label.
    pub display: String,
    pub added: u64,
    pub deleted: u64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub binary: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub oversized: bool,
}

/// Files changed during one top-level turn.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceChangesSummary {
    pub turn: TurnId,
    /// Working directory the `path` values are relative to.
    pub cwd: String,
    /// Changed files in `display` order, capped at [`MAX_WORKSPACE_CHANGED_FILES`].
    pub files: Vec<WorkspaceChangedFile>,
    /// Complete changed-file count, including files omitted by the cap.
    pub total: usize,
    /// Lines added over every changed file, including omitted ones.
    pub added: u64,
    /// Lines deleted over every changed file, including omitted ones.
    pub deleted: u64,
}

/// A successful `present` call, delivered to clients only.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DeliverableView {
    pub turn: TurnId,
    pub call_id: ToolCallId,
    pub files: Vec<PresentedFile>,
}

fn is_false(value: &bool) -> bool {
    !*value
}
