use aox_session::{
    NewSessionEvent, SessionChain, SessionEvent, SessionEventData, SurfaceIntent, TurnEndReason,
};
use aox_types::{ContentBlock, EventSeq, Message, StepId, ToolCallId, ToolResult, TurnId};

fn event(seq: u64, data: SessionEventData, surface: Option<SurfaceIntent>) -> SessionEvent {
    let mut input = NewSessionEvent::new(data);
    input.surface = surface;
    SessionEvent::materialize_at(input, EventSeq::new(seq), 1_700_000_000_000)
}

fn append(seq: u64, data: SessionEventData) -> SessionEvent {
    event(seq, data, Some(SurfaceIntent::append()))
}

fn replace(seq: u64, data: SessionEventData, start: u64, end: u64) -> SessionEvent {
    event(
        seq,
        data,
        Some(SurfaceIntent::replace(
            EventSeq::new(start),
            EventSeq::new(end),
        )),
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

fn assistant(seq: u64, blocks: Vec<ContentBlock>) -> SessionEvent {
    let mut message = Message::assistant("", "mock", "mock-1");
    message.content = blocks;
    append(
        seq,
        SessionEventData::AssistantMessage {
            turn: TurnId::new(1),
            step: StepId::new(1),
            message,
            usage: None,
            interrupted: false,
        },
    )
}

fn call(id: &str) -> ContentBlock {
    ContentBlock::ToolCall {
        id: ToolCallId::new(id).unwrap(),
        name: "echo".to_string(),
        arguments: "{}".to_string(),
    }
}

fn tool_result(seq: u64, id: &str, text: &str) -> SessionEvent {
    append(
        seq,
        SessionEventData::ToolResult {
            turn: TurnId::new(1),
            step: StepId::new(1),
            result: ToolResult::text(ToolCallId::new(id).unwrap(), text, false),
        },
    )
}

fn checkpoint(seq: u64, start: u64, end: u64, preserved: Vec<u64>) -> SessionEvent {
    replace(
        seq,
        SessionEventData::CompactionSummary {
            summary: vec![ContentBlock::text("summary")],
            shadowed: (start..=end).map(EventSeq::new).collect(),
            tokens: 10,
            preserved_range: preserved.into_iter().map(EventSeq::new).collect(),
            discovered_tools: Vec::new(),
        },
        start,
        end,
    )
}

#[test]
fn appends_continue_the_previous_surface_row() {
    let events = vec![
        user(0, "first"),
        event(
            1,
            SessionEventData::TurnEnd {
                turn: TurnId::new(1),
                reason: TurnEndReason::Completed,
            },
            None,
        ),
        user(2, "second"),
    ];
    let chain = SessionChain::from_events(&events);
    assert_eq!(chain.links().len(), 2);
    assert_eq!(chain.link(EventSeq::new(0)).unwrap().parent, None);
    assert_eq!(
        chain.link(EventSeq::new(2)).unwrap().parent,
        Some(EventSeq::new(0))
    );
}

#[test]
fn parallel_tool_results_continue_the_declaring_assistant() {
    let events = vec![
        user(0, "go"),
        assistant(1, vec![ContentBlock::text("calling"), call("a"), call("b")]),
        tool_result(2, "a", "first"),
        tool_result(3, "b", "second"),
    ];
    let chain = SessionChain::from_events(&events);
    assert_eq!(
        chain.link(EventSeq::new(1)).unwrap().parent,
        Some(EventSeq::new(0))
    );
    assert_eq!(
        chain.link(EventSeq::new(2)).unwrap().parent,
        Some(EventSeq::new(1))
    );
    assert_eq!(
        chain.link(EventSeq::new(3)).unwrap().parent,
        Some(EventSeq::new(1))
    );
}

#[test]
fn a_replacement_continues_the_replaced_row() {
    let events = vec![
        user(0, "go"),
        assistant(1, vec![call("a")]),
        tool_result(2, "a", "first"),
        replace(
            3,
            SessionEventData::ToolResultPruned {
                turn: TurnId::new(1),
                step: StepId::new(1),
                result: ToolResult::text(ToolCallId::new("a").unwrap(), "pruned", false),
            },
            2,
            2,
        ),
    ];
    let chain = SessionChain::from_events(&events);
    assert_eq!(chain.links().len(), 3);
    assert!(chain.link(EventSeq::new(2)).is_none());
    assert_eq!(
        chain.link(EventSeq::new(3)).unwrap().parent,
        Some(EventSeq::new(1))
    );
}

#[test]
fn a_checkpoint_breaks_the_chain_and_relinks_the_preserved_head() {
    let events = vec![
        user(0, "first"),
        assistant(1, vec![ContentBlock::text("answer")]),
        user(2, "second"),
        checkpoint(3, 0, 1, vec![2]),
        user(4, "third"),
    ];
    let chain = SessionChain::from_events(&events);
    let summary = chain.link(EventSeq::new(3)).unwrap();
    assert_eq!(summary.parent, None);
    assert_eq!(summary.logical_parent, Some(EventSeq::new(1)));
    assert_eq!(
        chain.link(EventSeq::new(2)).unwrap().parent,
        Some(EventSeq::new(3)),
        "the preserved head must follow the checkpoint"
    );
    assert_eq!(
        chain.link(EventSeq::new(4)).unwrap().parent,
        Some(EventSeq::new(2))
    );
}

#[test]
fn a_checkpoint_without_a_tail_keeps_its_logical_parent() {
    let events = vec![
        user(0, "first"),
        assistant(1, vec![ContentBlock::text("answer")]),
        checkpoint(2, 0, 1, Vec::new()),
    ];
    let chain = SessionChain::from_events(&events);
    let summary = chain.link(EventSeq::new(2)).unwrap();
    assert_eq!(summary.parent, None);
    assert_eq!(summary.logical_parent, Some(EventSeq::new(1)));
    assert_eq!(chain.links().len(), 1);
}

#[test]
fn a_replacement_without_endpoints_is_ignored() {
    let events = vec![user(0, "first"), checkpoint(1, 9, 9, Vec::new())];
    let chain = SessionChain::from_events(&events);
    assert_eq!(chain.links().len(), 1);
    assert_eq!(chain.link(EventSeq::new(0)).unwrap().parent, None);
}

#[test]
fn a_tool_result_without_a_declaration_continues_the_previous_row() {
    let events = vec![user(0, "go"), tool_result(1, "unknown", "x")];
    let chain = SessionChain::from_events(&events);
    assert_eq!(
        chain.link(EventSeq::new(1)).unwrap().parent,
        Some(EventSeq::new(0))
    );
    assert_eq!(chain.links()[1].seq, EventSeq::new(1));
}

#[test]
fn chain_messages_carry_their_role_only_through_the_surface() {
    // A non-surface ToolCall event never becomes a chain node.
    let events = vec![
        user(0, "go"),
        event(
            1,
            SessionEventData::ToolCall {
                turn: TurnId::new(1),
                step: StepId::new(1),
                call_id: ToolCallId::new("a").unwrap(),
                name: "echo".to_string(),
                arguments: "{}".to_string(),
            },
            None,
        ),
        assistant(2, vec![call("a")]),
    ];
    let chain = SessionChain::from_events(&events);
    assert_eq!(chain.links().len(), 2);
    assert_eq!(
        chain.link(EventSeq::new(2)).unwrap().parent,
        Some(EventSeq::new(0))
    );
    assert_eq!(chain.links()[1].seq, EventSeq::new(2));
}
