use aox_session::{
    continuation_message, resume_state, NewSessionEvent, ResumeState, SessionEvent,
    SessionEventData, SurfaceIntent, TurnEndReason, CONTINUATION_TEXT,
};
use aox_types::{
    ContentBlock, EventSeq, Message, MessageRole, MessageSource, StepId, ToolCallId, ToolResult,
    TurnId,
};

fn event(seq: u64, data: SessionEventData, surface: Option<SurfaceIntent>) -> SessionEvent {
    let mut input = NewSessionEvent::new(data);
    input.surface = surface;
    SessionEvent::materialize_at(input, EventSeq::new(seq), 1_700_000_000_000)
}

fn append(seq: u64, data: SessionEventData) -> SessionEvent {
    event(seq, data, Some(SurfaceIntent::append()))
}

fn turn_start(seq: u64) -> SessionEvent {
    event(
        seq,
        SessionEventData::TurnStart {
            turn: TurnId::new(1),
        },
        None,
    )
}

fn turn_end(seq: u64, reason: TurnEndReason) -> SessionEvent {
    event(
        seq,
        SessionEventData::TurnEnd {
            turn: TurnId::new(1),
            reason,
        },
        None,
    )
}

fn user(seq: u64, text: &str) -> SessionEvent {
    append(
        seq,
        SessionEventData::UserMessage {
            message: Message::user(text),
        },
    )
}

fn assistant(seq: u64, text: &str) -> SessionEvent {
    append(
        seq,
        SessionEventData::AssistantMessage {
            turn: TurnId::new(1),
            step: StepId::new(1),
            message: Message::assistant(text, "mock", "mock-1"),
            usage: None,
            interrupted: false,
        },
    )
}

fn tool_result(seq: u64) -> SessionEvent {
    append(
        seq,
        SessionEventData::ToolResult {
            turn: TurnId::new(1),
            step: StepId::new(1),
            result: ToolResult::text(ToolCallId::new("call").unwrap(), "done", false),
        },
    )
}

#[test]
fn a_completed_turn_ending_with_an_assistant_message_is_balanced() {
    let events = vec![
        turn_start(0),
        user(1, "go"),
        assistant(2, "done"),
        turn_end(3, TurnEndReason::Completed),
    ];
    assert_eq!(resume_state(&events), ResumeState::Balanced);
}

#[test]
fn an_interrupted_turn_ending_with_a_tool_result_can_continue() {
    let events = vec![
        turn_start(0),
        user(1, "go"),
        tool_result(2),
        turn_end(3, TurnEndReason::Interrupted),
    ];
    assert_eq!(resume_state(&events), ResumeState::InterruptedTurn);
}

#[test]
fn an_interrupted_turn_that_already_answered_is_balanced() {
    let events = vec![
        turn_start(0),
        user(1, "go"),
        assistant(2, "answered"),
        turn_end(3, TurnEndReason::Interrupted),
    ];
    assert_eq!(resume_state(&events), ResumeState::Balanced);
}

#[test]
fn an_aborted_turn_can_continue() {
    let events = vec![
        turn_start(0),
        user(1, "go"),
        tool_result(2),
        turn_end(
            3,
            TurnEndReason::Aborted {
                reason: aox_types::AbortReason::UserCancel,
            },
        ),
    ];
    assert_eq!(resume_state(&events), ResumeState::InterruptedTurn);
}

#[test]
fn a_failed_turn_before_the_answer_can_continue() {
    let events = vec![
        turn_start(0),
        user(1, "go"),
        turn_end(
            2,
            TurnEndReason::Error {
                code: "overloaded".to_string(),
                message: "busy".to_string(),
            },
        ),
    ];
    assert_eq!(resume_state(&events), ResumeState::InterruptedTurn);
}

#[test]
fn an_open_turn_can_continue() {
    let events = vec![turn_start(0), user(1, "go")];
    assert_eq!(resume_state(&events), ResumeState::InterruptedTurn);
}

#[test]
fn a_completed_turn_stays_balanced_even_when_a_tool_result_is_last() {
    let events = vec![
        turn_start(0),
        user(1, "go"),
        tool_result(2),
        turn_end(3, TurnEndReason::Completed),
    ];
    assert_eq!(resume_state(&events), ResumeState::Balanced);
}

#[test]
fn a_max_tokens_turn_is_not_continued_automatically() {
    let events = vec![
        turn_start(0),
        user(1, "go"),
        assistant(2, "partial"),
        turn_end(3, TurnEndReason::MaxTokens),
    ];
    assert_eq!(resume_state(&events), ResumeState::Balanced);
}

#[test]
fn trailing_system_rows_do_not_mask_an_interrupted_turn() {
    let events = vec![
        turn_start(0),
        user(1, "go"),
        tool_result(2),
        turn_end(3, TurnEndReason::Interrupted),
        append(
            4,
            SessionEventData::SystemMessage {
                turn: TurnId::new(1),
                step: StepId::new(1),
                message: Message::system("notice"),
            },
        ),
    ];
    assert_eq!(resume_state(&events), ResumeState::InterruptedTurn);
}

#[test]
fn an_empty_log_is_balanced() {
    assert_eq!(resume_state(&[]), ResumeState::Balanced);
}

#[test]
fn the_continuation_message_is_plugin_sourced_user_text() {
    let message = continuation_message();
    assert_eq!(message.role, MessageRole::User);
    assert_eq!(message.text(), CONTINUATION_TEXT);
    assert!(matches!(
        &message.source,
        MessageSource::Plugin { name } if name == "aox.context.recovery"
    ));
    assert!(matches!(&message.content[0], ContentBlock::Text { .. }));
    assert_eq!(message.content.len(), 1);
}
