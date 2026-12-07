use std::io::Write;
use std::time::{Duration as StdDuration, SystemTime};

use aox_session::{
    try_derive_messages, Access, ContextItemKind, ContextItemRecord, InboxProjection, InboxTarget,
    NewSessionEvent, SessionEvent, SessionEventData, SessionHandle, SessionHeader, SessionStore,
    StoreError, ToolSetChange, TurnEndReason, CURRENT_FORMAT_VERSION,
};
use aox_session_jsonl::JsonlSessionStore;
use aox_types::{
    ApprovalRequest, ContentBlock, ErrorCode, EventSeq, Message, MessageRole, MessageSource,
    SessionId, StepId, TokenUsage, ToolCallId, TurnId,
};
use tempfile::TempDir;

fn events_file() -> String {
    format!("events.v{CURRENT_FORMAT_VERSION}.jsonl")
}

fn setup() -> (TempDir, JsonlSessionStore) {
    let temp = TempDir::new().unwrap();
    let store = JsonlSessionStore::new(temp.path().join("sessions"));
    (temp, store)
}

fn turn_start(turn: u32) -> SessionEventData {
    SessionEventData::TurnStart {
        turn: TurnId::new(turn),
    }
}

#[test]
fn appended_events_round_trip_and_sequence() {
    let (_temp, store) = setup();
    let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
    let written = handle
        .append(&[
            NewSessionEvent::new(turn_start(1)),
            NewSessionEvent::visible(SessionEventData::UserMessage {
                message: Message::user("hello"),
            }),
            NewSessionEvent::new(SessionEventData::TurnEnd {
                turn: TurnId::new(1),
                reason: TurnEndReason::Completed,
            }),
        ])
        .unwrap();
    assert_eq!(written[0].seq, EventSeq::new(0));
    handle.flush().unwrap();
    assert_eq!(handle.read_all().unwrap(), written);
}

#[test]
fn a_context_snapshot_round_trips_and_derives_its_message() {
    let (_temp, store) = setup();
    let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
    let message = Message::new(
        MessageRole::User,
        MessageSource::Plugin {
            name: "aox.context.snapshot".to_string(),
        },
        vec![ContentBlock::text(
            "<system-reminder>
## Session
Current date (UTC): 2026-11-30
</system-reminder>",
        )],
    );
    let items = vec![ContextItemRecord {
        name: "time".to_string(),
        kind: ContextItemKind::Fact,
        digest: "digest".to_string(),
    }];
    let written = handle
        .append(&[NewSessionEvent::visible(
            SessionEventData::ContextSnapshot {
                message: message.clone(),
                items: items.clone(),
            },
        )])
        .unwrap();
    handle.flush().unwrap();
    let events = handle.read_all().unwrap();
    assert_eq!(events, written);
    assert!(matches!(
        &events[0].data,
        SessionEventData::ContextSnapshot { message: stored, items: stored_items }
            if stored.text() == message.text() && *stored_items == items
    ));
    let derived = try_derive_messages(&events).unwrap();
    assert_eq!(derived.len(), 1);
    assert_eq!(derived[0].text(), message.text());
}

#[test]
fn a_tool_set_change_message_round_trips() {
    let (_temp, store) = setup();
    let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
    let changes = ToolSetChange {
        added: Vec::new(),
        removed: vec!["alpha".to_string()],
    };
    let message = Message::developer("Tool set changed: removed `alpha`.");
    let written = handle
        .append(&[NewSessionEvent::visible(
            SessionEventData::DeveloperMessage {
                turn: TurnId::new(1),
                step: StepId::new(1),
                message: message.clone(),
                header_seq: Some(EventSeq::new(0)),
                tool_changes: Some(changes.clone()),
            },
        )])
        .unwrap();
    handle.flush().unwrap();
    let events = handle.read_all().unwrap();
    assert_eq!(events, written);
    assert!(matches!(
        &events[0].data,
        SessionEventData::DeveloperMessage {
            header_seq: Some(seq),
            tool_changes: Some(stored),
            ..
        } if *seq == EventSeq::new(0) && *stored == changes
    ));
    let derived = try_derive_messages(&events).unwrap();
    assert_eq!(derived.len(), 1);
    assert_eq!(derived[0].text(), message.text());
}

#[test]
fn torn_tail_is_truncated_before_append() {
    let (_temp, store) = setup();
    let header = SessionHeader::new("E:/work");
    let id = header.id;
    let path;
    {
        let mut handle = store.create(header).unwrap();
        path = handle.path().to_path_buf();
        handle
            .append(&[
                NewSessionEvent::new(turn_start(1)),
                NewSessionEvent::new(SessionEventData::TurnEnd {
                    turn: TurnId::new(1),
                    reason: TurnEndReason::Completed,
                }),
            ])
            .unwrap();
        handle.flush().unwrap();
    }
    {
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        file.write_all(b"{\"seq\":2,\"time\":0,\"data\":").unwrap();
    }
    let mut handle = store.open(id, Access::Write).unwrap();
    assert_eq!(handle.read_all().unwrap().len(), 2);
    let appended = handle
        .append(&[NewSessionEvent::new(turn_start(2))])
        .unwrap();
    assert_eq!(appended[0].seq, EventSeq::new(2));
}

#[test]
fn unknown_non_ignorable_event_refuses_the_log() {
    let (_temp, store) = setup();
    let header = SessionHeader::new("E:/work");
    let id = header.id;
    let path;
    {
        let mut handle = store.create(header).unwrap();
        path = handle.path().to_path_buf();
        handle
            .append(&[NewSessionEvent::new(turn_start(1))])
            .unwrap();
        handle.flush().unwrap();
    }
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    writeln!(
        file,
        "{{\"seq\":1,\"time\":0,\"data\":{{\"type\":\"future\",\"data\":{{}}}},\"ignorable\":false}}"
    )
    .unwrap();
    let error = store.open(id, Access::Read).err().unwrap();
    assert!(matches!(error, StoreError::Corrupt { line: 2, .. }));
}

#[test]
fn unknown_ignorable_event_is_skipped_and_advances_sequence() {
    let (_temp, store) = setup();
    let header = SessionHeader::new("E:/work");
    let id = header.id;
    let path;
    {
        let mut handle = store.create(header).unwrap();
        path = handle.path().to_path_buf();
        handle
            .append(&[
                NewSessionEvent::new(turn_start(1)),
                NewSessionEvent::new(SessionEventData::TurnEnd {
                    turn: TurnId::new(1),
                    reason: TurnEndReason::Completed,
                }),
            ])
            .unwrap();
        handle.flush().unwrap();
    }
    {
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        writeln!(
            file,
            "{{\"seq\":2,\"time\":0,\"data\":{{\"type\":\"future\",\"data\":{{}}}},\"ignorable\":true}}"
        )
        .unwrap();
        let next =
            SessionEvent::materialize_at(NewSessionEvent::new(turn_start(2)), EventSeq::new(3), 0);
        writeln!(file, "{}", serde_json::to_string(&next).unwrap()).unwrap();
    }
    let mut reader = store.open(id, Access::Read).unwrap();
    let events = reader.read_all().unwrap();
    assert_eq!(events.len(), 3);
    assert_eq!(events[2].seq, EventSeq::new(3));
    drop(reader);
    let mut writer = store.open(id, Access::Write).unwrap();
    let appended = writer
        .append(&[NewSessionEvent::new(turn_start(3))])
        .unwrap();
    assert_eq!(appended[0].seq, EventSeq::new(5));
}

#[test]
fn compaction_checkpoint_survives_reopen() {
    let (_temp, store) = setup();
    let header = SessionHeader::new("E:/work");
    let id = header.id;
    {
        let mut handle = store.create(header).unwrap();
        let start = handle
            .append(&[
                NewSessionEvent::new(turn_start(1)),
                NewSessionEvent::visible(SessionEventData::UserMessage {
                    message: Message::user("old"),
                }),
            ])
            .unwrap();
        let old_seq = start[1].seq;
        handle
            .append(&[
                NewSessionEvent::new(SessionEventData::CompactionStart {
                    turn: TurnId::new(1),
                }),
                NewSessionEvent::replace(
                    SessionEventData::CompactionSummary {
                        summary: vec![ContentBlock::text("checkpoint")],
                        shadowed: vec![old_seq],
                        tokens: 1,
                        preserved_range: Vec::new(),
                        discovered_tools: Vec::new(),
                    },
                    old_seq,
                    old_seq,
                ),
                NewSessionEvent::new(SessionEventData::CompactionEnd {
                    turn: TurnId::new(1),
                    error: None,
                    usage: None,
                }),
                NewSessionEvent::new(SessionEventData::TurnEnd {
                    turn: TurnId::new(1),
                    reason: TurnEndReason::Completed,
                }),
            ])
            .unwrap();
        handle.close().unwrap();
    }
    let mut reopened = store.open(id, Access::Write).unwrap();
    let events = reopened.read_all().unwrap();
    let messages = aox_session::try_derive_messages(&events).unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].text(), "checkpoint");
    assert_eq!(
        messages[0].source,
        aox_types::MessageSource::CompactCheckpoint
    );
}

#[test]
fn open_compaction_is_closed_by_recovery() {
    let (_temp, store) = setup();
    let header = SessionHeader::new("E:/work");
    let id = header.id;
    {
        let mut handle = store.create(header).unwrap();
        handle
            .append(&[
                NewSessionEvent::new(turn_start(1)),
                NewSessionEvent::new(SessionEventData::CompactionStart {
                    turn: TurnId::new(1),
                }),
            ])
            .unwrap();
        handle.flush().unwrap();
    }
    let mut reopened = store.open(id, Access::Write).unwrap();
    let events = reopened.read_all().unwrap();
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::CompactionEnd { error: Some(_), .. }
    )));
    assert!(matches!(
        events.last().map(|event| &event.data),
        Some(SessionEventData::TurnEnd {
            reason: TurnEndReason::Interrupted,
            ..
        })
    ));
}

#[test]
fn open_turn_is_closed_by_recovery() {
    let (_temp, store) = setup();
    let header = SessionHeader::new("E:/work");
    let id = header.id;
    let call_id = ToolCallId::new("call-1").unwrap();
    {
        let mut handle = store.create(header).unwrap();
        handle
            .append(&[
                NewSessionEvent::new(turn_start(1)),
                NewSessionEvent::new(SessionEventData::StepStart {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                }),
                NewSessionEvent::visible(SessionEventData::AssistantMessage {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    message: Message::new(
                        aox_types::MessageRole::Assistant,
                        aox_types::MessageSource::Model {
                            provider: "mock".to_string(),
                            model: "mock-1".to_string(),
                        },
                        vec![ContentBlock::ToolCall {
                            id: call_id.clone(),
                            name: "echo".to_string(),
                            arguments: "{}".to_string(),
                        }],
                    ),
                    usage: None,
                    interrupted: false,
                }),
                NewSessionEvent::new(SessionEventData::ToolCall {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    call_id: call_id.clone(),
                    name: "echo".to_string(),
                    arguments: "{}".to_string(),
                }),
            ])
            .unwrap();
        handle.flush().unwrap();
    }
    let mut reopened = store.open(id, Access::Write).unwrap();
    let events = reopened.read_all().unwrap();
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::ToolResult { result, .. }
            if result.call_id == call_id
                && result.error.as_ref().is_some_and(|error| error.code == "TOOL_OUTCOME_UNKNOWN")
    )));
    assert!(matches!(
        events.last().map(|event| &event.data),
        Some(SessionEventData::TurnEnd {
            reason: TurnEndReason::Interrupted,
            ..
        })
    ));
}

#[test]
fn recovery_distinguishes_unstarted_calls_once_a_start_marker_exists() {
    let (_temp, store) = setup();
    let header = SessionHeader::new("E:/work");
    let id = header.id;
    let started_call = ToolCallId::new("call-started").unwrap();
    let pending_call = ToolCallId::new("call-pending").unwrap();
    {
        let mut handle = store.create(header).unwrap();
        handle
            .append(&[
                NewSessionEvent::new(turn_start(1)),
                NewSessionEvent::new(SessionEventData::StepStart {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                }),
                NewSessionEvent::visible(SessionEventData::AssistantMessage {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    message: Message::new(
                        aox_types::MessageRole::Assistant,
                        aox_types::MessageSource::Model {
                            provider: "mock".to_string(),
                            model: "mock-1".to_string(),
                        },
                        vec![
                            ContentBlock::ToolCall {
                                id: started_call.clone(),
                                name: "echo".to_string(),
                                arguments: "{}".to_string(),
                            },
                            ContentBlock::ToolCall {
                                id: pending_call.clone(),
                                name: "echo".to_string(),
                                arguments: "{}".to_string(),
                            },
                        ],
                    ),
                    usage: None,
                    interrupted: false,
                }),
                NewSessionEvent::new(SessionEventData::ToolStarted {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    call_id: started_call.clone(),
                }),
            ])
            .unwrap();
        handle.flush().unwrap();
    }
    let mut reopened = store.open(id, Access::Write).unwrap();
    let events = reopened.read_all().unwrap();
    let code = |id: &ToolCallId| {
        events.iter().find_map(|event| match &event.data {
            SessionEventData::ToolResult { result, .. } if result.call_id == *id => {
                result.error.as_ref().map(|error| error.code.to_string())
            }
            _ => None,
        })
    };
    assert_eq!(code(&started_call).as_deref(), Some("TOOL_OUTCOME_UNKNOWN"));
    assert_eq!(code(&pending_call).as_deref(), Some("TOOL_NOT_STARTED"));
}

#[test]
fn list_summarizes_sessions() {
    let (_temp, store) = setup();
    let id = {
        let mut handle = store.create(SessionHeader::new("E:/one")).unwrap();
        handle
            .append(&[
                NewSessionEvent::new(turn_start(1)),
                NewSessionEvent::visible(SessionEventData::UserMessage {
                    message: Message::user("fix the parser"),
                }),
                NewSessionEvent::visible(SessionEventData::AssistantMessage {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    message: Message::assistant("working on it", "mock", "mock-1"),
                    usage: None,
                    interrupted: false,
                }),
                NewSessionEvent::new(SessionEventData::TurnEnd {
                    turn: TurnId::new(1),
                    reason: TurnEndReason::Completed,
                }),
            ])
            .unwrap();
        handle.flush().unwrap();
        handle.header().id
    };
    {
        let mut other = store.create(SessionHeader::new("E:/two")).unwrap();
        other.flush().unwrap();
    }
    let sessions = store.list().unwrap();
    assert_eq!(sessions.len(), 2);
    let summary = sessions.iter().find(|session| session.id == id).unwrap();
    assert_eq!(summary.cwd, "E:/one");
    assert_eq!(summary.title.as_deref(), Some("fix the parser"));
    assert_eq!(summary.message_count, 2);
    assert!(summary.bytes > 0);
    assert!(summary.parent.is_none());
}

#[test]
fn fork_copies_the_surface_and_sets_parent() {
    let (_temp, store) = setup();
    let source = {
        let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
        handle
            .append(&[
                NewSessionEvent::new(turn_start(1)),
                NewSessionEvent::visible(SessionEventData::UserMessage {
                    message: Message::user("hello"),
                }),
                NewSessionEvent::visible(SessionEventData::AssistantMessage {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    message: Message::assistant("hi", "mock", "mock-1"),
                    usage: None,
                    interrupted: false,
                }),
                NewSessionEvent::new(SessionEventData::TurnEnd {
                    turn: TurnId::new(1),
                    reason: TurnEndReason::Completed,
                }),
            ])
            .unwrap();
        handle.flush().unwrap();
        handle.header().id
    };
    let mut fork = store.fork(source).unwrap();
    assert_eq!(fork.header().parent, Some(source));
    assert_ne!(fork.header().id, source);
    let events = fork.read_all().unwrap();
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::SessionEndSeed { inherited: true }
    )));
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::TurnEnd {
            reason: TurnEndReason::Completed,
            ..
        }
    )));
    let messages = try_derive_messages(&events).unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].text(), "hello");
    assert_eq!(messages[1].text(), "hi");
    let sessions = store.list().unwrap();
    let forked = sessions
        .iter()
        .find(|session| session.id == fork.header().id)
        .unwrap();
    assert_eq!(forked.parent, Some(source));
}

#[test]
fn fork_at_a_message_drops_later_history() {
    let (_temp, store) = setup();
    let first = Message::user("first");
    let first_id = first.id;
    let source = {
        let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
        handle
            .append(&[
                NewSessionEvent::new(turn_start(1)),
                NewSessionEvent::visible(SessionEventData::UserMessage { message: first }),
                NewSessionEvent::visible(SessionEventData::AssistantMessage {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    message: Message::assistant("answer one", "mock", "mock-1"),
                    usage: None,
                    interrupted: false,
                }),
                NewSessionEvent::new(SessionEventData::TurnEnd {
                    turn: TurnId::new(1),
                    reason: TurnEndReason::Completed,
                }),
                NewSessionEvent::new(turn_start(2)),
                NewSessionEvent::visible(SessionEventData::UserMessage {
                    message: Message::user("second"),
                }),
                NewSessionEvent::visible(SessionEventData::AssistantMessage {
                    turn: TurnId::new(2),
                    step: StepId::new(1),
                    message: Message::assistant("answer two", "mock", "mock-2"),
                    usage: None,
                    interrupted: false,
                }),
                NewSessionEvent::new(SessionEventData::TurnEnd {
                    turn: TurnId::new(2),
                    reason: TurnEndReason::Completed,
                }),
            ])
            .unwrap();
        handle.flush().unwrap();
        handle.header().id
    };
    let mut fork = store.fork_at(source, first_id).unwrap();
    assert_eq!(fork.header().parent, Some(source));
    let events = fork.read_all().unwrap();
    let messages = try_derive_messages(&events).unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].text(), "first");
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::SessionEndSeed { inherited: true }
    )));
    assert!(!events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::UserMessage { message } if message.text() == "second"
    )));
}

#[test]
fn fork_at_rejects_a_message_outside_the_surface() {
    let (_temp, store) = setup();
    let source = {
        let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
        handle
            .append(&[NewSessionEvent::visible(SessionEventData::UserMessage {
                message: Message::user("hello"),
            })])
            .unwrap();
        handle.flush().unwrap();
        handle.header().id
    };
    let missing = aox_types::MessageId::new();
    assert!(matches!(
        store.fork_at(source, missing),
        Err(StoreError::Format(_))
    ));
}

#[test]
fn fork_copies_an_open_tail_and_closes_it() {
    let (_temp, store) = setup();
    let source = {
        let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
        handle
            .append(&[
                NewSessionEvent::new(turn_start(1)),
                NewSessionEvent::visible(SessionEventData::UserMessage {
                    message: Message::user("completed"),
                }),
                NewSessionEvent::visible(SessionEventData::AssistantMessage {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    message: Message::assistant("done", "mock", "mock-1"),
                    usage: None,
                    interrupted: false,
                }),
                NewSessionEvent::new(SessionEventData::TurnEnd {
                    turn: TurnId::new(1),
                    reason: TurnEndReason::Completed,
                }),
                NewSessionEvent::new(turn_start(2)),
                NewSessionEvent::visible(SessionEventData::UserMessage {
                    message: Message::user("unfinished"),
                }),
            ])
            .unwrap();
        handle.flush().unwrap();
        handle.header().id
    };
    let mut fork = store.fork(source).unwrap();
    let events = fork.read_all().unwrap();
    let messages = try_derive_messages(&events).unwrap();
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0].text(), "completed");
    assert_eq!(messages[1].text(), "done");
    assert_eq!(messages[2].text(), "unfinished");
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::TurnEnd {
            turn,
            reason: TurnEndReason::Forked,
        } if *turn == TurnId::new(2)
    )));
    fork.close().unwrap();
}

#[test]
fn prune_previews_then_deletes_other_sessions() {
    let (_temp, store) = setup();
    let keep = store
        .create(SessionHeader::new("E:/keep"))
        .unwrap()
        .header()
        .id;
    let remove = {
        let mut handle = store.create(SessionHeader::new("E:/remove")).unwrap();
        handle
            .append(&[NewSessionEvent::visible(SessionEventData::UserMessage {
                message: Message::user("obsolete"),
            })])
            .unwrap();
        handle.flush().unwrap();
        handle.header().id
    };
    let preview = store.prune(Some(keep), None, true).unwrap();
    assert_eq!(preview.sessions.len(), 1);
    assert_eq!(preview.sessions[0].id, remove);
    assert!(preview.total_bytes > 0);
    assert!(store.session_dir(keep).exists());
    assert!(store.session_dir(remove).exists());

    let deleted = store.prune(Some(keep), None, false).unwrap();
    assert_eq!(deleted.sessions.len(), 1);
    assert!(!store.session_dir(remove).exists());
    assert!(store.session_dir(keep).exists());
    assert!(matches!(store.delete(remove), Err(StoreError::NotFound(_))));
}

#[test]
fn unreadable_logs_fall_back_to_their_file_time() {
    let (_temp, store) = setup();
    let mut handle = store.create(SessionHeader::new("E:/corrupt")).unwrap();
    let id = handle.header().id;
    handle
        .append(&[NewSessionEvent::new(turn_start(1))])
        .unwrap();
    handle.flush().unwrap();
    handle.close().unwrap();
    let header_path = store.session_dir(id).join("header.json");
    let mut header: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&header_path).unwrap()).unwrap();
    header["created_at"] = serde_json::json!(1_000_000);
    std::fs::write(&header_path, serde_json::to_string_pretty(&header).unwrap()).unwrap();
    let path = store.session_dir(id).join(events_file());
    std::fs::write(
        &path,
        "not json
",
    )
    .unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH + StdDuration::from_millis(2_000_000))
        .unwrap();
    let summary = store
        .list()
        .unwrap()
        .into_iter()
        .find(|summary| summary.id == id)
        .unwrap();
    assert_eq!(summary.updated_at, 2_000_000);
    assert_eq!(summary.message_count, 0);
    assert!(!summary.interpretable);
    assert!(store
        .prune(None, None, true)
        .unwrap()
        .sessions
        .iter()
        .all(|session| session.id != id));
}

#[test]
fn an_ignorable_row_without_a_newline_is_repaired_before_append() {
    let (_temp, store) = setup();
    let id = {
        let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
        let id = handle.header().id;
        handle.close().unwrap();
        id
    };
    let path = store.session_dir(id).join(events_file());
    std::fs::write(
        &path,
        "{\"seq\":0,\"time\":1,\"ignorable\":true,\"data\":{\"type\":\"future_event\",\"data\":{}}}",
    )
    .unwrap();
    let mut handle = store.open(id, Access::Write).unwrap();
    handle
        .append(&[NewSessionEvent::new(turn_start(1))])
        .unwrap();
    handle.flush().unwrap();
    handle.close().unwrap();
    let mut reopened = store.open(id, Access::Read).unwrap();
    let events = reopened.read_all().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].seq, EventSeq::new(1));
    assert_eq!(reopened.next_seq(), EventSeq::new(2));
    reopened.close().unwrap();
}

#[test]
fn ignorable_rows_advance_activity_time() {
    let (_temp, store) = setup();
    let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
    let id = handle.header().id;
    handle.close().unwrap();
    let header_path = store.session_dir(id).join("header.json");
    let mut header: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&header_path).unwrap()).unwrap();
    header["created_at"] = serde_json::json!(1);
    std::fs::write(&header_path, serde_json::to_string_pretty(&header).unwrap()).unwrap();
    std::fs::write(
        store.session_dir(id).join(events_file()),
        concat!(
            "{\"seq\":0,\"time\":10,\"data\":{\"type\":\"turn_start\",\"data\":{\"turn\":1}}}
",
            "{\"seq\":1,\"time\":2000000,\"ignorable\":true,\"data\":{\"type\":\"future_event\",\"data\":{}}}
"
        ),
    )
    .unwrap();
    let summary = store
        .list()
        .unwrap()
        .into_iter()
        .find(|summary| summary.id == id)
        .unwrap();
    assert_eq!(summary.updated_at, 2_000_000);
    assert!(summary.interpretable);
}

#[test]
fn a_missing_declared_generation_is_refused() {
    let (_temp, store) = setup();
    let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
    let id = handle.header().id;
    handle.close().unwrap();
    let dir = store.session_dir(id);
    std::fs::remove_file(dir.join(events_file())).unwrap();
    std::fs::write(dir.join("events.v0.jsonl"), b"").unwrap();
    assert!(matches!(
        store.open(id, Access::Read),
        Err(StoreError::Format(_))
    ));
    assert!(matches!(
        store.open(id, Access::Write),
        Err(StoreError::Format(_))
    ));
    assert!(store.fork(id).is_err());
    assert!(store.check_session(id).is_err());
    let summary = store
        .list()
        .unwrap()
        .into_iter()
        .find(|summary| summary.id == id)
        .unwrap();
    assert!(!summary.interpretable);
    assert!(store
        .prune(None, None, true)
        .unwrap()
        .sessions
        .iter()
        .all(|session| session.id != id));
}

#[test]
fn a_deleting_marker_hides_the_session_until_retry() {
    let (_temp, store) = setup();
    let id = {
        let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
        let id = handle.header().id;
        handle.close().unwrap();
        id
    };
    std::fs::write(store.session_dir(id).join("deleting"), b"").unwrap();
    assert!(!store.list().unwrap().iter().any(|summary| summary.id == id));
    assert!(matches!(
        store.open(id, Access::Read),
        Err(StoreError::Format(_))
    ));
    store.delete(id).unwrap();
    assert!(!store.session_dir(id).exists());
}

#[test]
fn list_reports_raw_activity_for_an_unmigrated_generation() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("sessions");
    let id: SessionId = "0190a5c2-0000-7000-8000-000000000001".parse().unwrap();
    let dir = root.join(id.to_string());
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("header.json"),
        include_str!("fixtures/migrations/v0_to_v1/header.json"),
    )
    .unwrap();
    std::fs::write(
        dir.join("events.v0.jsonl"),
        include_str!("fixtures/migrations/v0_to_v1/events.v0.jsonl"),
    )
    .unwrap();
    let store = JsonlSessionStore::new(&root);
    let summary = store
        .list()
        .unwrap()
        .into_iter()
        .find(|summary| summary.id == id)
        .unwrap();
    assert_eq!(summary.updated_at, 1_700_000_000_002);
    assert_eq!(summary.format_version, 0);
    assert!(!summary.interpretable);
    assert_eq!(summary.message_count, 0);
    assert!(store
        .prune(None, None, true)
        .unwrap()
        .sessions
        .iter()
        .all(|session| session.id != id));
}

#[test]
fn prune_respects_the_age_cutoff_boundary() {
    let (_temp, store) = setup();
    let old = store
        .create(SessionHeader::new("E:/old"))
        .unwrap()
        .header()
        .id;
    std::thread::sleep(StdDuration::from_millis(5));
    let new = store
        .create(SessionHeader::new("E:/new"))
        .unwrap()
        .header()
        .id;
    let sessions = store.list().unwrap();
    let old_updated = sessions
        .iter()
        .find(|session| session.id == old)
        .unwrap()
        .updated_at;
    let new_updated = sessions
        .iter()
        .find(|session| session.id == new)
        .unwrap()
        .updated_at;
    assert!(old_updated < new_updated);

    let preview = store.prune(None, Some(old_updated), true).unwrap();
    assert!(preview.sessions.iter().all(|session| session.id != old));

    let preview = store.prune(None, Some(old_updated + 1), true).unwrap();
    assert!(preview.sessions.iter().any(|session| session.id == old));
    assert!(preview.sessions.iter().all(|session| session.id != new));

    let preview = store.prune(None, Some(new_updated + 1), true).unwrap();
    assert_eq!(preview.sessions.len(), 2);

    let preview = store.prune(None, Some(old_updated + 1), false).unwrap();
    assert!(preview.sessions.iter().any(|session| session.id == old));
    assert!(!store.session_dir(old).exists());
    assert!(store.session_dir(new).exists());
}

fn rewrite_header_version(store: &JsonlSessionStore, id: SessionId, version: u32) {
    let path = store.session_dir(id).join("header.json");
    let mut value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    value["version"] = serde_json::json!(version);
    std::fs::write(&path, serde_json::to_string_pretty(&value).unwrap()).unwrap();
}

#[test]
fn future_format_versions_fail_closed_with_the_session_path() {
    let (_temp, store) = setup();
    let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
    let id = handle.header().id;
    handle.close().unwrap();
    rewrite_header_version(&store, id, CURRENT_FORMAT_VERSION + 1);

    let error = match store.open(id, Access::Write) {
        Ok(_) => panic!("future format unexpectedly opened"),
        Err(error) => error,
    };
    assert!(
        matches!(
            &error,
            StoreError::FutureFormat { version, current, path }
                if *version == CURRENT_FORMAT_VERSION + 1
                    && *current == CURRENT_FORMAT_VERSION
                    && path == &store.session_dir(id)
        ),
        "{error}"
    );
    assert!(matches!(
        store.check_session(id),
        Err(StoreError::FutureFormat { .. })
    ));
    // A session this build cannot interpret is neither listed nor prunable.
    assert!(!store.list().unwrap().iter().any(|summary| summary.id == id));
    assert!(store
        .prune(None, None, true)
        .unwrap()
        .sessions
        .iter()
        .all(|session| session.id != id));
}

#[test]
fn v4_generations_migrate_to_v5_on_a_write_open() {
    let (_temp, store) = setup();
    let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
    let id = handle.header().id;
    handle
        .append(&[NewSessionEvent::new(turn_start(1))])
        .unwrap();
    handle.flush().unwrap();
    handle.close().unwrap();
    rewrite_header_version(&store, id, 4);
    let dir = store.session_dir(id);
    std::fs::rename(dir.join(events_file()), dir.join("events.v4.jsonl")).unwrap();

    let mut handle = store.open(id, Access::Write).unwrap();
    assert_eq!(handle.header().version, CURRENT_FORMAT_VERSION);
    assert!(handle
        .read_all()
        .unwrap()
        .iter()
        .any(|event| matches!(event.data, SessionEventData::TurnStart { .. })));
    assert!(dir.join(events_file()).exists());
}

#[test]
fn old_versions_without_a_migration_path_fail_closed() {
    let (_temp, store) = setup();
    let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
    let id = handle.header().id;
    handle
        .append(&[NewSessionEvent::new(turn_start(1))])
        .unwrap();
    handle.flush().unwrap();
    handle.close().unwrap();
    rewrite_header_version(&store, id, 0);
    let dir = store.session_dir(id);
    std::fs::rename(dir.join(events_file()), dir.join("events.v0.jsonl")).unwrap();

    let error = match store.open(id, Access::Write) {
        Ok(_) => panic!("unknown old format unexpectedly opened"),
        Err(error) => error,
    };
    assert!(
        matches!(
            &error,
            StoreError::NoMigrationPath {
                version: 0,
                current: CURRENT_FORMAT_VERSION,
                path,
            }
                if path == &dir
        ),
        "{error}"
    );
    assert!(matches!(
        store.open(id, Access::Read),
        Err(StoreError::NoMigrationPath { version: 0, .. })
    ));
    assert!(matches!(
        store.check_session(id),
        Err(StoreError::NoMigrationPath { .. })
    ));
    let summary = store
        .list()
        .unwrap()
        .into_iter()
        .find(|summary| summary.id == id)
        .unwrap();
    assert_eq!(summary.format_version, 0);
    // Retention never deletes a format this build cannot interpret.
    assert!(store
        .prune(None, None, true)
        .unwrap()
        .sessions
        .iter()
        .all(|session| session.id != id));
}

#[test]
fn checking_a_session_detects_missing_and_locked_ids() {
    let (_temp, store) = setup();
    let active = store.create(SessionHeader::new("E:/active")).unwrap();
    let id = active.header().id;
    assert!(store.check_session(id).is_err());
    assert!(matches!(
        store.check_session(SessionId::new()),
        Err(StoreError::NotFound(_))
    ));
    drop(active);
    assert!(store.check_session(id).is_ok());
}

#[test]
fn open_creates_a_missing_events_file() {
    let (_temp, store) = setup();
    let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
    let id = handle.header().id;
    handle.flush().unwrap();
    handle.close().unwrap();
    std::fs::remove_file(store.session_dir(id).join(events_file())).unwrap();
    assert!(store.check_session(id).is_ok());
    let mut reopened = store.open(id, Access::Write).unwrap();
    assert!(store.session_dir(id).join(events_file()).exists());
    reopened.close().unwrap();
}

#[test]
fn recovery_reports_the_discarded_byte_count() {
    let (_temp, store) = setup();
    let id = {
        let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
        handle
            .append(&[NewSessionEvent::visible(SessionEventData::UserMessage {
                message: Message::user("hi"),
            })])
            .unwrap();
        handle.flush().unwrap();
        let id = handle.header().id;
        handle.close().unwrap();
        id
    };
    let path = store.session_dir(id).join(events_file());
    let torn = b"{\"torn\":";
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    file.write_all(torn).unwrap();
    file.flush().unwrap();
    drop(file);
    let mut handle = store.open(id, Access::Write).unwrap();
    let report = handle.recovery().clone();
    assert_eq!(report.truncated_tail_bytes, torn.len() as u64);
    assert!(report.recovered());
    handle.close().unwrap();
}

#[test]
fn prune_skips_locked_sessions() {
    let (_temp, store) = setup();
    let keep = store
        .create(SessionHeader::new("E:/keep"))
        .unwrap()
        .header()
        .id;
    let active = store.create(SessionHeader::new("E:/active")).unwrap();
    let active_id = active.header().id;
    let preview = store.prune(Some(keep), None, false).unwrap();
    assert!(preview.sessions.is_empty());
    assert!(store.session_dir(active_id).exists());
    drop(active);
    store.delete(active_id).unwrap();
    assert!(!store.session_dir(active_id).exists());
}

#[test]
fn deleting_an_open_session_reports_a_lock() {
    let (_temp, store) = setup();
    let handle = store.create(SessionHeader::new("E:/active")).unwrap();
    let id = handle.header().id;
    assert!(matches!(store.delete(id), Err(StoreError::Locked(_))));
    assert!(store.session_dir(id).exists());
    drop(handle);
}

#[test]
fn recovery_closes_orphan_approvals_and_reports() {
    let (_temp, store) = setup();
    let call_id = ToolCallId::new("call-1").unwrap();
    let request = ApprovalRequest::new(call_id.clone(), "shell", "needs approval");
    let id = {
        let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
        handle
            .append(&[
                NewSessionEvent::new(turn_start(1)),
                NewSessionEvent::visible(SessionEventData::UserMessage {
                    message: Message::user("go"),
                }),
                NewSessionEvent::visible(SessionEventData::AssistantMessage {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    message: Message::new(
                        aox_types::MessageRole::Assistant,
                        aox_types::MessageSource::Model {
                            provider: "mock".to_string(),
                            model: "mock-1".to_string(),
                        },
                        vec![ContentBlock::ToolCall {
                            id: call_id.clone(),
                            name: "shell".to_string(),
                            arguments: "{\"command\":\"echo hi\"}".to_string(),
                        }],
                    ),
                    usage: None,
                    interrupted: false,
                }),
                NewSessionEvent::new(SessionEventData::ToolCall {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    call_id: call_id.clone(),
                    name: "shell".to_string(),
                    arguments: "{\"command\":\"echo hi\"}".to_string(),
                }),
                NewSessionEvent::new(SessionEventData::ApprovalAsked { request }),
            ])
            .unwrap();
        handle.flush().unwrap();
        let id = handle.header().id;
        handle.close().unwrap();
        id
    };
    let mut reopened = store.open(id, Access::Write).unwrap();
    let report = reopened.recovery().clone();
    assert!(report.recovered());
    assert!(report.interrupted_turn);
    assert_eq!(report.closed_tool_calls, 1);
    assert_eq!(report.closed_approvals, 1);
    let events = reopened.read_all().unwrap();
    assert!(events.iter().any(|event| matches!(
        event.data,
        SessionEventData::ApprovalDecided {
            outcome: aox_types::ApprovalOutcome::Cancelled,
            ..
        }
    )));
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::ToolResult { result, .. }
            if result.error.as_ref().is_some_and(|error| error.code == "TOOL_OUTCOME_UNKNOWN")
    )));
    reopened.close().unwrap();
}

#[test]
fn recovery_closes_a_started_call_without_an_assistant_message() {
    let (_temp, store) = setup();
    let call_id = ToolCallId::new("call-early").unwrap();
    let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
    handle
        .append(&[
            NewSessionEvent::new(turn_start(1)),
            NewSessionEvent::new(SessionEventData::StepStart {
                turn: TurnId::new(1),
                step: StepId::new(1),
            }),
            NewSessionEvent::new(SessionEventData::ToolCall {
                turn: TurnId::new(1),
                step: StepId::new(1),
                call_id: call_id.clone(),
                name: "read_file".to_string(),
                arguments: "{}".to_string(),
            }),
            NewSessionEvent::new(SessionEventData::ToolStarted {
                turn: TurnId::new(1),
                step: StepId::new(1),
                call_id: call_id.clone(),
            }),
        ])
        .unwrap();
    handle.flush().unwrap();
    let id = handle.header().id;
    handle.close().unwrap();

    let mut reopened = store.open(id, Access::Write).unwrap();
    let report = reopened.recovery().clone();
    assert_eq!(report.closed_tool_calls, 1);
    assert!(report.interrupted_turn);
    let events = reopened.read_all().unwrap();
    let (closer, result) = events
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::ToolResult { result, .. } if result.call_id == call_id => {
                Some((event, result))
            }
            _ => None,
        })
        .expect("early call closer");
    assert!(closer.surface.is_none());
    assert_eq!(
        result.error.as_ref().and_then(|error| error.error_code()),
        Some(ErrorCode::ToolOutcomeUnknown)
    );
    let messages = try_derive_messages(&events).unwrap();
    assert!(!messages
        .iter()
        .any(|message| message.role == aox_types::MessageRole::Tool));
    reopened.close().unwrap();
}

#[test]
fn recovery_pairs_a_declared_call_despite_a_non_surface_discard() {
    let (_temp, store) = setup();
    let call_id = ToolCallId::new("call-retried").unwrap();
    let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
    handle
        .append(&[
            NewSessionEvent::new(turn_start(1)),
            NewSessionEvent::new(SessionEventData::StepStart {
                turn: TurnId::new(1),
                step: StepId::new(1),
            }),
            NewSessionEvent::visible(SessionEventData::AssistantMessage {
                turn: TurnId::new(1),
                step: StepId::new(1),
                message: Message::new(
                    aox_types::MessageRole::Assistant,
                    aox_types::MessageSource::Model {
                        provider: "mock".to_string(),
                        model: "mock-1".to_string(),
                    },
                    vec![ContentBlock::ToolCall {
                        id: call_id.clone(),
                        name: "gated_read".to_string(),
                        arguments: "{}".to_string(),
                    }],
                ),
                usage: None,
                interrupted: false,
            }),
            NewSessionEvent::new(SessionEventData::ToolStarted {
                turn: TurnId::new(1),
                step: StepId::new(1),
                call_id: call_id.clone(),
            }),
            NewSessionEvent::new(SessionEventData::ToolResult {
                turn: TurnId::new(1),
                step: StepId::new(1),
                result: aox_types::ToolResult::error(
                    call_id.clone(),
                    ErrorCode::ToolOutcomeUnknown,
                    "discarded after the model stream failed",
                ),
            }),
        ])
        .unwrap();
    handle.flush().unwrap();
    let id = handle.header().id;
    handle.close().unwrap();

    let mut reopened = store.open(id, Access::Write).unwrap();
    let report = reopened.recovery().clone();
    assert_eq!(report.closed_tool_calls, 1);
    let events = reopened.read_all().unwrap();
    let results = events
        .iter()
        .filter_map(|event| match &event.data {
            SessionEventData::ToolResult { result, .. } if result.call_id == call_id => {
                Some(event.surface.is_some())
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(results, [false, true]);
    let messages = try_derive_messages(&events).unwrap();
    assert!(messages
        .iter()
        .any(|message| message.role == aox_types::MessageRole::Tool));
    reopened.close().unwrap();
}

#[test]
fn deleting_an_unknown_session_fails() {
    let (_temp, store) = setup();
    assert!(matches!(
        store.delete(SessionId::new()),
        Err(StoreError::NotFound(_))
    ));
}

#[test]
fn fork_without_a_completed_turn_copies_the_visible_prefix() {
    let (_temp, store) = setup();
    let source = {
        let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
        let call_id = ToolCallId::new("call-1").unwrap();
        let message = Message::new(
            aox_types::MessageRole::Assistant,
            aox_types::MessageSource::Model {
                provider: "mock".to_string(),
                model: "mock-1".to_string(),
            },
            vec![ContentBlock::ToolCall {
                id: call_id.clone(),
                name: "shell".to_string(),
                arguments: "{\"command\":\"ls\"}".to_string(),
            }],
        );
        handle
            .append(&[
                NewSessionEvent::new(turn_start(1)),
                NewSessionEvent::visible(SessionEventData::UserMessage {
                    message: Message::user("in progress"),
                }),
                NewSessionEvent::visible(SessionEventData::AssistantMessage {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    message,
                    usage: None,
                    interrupted: false,
                }),
                NewSessionEvent::new(SessionEventData::ToolCall {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    call_id,
                    name: "shell".to_string(),
                    arguments: "{\"command\":\"ls\"}".to_string(),
                }),
            ])
            .unwrap();
        handle.flush().unwrap();
        handle.header().id
    };
    let mut fork = store.fork(source).unwrap();
    let events = fork.read_all().unwrap();
    let messages = try_derive_messages(&events).unwrap();
    assert!(messages
        .iter()
        .any(|message| message.text() == "in progress"));
    let aborted = events.iter().find_map(|event| match &event.data {
        SessionEventData::ToolResult { result, .. }
            if result
                .error
                .as_ref()
                .is_some_and(|error| error.code == "TOOL_OUTCOME_UNKNOWN") =>
        {
            Some(result)
        }
        _ => None,
    });
    assert!(aborted.is_some(), "fork did not close its open tool call");
    assert!(events.iter().any(|event| matches!(
        event.data,
        SessionEventData::TurnEnd {
            reason: TurnEndReason::Forked,
            ..
        }
    )));
    fork.close().unwrap();
}

#[test]
fn fork_preserves_tool_result_errors() {
    let (_temp, store) = setup();
    let source = {
        let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
        let call_id = ToolCallId::new("call-1").unwrap();
        handle
            .append(&[
                NewSessionEvent::new(turn_start(1)),
                NewSessionEvent::new(SessionEventData::ToolCall {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    call_id: call_id.clone(),
                    name: "shell".to_string(),
                    arguments: "{\"command\":\"rm x\"}".to_string(),
                }),
                NewSessionEvent::visible(SessionEventData::ToolResult {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    result: aox_types::ToolResult::error(
                        call_id,
                        aox_types::ErrorCode::ApprovalDenied,
                        "denied",
                    ),
                }),
                NewSessionEvent::new(SessionEventData::TurnEnd {
                    turn: TurnId::new(1),
                    reason: TurnEndReason::Completed,
                }),
            ])
            .unwrap();
        handle.flush().unwrap();
        handle.header().id
    };
    let mut fork = store.fork(source).unwrap();
    let events = fork.read_all().unwrap();
    let code = events.iter().find_map(|event| match &event.data {
        SessionEventData::ToolResult { result, .. } => {
            result.error.as_ref().map(|error| error.code.as_str())
        }
        _ => None,
    });
    assert_eq!(code, Some("APPROVAL_DENIED"));
    fork.close().unwrap();
}

#[test]
fn delete_retries_a_partially_removed_session() {
    let (_temp, store) = setup();
    let id = store
        .create(SessionHeader::new("E:/work"))
        .unwrap()
        .header()
        .id;
    std::fs::remove_file(store.session_dir(id).join("header.json")).unwrap();
    store.delete(id).unwrap();
    assert!(!store.session_dir(id).exists());
}

#[test]
fn read_only_open_tolerates_a_missing_events_file() {
    let (_temp, store) = setup();
    let id = store
        .create(SessionHeader::new("E:/work"))
        .unwrap()
        .header()
        .id;
    std::fs::remove_file(store.session_dir(id).join(events_file())).unwrap();
    let mut handle = store.open(id, Access::Read).unwrap();
    assert!(handle.read_all().unwrap().is_empty());
    handle.close().unwrap();
}

#[test]
fn fork_refuses_a_torn_tail() {
    let (_temp, store) = setup();
    let id = {
        let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
        handle
            .append(&[
                NewSessionEvent::new(turn_start(1)),
                NewSessionEvent::new(SessionEventData::TurnEnd {
                    turn: TurnId::new(1),
                    reason: TurnEndReason::Completed,
                }),
            ])
            .unwrap();
        handle.flush().unwrap();
        handle.header().id
    };
    let path = store.session_dir(id).join(events_file());
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    file.write_all(br#"{"seq":99,"data":"#).unwrap();
    file.sync_all().unwrap();
    assert!(matches!(store.fork(id), Err(StoreError::Format(_))));
}

#[test]
fn fork_sets_the_fork_origin_and_seeded_flag() {
    let (_temp, store) = setup();
    let source = {
        let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
        handle
            .append(&[
                NewSessionEvent::new(turn_start(1)),
                NewSessionEvent::visible(SessionEventData::UserMessage {
                    message: Message::user("source"),
                }),
                NewSessionEvent::new(SessionEventData::TurnEnd {
                    turn: TurnId::new(1),
                    reason: TurnEndReason::Completed,
                }),
            ])
            .unwrap();
        handle.flush().unwrap();
        handle.header().id
    };
    let fork = store.fork(source).unwrap();
    assert_eq!(fork.header().origin, aox_session::SessionOrigin::Fork);
    assert!(fork.header().seeded);
    let summary = store
        .list()
        .unwrap()
        .into_iter()
        .find(|session| session.id == fork.header().id)
        .unwrap();
    assert_eq!(summary.origin, aox_session::SessionOrigin::Fork);
}

#[test]
fn prune_skips_subagent_sessions() {
    let (_temp, store) = setup();
    let user = store
        .create(SessionHeader::new("E:/work"))
        .unwrap()
        .header()
        .id;
    let mut child_header = SessionHeader::new("E:/work");
    child_header.origin = aox_session::SessionOrigin::Subagent;
    child_header.parent = Some(user);
    child_header.delegation_depth = 1;
    let child = store.create(child_header).unwrap().header().id;
    let mut legacy_header = SessionHeader::new("E:/work");
    legacy_header.parent = Some(user);
    legacy_header.delegation_depth = 1;
    let legacy = store.create(legacy_header).unwrap().header().id;
    let preview = store.prune(None, None, true).unwrap();
    assert!(preview.sessions.iter().all(|session| session.id != child));
    assert!(preview.sessions.iter().all(|session| session.id != legacy));
    assert!(preview.sessions.iter().any(|session| session.id == user));
    store.prune(None, None, false).unwrap();
    assert!(!store.session_dir(user).exists());
    assert!(store.session_dir(child).exists());
    assert!(store.session_dir(legacy).exists());
    store.delete(child).unwrap();
    store.delete(legacy).unwrap();
}

#[test]
fn fork_copies_the_raw_prefix_and_continues_sequences() {
    let (_temp, store) = setup();
    let (id, source_events, source_bytes) = {
        let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
        let id = handle.header().id;
        handle
            .append(&[
                NewSessionEvent::new(turn_start(1)),
                NewSessionEvent::visible(SessionEventData::UserMessage {
                    message: Message::user("hello"),
                }),
                NewSessionEvent::visible(SessionEventData::AssistantMessage {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    message: Message::assistant("hi", "mock", "mock-1"),
                    usage: Some(TokenUsage {
                        input_tokens: 3,
                        output_tokens: 2,
                        ..TokenUsage::default()
                    }),
                    interrupted: false,
                }),
                NewSessionEvent::new(SessionEventData::TurnEnd {
                    turn: TurnId::new(1),
                    reason: TurnEndReason::Completed,
                }),
            ])
            .unwrap();
        handle.flush().unwrap();
        let events = handle.read_all().unwrap();
        let bytes = std::fs::read(store.session_dir(id).join(events_file())).unwrap();
        (id, events, bytes)
    };
    let mut fork = store.fork(id).unwrap();
    let fork_id = fork.header().id;
    fork.close().unwrap();

    let fork_bytes = std::fs::read(store.session_dir(fork_id).join(events_file())).unwrap();
    assert!(
        fork_bytes.starts_with(&source_bytes),
        "the copied prefix is not byte-identical"
    );
    let mut reopened = store.open(fork_id, Access::Read).unwrap();
    let fork_events = reopened.read_all().unwrap();
    assert_eq!(
        &fork_events[..source_events.len()],
        source_events.as_slice()
    );
    assert_eq!(fork_events.len(), source_events.len() + 1);
    let seed = fork_events.last().unwrap();
    assert!(matches!(
        seed.data,
        SessionEventData::SessionEndSeed { inherited: true }
    ));
    assert_eq!(seed.seq, source_events.last().unwrap().seq.next());
    assert_eq!(
        try_derive_messages(&fork_events[..source_events.len()]).unwrap(),
        try_derive_messages(&source_events).unwrap()
    );
}

#[test]
fn fork_closes_an_open_turn_with_fork_wording() {
    let (_temp, store) = setup();
    let call_id = ToolCallId::new("call-1").unwrap();
    let id = {
        let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
        let message = Message::new(
            aox_types::MessageRole::Assistant,
            aox_types::MessageSource::Model {
                provider: "mock".to_string(),
                model: "mock-1".to_string(),
            },
            vec![ContentBlock::ToolCall {
                id: call_id.clone(),
                name: "shell".to_string(),
                arguments: "{}".to_string(),
            }],
        );
        handle
            .append(&[
                NewSessionEvent::new(turn_start(1)),
                NewSessionEvent::new(SessionEventData::StepStart {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                }),
                NewSessionEvent::visible(SessionEventData::UserMessage {
                    message: Message::user("go"),
                }),
                NewSessionEvent::visible(SessionEventData::AssistantMessage {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    message,
                    usage: None,
                    interrupted: false,
                }),
                NewSessionEvent::new(SessionEventData::ToolCall {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    call_id: call_id.clone(),
                    name: "shell".to_string(),
                    arguments: "{}".to_string(),
                }),
                NewSessionEvent::new(SessionEventData::ToolStarted {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    call_id: call_id.clone(),
                }),
            ])
            .unwrap();
        handle.flush().unwrap();
        handle.header().id
    };
    let mut fork = store.fork(id).unwrap();
    let events = fork.read_all().unwrap();
    let result = events
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::ToolResult { result, .. } => Some(result),
            _ => None,
        })
        .expect("missing fork tool result");
    let error = result.error.as_ref().expect("missing fork tool error");
    assert_eq!(error.code, "TOOL_OUTCOME_UNKNOWN");
    assert!(
        error.message.contains("inherited by this branch"),
        "{error:?}"
    );
    assert!(matches!(
        events[events.len() - 2].data,
        SessionEventData::StepEnd { .. }
    ));
    assert!(matches!(
        events.last().map(|event| &event.data),
        Some(SessionEventData::TurnEnd {
            reason: TurnEndReason::Forked,
            ..
        })
    ));
    fork.close().unwrap();
}

#[test]
fn fork_carries_pending_inbox_entries() {
    let (_temp, store) = setup();
    let pending = Message::user("queued after the fork");
    let id = {
        let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
        handle
            .append(&[
                NewSessionEvent::new(turn_start(1)),
                NewSessionEvent::new(SessionEventData::TurnEnd {
                    turn: TurnId::new(1),
                    reason: TurnEndReason::Completed,
                }),
                NewSessionEvent::new(SessionEventData::InboxSpliced {
                    target: InboxTarget::NextTurn,
                    start: 0,
                    removed: 0,
                    inserted: vec![pending.clone()],
                    outcome: None,
                }),
            ])
            .unwrap();
        handle.flush().unwrap();
        handle.header().id
    };
    let mut fork = store.fork(id).unwrap();
    let events = fork.read_all().unwrap();
    let mut projection = InboxProjection::default();
    for event in &events {
        projection.apply_splice(event).unwrap();
    }
    assert_eq!(projection.state().next_turn, vec![pending]);
    fork.close().unwrap();
}

#[test]
fn fork_of_a_fork_keeps_the_ancestor_seed_and_adds_one() {
    let (_temp, store) = setup();
    let source = {
        let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
        handle
            .append(&[
                NewSessionEvent::new(turn_start(1)),
                NewSessionEvent::new(SessionEventData::TurnEnd {
                    turn: TurnId::new(1),
                    reason: TurnEndReason::Completed,
                }),
            ])
            .unwrap();
        handle.flush().unwrap();
        handle.header().id
    };
    let first_id = {
        let mut first = store.fork(source).unwrap();
        let id = first.header().id;
        first.close().unwrap();
        id
    };
    let mut second = store.fork(first_id).unwrap();
    assert_eq!(second.header().parent, Some(first_id));
    let events = second.read_all().unwrap();
    let seeds = events
        .iter()
        .filter(|event| {
            matches!(
                &event.data,
                SessionEventData::SessionEndSeed { inherited: true }
            )
        })
        .count();
    assert_eq!(seeds, 2);
    assert!(matches!(
        events.last().map(|event| &event.data),
        Some(SessionEventData::SessionEndSeed { inherited: true })
    ));
    second.close().unwrap();
}

#[test]
fn write_handle_reads_include_unflushed_appends() {
    let (_temp, store) = setup();
    let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
    handle
        .append(&[
            NewSessionEvent::new(turn_start(1)),
            NewSessionEvent::new(SessionEventData::TurnEnd {
                turn: TurnId::new(1),
                reason: TurnEndReason::Completed,
            }),
        ])
        .unwrap();
    let read = handle.read_all().unwrap();
    assert_eq!(read.len(), 2);
    assert_eq!(read[1].seq, EventSeq::new(1));
    let appended = handle
        .append(&[NewSessionEvent::new(turn_start(2))])
        .unwrap();
    assert_eq!(appended[0].seq, EventSeq::new(2));
}

#[test]
fn sequence_gap_fails_the_read() {
    let (_temp, store) = setup();
    let header = SessionHeader::new("E:/work");
    let id = header.id;
    let path;
    {
        let mut handle = store.create(header).unwrap();
        path = handle.path().to_path_buf();
        handle
            .append(&[
                NewSessionEvent::new(turn_start(1)),
                NewSessionEvent::new(turn_start(2)),
            ])
            .unwrap();
        handle.flush().unwrap();
    }
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("\"seq\":1"), "{text}");
    std::fs::write(&path, text.replacen("\"seq\":1", "\"seq\":9", 1)).unwrap();
    let error = store.open(id, Access::Read).err().unwrap();
    assert!(matches!(error, StoreError::Corrupt { .. }), "{error}");
}

#[test]
fn first_sequence_must_be_zero() {
    let (_temp, store) = setup();
    let header = SessionHeader::new("E:/work");
    let id = header.id;
    let path;
    {
        let mut handle = store.create(header).unwrap();
        path = handle.path().to_path_buf();
        handle
            .append(&[
                NewSessionEvent::new(turn_start(1)),
                NewSessionEvent::new(turn_start(2)),
            ])
            .unwrap();
        handle.flush().unwrap();
    }
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("\"seq\":0"), "{text}");
    std::fs::write(&path, text.replacen("\"seq\":0", "\"seq\":4", 1)).unwrap();
    let error = store.open(id, Access::Read).err().unwrap();
    assert!(
        matches!(&error, StoreError::Corrupt { message, .. } if message.contains("first event")),
        "{error}"
    );
}

#[test]
fn markdown_and_line_breaks_round_trip_verbatim() {
    let (_temp, store) = setup();
    let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
    let text = "# Title\n\nUse **bold** and `code`.\n\n```rust\nfn main() {}\n```";
    let written = handle
        .append(&[NewSessionEvent::visible(SessionEventData::UserMessage {
            message: Message::user(text),
        })])
        .unwrap();
    handle.flush().unwrap();
    assert_eq!(handle.read_all().unwrap(), written);
    match &written[0].data {
        SessionEventData::UserMessage { message } => assert_eq!(message.text(), text),
        other => panic!("unexpected event: {other:?}"),
    }
}

#[test]
fn generated_event_sequences_keep_contiguous_identity_and_message_count() {
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    for case in 0..40 {
        let (_temp, store) = setup();
        let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
        let mut expected = 0usize;
        let length = (next_random(&mut seed) % 40) as usize;
        let mut events = Vec::with_capacity(length);
        for index in 0..length {
            if next_random(&mut seed).is_multiple_of(2) {
                events.push(NewSessionEvent::visible(SessionEventData::UserMessage {
                    message: Message::user(format!("user {case} {index}")),
                }));
                expected += 1;
            } else {
                events.push(NewSessionEvent::visible(
                    SessionEventData::AssistantMessage {
                        turn: TurnId::new(1),
                        step: StepId::new(1),
                        message: Message::assistant(
                            format!("assistant {case} {index}"),
                            "mock",
                            "mock-1",
                        ),
                        usage: None,
                        interrupted: false,
                    },
                ));
                expected += 1;
            }
        }
        let written = handle.append(&events).unwrap();
        handle.flush().unwrap();
        let read = handle.read_all().unwrap();
        assert_eq!(read, written, "case {case}");
        for (index, event) in read.iter().enumerate() {
            assert_eq!(event.seq, EventSeq::new(index as u64), "case {case}");
        }
        assert_eq!(
            try_derive_messages(&read).expect("derive").len(),
            expected,
            "case {case}"
        );
    }
}

fn next_random(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}

#[test]
fn the_session_index_is_written_and_reused() {
    let (_temp, store) = setup();
    let header = SessionHeader::new("E:/work");
    let id = header.id;
    {
        let mut handle = store.create(header).unwrap();
        handle
            .append(&[NewSessionEvent::visible(SessionEventData::UserMessage {
                message: Message::user("indexed"),
            })])
            .unwrap();
        handle.close().unwrap();
    }
    let first = store.list().unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].message_count, 1);
    let index_path = store.root().join("session-index.json");
    let index_bytes = std::fs::read(&index_path).unwrap();
    let index: serde_json::Value = serde_json::from_slice(&index_bytes).unwrap();
    assert_eq!(
        index["sessions"][id.to_string()]["summary"]["message_count"],
        1
    );
    assert_eq!(store.header(id).unwrap().id, id);

    let second = store.list().unwrap();
    assert_eq!(second, first);
    assert_eq!(std::fs::read(&index_path).unwrap(), index_bytes);
}

#[test]
fn index_entries_are_refreshed_when_the_log_changes() {
    let (_temp, store) = setup();
    let header = SessionHeader::new("E:/work");
    let id = header.id;
    {
        let mut handle = store.create(header).unwrap();
        handle
            .append(&[NewSessionEvent::visible(SessionEventData::UserMessage {
                message: Message::user("one"),
            })])
            .unwrap();
        handle.close().unwrap();
    }
    assert_eq!(store.list().unwrap()[0].message_count, 1);
    {
        let mut handle = store.open(id, Access::Write).unwrap();
        handle
            .append(&[NewSessionEvent::visible(SessionEventData::UserMessage {
                message: Message::user("two"),
            })])
            .unwrap();
        handle.close().unwrap();
    }
    assert_eq!(store.list().unwrap()[0].message_count, 2);

    let events = store.session_dir(id).join(events_file());
    std::fs::write(&events, b"{not-json}\n").unwrap();
    let refreshed = store.list().unwrap();
    assert_eq!(refreshed.len(), 1);
    assert!(!refreshed[0].interpretable);
}

#[test]
fn duplicate_step_start_entries_recover_and_list_cleanly() {
    let (_temp, store) = setup();
    let header = SessionHeader::new("E:/work");
    let id = header.id;
    let turn = TurnId::new(1);
    let step = StepId::new(1);
    {
        let mut handle = store.create(header).unwrap();
        handle
            .append(&[
                NewSessionEvent::new(SessionEventData::TurnStart { turn }),
                NewSessionEvent::visible(SessionEventData::UserMessage {
                    message: Message::user("go"),
                }),
                NewSessionEvent::new(SessionEventData::StepStart { turn, step }),
                NewSessionEvent::visible(SessionEventData::AssistantMessage {
                    turn,
                    step,
                    message: Message::assistant("partial", "mock", "mock-1"),
                    usage: None,
                    interrupted: false,
                }),
                NewSessionEvent::new(SessionEventData::StepStart { turn, step }),
            ])
            .unwrap();
        handle.close().unwrap();
    }
    let listed = store.list().unwrap();
    assert_eq!(listed.len(), 1);
    assert!(listed[0].interpretable);

    let mut reopened = store.open(id, Access::Write).unwrap();
    assert!(reopened.recovery().interrupted_turn);
    let events = reopened.read_all().unwrap();
    assert!(matches!(
        events[events.len() - 2].data,
        SessionEventData::StepEnd { turn: t, step: s } if t == turn && s == step
    ));
    assert!(matches!(
        events[events.len() - 1].data,
        SessionEventData::TurnEnd {
            turn: t,
            reason: TurnEndReason::Interrupted
        } if t == turn
    ));
}

#[test]
fn query_uses_index_hints_to_filter_tools_and_errors_without_rereading_excluded_logs() {
    let (_temp, store) = setup();
    let mut h1 = store.create(SessionHeader::new("E:/work/a")).unwrap();
    let id1 = h1.header().id;
    h1.append(&[
        NewSessionEvent::visible(SessionEventData::UserMessage {
            message: Message::user("alpha"),
        }),
        NewSessionEvent::new(SessionEventData::ToolCall {
            turn: TurnId::new(1),
            step: StepId::new(1),
            call_id: ToolCallId::new("c1").unwrap(),
            name: "read_file".to_string(),
            arguments: "{}".to_string(),
        }),
    ])
    .unwrap();
    h1.close().unwrap();

    let mut h2 = store.create(SessionHeader::new("E:/work/b")).unwrap();
    let id2 = h2.header().id;
    h2.append(&[
        NewSessionEvent::visible(SessionEventData::UserMessage {
            message: Message::user("beta"),
        }),
        NewSessionEvent::new(SessionEventData::TurnEnd {
            turn: TurnId::new(1),
            reason: TurnEndReason::Error {
                code: "err".to_string(),
                message: "boom".to_string(),
            },
        }),
    ])
    .unwrap();
    h2.close().unwrap();

    // Populate the index.
    let listed = store.list().unwrap();
    assert_eq!(listed.len(), 2);

    let tool_hits = store
        .query(&aox_session_jsonl::SessionQuery {
            tool: Some("READ_FILE".to_string()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(tool_hits.len(), 1);
    assert_eq!(tool_hits[0].summary.id, id1);

    let error_hits = store
        .query(&aox_session_jsonl::SessionQuery {
            errors_only: true,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(error_hits.len(), 1);
    assert_eq!(error_hits[0].summary.id, id2);
}

#[test]
fn fork_at_preserves_delegation_depth_and_closes_prefix_only() {
    let (_temp, store) = setup();
    let mut header = SessionHeader::new("E:/work");
    header.origin = aox_session::SessionOrigin::Subagent;
    header.delegation_depth = 2;
    let mut handle = store.create(header).unwrap();
    let id = handle.header().id;

    let first_user = Message::user("turn one");
    let first_id = first_user.id;
    let call_id = aox_types::ToolCallId::new("c1").unwrap();
    let mut assistant = Message::assistant("calling", "mock", "mock-1");
    assistant.content.push(ContentBlock::ToolCall {
        id: call_id.clone(),
        name: "read_file".to_string(),
        arguments: "{}".to_string(),
    });
    handle
        .append(&[
            NewSessionEvent::new(turn_start(1)),
            NewSessionEvent::visible(SessionEventData::UserMessage {
                message: first_user,
            }),
            NewSessionEvent::visible(SessionEventData::AssistantMessage {
                turn: TurnId::new(1),
                step: StepId::new(1),
                message: assistant,
                usage: None,
                interrupted: false,
            }),
            NewSessionEvent::visible(SessionEventData::ToolResult {
                turn: TurnId::new(1),
                step: StepId::new(1),
                result: aox_types::ToolResult::text(call_id, "ok", false),
            }),
            NewSessionEvent::new(SessionEventData::TurnEnd {
                turn: TurnId::new(1),
                reason: TurnEndReason::Completed,
            }),
        ])
        .unwrap();
    handle.flush().unwrap();
    handle.close().unwrap();

    let mut forked = store.fork_at(id, first_id).unwrap();
    assert_eq!(forked.header().delegation_depth, 2);
    let events = forked.read_all().unwrap();
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::TurnEnd {
            reason: TurnEndReason::Forked,
            ..
        }
    )));
    assert!(!events
        .iter()
        .any(|event| matches!(&event.data, SessionEventData::ToolResult { .. })));
    forked.close().unwrap();
}

#[test]
fn read_only_check_succeeds_while_session_is_locked() {
    let (_temp, store) = setup();
    let active = store.create(SessionHeader::new("E:/active")).unwrap();
    let id = active.header().id;
    assert!(store.check_session(id).is_err());
    assert!(store.check_session_read_only(id).is_ok());
    drop(active);
}

#[test]
fn query_default_zero_limit_returns_up_to_twenty_hits() {
    let (_temp, store) = setup();
    for i in 0..3 {
        let mut handle = store
            .create(SessionHeader::new(format!("E:/work/{i}")))
            .unwrap();
        handle
            .append(&[NewSessionEvent::visible(SessionEventData::UserMessage {
                message: Message::user(format!("msg {i}")),
            })])
            .unwrap();
        handle.close().unwrap();
    }
    let hits = store
        .query(&aox_session_jsonl::SessionQuery::default())
        .unwrap();
    assert_eq!(hits.len(), 3);
}
