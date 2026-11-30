//! Durable same-session goal contracts shared by the service, tools, and
//! frontends.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::decision::{UserQuestion, UserQuestionOption};
use crate::error::ErrorCode;
use crate::id::GoalId;

/// Round cap used by creates that do not name their own.
pub const DEFAULT_MAX_GOAL_ROUNDS: u32 = 256;
/// Minimum admitted rounds before an autonomous round may report a blocker.
pub const GOAL_BLOCK_MIN_ROUNDS: u32 = 3;

pub const GOAL_BLOCK_QUESTION_ID: &str = "goal-block";
pub const GOAL_BLOCK_APPROVE_LABEL: &str = "Mark blocked";
pub const GOAL_BLOCK_DECLINE_LABEL: &str = "Keep active";

/// Durable lifecycle phase. Activation is process-local and separate.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalPhase {
    Active,
    Paused,
    Blocked,
    Complete,
}

impl GoalPhase {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Blocked => "blocked",
            Self::Complete => "complete",
        }
    }
}

/// Whether this process may automatically continue an active goal.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalActivation {
    Armed,
    #[default]
    Disarmed,
}

impl GoalActivation {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Armed => "armed",
            Self::Disarmed => "disarmed",
        }
    }
}

/// Machine-routable and human-readable explanation for a blocked goal.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GoalBlockReason {
    pub code: String,
    pub message: String,
}

/// Compare-and-set identity for one exact goal revision.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct GoalRef {
    pub id: GoalId,
    pub revision: u32,
}

/// Full durable state written by every non-clear goal mutation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GoalSnapshot {
    pub id: GoalId,
    pub revision: u32,
    pub objective: String,
    pub phase: GoalPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<GoalBlockReason>,
    pub max_goal_rounds: u32,
}

impl GoalSnapshot {
    #[must_use]
    pub fn reference(&self) -> GoalRef {
        GoalRef {
            id: self.id,
            revision: self.revision,
        }
    }
}

/// Goal state-changing verbs recorded in the durable change.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalOperation {
    Create,
    Edit,
    Pause,
    Resume,
    Complete,
    Block,
    Clear,
}

impl GoalOperation {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Edit => "edit",
            Self::Pause => "pause",
            Self::Resume => "resume",
            Self::Complete => "complete",
            Self::Block => "block",
            Self::Clear => "clear",
        }
    }
}

/// Durable goal mutation: a complete post-mutation snapshot or a clear
/// tombstone.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GoalChange {
    Snapshot {
        operation: GoalOperation,
        goal: GoalSnapshot,
        rounds_started: u32,
        created_at: i64,
        updated_at: i64,
    },
    Clear {
        cleared: GoalRef,
        cleared_at: i64,
    },
}

impl GoalChange {
    #[must_use]
    pub fn operation(&self) -> GoalOperation {
        match self {
            Self::Snapshot { operation, .. } => *operation,
            Self::Clear { .. } => GoalOperation::Clear,
        }
    }

    #[must_use]
    pub fn reference(&self) -> GoalRef {
        match self {
            Self::Snapshot { goal, .. } => goal.reference(),
            Self::Clear { cleared, .. } => *cleared,
        }
    }
}

/// Current goal with its derived counters and process-local activation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GoalView {
    pub id: GoalId,
    pub revision: u32,
    pub objective: String,
    pub phase: GoalPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<GoalBlockReason>,
    pub max_goal_rounds: u32,
    pub rounds_started: u32,
    pub created_at: i64,
    pub updated_at: i64,
    pub activation: GoalActivation,
}

impl GoalView {
    #[must_use]
    pub fn from_parts(
        goal: &GoalSnapshot,
        rounds_started: u32,
        created_at: i64,
        updated_at: i64,
        activation: GoalActivation,
    ) -> Self {
        Self {
            id: goal.id,
            revision: goal.revision,
            objective: goal.objective.clone(),
            phase: goal.phase,
            blocked_reason: goal.blocked_reason.clone(),
            max_goal_rounds: goal.max_goal_rounds,
            rounds_started,
            created_at,
            updated_at,
            activation,
        }
    }

    #[must_use]
    pub fn reference(&self) -> GoalRef {
        GoalRef {
            id: self.id,
            revision: self.revision,
        }
    }
}

/// One accepted mutation returned to the caller that appends the durable
/// change. `view` is absent for a clear.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GoalMutation {
    pub change: GoalChange,
    pub view: Option<GoalView>,
}

/// Runtime authority observed in the current turn.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum GoalAuthority {
    #[default]
    None,
    DirectHuman,
    GoalRound {
        goal_id: GoalId,
        revision: u32,
        round: u32,
    },
}

/// A rejected goal read or mutation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GoalError {
    pub code: ErrorCode,
    pub message: String,
}

impl GoalError {
    #[must_use]
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for GoalError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.message)
    }
}

impl std::error::Error for GoalError {}

/// Normalizes an objective at the domain boundary.
pub fn normalize_goal_objective(objective: &str) -> Result<String, GoalError> {
    let objective = objective.trim();
    if objective.is_empty() {
        return Err(GoalError::new(
            ErrorCode::GoalInvalid,
            "goal objective must be a non-empty string",
        ));
    }
    Ok(objective.to_string())
}

/// Validates a positive round cap.
pub fn validate_goal_max_rounds(max_goal_rounds: u32) -> Result<u32, GoalError> {
    if max_goal_rounds == 0 {
        return Err(GoalError::new(
            ErrorCode::GoalInvalid,
            "max_goal_rounds must be a positive integer",
        ));
    }
    Ok(max_goal_rounds)
}

/// Validates and normalizes a blocker explanation.
pub fn normalize_goal_block_reason(
    code: &str,
    message: &str,
) -> Result<GoalBlockReason, GoalError> {
    let valid_code = !code.is_empty()
        && code.as_bytes()[0].is_ascii_lowercase()
        && code
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && !code.contains("--")
        && !code.ends_with('-');
    if !valid_code {
        return Err(GoalError::new(
            ErrorCode::GoalInvalid,
            "goal blocked_reason code must be lower-kebab-case",
        ));
    }
    let message = message.trim();
    if message.is_empty() {
        return Err(GoalError::new(
            ErrorCode::GoalInvalid,
            "goal blocked_reason message must be non-empty",
        ));
    }
    Ok(GoalBlockReason {
        code: code.to_string(),
        message: message.to_string(),
    })
}

/// The single confirmation question a blocked goal asks the user.
#[must_use]
pub fn goal_block_question(reason: &str) -> UserQuestion {
    UserQuestion {
        id: GOAL_BLOCK_QUESTION_ID.to_string(),
        header: "Goal".to_string(),
        question: format!("Mark the goal blocked? Reason: {}", reason.trim()),
        options: vec![
            UserQuestionOption {
                label: GOAL_BLOCK_APPROVE_LABEL.to_string(),
                description: "Record the blocker and stop automatic continuation.".to_string(),
            },
            UserQuestionOption {
                label: GOAL_BLOCK_DECLINE_LABEL.to_string(),
                description: "Leave the goal active and keep working.".to_string(),
            },
        ],
        multi_select: false,
    }
}
