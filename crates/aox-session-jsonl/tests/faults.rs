use std::io::Write;
use std::sync::{Arc, Barrier};
use std::thread;

use aox_session::{
    Access, NewSessionEvent, SessionEventData, SessionHandle, SessionHeader, SessionStore,
    StoreError, TurnEndReason,
};
use aox_session_jsonl::JsonlSessionStore;
use aox_types::{
    ContentBlock, ErrorCode, Message, MessageRole, MessageSource, StepId, ToolCallId, ToolResult,
    TurnId,
};
use tempfile::TempDir;

fn setup() -> (TempDir, JsonlSessionStore) {
    let temp = TempDir::new().unwrap();
    let store = JsonlSessionStore::new(temp.path().join("sessions"));
    (temp, store)
}

fn model_message(content: Vec<ContentBlock>) -> Message {
    Message::new(
        MessageRole::Assistant,
        MessageSource::Model {
            provider: "mock".to_string(),
            model: "mock-1".to_string(),
        },
        content,
    )
}

#[test]
fn a_kill_mid_batch_closes_only_the_unfinished_call() {
    let (_temp, store) = setup();
    let completed = ToolCallId::new("call-completed").unwrap();
    let unfinished = ToolCallId::new("call-unfinished").unwrap();
    let header = SessionHeader::new("E:/work");
    let id = header.id;
    let path;
    {
        let mut handle = store.create(header).unwrap();
        path = handle.path().to_path_buf();
        handle
            .append(&[
                NewSessionEvent::new(SessionEventData::TurnStart {
                    turn: TurnId::new(1),
                }),
                NewSessionEvent::new(SessionEventData::StepStart {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                }),
                NewSessionEvent::visible(SessionEventData::AssistantMessage {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    message: model_message(vec![
                        ContentBlock::ToolCall {
                            id: completed.clone(),
                            name: "read_file".to_string(),
                            arguments: "{\"path\":\"a.txt\"}".to_string(),
                        },
                        ContentBlock::ToolCall {
                            id: unfinished.clone(),
                            name: "read_file".to_string(),
                            arguments: "{\"path\":\"b.txt\"}".to_string(),
                        },
                    ]),
                    usage: None,
                    interrupted: false,
                }),
                NewSessionEvent::new(SessionEventData::ToolStarted {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    call_id: completed.clone(),
                }),
                NewSessionEvent::visible(SessionEventData::ToolResult {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    result: ToolResult::text(completed.clone(), "done", false),
                }),
                NewSessionEvent::new(SessionEventData::ToolStarted {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    call_id: unfinished.clone(),
                }),
            ])
            .unwrap();
        handle.flush().unwrap();
        handle.close().unwrap();
    }
    // A killed process leaves at most a partial buffered line behind.
    {
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        file.write_all(b"{\"seq\":99,\"time\":0,\"data\":{\"ToolResult\"")
            .unwrap();
    }

    let mut reopened = store.open(id, Access::Write).unwrap();
    let report = reopened.recovery().clone();
    assert!(report.recovered());
    assert!(report.interrupted_turn);
    assert_eq!(report.closed_tool_calls, 1);
    assert!(report.truncated_tail_bytes > 0);

    let events = reopened.read_all().unwrap();
    assert!(!events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::ToolResult { result, .. }
            if result.call_id == completed && result.error.is_some()
    )));
    let closer = events
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::ToolResult { result, .. } if result.call_id == unfinished => {
                Some(result)
            }
            _ => None,
        })
        .expect("the unfinished call is closed on reopen");
    assert_eq!(
        closer.error.as_ref().and_then(|error| error.error_code()),
        Some(ErrorCode::ToolOutcomeUnknown)
    );
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::TurnEnd {
            reason: TurnEndReason::Interrupted,
            ..
        }
    )));
    reopened.close().unwrap();
}

#[test]
fn prune_racing_forks_keeps_the_source_and_children_readable() {
    let (_temp, store) = setup();
    let mut source = store.create(SessionHeader::new("E:/source")).unwrap();
    source
        .append(&[
            NewSessionEvent::new(SessionEventData::TurnStart {
                turn: TurnId::new(1),
            }),
            NewSessionEvent::visible(SessionEventData::UserMessage {
                message: Message::user("fork me"),
            }),
            NewSessionEvent::new(SessionEventData::TurnEnd {
                turn: TurnId::new(1),
                reason: TurnEndReason::Completed,
            }),
        ])
        .unwrap();
    source.flush().unwrap();
    let source_id = source.header().id;
    source.close().unwrap();

    let barrier = Arc::new(Barrier::new(2));
    let forker = {
        let store = store.clone();
        let barrier = Arc::clone(&barrier);
        thread::spawn(move || {
            barrier.wait();
            let mut forked = 0;
            let mut errors = Vec::new();
            for _ in 0..16 {
                match store.fork(source_id) {
                    Ok(mut handle) => {
                        assert_eq!(handle.header().parent, Some(source_id));
                        assert!(!handle.read_all().expect("fork history reads").is_empty());
                        handle.close().unwrap();
                        forked += 1;
                    }
                    Err(error) => errors.push(error.to_string()),
                }
            }
            (forked, errors)
        })
    };
    let pruner = {
        let store = store.clone();
        let barrier = Arc::clone(&barrier);
        thread::spawn(move || {
            barrier.wait();
            for _ in 0..16 {
                store
                    .prune(Some(source_id), None, false)
                    .expect("prune keeps the retained source");
            }
        })
    };

    let (forked, errors) = forker.join().unwrap();
    pruner.join().unwrap();
    assert_eq!(forked, 16, "fork errors: {errors:?}");

    let sessions = store.list().unwrap();
    assert!(sessions.iter().any(|session| session.id == source_id));
    for session in sessions {
        let mut handle = store
            .open(session.id, Access::Read)
            .expect("every listed session opens after the race");
        handle.read_all().unwrap();
    }
}

#[test]
#[ignore = "requires a filesystem that fails writes or fsync (for example a full volume); set AOX_FAULT_FS_ROOT to a directory on such a filesystem"]
fn disk_full_and_fsync_failure_poison_the_handle() {
    let Some(root) = std::env::var_os("AOX_FAULT_FS_ROOT") else {
        eprintln!("AOX_FAULT_FS_ROOT is not set; nothing to inject");
        return;
    };
    let store = JsonlSessionStore::new(std::path::PathBuf::from(root).join("sessions"));
    let Ok(mut handle) = store.create(SessionHeader::new("E:/fault")) else {
        eprintln!("cannot create a session on the fault filesystem; nothing to inject");
        return;
    };
    let append = handle.append(&[NewSessionEvent::visible(SessionEventData::UserMessage {
        message: Message::user("write until the volume is full"),
    })]);
    if append.is_ok() {
        let flush = handle.flush();
        assert!(
            flush.is_err(),
            "flush and fsync must fail on a full or faulting filesystem"
        );
    }
    // Either the append or the flush failed; both paths must poison the handle.
    assert!(matches!(
        handle.append(&[NewSessionEvent::visible(SessionEventData::UserMessage {
            message: Message::user("must not reuse the sequence"),
        })]),
        Err(StoreError::Broken(_))
    ));
}

#[test]
fn a_crash_mid_compaction_cleans_up_on_reopen() {
    let (_temp, store) = setup();
    let mut handle = store
        .create(SessionHeader::new("E:/compact-crash"))
        .unwrap();
    let id = handle.header().id;
    let path = handle.path().to_path_buf();
    handle
        .append(&[
            NewSessionEvent::new(SessionEventData::TurnStart {
                turn: TurnId::new(1),
            }),
            NewSessionEvent::visible(SessionEventData::UserMessage {
                message: Message::user("before crash"),
            }),
            NewSessionEvent::new(SessionEventData::CompactionStart {
                turn: TurnId::new(1),
            }),
        ])
        .unwrap();
    handle.flush().unwrap();
    handle.close().unwrap();

    // Inject truncated JSON tail left by crash right before writing CompactionSummary.
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    file.write_all(b"{\"seq\":4,\"time\":0,\"data\":{\"CompactionSummary\":")
        .unwrap();

    let mut reopened = store.open(id, Access::Write).unwrap();
    let report = reopened.recovery().clone();
    assert!(report.closed_compaction);
    assert!(report.interrupted_turn);
    assert!(report.truncated_tail_bytes > 0);
    let events = reopened.read_all().unwrap();
    assert!(!events.is_empty());
    reopened.close().unwrap();
}

#[test]
fn a_corrupt_mid_log_record_fails_closed_preserving_bytes() {
    let (_temp, store) = setup();
    let mut handle = store.create(SessionHeader::new("E:/corrupt")).unwrap();
    let id = handle.header().id;
    let path = handle.path().to_path_buf();
    handle
        .append(&[NewSessionEvent::visible(SessionEventData::UserMessage {
            message: Message::user("ok line"),
        })])
        .unwrap();
    handle.flush().unwrap();
    handle.close().unwrap();

    // Corrupt a middle line followed by another valid newline so it cannot be treated as a truncated crash tail.
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    file.write_all(b"{corrupt json line}\n{\"seq\":9,\"time\":0,\"data\":{}}\n")
        .unwrap();

    let before = std::fs::read(&path).unwrap();
    assert!(store.open(id, Access::Read).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), before);
}
