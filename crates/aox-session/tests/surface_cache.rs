use aox_session::{
    try_derive_messages, try_derive_surface, DeriveError, NewSessionEvent, SessionEvent,
    SessionEventData, SurfaceCache, SurfaceIntent, TurnEndReason,
};
use aox_types::{
    ContentBlock, EventSeq, Message, MessageId, MessageRole, StepId, ToolCallId, ToolResult, TurnId,
};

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

fn mixed_events() -> Vec<SessionEvent> {
    let call_id = ToolCallId::new("call-1").unwrap();
    let mut interrupted = Message::assistant("partial", "mock", "mock-1");
    interrupted.content.push(ContentBlock::ToolCall {
        id: ToolCallId::new("call-2").unwrap(),
        name: "echo".to_string(),
        arguments: "{}".to_string(),
    });
    vec![
        event(
            0,
            SessionEventData::TurnStart {
                turn: TurnId::new(1),
            },
            None,
        ),
        append(
            1,
            SessionEventData::UserMessage {
                message: Message::user("old"),
            },
        ),
        append(
            2,
            SessionEventData::AssistantMessage {
                turn: TurnId::new(1),
                step: StepId::new(1),
                message: Message::assistant("answer", "mock", "mock-1"),
                usage: None,
                interrupted: false,
            },
        ),
        append(
            3,
            SessionEventData::ToolResult {
                turn: TurnId::new(1),
                step: StepId::new(1),
                result: ToolResult::text(call_id, "result", false),
            },
        ),
        append(
            4,
            SessionEventData::AssistantMessage {
                turn: TurnId::new(1),
                step: StepId::new(2),
                message: interrupted,
                usage: None,
                interrupted: true,
            },
        ),
        replace(
            5,
            SessionEventData::CompactionSummary {
                summary: vec![ContentBlock::text("first summary")],
                shadowed: vec![EventSeq::new(1), EventSeq::new(2)],
                tokens: 3,
                preserved_range: Vec::new(),
                discovered_tools: Vec::new(),
            },
            1,
            2,
        ),
        append(
            6,
            SessionEventData::UserMessage {
                message: Message::user("tail"),
            },
        ),
        replace(
            7,
            SessionEventData::CompactionSummary {
                summary: vec![ContentBlock::text("second summary")],
                shadowed: vec![EventSeq::new(5), EventSeq::new(3)],
                tokens: 4,
                preserved_range: Vec::new(),
                discovered_tools: Vec::new(),
            },
            5,
            3,
        ),
        event(
            8,
            SessionEventData::TurnEnd {
                turn: TurnId::new(1),
                reason: TurnEndReason::Completed,
            },
            None,
        ),
    ]
}

#[test]
fn incremental_apply_matches_the_full_fold_at_every_prefix() {
    let events = mixed_events();
    let mut cache = SurfaceCache::new();
    for (index, event) in events.iter().enumerate() {
        cache.apply(event).unwrap();
        assert_eq!(cache.rows(), try_derive_surface(&events[..=index]).unwrap());
        assert_eq!(
            cache.messages(),
            try_derive_messages(&events[..=index]).unwrap()
        );
    }
    assert_eq!(cache.replace_generation(), 2);
    assert_eq!(cache.content_generation(), 2);
}

#[test]
fn sync_applies_only_the_new_tail() {
    let events = mixed_events();
    let mut cache = SurfaceCache::from_events(&events[..5]).unwrap();
    assert_eq!(cache.rows().len(), 4);
    assert_eq!(cache.replace_generation(), 0);

    cache.sync(&events[..5]).unwrap();
    assert_eq!(cache.replace_generation(), 0);

    cache.sync(&events[..7]).unwrap();
    assert_eq!(cache.replace_generation(), 1);
    assert_eq!(cache.len(), 4);
    assert_eq!(cache.rows(), try_derive_surface(&events[..7]).unwrap());
}

#[test]
fn a_rejected_replace_leaves_the_cache_usable() {
    let events = mixed_events();
    let mut cache = SurfaceCache::from_events(&events[..5]).unwrap();
    let before = cache.clone();

    let missing = replace(
        9,
        SessionEventData::CompactionSummary {
            summary: vec![ContentBlock::text("bad")],
            shadowed: vec![],
            tokens: 1,
            preserved_range: Vec::new(),
            discovered_tools: Vec::new(),
        },
        99,
        99,
    );
    assert_eq!(
        cache.apply(&missing).unwrap_err(),
        DeriveError::MissingStart(EventSeq::new(99))
    );
    assert_eq!(cache, before);

    let inverted = replace(
        9,
        SessionEventData::CompactionSummary {
            summary: vec![ContentBlock::text("bad")],
            shadowed: vec![],
            tokens: 1,
            preserved_range: Vec::new(),
            discovered_tools: Vec::new(),
        },
        3,
        1,
    );
    assert_eq!(
        cache.apply(&inverted).unwrap_err(),
        DeriveError::InvalidRange(EventSeq::new(1))
    );
    assert_eq!(cache, before);

    let mut non_message = NewSessionEvent::new(SessionEventData::TurnStart {
        turn: TurnId::new(2),
    });
    non_message.surface = Some(SurfaceIntent::append());
    let non_message =
        SessionEvent::materialize_at(non_message, EventSeq::new(9), 1_700_000_000_000);
    assert_eq!(
        cache.apply(&non_message).unwrap_err(),
        DeriveError::NonMessageSurface(EventSeq::new(9))
    );
    assert_eq!(cache, before);
}

#[test]
fn messages_preserve_synthetic_identity_and_interrupted_filtering() {
    let events = mixed_events();
    let tool_messages = SurfaceCache::from_events(&events[..4]).unwrap().messages();
    let tool = tool_messages.last().unwrap();
    assert_eq!(tool.id, MessageId::from_seed("tool-result:3"));
    assert_eq!(tool.created_at, 1_700_000_000_000);

    let summary_messages = SurfaceCache::from_events(&events[..6]).unwrap().messages();
    assert_eq!(
        summary_messages[0].id,
        MessageId::from_seed("compaction-summary:5")
    );
    assert_eq!(summary_messages[0].created_at, 1_700_000_000_000);

    let cache = SurfaceCache::from_events(&events).unwrap();
    let messages = cache.messages();
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0].role, MessageRole::User);
    assert_eq!(messages[0].text(), "second summary");
    assert_eq!(messages[1].text(), "partial");
    assert!(messages[1]
        .content
        .iter()
        .all(|block| !matches!(block, ContentBlock::ToolCall { .. })));
    assert_eq!(messages[2].text(), "tail");
    assert_eq!(messages, try_derive_messages(&events).unwrap());
}

#[test]
fn apply_all_then_sync_does_not_replay_the_prefix() {
    let events = mixed_events();
    let mut cache = SurfaceCache::new();
    cache.apply_all(&events[..5]).unwrap();
    let rows = cache.rows().to_vec();
    let generations = (cache.replace_generation(), cache.content_generation());
    cache.sync(&events[..5]).unwrap();
    assert_eq!(cache.rows(), rows.as_slice());
    assert_eq!(
        (cache.replace_generation(), cache.content_generation()),
        generations
    );
    assert_eq!(cache.rows(), try_derive_surface(&events[..5]).unwrap());
}

#[test]
fn sync_with_a_shorter_log_resets_rows_and_generations() {
    let events = mixed_events();
    let mut cache = SurfaceCache::from_events(&events[..7]).unwrap();
    assert_eq!(cache.replace_generation(), 1);
    cache.sync(&events[..3]).unwrap();
    assert_eq!(cache.rows(), try_derive_surface(&events[..3]).unwrap());
    assert_eq!(cache.replace_generation(), 0);
    assert_eq!(cache.content_generation(), 0);
}

#[test]
fn sync_stops_before_a_rejected_event_and_retries_it() {
    let events = mixed_events();
    let mut log = events[..4].to_vec();
    log.push(append(
        4,
        SessionEventData::UserMessage {
            message: Message::user("tail"),
        },
    ));
    log.push(replace(
        5,
        SessionEventData::CompactionSummary {
            summary: vec![ContentBlock::text("bad")],
            shadowed: vec![],
            tokens: 1,
            preserved_range: Vec::new(),
            discovered_tools: Vec::new(),
        },
        99,
        99,
    ));
    let mut cache = SurfaceCache::from_events(&events[..3]).unwrap();
    assert_eq!(
        cache.sync(&log).unwrap_err(),
        DeriveError::MissingStart(EventSeq::new(99))
    );
    assert_eq!(cache.rows(), try_derive_surface(&log[..5]).unwrap());
    assert_eq!(cache.replace_generation(), 0);
    assert_eq!(
        cache.sync(&log).unwrap_err(),
        DeriveError::MissingStart(EventSeq::new(99))
    );
    assert_eq!(cache.rows(), try_derive_surface(&log[..5]).unwrap());
}

#[test]
fn sync_rebuilds_when_interleaved_events_shift_indices() {
    let mut cache = SurfaceCache::new();
    let mut assembler = aox_session::RequestAssembler::new();

    // Turn 1 log snapshot (without out-of-band InboxSpliced at seq 1).
    let turn_local = vec![
        append(
            0,
            SessionEventData::UserMessage {
                message: Message::user("first"),
            },
        ),
        append(
            2,
            SessionEventData::UserMessage {
                message: Message::user("steer"),
            },
        ),
    ];
    cache.sync(&turn_local).unwrap();
    assembler.sync(&cache);
    assert_eq!(assembler.messages().len(), 2);

    // Full log reloaded on Turn 2 includes the interleaved InboxSpliced at seq 1
    // plus a trailing AssistantMessage at seq 3.
    let full_log = vec![
        turn_local[0].clone(),
        SessionEvent::materialize_at(
            NewSessionEvent::new(SessionEventData::TurnStart {
                turn: TurnId::new(1),
            }),
            EventSeq::new(1),
            1_700_000_000_000,
        ),
        turn_local[1].clone(),
        append(
            3,
            SessionEventData::AssistantMessage {
                turn: TurnId::new(1),
                step: StepId::new(1),
                message: Message::assistant("ok", "mock", "mock-1"),
                usage: None,
                interrupted: false,
            },
        ),
    ];
    cache.sync(&full_log).unwrap();
    assembler.sync(&cache);

    let messages = assembler.messages();
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0].text(), "first");
    assert_eq!(messages[1].text(), "steer");
    assert_eq!(messages[2].text(), "ok");
}
