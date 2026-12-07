use aox_session::{
    derive_messages, try_derive_messages, try_derive_surface, NewSessionEvent, Projection,
    ProjectionRegistry, RequestHeader, RequestHeaderReason, SessionEvent, SessionEventData,
    StreamRecord, StreamRecordKind, SurfaceIntent, TodoProjection, TurnEndReason,
};
use aox_types::{
    ApprovalId, ApprovalOutcome, ApprovalRequest, ContentBlock, ErrorCode, EventSeq, Message,
    MessageRole, MessageSource, StepId, TodoItem, TodoStatus, ToolCallId, ToolResult, TurnId,
};

fn event(seq: u64, data: SessionEventData, surface: Option<SurfaceIntent>) -> SessionEvent {
    let mut input = NewSessionEvent::new(data);
    input.surface = surface;
    SessionEvent::materialize_at(input, EventSeq::new(seq), 1_700_000_000_000)
}

#[test]
fn surface_wire_form_is_flat() {
    let append = serde_json::to_value(SurfaceIntent::append()).unwrap();
    assert_eq!(append, serde_json::json!({"op": "append"}));
    let replace = SurfaceIntent::replace(EventSeq::new(1), EventSeq::new(2));
    assert_eq!(
        serde_json::to_value(replace).unwrap(),
        serde_json::json!({"op": "replace", "start": 1, "end": 2})
    );
}

#[test]
fn normal_turn_derives_messages() {
    let user = Message::user("hello");
    let assistant = Message::assistant("hi", "mock", "mock-1");
    let events = vec![
        event(
            0,
            SessionEventData::TurnStart {
                turn: TurnId::new(1),
            },
            None,
        ),
        event(
            1,
            SessionEventData::UserMessage {
                message: user.clone(),
            },
            Some(SurfaceIntent::append()),
        ),
        event(
            2,
            SessionEventData::AssistantMessage {
                turn: TurnId::new(1),
                step: StepId::new(1),
                message: assistant.clone(),
                usage: None,
                interrupted: false,
            },
            Some(SurfaceIntent::append()),
        ),
        event(
            3,
            SessionEventData::TurnEnd {
                turn: TurnId::new(1),
                reason: TurnEndReason::Completed,
            },
            None,
        ),
    ];
    assert_eq!(derive_messages(&events), vec![user, assistant]);
}

#[test]
fn interrupted_assistant_tool_calls_are_dropped() {
    let call_id = ToolCallId::new("call-1").unwrap();
    let mut message = Message::assistant("partial", "mock", "mock-1");
    message.content.push(ContentBlock::ToolCall {
        id: call_id,
        name: "echo".to_string(),
        arguments: "{}".to_string(),
    });
    let events = vec![event(
        0,
        SessionEventData::AssistantMessage {
            turn: TurnId::new(1),
            step: StepId::new(1),
            message,
            usage: None,
            interrupted: true,
        },
        Some(SurfaceIntent::append()),
    )];
    let messages = try_derive_messages(&events).unwrap();
    assert_eq!(messages.len(), 1);
    assert!(messages[0]
        .content
        .iter()
        .all(|block| !matches!(block, ContentBlock::ToolCall { .. })));
}

#[test]
fn usage_projection_accumulates_assistant_usage() {
    use aox_session::UsageProjection;
    use aox_types::TokenUsage;
    let mut projection = UsageProjection::default();
    for (seq, usage) in [
        (
            0,
            TokenUsage {
                input_tokens: 10,
                output_tokens: 2,
                cache_creation_input_tokens: 1,
                cache_read_input_tokens: 3,
                ..TokenUsage::default()
            },
        ),
        (
            1,
            TokenUsage {
                input_tokens: 4,
                output_tokens: 1,
                cache_creation_input_tokens: 0,
                cache_read_input_tokens: 2,
                ..TokenUsage::default()
            },
        ),
    ] {
        projection.apply(&event(
            seq,
            SessionEventData::AssistantMessage {
                turn: TurnId::new(1),
                step: StepId::new(1),
                message: Message::assistant("hi", "mock", "mock-1"),
                usage: Some(usage),
                interrupted: false,
            },
            None,
        ));
    }
    assert_eq!(projection.total().input_tokens, 14);
    assert_eq!(projection.total().output_tokens, 3);
    assert_eq!(projection.total().cache_creation_input_tokens, 1);
    assert_eq!(projection.total().cache_read_input_tokens, 5);
    assert_eq!(projection.attempts(), 2);
    assert_eq!(projection.last().unwrap().input_tokens, 4);
}

#[test]
fn usage_projection_includes_compaction_summary_usage() {
    use aox_session::UsageProjection;
    use aox_types::TokenUsage;
    let mut projection = UsageProjection::default();
    projection.apply(&event(
        0,
        SessionEventData::CompactionEnd {
            turn: TurnId::new(1),
            error: None,
            usage: Some(TokenUsage {
                input_tokens: 50,
                output_tokens: 5,
                ..TokenUsage::default()
            }),
        },
        None,
    ));
    assert_eq!(projection.total().input_tokens, 50);
    assert_eq!(projection.total().output_tokens, 5);
    assert_eq!(projection.last().unwrap().input_tokens, 50);
    assert_eq!(projection.attempts(), 1);
}

#[test]
fn tool_result_messages_preserve_error_flag() {
    let result = ToolResult::error(
        ToolCallId::new("call-1").unwrap(),
        ErrorCode::ApprovalDenied,
        "no",
    );
    let events = vec![event(
        0,
        SessionEventData::ToolResult {
            turn: TurnId::new(1),
            step: StepId::new(1),
            result,
        },
        Some(SurfaceIntent::append()),
    )];
    let messages = derive_messages(&events);
    assert_eq!(messages[0].role, MessageRole::Tool);
    assert!(messages[0].is_error);
}

#[test]
fn replacement_collapses_a_range() {
    let events = vec![
        event(
            0,
            SessionEventData::UserMessage {
                message: Message::user("old"),
            },
            Some(SurfaceIntent::append()),
        ),
        event(
            1,
            SessionEventData::UserMessage {
                message: Message::user("also old"),
            },
            Some(SurfaceIntent::append()),
        ),
        event(
            2,
            SessionEventData::CompactionSummary {
                summary: vec![ContentBlock::text("summary")],
                shadowed: vec![EventSeq::new(0), EventSeq::new(1)],
                tokens: 1,
                preserved_range: Vec::new(),
                discovered_tools: Vec::new(),
            },
            Some(SurfaceIntent::replace(EventSeq::new(0), EventSeq::new(1))),
        ),
    ];
    let surface = try_derive_surface(&events).unwrap();
    assert_eq!(surface.len(), 1);
    assert_eq!(surface[0].message.text(), "summary");
}

#[test]
fn replacement_keeps_the_retained_tail_in_position() {
    let events = vec![
        event(
            0,
            SessionEventData::UserMessage {
                message: Message::user("old"),
            },
            Some(SurfaceIntent::append()),
        ),
        event(
            1,
            SessionEventData::UserMessage {
                message: Message::user("tail"),
            },
            Some(SurfaceIntent::append()),
        ),
        event(
            2,
            SessionEventData::CompactionSummary {
                summary: vec![ContentBlock::text("summary")],
                shadowed: vec![EventSeq::new(0)],
                tokens: 1,
                preserved_range: Vec::new(),
                discovered_tools: Vec::new(),
            },
            Some(SurfaceIntent::replace(EventSeq::new(0), EventSeq::new(0))),
        ),
    ];
    let messages = try_derive_messages(&events).unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].text(), "summary");
    assert_eq!(messages[1].text(), "tail");
}

#[test]
fn replacement_accepts_a_non_monotonic_surface_span() {
    let events = vec![
        event(
            0,
            SessionEventData::UserMessage {
                message: Message::user("a"),
            },
            Some(SurfaceIntent::append()),
        ),
        event(
            1,
            SessionEventData::UserMessage {
                message: Message::user("b"),
            },
            Some(SurfaceIntent::append()),
        ),
        event(
            2,
            SessionEventData::UserMessage {
                message: Message::user("c"),
            },
            Some(SurfaceIntent::append()),
        ),
        event(
            5,
            SessionEventData::CompactionSummary {
                summary: vec![ContentBlock::text("first summary")],
                shadowed: vec![EventSeq::new(0), EventSeq::new(1)],
                tokens: 1,
                preserved_range: Vec::new(),
                discovered_tools: Vec::new(),
            },
            Some(SurfaceIntent::replace(EventSeq::new(0), EventSeq::new(1))),
        ),
        event(
            6,
            SessionEventData::CompactionSummary {
                summary: vec![ContentBlock::text("second summary")],
                shadowed: vec![EventSeq::new(5), EventSeq::new(2)],
                tokens: 1,
                preserved_range: Vec::new(),
                discovered_tools: Vec::new(),
            },
            Some(SurfaceIntent::replace(EventSeq::new(5), EventSeq::new(2))),
        ),
    ];
    let messages = try_derive_messages(&events).unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].text(), "second summary");
}

#[test]
fn interrupted_tool_only_message_derives_as_an_empty_row() {
    let events = vec![
        event(
            0,
            SessionEventData::UserMessage {
                message: Message::user("go"),
            },
            Some(SurfaceIntent::append()),
        ),
        event(
            1,
            SessionEventData::AssistantMessage {
                turn: TurnId::new(1),
                step: StepId::new(1),
                message: Message::new(
                    MessageRole::Assistant,
                    MessageSource::Model {
                        provider: "mock".to_string(),
                        model: "mock-1".to_string(),
                    },
                    vec![ContentBlock::ToolCall {
                        id: ToolCallId::new("call-1").unwrap(),
                        name: "echo".to_string(),
                        arguments: "{}".to_string(),
                    }],
                ),
                usage: None,
                interrupted: true,
            },
            Some(SurfaceIntent::append()),
        ),
    ];
    let rows = try_derive_surface(&events).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows[1].message.content.is_empty());
}

#[test]
fn replacement_requires_both_endpoints() {
    let events = vec![
        event(
            0,
            SessionEventData::UserMessage {
                message: Message::user("old"),
            },
            Some(SurfaceIntent::append()),
        ),
        event(
            1,
            SessionEventData::CompactionSummary {
                summary: vec![ContentBlock::text("summary")],
                shadowed: vec![],
                tokens: 1,
                preserved_range: Vec::new(),
                discovered_tools: Vec::new(),
            },
            Some(SurfaceIntent::replace(EventSeq::new(0), EventSeq::new(9))),
        ),
    ];
    assert_eq!(
        try_derive_surface(&events).unwrap_err(),
        aox_session::DeriveError::MissingEnd(EventSeq::new(9))
    );
}

#[test]
fn usage_projection_counts_billed_failed_attempts_once() {
    use aox_session::{StreamRecord, StreamRecordKind, UsageProjection};
    use aox_types::TokenUsage;
    let mut projection = UsageProjection::default();
    for seq in 0..2 {
        projection.apply(&event(
            seq,
            SessionEventData::AssistantAttempt {
                turn: TurnId::new(1),
                step: StepId::new(1),
                stream: vec![StreamRecord {
                    kind: StreamRecordKind::Usage,
                    data: serde_json::json!(TokenUsage {
                        input_tokens: 10,
                        output_tokens: 1,
                        ..TokenUsage::default()
                    }),
                }],
            },
            None,
        ));
    }
    projection.apply(&event(
        2,
        SessionEventData::AssistantMessage {
            turn: TurnId::new(1),
            step: StepId::new(1),
            message: Message::assistant("ok", "mock", "mock"),
            usage: Some(TokenUsage {
                input_tokens: 5,
                output_tokens: 2,
                ..TokenUsage::default()
            }),
            interrupted: false,
        },
        None,
    ));
    assert_eq!(projection.total().input_tokens, 15);
    assert_eq!(projection.total().output_tokens, 3);
    assert_eq!(projection.attempts(), 2);
}

#[test]
fn derived_synthetic_messages_are_deterministic() {
    let call_id = ToolCallId::new("call-1").unwrap();
    let events = vec![
        event(
            0,
            SessionEventData::ToolResult {
                turn: TurnId::new(1),
                step: StepId::new(1),
                result: ToolResult::text(call_id, "result", false),
            },
            Some(SurfaceIntent::append()),
        ),
        event(
            1,
            SessionEventData::CompactionSummary {
                summary: vec![ContentBlock::text("summary")],
                shadowed: vec![EventSeq::new(0)],
                tokens: 1,
                preserved_range: Vec::new(),
                discovered_tools: Vec::new(),
            },
            Some(SurfaceIntent::replace(EventSeq::new(0), EventSeq::new(0))),
        ),
    ];
    let first = try_derive_messages(&events).unwrap();
    let second = try_derive_messages(&events).unwrap();
    assert_eq!(first, second);
    assert_eq!(first[0].id, second[0].id);
    assert_eq!(first[0].created_at, 1_700_000_000_000);
}

#[test]
fn todo_projection_persists_across_turns_and_clears_when_complete() {
    let mut projection = TodoProjection::default();
    projection.apply(&event(
        0,
        SessionEventData::TodoWrite {
            todos: vec![TodoItem {
                content: "task".to_string(),
                status: TodoStatus::InProgress,
            }],
        },
        None,
    ));
    assert_eq!(projection.counts().in_progress, 1);
    projection.apply(&event(
        1,
        SessionEventData::TurnStart {
            turn: TurnId::new(1),
        },
        None,
    ));
    assert_eq!(projection.counts().in_progress, 1);
    projection.apply(&event(
        2,
        SessionEventData::TodoWrite {
            todos: vec![TodoItem {
                content: "task".to_string(),
                status: TodoStatus::Completed,
            }],
        },
        None,
    ));
    assert!(projection.todos().is_empty());
    projection.apply(&event(
        3,
        SessionEventData::TodoWrite {
            todos: vec![TodoItem {
                content: "next".to_string(),
                status: TodoStatus::Pending,
            }],
        },
        None,
    ));
    assert_eq!(projection.counts().pending, 1);
}

#[test]
fn projection_registry_replays() {
    let mut registry = ProjectionRegistry::new();
    registry.register(Box::new(aox_session::EventCountProjection::default()));
    registry.register(Box::new(aox_session::MessageCountProjection::default()));
    let events = vec![
        event(
            0,
            SessionEventData::TurnStart {
                turn: TurnId::new(1),
            },
            None,
        ),
        event(
            1,
            SessionEventData::UserMessage {
                message: Message::user("hello"),
            },
            Some(SurfaceIntent::append()),
        ),
    ];
    registry.replay(&events);
    let snapshot = registry.snapshot();
    assert_eq!(snapshot.as_of_seq, EventSeq::new(1));
    assert_eq!(snapshot.values["event_count"], 2);
    assert_eq!(snapshot.values["message_count"], 1);
}

#[test]
fn model_visible_content_is_not_redacted() {
    let secret = "sk-abcdefghijklmnop";
    let user = event(
        1,
        SessionEventData::UserMessage {
            message: Message::user(format!("key {secret}")),
        },
        None,
    );
    match &user.data {
        SessionEventData::UserMessage { message } => {
            assert!(message.text().contains(secret));
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let tool = event(
        2,
        SessionEventData::ToolResult {
            turn: TurnId::new(1),
            step: StepId::new(1),
            result: ToolResult::error(
                ToolCallId::new("call-1").unwrap(),
                ErrorCode::ToolError,
                format!("token={secret}"),
            ),
        },
        None,
    );
    match &tool.data {
        SessionEventData::ToolResult { result, .. } => {
            let text = result
                .content
                .iter()
                .filter_map(|block| block.as_text())
                .collect::<String>();
            assert!(text.contains(secret));
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let end = event(
        3,
        SessionEventData::TurnEnd {
            turn: TurnId::new(1),
            reason: TurnEndReason::Error {
                code: "LLM_ERROR".to_string(),
                message: format!("token={secret}"),
            },
        },
        None,
    );
    let debug = format!("{:?}", end.data);
    assert!(!debug.contains(secret));
    assert!(debug.contains("[REDACTED]"));
}

#[test]
fn non_conversation_fields_are_redacted() {
    let token = ["github_pat_", "abc123def456"].concat();

    let rule = event(
        0,
        SessionEventData::ApprovalDecided {
            id: ApprovalId::new(),
            outcome: ApprovalOutcome::AllowedAlways,
            rule: Some(format!("shell(curl -H 'Authorization: Bearer {token}')")),
        },
        None,
    );
    match &rule.data {
        SessionEventData::ApprovalDecided {
            rule: Some(rule), ..
        } => {
            assert!(!rule.contains(&token));
            assert!(rule.contains("[REDACTED]"));
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let asked = event(
        1,
        SessionEventData::ApprovalAsked {
            request: ApprovalRequest::new(
                ToolCallId::new("call-1").unwrap(),
                "shell",
                format!("password={token}"),
            )
            .with_preview(serde_json::json!({"api_key": token})),
        },
        None,
    );
    let debug = format!("{:?}", asked.data);
    assert!(!debug.contains(&token));
    assert!(debug.contains("[REDACTED]"));

    let custom = event(
        2,
        SessionEventData::Custom {
            type_name: "probe".to_string(),
            payload: serde_json::json!({"token": token}),
        },
        None,
    );
    let debug = format!("{:?}", custom.data);
    assert!(!debug.contains(&token));
    assert!(debug.contains("[REDACTED]"));

    let compaction = event(
        3,
        SessionEventData::CompactionEnd {
            turn: TurnId::new(1),
            error: Some(format!("token={token}")),
            usage: None,
        },
        None,
    );
    let debug = format!("{:?}", compaction.data);
    assert!(!debug.contains(&token));
    assert!(debug.contains("[REDACTED]"));

    let blocked = event(
        4,
        SessionEventData::TurnEnd {
            turn: TurnId::new(1),
            reason: TurnEndReason::Blocked {
                reason: format!("token={token}"),
            },
        },
        None,
    );
    let debug = format!("{:?}", blocked.data);
    assert!(!debug.contains(&token));
    assert!(debug.contains("[REDACTED]"));

    let header = event(
        5,
        SessionEventData::RequestHeader {
            header: RequestHeader {
                provider: "provider".to_string(),
                model: "model".to_string(),
                tools: Vec::new(),
                params: serde_json::json!({"api_key": token}),
                context_window: None,
                system_digest: None,
                tools_digest: String::new(),
                tool_schemas: Vec::new(),
                route: None,
            },
            reason: RequestHeaderReason::Initial,
        },
        None,
    );
    let debug = format!("{:?}", header.data);
    assert!(!debug.contains(&token));
    assert!(debug.contains("[REDACTED]"));
}

#[test]
fn failed_attempt_error_records_are_redacted_but_text_is_not() {
    let token = ["sk-", "abcdefghijklmnop"].concat();
    let attempt = event(
        0,
        SessionEventData::AssistantAttempt {
            turn: TurnId::new(1),
            step: StepId::new(1),
            stream: vec![
                StreamRecord {
                    kind: StreamRecordKind::Text,
                    data: serde_json::json!(format!("saw {token}")),
                },
                StreamRecord {
                    kind: StreamRecordKind::Error,
                    data: serde_json::json!(format!("Authorization: Bearer {token}")),
                },
            ],
        },
        None,
    );
    match &attempt.data {
        SessionEventData::AssistantAttempt { stream, .. } => {
            assert!(stream[0].data.as_str().unwrap().contains(&token));
            assert!(!stream[1].data.as_str().unwrap().contains(&token));
            assert!(stream[1].data.as_str().unwrap().contains("[REDACTED]"));
        }
        other => panic!("unexpected event: {other:?}"),
    }
}

#[test]
fn a_tool_result_replacement_replays_byte_identically() {
    let call_id = ToolCallId::new("call-1").unwrap();
    let turn = TurnId::new(1);
    let step = StepId::new(1);
    let original = ToolResult::text(call_id.clone(), "original text", false);
    let pruned = ToolResult::text(call_id, "head ... omitted ... tail", false);
    let events = vec![
        event(
            0,
            SessionEventData::ToolResult {
                turn,
                step,
                result: original,
            },
            Some(SurfaceIntent::append()),
        ),
        event(
            1,
            SessionEventData::ToolResultReplaced {
                turn,
                step,
                result: pruned.clone(),
                reason: Some("aggregate result budget".to_string()),
            },
            Some(SurfaceIntent::replace(EventSeq::new(0), EventSeq::new(0))),
        ),
    ];
    let first = try_derive_messages(&events).unwrap();
    let second = try_derive_messages(&events).unwrap();
    assert_eq!(first, second);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].text(), pruned.text_content());
    let wire = serde_json::to_string(&events[1]).unwrap();
    let parsed: SessionEvent = serde_json::from_str(&wire).unwrap();
    assert_eq!(parsed.data, events[1].data);

    // A JSONL round trip is the resume/fork boundary: derivation from the
    // parsed rows must equal the in-memory surface byte for byte.
    let lines = events
        .iter()
        .map(serde_json::to_string)
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let replayed = lines
        .iter()
        .map(|line| serde_json::from_str::<SessionEvent>(line).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(replayed, events);
    assert_eq!(try_derive_messages(&replayed).unwrap(), first);
}

#[test]
fn duplicate_step_start_entries_are_tolerated_by_surface_and_projections() {
    use aox_session::{RequestAssembler, SurfaceCache, TurnProjection, UsageProjection};
    use aox_types::TokenUsage;

    let turn = TurnId::new(1);
    let step = StepId::new(1);
    let usage = |input: u64, output: u64| TokenUsage {
        input_tokens: input,
        output_tokens: output,
        ..TokenUsage::default()
    };
    let events = vec![
        event(0, SessionEventData::TurnStart { turn }, None),
        event(
            1,
            SessionEventData::UserMessage {
                message: Message::user("go"),
            },
            Some(SurfaceIntent::append()),
        ),
        event(2, SessionEventData::StepStart { turn, step }, None),
        event(
            3,
            SessionEventData::AssistantMessage {
                turn,
                step,
                message: Message::assistant("part 1", "mock", "mock-1"),
                usage: Some(usage(10, 5)),
                interrupted: false,
            },
            Some(SurfaceIntent::append()),
        ),
        // Legacy Length recovery could emit a second StepStart for the same (turn, step).
        event(4, SessionEventData::StepStart { turn, step }, None),
        event(
            5,
            SessionEventData::AssistantMessage {
                turn,
                step,
                message: Message::assistant("part 2", "mock", "mock-1"),
                usage: Some(usage(15, 7)),
                interrupted: false,
            },
            Some(SurfaceIntent::append()),
        ),
        event(6, SessionEventData::StepEnd { turn, step }, None),
        event(
            7,
            SessionEventData::TurnEnd {
                turn,
                reason: TurnEndReason::Completed,
            },
            None,
        ),
    ];

    let surface = SurfaceCache::from_events(&events).unwrap();
    let mut assembler = RequestAssembler::new();
    assembler.sync(&surface);
    let messages = assembler.messages();
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[1].text(), "part 1");
    assert_eq!(messages[2].text(), "part 2");

    let mut registry = ProjectionRegistry::new();
    registry.register(Box::new(UsageProjection::default()));
    registry.register(Box::new(TurnProjection::default()));
    registry.replay(&events);
    let usage_proj = registry.projection::<UsageProjection>("usage").unwrap();
    assert_eq!(usage_proj.total().input_tokens, 25);
    assert_eq!(usage_proj.total().output_tokens, 12);
    let turn_proj = registry.projection::<TurnProjection>("turn").unwrap();
    assert_eq!(turn_proj.last_end(), Some(&TurnEndReason::Completed));
}
