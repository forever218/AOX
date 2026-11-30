//! Resume detection over a recovered session log.
//!
//! Recovery closers close the interrupted turn at write-open, so the log is
//! balanced when a client resumes it. This module only detects whether the
//! next model request may continue that turn without fresh user input.

use aox_types::{ContentBlock, Message, MessageRole, MessageSource};

use crate::event::{SessionEvent, SessionEventData, TurnEndReason};

pub const CONTINUATION_TEXT: &str = "Continue from where you left off.";

/// Whether a resumed session has unfinished model work.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ResumeState {
    /// The last turn completed, or no turn can be continued.
    #[default]
    Balanced,
    /// The last turn was interrupted, aborted, or failed before the model
    /// answered its final message.
    InterruptedTurn,
}

/// Classifies the tail of `events`.
///
/// The last surface message decides: an assistant message means the model
/// finished what it was asked, matching how a persisted response is recorded
/// before the turn boundary is written. Tool results and user prompts leave
/// work for the model. A turn that is still open is interrupted by definition.
#[must_use]
pub fn resume_state(events: &[SessionEvent]) -> ResumeState {
    let mut open_turn = false;
    let mut last_end: Option<TurnEndReason> = None;
    let mut last_role: Option<MessageRole> = None;
    for event in events {
        match &event.data {
            SessionEventData::TurnStart { .. } => {
                open_turn = true;
                last_end = None;
            }
            SessionEventData::TurnEnd { reason, .. } => {
                open_turn = false;
                last_end = Some(reason.clone());
            }
            SessionEventData::UserMessage { message }
            | SessionEventData::DeveloperMessage { message, .. }
            | SessionEventData::SystemMessage { message, .. } => {
                // System and developer rows are context, not turn boundaries.
                if event.surface.is_some() && message.role == MessageRole::User {
                    last_role = Some(MessageRole::User);
                }
            }
            SessionEventData::AssistantMessage { .. } => {
                if event.surface.is_some() {
                    last_role = Some(MessageRole::Assistant);
                }
            }
            SessionEventData::ToolResult { .. }
            | SessionEventData::ToolResultPruned { .. }
            | SessionEventData::ToolResultReplaced { .. } => {
                if event.surface.is_some() {
                    last_role = Some(MessageRole::Tool);
                }
            }
            SessionEventData::CompactionSummary { .. } => {
                if event.surface.is_some() {
                    last_role = Some(MessageRole::User);
                }
            }
            _ => {}
        }
    }
    let unfinished = open_turn
        || matches!(
            last_end,
            Some(
                TurnEndReason::Interrupted
                    | TurnEndReason::Aborted { .. }
                    | TurnEndReason::Error { .. }
            )
        );
    if unfinished && last_role != Some(MessageRole::Assistant) {
        ResumeState::InterruptedTurn
    } else {
        ResumeState::Balanced
    }
}

/// The synthetic user message that asks the model to continue an interrupted
/// turn. It carries a plugin source so clients can hide it from authored input.
#[must_use]
pub fn continuation_message() -> Message {
    Message::new(
        MessageRole::User,
        MessageSource::Plugin {
            name: "aox.context.recovery".to_string(),
        },
        vec![ContentBlock::text(CONTINUATION_TEXT)],
    )
}
