use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::Arc;

use aox_agent::{Agent, AgentConfig, AgentError, AgentSession};
use aox_jobs::JobService;
use aox_llm::{MockAdapter, MockResponse};
use aox_policy::{PolicyEngine, RuleSet};
use aox_schedule::{ManualClock, ScheduleConfig, ScheduleDelivery, ScheduleService};
use aox_session::{
    Access, NewSessionEvent, SessionEvent, SessionEventData, SessionHandle, SessionHeader,
    SessionStore, StoreError, TurnEndReason,
};
use aox_session_jsonl::{JsonlSessionHandle, JsonlSessionStore};
use aox_tools::ToolRegistry;
use aox_tools_builtin::register_read_only_builtins;
use aox_types::{
    ErrorCode, Message, PermissionMode, ScheduleCreateRequest, ScheduleError, ScheduleTarget,
    ScheduleTargetRequest, ScheduleTiming, ToolCallId,
};
use tempfile::TempDir;

struct FailingSession {
    inner: JsonlSessionHandle,
    fail_on_tool_result: bool,
}

impl FailingSession {
    fn new(inner: JsonlSessionHandle) -> Self {
        Self {
            inner,
            fail_on_tool_result: true,
        }
    }
}

impl AgentSession for FailingSession {
    fn header(&self) -> &SessionHeader {
        self.inner.header()
    }

    fn events(&mut self) -> Result<Vec<SessionEvent>, AgentError> {
        self.inner.read_all().map_err(AgentError::Store)
    }

    fn append(&mut self, events: &[NewSessionEvent]) -> Result<Vec<SessionEvent>, AgentError> {
        if self.fail_on_tool_result
            && events
                .iter()
                .any(|event| matches!(event.data, SessionEventData::ToolResult { .. }))
        {
            return Err(AgentError::Store(StoreError::Io(std::io::Error::other(
                "simulated disk full before tool result",
            ))));
        }
        let appended = self.inner.append(events).map_err(AgentError::Store)?;
        self.inner.flush().map_err(AgentError::Store)?;
        Ok(appended)
    }

    fn flush(&mut self) -> Result<(), AgentError> {
        self.inner.flush().map_err(AgentError::Store)
    }
}

#[tokio::test]
async fn fault_matrix_kill_mid_tool_append_failure_recovers_on_reopen() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    fs::create_dir_all(&workspace).unwrap();
    fs::write(workspace.join("note.txt"), "important content\n").unwrap();

    let store = JsonlSessionStore::new(temp.path().join("sessions"));
    let header = SessionHeader::new(workspace.to_string_lossy());
    let id = header.id;
    let handle = store.create(header).unwrap();

    let adapter = Arc::new(MockAdapter::new(vec![
        MockResponse::tool_call(
            ToolCallId::new("fault-read-1").unwrap(),
            "read_file",
            r#"{"path":"note.txt"}"#,
        ),
        MockResponse::text("recovered reply"),
    ]));
    let mut tools = ToolRegistry::new();
    register_read_only_builtins(&mut tools);
    let policy = Arc::new(PolicyEngine::new(
        PermissionMode::Auto,
        RuleSet::default(),
        workspace.to_string_lossy().into_owned(),
    ));
    let agent = Agent::new(adapter, tools, policy, AgentConfig::default());

    let mut failing = FailingSession::new(handle);
    let err = agent
        .run_turn(
            &mut failing,
            Message::user("read note.txt"),
            tokio_util::sync::CancellationToken::new(),
            None,
        )
        .await
        .unwrap_err();
    assert!(
        matches!(err, AgentError::Store(_)),
        "expected store error, got {err:?}"
    );
    drop(failing);

    let mut reopened = store.open(id, Access::Write).unwrap();
    let recovery = reopened.recovery().clone();
    assert!(recovery.recovered(), "{recovery:?}");
    assert!(recovery.interrupted_turn);
    assert_eq!(recovery.closed_tool_calls, 1);

    let events = reopened.read_all().unwrap();
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::ToolResult { result, .. }
            if result.error.as_ref().and_then(|e| e.error_code()) == Some(ErrorCode::ToolOutcomeUnknown)
    )));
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
fn fault_matrix_team_journal_and_unwritable_store_fail_closed() {
    let temp = TempDir::new().unwrap();
    let board_path = temp.path().join("team.json");
    let team = aox_team::TeamHandle::open(&board_path);
    team.add("t1", "Subject", "Desc", &[]).unwrap();
    drop(team);

    fs::remove_file(&board_path).unwrap();
    let journal_path = temp.path().join("team.journal.jsonl");
    let mut file = OpenOptions::new().append(true).open(&journal_path).unwrap();
    file.write_all(b"{\"seq\":99,\"corrupt\"\n").unwrap();
    drop(file);

    assert!(matches!(
        aox_team::TeamHandle::replay_journal(&board_path),
        Err(aox_team::TeamError::Store(_))
    ));
    let reopened = aox_team::TeamHandle::open(&board_path);
    assert!(matches!(
        reopened.add("t2", "Second", "", &[]),
        Err(aox_team::TeamError::Store(_))
    ));

    // Pointing the team board at a directory simulates an unwritable destination.
    let dir_target = temp.path().join("dir-as-board");
    fs::create_dir_all(&dir_target).unwrap();
    let unwritable = aox_team::TeamHandle::open(&dir_target);
    assert!(matches!(
        unwritable.add("t3", "Unwritable", "", &[]),
        Err(aox_team::TeamError::Store(_))
    ));
}

#[test]
fn fault_matrix_schedule_ignores_orphan_tmp_and_fails_closed_on_corrupt_store() {
    #[derive(Default)]
    struct NoopDelivery;
    impl ScheduleDelivery for NoopDelivery {
        fn deliver(
            &self,
            _target: &ScheduleTarget,
            message: Message,
        ) -> Result<aox_schedule::DeliveryAck, ScheduleError> {
            Ok(aox_schedule::DeliveryAck {
                message_id: message.id,
                target_session_id: aox_types::SessionId::new(),
            })
        }
    }

    let temp = TempDir::new().unwrap();
    let store_path = temp.path().join("schedules.json");
    let clock = Arc::new(ManualClock::new(1_790_000_000_000));
    let service = ScheduleService::open(
        Some(store_path.clone()),
        Arc::new(NoopDelivery),
        clock.clone(),
        ScheduleConfig::default(),
    )
    .unwrap();
    let created = service
        .create(
            ScheduleCreateRequest {
                title: "Durable check".to_string(),
                prompt: "Run check".to_string(),
                timing: ScheduleTiming::After { after_seconds: 120 },
                target: Some(ScheduleTargetRequest::New { cwd: None }),
            },
            None,
        )
        .unwrap();
    drop(service);

    // Simulated crash during atomic replace leaves an orphan `.tmp` file beside valid `schedules.json`.
    let tmp_path = temp.path().join("schedules.json.tmp");
    fs::write(&tmp_path, b"{\"version\":1,\"tasks\":[TRUNCATED").unwrap();
    let recovered = ScheduleService::open(
        Some(store_path.clone()),
        Arc::new(NoopDelivery),
        clock.clone(),
        ScheduleConfig::default(),
    )
    .unwrap();
    assert_eq!(recovered.list().len(), 1);
    assert_eq!(recovered.list()[0].id, created.id);
    drop(recovered);

    // Corrupting the primary file fails closed without deleting the evidence file.
    fs::write(&store_path, b"{broken").unwrap();
    let err = ScheduleService::open(
        Some(store_path.clone()),
        Arc::new(NoopDelivery),
        clock,
        ScheduleConfig::default(),
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::ScheduleStore);
    assert!(store_path.exists());
}

#[test]
fn fault_matrix_jobs_isolate_corrupt_metadata_and_missing_spill_files() {
    let temp = TempDir::new().unwrap();
    let spill_dir = temp.path().join("jobs");
    fs::create_dir_all(&spill_dir).unwrap();
    fs::write(spill_dir.join("corrupt.meta.json"), b"{invalid json").unwrap();

    let service = JobService::new(&spill_dir, None);
    assert!(service.last_store_error().is_some());

    #[cfg(windows)]
    let argv = vec![
        "cmd.exe".to_string(),
        "/C".to_string(),
        "echo survives-corrupt-sibling".to_string(),
    ];
    #[cfg(not(windows))]
    let argv = vec![
        "sh".to_string(),
        "-c".to_string(),
        "echo survives-corrupt-sibling".to_string(),
    ];

    let started = service
        .start(aox_tools::JobRequest {
            kind: "shell".to_string(),
            label: "echo".to_string(),
            argv,
            cwd: temp.path().to_path_buf(),
            env: Vec::new(),
        })
        .unwrap();
    let settled = service
        .wait(started.id, std::time::Duration::from_secs(10))
        .unwrap();
    let spills = settled.output.spill_paths.clone();
    service.shutdown();

    // Remove the spill logs while keeping the valid `.meta.json` intact.
    for path in spills {
        let _ = fs::remove_file(path);
    }
    let reopened = JobService::new(&spill_dir, None);
    let view = reopened.get(started.id).unwrap();
    assert_eq!(view.id, started.id);
    let read = reopened.read(started.id).unwrap();
    assert!(read.chunks.is_empty());
}
