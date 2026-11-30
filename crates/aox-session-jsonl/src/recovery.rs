use std::collections::BTreeSet;

use aox_session::{NewSessionEvent, SessionEvent, SessionEventData, SurfaceOp, TurnEndReason};
use aox_types::{ApprovalId, ApprovalOutcome, ErrorCode, StepId, ToolCallId, ToolResult, TurnId};

const TOOL_NOT_STARTED: ErrorCode = ErrorCode::ToolNotStarted;
const TOOL_OUTCOME_UNKNOWN: ErrorCode = ErrorCode::ToolOutcomeUnknown;
const INTERRUPTED_NOT_STARTED_TEXT: &str =
    "The tool call was interrupted before AOX recorded it as started. Retry it if it is still needed.";
const INTERRUPTED_OUTCOME_UNKNOWN_TEXT: &str =
    "The tool call was interrupted after it was recorded, but no result was durably recorded. Its outcome is unknown. Decide whether to retry from the tool semantics: retry only if the operation is read-only or idempotent; if it may have side effects, first verify external state or ask the user. Do not retry blindly.";
const FORKED_NOT_STARTED_TEXT: &str =
    "The history inherited by this branch has no record of this tool call starting. The parent session may have executed it after the fork point. Decide whether to retry from the tool semantics: retry only if the operation is read-only or idempotent; if it may have side effects, first verify external state or ask the user. Do not retry blindly.";
const FORKED_OUTCOME_UNKNOWN_TEXT: &str =
    "The history inherited by this branch records this tool call starting but does not include its result. The parent session may have completed it after the fork point. Decide whether to retry from the tool semantics: retry only if the operation is read-only or idempotent; if it may have side effects, first verify external state or ask the user. Do not retry blindly.";

#[derive(Clone, Copy)]
pub(crate) enum RecoveryCause {
    Interrupted,
    Forked,
}

impl RecoveryCause {
    fn end_reason(self) -> TurnEndReason {
        match self {
            Self::Interrupted => TurnEndReason::Interrupted,
            Self::Forked => TurnEndReason::Forked,
        }
    }

    fn not_started_text(self) -> &'static str {
        match self {
            Self::Interrupted => INTERRUPTED_NOT_STARTED_TEXT,
            Self::Forked => FORKED_NOT_STARTED_TEXT,
        }
    }

    fn unknown_text(self) -> &'static str {
        match self {
            Self::Interrupted => INTERRUPTED_OUTCOME_UNKNOWN_TEXT,
            Self::Forked => FORKED_OUTCOME_UNKNOWN_TEXT,
        }
    }
}

struct PendingCall {
    id: ToolCallId,
    turn: TurnId,
    step: StepId,
}

struct StartedCall {
    id: ToolCallId,
    turn: TurnId,
    step: StepId,
}

pub(crate) fn recovery_events(events: &[SessionEvent]) -> Vec<NewSessionEvent> {
    recovery_events_with_cause(events, RecoveryCause::Interrupted)
}

pub(crate) fn fork_closers(events: &[SessionEvent]) -> Vec<NewSessionEvent> {
    recovery_events_with_cause(events, RecoveryCause::Forked)
}

fn recovery_events_with_cause(
    events: &[SessionEvent],
    cause: RecoveryCause,
) -> Vec<NewSessionEvent> {
    let mut turn: Option<TurnId> = None;
    let mut step: Option<StepId> = None;
    let mut declared: Vec<PendingCall> = Vec::new();
    let mut started: Vec<StartedCall> = Vec::new();
    let mut completed: BTreeSet<ToolCallId> = BTreeSet::new();
    let mut settled: BTreeSet<ToolCallId> = BTreeSet::new();
    let mut saw_start_marker = false;
    let mut approvals: Vec<ApprovalId> = Vec::new();
    let mut compaction: Option<TurnId> = None;

    for event in events {
        match &event.data {
            SessionEventData::CompactionStart { turn: value } => compaction = Some(*value),
            SessionEventData::CompactionEnd { .. } => compaction = None,
            SessionEventData::TurnStart { turn: value } => {
                turn = Some(*value);
                step = None;
                declared.clear();
                started.clear();
                completed.clear();
                settled.clear();
            }
            SessionEventData::TurnEnd { .. } => {
                turn = None;
                step = None;
                declared.clear();
                started.clear();
                completed.clear();
                settled.clear();
            }
            SessionEventData::StepStart { step: value, .. } => step = Some(*value),
            SessionEventData::StepEnd { .. } => {
                step = None;
                declared.clear();
                started.clear();
                completed.clear();
                settled.clear();
            }
            SessionEventData::AssistantMessage {
                turn: event_turn,
                step: event_step,
                message,
                interrupted,
                ..
            } if !*interrupted => {
                for block in &message.content {
                    if let aox_types::ContentBlock::ToolCall { id, .. } = block {
                        if !declared.iter().any(|pending| pending.id == *id) {
                            declared.push(PendingCall {
                                id: id.clone(),
                                turn: *event_turn,
                                step: *event_step,
                            });
                        }
                    }
                }
            }
            SessionEventData::ToolStarted {
                turn: event_turn,
                step: event_step,
                call_id,
            } => {
                saw_start_marker = true;
                if !started.iter().any(|call| call.id == *call_id) {
                    started.push(StartedCall {
                        id: call_id.clone(),
                        turn: *event_turn,
                        step: *event_step,
                    });
                }
            }
            SessionEventData::ToolResult {
                turn: event_turn,
                step: event_step,
                result,
            } if event
                .surface
                .as_ref()
                .is_none_or(|surface| matches!(surface.op, SurfaceOp::Append)) =>
            {
                let matches_declared = declared.iter().any(|pending| {
                    pending.id == result.call_id
                        && pending.turn == *event_turn
                        && pending.step == *event_step
                });
                if matches_declared && event.surface.is_some() {
                    completed.insert(result.call_id.clone());
                }
                if matches_declared
                    || started.iter().any(|call| {
                        call.id == result.call_id
                            && call.turn == *event_turn
                            && call.step == *event_step
                    })
                {
                    settled.insert(result.call_id.clone());
                }
            }
            SessionEventData::ApprovalAsked { request } => {
                if !approvals.contains(&request.id) {
                    approvals.push(request.id);
                }
            }
            SessionEventData::ApprovalDecided { id, .. } => {
                approvals.retain(|open| open != id);
            }
            _ => {}
        }
    }

    let mut out = Vec::new();
    if let Some(turn) = compaction {
        out.push(NewSessionEvent::new(SessionEventData::CompactionEnd {
            turn,
            error: Some("compaction interrupted".to_string()),
            usage: None,
        }));
    }
    for id in approvals {
        out.push(NewSessionEvent::new(SessionEventData::ApprovalDecided {
            id,
            outcome: ApprovalOutcome::Cancelled,
            rule: None,
        }));
    }
    let Some(turn) = turn else {
        return out;
    };
    let declared_ids = declared
        .iter()
        .map(|pending| pending.id.clone())
        .collect::<BTreeSet<_>>();
    for pending in declared {
        if completed.contains(&pending.id) {
            continue;
        }
        let (code, text) = if started.iter().any(|call| call.id == pending.id) || !saw_start_marker
        {
            (TOOL_OUTCOME_UNKNOWN, cause.unknown_text())
        } else {
            (TOOL_NOT_STARTED, cause.not_started_text())
        };
        out.push(NewSessionEvent::visible(SessionEventData::ToolResult {
            turn: pending.turn,
            step: pending.step,
            result: ToolResult::error(pending.id, code, text),
        }));
    }
    // A streamed call can record durable intent before its assistant message
    // exists. There is no surface tool_use to pair, so close it without a
    // model-visible row; the outcome is still unknown.
    for call in started {
        if declared_ids.contains(&call.id) || settled.contains(&call.id) {
            continue;
        }
        out.push(NewSessionEvent::new(SessionEventData::ToolResult {
            turn: call.turn,
            step: call.step,
            result: ToolResult::error(call.id, TOOL_OUTCOME_UNKNOWN, cause.unknown_text()),
        }));
    }
    if let Some(step) = step {
        out.push(NewSessionEvent::new(SessionEventData::StepEnd {
            turn,
            step,
        }));
    }
    out.push(NewSessionEvent::new(SessionEventData::TurnEnd {
        turn,
        reason: cause.end_reason(),
    }));
    out
}
