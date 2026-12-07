use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::id::{ApprovalId, ToolCallId};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    /// Auto-approves ordinary, workspace-bounded calls. This is the V2 default.
    Auto,
    /// Manual mode: unlisted tools ask. Kept as an explicit opt-in.
    #[serde(alias = "manual", alias = "ask")]
    Default,
    #[serde(alias = "acceptEdits", alias = "accept-edits")]
    AcceptEdits,
    Plan,
    #[serde(alias = "bypassPermissions", alias = "bypass-permissions")]
    BypassPermissions,
    #[serde(alias = "dontAsk", alias = "dont-ask")]
    DontAsk,
}

impl PermissionMode {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Default => "default",
            Self::AcceptEdits => "accept_edits",
            Self::Plan => "plan",
            Self::BypassPermissions => "bypass_permissions",
            Self::DontAsk => "dont_ask",
        }
    }

    /// Parses the snake_case name or its common camelCase spelling.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        let normalized = value.trim().to_ascii_lowercase().replace('-', "_");
        match normalized.as_str() {
            "auto" => Some(Self::Auto),
            "default" | "manual" | "ask" => Some(Self::Default),
            "accept_edits" | "acceptedits" => Some(Self::AcceptEdits),
            "plan" => Some(Self::Plan),
            "bypass_permissions" | "bypasspermissions" => Some(Self::BypassPermissions),
            "dont_ask" | "dontask" => Some(Self::DontAsk),
            _ => None,
        }
    }

    /// Higher values are more restrictive; embedded agents may only tighten
    /// the mode they inherit.
    #[must_use]
    pub fn strictness(self) -> u8 {
        match self {
            Self::BypassPermissions => 1,
            Self::Auto => 2,
            Self::AcceptEdits => 3,
            Self::Default => 4,
            Self::DontAsk => 5,
            Self::Plan => 6,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxMode {
    #[serde(alias = "read-only", alias = "readOnly")]
    ReadOnly,
    #[default]
    #[serde(alias = "workspace-write", alias = "workspaceWrite")]
    WorkspaceWrite,
    #[serde(alias = "danger-full-access", alias = "dangerFullAccess")]
    DangerFullAccess,
}

impl SandboxMode {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::WorkspaceWrite => "workspace_write",
            Self::DangerFullAccess => "danger_full_access",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        let normalized = value.trim().to_ascii_lowercase().replace('-', "_");
        match normalized.as_str() {
            "read_only" | "readonly" => Some(Self::ReadOnly),
            "workspace_write" | "workspacewrite" => Some(Self::WorkspaceWrite),
            "danger_full_access" | "dangerfullaccess" => Some(Self::DangerFullAccess),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionBehavior {
    Allow,
    Ask,
    Deny,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PermissionDecision {
    Allow {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        updated_input: Option<Value>,
    },
    Ask {
        reason: String,
    },
    Deny {
        reason: String,
    },
    Passthrough,
}

impl PermissionDecision {
    #[must_use]
    pub fn allow() -> Self {
        Self::Allow {
            updated_input: None,
        }
    }

    #[must_use]
    pub fn ask(reason: impl Into<String>) -> Self {
        Self::Ask {
            reason: reason.into(),
        }
    }

    #[must_use]
    pub fn deny(reason: impl Into<String>) -> Self {
        Self::Deny {
            reason: reason.into(),
        }
    }

    #[must_use]
    pub fn behavior(&self) -> PermissionBehavior {
        match self {
            Self::Allow { .. } => PermissionBehavior::Allow,
            Self::Ask { .. } => PermissionBehavior::Ask,
            Self::Deny { .. } => PermissionBehavior::Deny,
            Self::Passthrough => PermissionBehavior::Allow,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub id: ApprovalId,
    pub call_id: ToolCallId,
    pub tool_name: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_preview: Option<Value>,
}

impl ApprovalRequest {
    #[must_use]
    pub fn new(
        call_id: ToolCallId,
        tool_name: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            id: ApprovalId::new(),
            call_id,
            tool_name: tool_name.into(),
            reason: reason.into(),
            input_preview: None,
        }
    }

    #[must_use]
    pub fn with_preview(mut self, input_preview: Value) -> Self {
        self.input_preview = Some(input_preview);
        self
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalOutcome {
    AllowedOnce,
    AllowedAlways,
    Rejected,
    Cancelled,
    Unavailable,
}

/// One selectable answer to a user question. The label is both the
/// user-facing text and the model-facing value.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct UserQuestionOption {
    pub label: String,
    pub description: String,
}

/// A structured question presented to the user.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct UserQuestion {
    pub id: String,
    /// Short tab/heading label.
    pub header: String,
    pub question: String,
    pub options: Vec<UserQuestionOption>,
    #[serde(default, rename = "multiSelect")]
    pub multi_select: bool,
}

/// How the question should be presented. The intent changes presentation only;
/// answer encoding is identical.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestionIntent {
    #[default]
    Plain,
    /// A plan awaiting an approve or keep-planning decision.
    PlanReview,
    /// An action needing an approve/reject decision.
    Approval,
}

/// One blocking question request. Tool callers set `Plain`; plan review,
/// goal blockers, and review denials may set another intent and a detail.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct UserQuestionRequest {
    pub call_id: ToolCallId,
    pub intent: QuestionIntent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub questions: Vec<UserQuestion>,
}

/// One answer to one question. An empty selection with no custom text is the
/// only encoding of a skipped question.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct UserAnswer {
    pub id: String,
    #[serde(default)]
    pub selected: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct UserAnswerBatch {
    #[serde(default)]
    pub answers: Vec<UserAnswer>,
}

impl UserAnswerBatch {
    /// Rejects missing, duplicate, unknown, or out-of-range answers.
    pub fn validate(&self, questions: &[UserQuestion]) -> Result<(), String> {
        let mut seen = std::collections::BTreeSet::new();
        for answer in &self.answers {
            let Some(question) = questions.iter().find(|question| question.id == answer.id) else {
                return Err(format!("unknown question id: {}", answer.id));
            };
            if !seen.insert(answer.id.as_str()) {
                return Err(format!("duplicate answer for question: {}", answer.id));
            }
            let mut selected = std::collections::BTreeSet::new();
            for label in &answer.selected {
                if !question.options.iter().any(|option| option.label == *label) {
                    return Err(format!(
                        "answer for {} selects an unknown option: {label}",
                        answer.id
                    ));
                }
                if !selected.insert(label.as_str()) {
                    return Err(format!("answer for {} repeats an option", answer.id));
                }
            }
            if !question.multi_select && answer.selected.len() > 1 {
                return Err(format!("question {} accepts only one selection", answer.id));
            }
            if !question.multi_select
                && answer
                    .custom
                    .as_deref()
                    .is_some_and(|custom| !custom.trim().is_empty())
                && !answer.selected.is_empty()
            {
                return Err(format!(
                    "question {} cannot combine a custom answer with a selection",
                    answer.id
                ));
            }
            if answer
                .custom
                .as_deref()
                .is_some_and(|custom| custom.trim().is_empty())
            {
                return Err(format!("question {} has an empty custom answer", answer.id));
            }
        }
        for question in questions {
            if !seen.contains(question.id.as_str()) {
                return Err(format!("question {} is unanswered", question.id));
            }
        }
        Ok(())
    }
}

/// Parses and validates the `ask_user` arguments. Ids, headers, question
/// text, and option labels are trimmed; duplicates and empty values fail.
pub fn parse_user_questions(value: &Value) -> Result<Vec<UserQuestion>, String> {
    let raw = value
        .get("questions")
        .and_then(Value::as_array)
        .filter(|questions| (1..=4).contains(&questions.len()))
        .ok_or_else(|| "questions must be an array of one to four questions".to_string())?;
    let mut ids = std::collections::BTreeSet::new();
    let mut questions = Vec::with_capacity(raw.len());
    for (index, item) in raw.iter().enumerate() {
        let id = required_question_text(item, index, "id")?;
        if !ids.insert(id.to_string()) {
            return Err(format!("duplicate question id: {id}"));
        }
        let header = required_question_text(item, index, "header")?;
        let question = required_question_text(item, index, "question")?;
        let options = item
            .get("options")
            .and_then(Value::as_array)
            .filter(|options| (2..=4).contains(&options.len()))
            .ok_or_else(|| {
                format!("questions[{index}].options must contain two to four options")
            })?;
        let mut labels = std::collections::BTreeSet::new();
        let mut parsed = Vec::with_capacity(options.len());
        for (option_index, option) in options.iter().enumerate() {
            let label = option
                .get("label")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|label| !label.is_empty())
                .ok_or_else(|| {
                    format!("questions[{index}].options[{option_index}].label must be non-empty")
                })?;
            if !labels.insert(label.to_string()) {
                return Err(format!(
                    "questions[{index}] repeats the option label '{label}'"
                ));
            }
            let description = option
                .get("description")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default();
            parsed.push(UserQuestionOption {
                label: label.to_string(),
                description: description.to_string(),
            });
        }
        let multi_select = match item.get("multiSelect") {
            None => false,
            Some(Value::Bool(value)) => *value,
            Some(_) => return Err(format!("questions[{index}].multiSelect must be a boolean")),
        };
        questions.push(UserQuestion {
            id: id.to_string(),
            header: header.to_string(),
            question: question.to_string(),
            options: parsed,
            multi_select,
        });
    }
    Ok(questions)
}

fn required_question_text<'a>(
    item: &'a Value,
    index: usize,
    field: &str,
) -> Result<&'a str, String> {
    item.get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("questions[{index}].{field} must be a non-empty string"))
}

/// The result of asking the user.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum QuestionOutcome {
    Answered(UserAnswerBatch),
    Cancelled,
    Unavailable,
}

/// The tool that submits a Markdown plan for approval while plan mode is on.
pub const EXIT_PLAN_MODE_TOOL: &str = "exit_plan_mode";
pub const PLAN_REVIEW_QUESTION_ID: &str = "plan-review";
pub const PLAN_APPROVE_LABEL: &str = "Approve";
pub const PLAN_KEEP_PLANNING_LABEL: &str = "Keep planning";

/// The single question a plan review presents. The plan itself is the request
/// detail; these options are the only valid answers.
#[must_use]
pub fn plan_review_question() -> UserQuestion {
    UserQuestion {
        id: PLAN_REVIEW_QUESTION_ID.to_string(),
        header: "Plan".to_string(),
        question: "Do you approve this plan?".to_string(),
        options: vec![
            UserQuestionOption {
                label: PLAN_APPROVE_LABEL.to_string(),
                description: "Leave plan mode and start implementing.".to_string(),
            },
            UserQuestionOption {
                label: PLAN_KEEP_PLANNING_LABEL.to_string(),
                description: "Keep planning and revise the approach.".to_string(),
            },
        ],
        multi_select: false,
    }
}

/// Parses and validates the `exit_plan_mode` argument. The plan is trimmed and
/// must start with a level-1 Markdown heading.
pub fn parse_plan_argument(value: &Value) -> Result<String, String> {
    let plan = value
        .get("plan")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|plan| !plan.is_empty())
        .ok_or_else(|| "plan must be a non-empty Markdown string".to_string())?;
    if !plan.starts_with("# ") {
        return Err("plan must start with a level-1 Markdown heading ('# ')".to_string());
    }
    Ok(plan.to_string())
}

impl ApprovalOutcome {
    #[must_use]
    pub fn is_allowed(self) -> bool {
        matches!(self, Self::AllowedOnce | Self::AllowedAlways)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AbortReason {
    UserCancel,
    Interrupt,
    SiblingError,
    StreamingFallback,
    Disposed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiErrorClass {
    Retryable,
    Fallback,
    Fatal,
    Abort,
}
