//! Core contracts shared by every AOX crate.
#![forbid(unsafe_code)]

mod attachment;
mod browser;
mod content;
mod decision;
mod deliverable;
mod error;
mod goal;
mod id;
mod job;
mod media;
mod message;
mod model;
mod net;
mod path;
mod redact;
mod schedule;
mod todo;
mod tool;
mod usage;

pub use attachment::{
    render_context_attachments, AttachmentError, AttachmentId, AttachmentSource, ContextAttachment,
    FileAttachmentRef, ImageAttachmentRef, OriginalDimensions, MAX_ATTACHMENT_FILE_BYTES,
    MAX_CONTEXT_ATTACHMENTS, MAX_CONTEXT_ATTACHMENT_BYTES,
};
pub use browser::BrowserPreset;
pub use content::{ContentBlock, ToolErrorInfo, ToolResult};
pub use decision::{
    parse_plan_argument, parse_user_questions, plan_review_question, AbortReason, ApiErrorClass,
    ApprovalOutcome, ApprovalRequest, PermissionBehavior, PermissionDecision, PermissionMode,
    QuestionIntent, QuestionOutcome, SandboxMode, UserAnswer, UserAnswerBatch, UserQuestion,
    UserQuestionOption, UserQuestionRequest, EXIT_PLAN_MODE_TOOL, PLAN_APPROVE_LABEL,
    PLAN_KEEP_PLANNING_LABEL, PLAN_REVIEW_QUESTION_ID,
};
pub use deliverable::{
    DeliverableView, PresentedFile, WorkspaceChangedFile, WorkspaceChangesSummary,
    MAX_PRESENTED_FILES, MAX_WORKSPACE_CAPTURE_BYTES, MAX_WORKSPACE_CHANGED_FILES,
    WORKSPACE_BINARY_PROBE_BYTES,
};
pub use error::{AoxError, ErrorCode, MessageKey};
pub use goal::{
    goal_block_question, normalize_goal_block_reason, normalize_goal_objective,
    validate_goal_max_rounds, GoalActivation, GoalAuthority, GoalBlockReason, GoalChange,
    GoalError, GoalMutation, GoalOperation, GoalPhase, GoalRef, GoalSnapshot, GoalView,
    DEFAULT_MAX_GOAL_ROUNDS, GOAL_BLOCK_APPROVE_LABEL, GOAL_BLOCK_DECLINE_LABEL,
    GOAL_BLOCK_MIN_ROUNDS, GOAL_BLOCK_QUESTION_ID,
};
pub use id::{
    ApprovalId, EventSeq, GoalId, IdError, JobId, MessageId, ScheduleId, SessionId, StepId,
    ToolCallId, TurnId,
};
pub use job::{
    render_job_delta, JobChannel, JobChunk, JobError, JobKillOutcome, JobOutputInfo, JobRead,
    JobStatus, JobView, DEFAULT_JOB_WAIT_MS, DEFAULT_MAX_ACTIVE_JOBS, JOB_INLINE_BYTES,
    JOB_LABEL_MAX_CHARS, JOB_RING_BYTES, JOB_SETTLED_BYTES, MAX_JOB_WAIT_MS,
};
pub use media::{supported_image_mime, MAX_IMAGE_BASE64_BYTES, MAX_MEDIA_PER_REQUEST};
pub use message::{Message, MessageRole, MessageSource};
pub use model::{
    model_context_window, model_info, model_max_output_tokens, model_price, resolve_model_alias,
    ModelInfo, ModelPrice, ModelSelection, DEFAULT_CONTEXT_WINDOW, DEFAULT_MAX_OUTPUT_TOKENS,
    MODEL_CATALOG,
};
pub use net::{is_private_address, normalized_host};
pub use path::{display_path, plain_path};
pub use redact::{redact_secrets, redact_value};
pub use schedule::{
    schedule_reminder_text, ScheduleCreateRequest, ScheduleDeliveryReceipt, ScheduleDeliveryRecord,
    ScheduleError, SchedulePatch, ScheduleStatus, ScheduleTarget, ScheduleTargetRequest,
    ScheduleTiming, ScheduleView, MAX_SCHEDULE_TITLE_CHARS, MIN_SCHEDULE_INTERVAL_SECONDS,
    SCHEDULE_HISTORY_DAYS, SCHEDULE_HISTORY_RECORDS,
};
pub use todo::{TodoCounts, TodoItem, TodoStatus};
pub use tool::ToolSchema;
pub use usage::TokenUsage;
