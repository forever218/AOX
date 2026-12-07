use aox_compact::{
    checkpoint_blocks, context_tokens, estimate_message, estimate_text, format_summary,
    last_usage_anchor, plan_compaction, summary_request, CompactionPolicy,
};
use aox_session::{SessionEvent, SessionEventData, SurfaceRow};
use aox_types::{
    ContentBlock, EventSeq, Message, MessageRole, StepId, TokenUsage, ToolCallId, TurnId,
};
use serde_json::json;

fn row(seq: u64, role: MessageRole, content: Vec<ContentBlock>) -> SurfaceRow {
    let source = match role {
        MessageRole::User => aox_types::MessageSource::User,
        MessageRole::Assistant => aox_types::MessageSource::Model {
            provider: "mock".to_string(),
            model: "mock".to_string(),
        },
        MessageRole::Tool => aox_types::MessageSource::Tool {
            call_id: ToolCallId::new("call-1").unwrap(),
        },
        _ => aox_types::MessageSource::System,
    };
    SurfaceRow {
        seq: EventSeq::new(seq),
        message: Message::new(role, source, content),
    }
}

fn tool_call() -> ContentBlock {
    ContentBlock::ToolCall {
        id: ToolCallId::new("call-1").unwrap(),
        name: "read_file".to_string(),
        arguments: "{\"file_path\":\"a.txt\"}".to_string(),
    }
}

#[test]
fn plan_keeps_the_retained_tail_and_system_head() {
    let rows = vec![
        row(0, MessageRole::System, vec![ContentBlock::text("system")]),
        row(1, MessageRole::User, vec![ContentBlock::text("old")]),
        row(
            2,
            MessageRole::Assistant,
            vec![ContentBlock::text("answer")],
        ),
        row(3, MessageRole::User, vec![ContentBlock::text("recent")]),
    ];
    let plan = plan_compaction(&rows, 0).unwrap();
    assert_eq!(plan.start, EventSeq::new(1));
    assert_eq!(plan.end, EventSeq::new(2));
    assert_eq!(plan.shadowed, vec![EventSeq::new(1), EventSeq::new(2)]);
    assert_eq!(plan.prefix.len(), 3);
    assert_eq!(plan.prefix[0].role, MessageRole::System);
}

#[test]
fn plan_rounds_the_cut_to_preserve_a_tool_pair() {
    let rows = vec![
        row(0, MessageRole::User, vec![ContentBlock::text("old")]),
        row(1, MessageRole::Assistant, vec![tool_call()]),
        row(
            2,
            MessageRole::Tool,
            vec![ContentBlock::text("tool result")],
        ),
        row(3, MessageRole::User, vec![ContentBlock::text("recent")]),
    ];
    // Retain the last two rows: that would split the call from its result.
    let retain = estimate_message(&rows[2].message) + estimate_message(&rows[3].message);
    let plan = plan_compaction(&rows, retain).unwrap();
    assert_eq!(plan.start, EventSeq::new(0));
    assert_eq!(plan.end, EventSeq::new(0));
    assert_eq!(plan.prefix.len(), 1);
}

#[test]
fn context_uses_the_last_usage_plus_trailing_messages() {
    let rows = vec![
        row(0, MessageRole::User, vec![ContentBlock::text("old")]),
        row(
            1,
            MessageRole::Assistant,
            vec![ContentBlock::text("answer")],
        ),
        row(2, MessageRole::User, vec![ContentBlock::text("new")]),
    ];
    let usage = TokenUsage {
        input_tokens: 100,
        output_tokens: 10,
        cache_creation_input_tokens: 2,
        cache_read_input_tokens: 3,
        ..TokenUsage::default()
    };
    let estimate = context_tokens(
        &rows,
        Some(usage),
        Some(EventSeq::new(1)),
        Some("system"),
        &[],
    );
    assert_eq!(estimate.tokens, 115 + estimate_message(&rows[2].message));
    let estimated = context_tokens(&rows, None, None, Some("system"), &[]);
    let expected = aox_compact::static_tokens(Some("system"), &[])
        + rows
            .iter()
            .map(|row| estimate_message(&row.message))
            .sum::<u64>();
    assert_eq!(estimated.tokens, expected);
    let zero_usage = context_tokens(
        &rows,
        Some(TokenUsage::default()),
        Some(EventSeq::new(1)),
        Some("system"),
        &[],
    );
    assert_eq!(zero_usage.tokens, expected);
}

#[test]
fn last_usage_anchor_finds_the_latest_usage_message() {
    let events = vec![
        SessionEvent::materialize_at(
            aox_session::NewSessionEvent::new(SessionEventData::AssistantMessage {
                turn: TurnId::new(1),
                step: StepId::new(1),
                message: Message::assistant("a", "mock", "mock"),
                usage: Some(TokenUsage {
                    input_tokens: 3,
                    ..TokenUsage::default()
                }),
                interrupted: false,
            }),
            EventSeq::new(4),
            0,
        ),
        SessionEvent::materialize_at(
            aox_session::NewSessionEvent::new(SessionEventData::UserMessage {
                message: Message::user("tail"),
            }),
            EventSeq::new(5),
            0,
        ),
    ];
    assert_eq!(
        last_usage_anchor(&events),
        Some((
            EventSeq::new(4),
            TokenUsage {
                input_tokens: 3,
                ..TokenUsage::default()
            }
        ))
    );
}

#[test]
fn summary_format_and_checkpoint_follow_the_reference_framing() {
    let summary =
        format_summary("<analysis>scratch</analysis>\n<summary>\none\n\n\n\ntwo\n</summary>\n");
    assert_eq!(summary, "Summary: one\n\ntwo");
    let blocks = checkpoint_blocks(&summary);
    let text = blocks[0].as_text().unwrap();
    assert!(text.contains("<compacted-summary>"));
    assert!(text.contains("Summary: one"));
    assert!(text.contains("</compacted-summary>"));
}

#[test]
fn summary_request_has_no_instruction_tools_and_uses_the_checkpoint_budget() {
    let base = aox_llm::ModelRequest {
        provider: "mock".to_string(),
        model: "mock".to_string(),
        system: Some("system".to_string()),
        cache_boundary: None,
        messages: vec![Message::user("old")].into(),
        tools: vec![aox_types::ToolSchema::new(
            "read_file",
            "read",
            json!({"type": "object"}),
        )],
        max_output_tokens: 64,
        reasoning_effort: None,
    };
    let request = summary_request(&base, &[Message::user("prefix")]);
    assert_eq!(request.max_output_tokens, 20_000);
    assert_eq!(request.messages.len(), 2);
    assert_eq!(request.messages[0].text(), "prefix");
    assert!(request.messages[1]
        .text()
        .contains("Analyze the conversation"));
}

#[test]
fn policy_thresholds_are_stable() {
    let policy = CompactionPolicy::default();
    assert_eq!(policy.effective_window(200_000, 1_024), 198_976);
    assert_eq!(policy.trigger_tokens(200_000, 1_024), 185_976);
    assert_eq!(policy.blocking_tokens(200_000, 1_024), 195_976);
    assert!(policy.should_compact(185_976, 200_000, 1_024));
    assert!(!policy.should_compact(185_975, 200_000, 1_024));
}

#[test]
fn non_ascii_text_is_estimated_at_one_token_per_character() {
    let ascii = estimate_text(&"a".repeat(400));
    let cjk = estimate_text(&"中".repeat(400));
    assert_eq!(ascii, 100 + 4);
    assert_eq!(cjk, 400 + 4);
    assert!(cjk > ascii * 3);
    let mixed = estimate_text(&format!("{}{}", "a".repeat(400), "中".repeat(100)));
    assert_eq!(mixed, 100 + 100 + 4);
}

#[test]
fn small_context_windows_scale_trigger_and_blocking_tokens_proportionally() {
    let policy = CompactionPolicy::default();
    // 16_000 - 4_096 = 11_904 <= AUTO_COMPACT_BUFFER_TOKENS (13_000)
    let effective = policy.effective_window(16_000, 4_096);
    assert_eq!(effective, 11_904);
    let trigger = policy.trigger_tokens(16_000, 4_096);
    let blocking = policy.blocking_tokens(16_000, 4_096);
    assert_eq!(trigger, effective * 80 / 100);
    assert_eq!(blocking, effective * 95 / 100);
    assert!(trigger >= 1);
    assert!(trigger < blocking);
    assert!(blocking < effective);

    // Extreme small window (>= 2 effective) never saturates to 0.
    assert_eq!(policy.trigger_tokens(2, 0), 1);
    assert_eq!(policy.blocking_tokens(2, 0), 1);
    assert_eq!(policy.trigger_tokens(0, 0), 0);
    assert_eq!(policy.blocking_tokens(0, 0), 0);
}

#[test]
fn plan_compaction_falls_back_when_single_giant_round_fills_history() {
    let call_id = ToolCallId::new("call-giant").unwrap();
    let mut a1 = Message::assistant("part 1", "mock", "mock-1");
    let shared_id = a1.id;
    a1.content.push(ContentBlock::ToolCall {
        id: call_id.clone(),
        name: "read_file".to_string(),
        arguments: "{}".to_string(),
    });
    let tool = Message::new(
        MessageRole::Tool,
        aox_types::MessageSource::Tool { call_id },
        vec![ContentBlock::text("x".repeat(40_000))],
    );
    let mut a2 = Message::assistant("part 2", "mock", "mock-1");
    a2.id = shared_id;

    let rows = vec![
        row(0, MessageRole::System, vec![ContentBlock::text("system")]),
        SurfaceRow {
            seq: EventSeq::new(1),
            message: a1,
        },
        SurfaceRow {
            seq: EventSeq::new(2),
            message: tool,
        },
        SurfaceRow {
            seq: EventSeq::new(3),
            message: a2,
        },
    ];
    let plan = plan_compaction(&rows, 500).expect("single giant round should still plan");
    assert_eq!(plan.start, EventSeq::new(1));
    assert_eq!(plan.end, EventSeq::new(3));
    assert_eq!(
        plan.shadowed,
        vec![EventSeq::new(1), EventSeq::new(2), EventSeq::new(3)]
    );
    assert!(plan.preserved_range.is_empty());
    assert_eq!(plan.discovered_tools, vec!["read_file".to_string()]);
}
