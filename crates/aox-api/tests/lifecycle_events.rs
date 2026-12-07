use aox_api::{CoreHandle, CoreSettings};
use aox_session::{
    Access, LifecycleProjection, Projection, SessionEventData, SessionHandle, SessionStore,
};
use aox_session_jsonl::JsonlSessionStore;
use aox_tools::JobRequest;
use aox_types::{ScheduleCreateRequest, ScheduleTargetRequest, ScheduleTiming, SessionId};
use tempfile::TempDir;

#[tokio::test]
async fn job_schedule_and_team_lifecycle_events_reach_the_log_and_replay() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let team = aox_team::TeamHandle::new();
    let settings = CoreSettings {
        workspace: workspace.clone(),
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        team: Some(team.clone()),
        ..CoreSettings::default()
    };
    let root = temp.path().join("sessions");
    let core = CoreHandle::open_local(&root, None, workspace.to_string_lossy(), &settings).unwrap();
    let id = core.session_id();
    let target = SessionId::new();
    core.schedule()
        .create(
            ScheduleCreateRequest {
                title: "Check".to_string(),
                prompt: "Check the deploy.".to_string(),
                timing: ScheduleTiming::After {
                    after_seconds: 3_600,
                },
                target: Some(ScheduleTargetRequest::Session { session_id: target }),
            },
            Some(id),
        )
        .unwrap();
    team.add("t1", "Subject", "Description", &[]).unwrap();

    #[cfg(windows)]
    let (program, args) = ("cmd", vec!["/C".to_string(), "echo ok".to_string()]);
    #[cfg(not(windows))]
    let (program, args) = ("sh", vec!["-c".to_string(), "echo ok".to_string()]);
    let job = core
        .jobs()
        .start(JobRequest {
            kind: "shell".to_string(),
            label: "echo ok".to_string(),
            argv: std::iter::once(program.to_string()).chain(args).collect(),
            cwd: workspace.clone(),
            env: Vec::new(),
        })
        .unwrap();
    let _ = core
        .jobs()
        .wait(job.id, std::time::Duration::from_secs(5))
        .unwrap();
    // Wait briefly so the lifecycle command reaches the core loop before shutdown.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        let timeline = core.lifecycle_timeline();
        if timeline.iter().any(|entry| entry.source == "job")
            && timeline.iter().any(|entry| entry.source == "team")
            && timeline.iter().any(|entry| entry.source == "schedule")
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timeline missing sources: {timeline:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    core.when_idle().await.unwrap();
    core.shutdown().unwrap();

    let events = JsonlSessionStore::new(&root)
        .open(id, Access::Read)
        .unwrap()
        .read_all()
        .unwrap();
    let kinds = events
        .iter()
        .filter_map(|event| match &event.data {
            SessionEventData::Custom { type_name, .. } => Some(type_name.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(kinds.contains(&"aox.job"), "{kinds:?}");
    assert!(kinds.contains(&"aox.schedule"), "{kinds:?}");
    assert!(kinds.contains(&"aox.team"), "{kinds:?}");

    let mut replayed = LifecycleProjection::default();
    for event in &events {
        replayed.apply(event);
    }
    assert!(replayed.entries().iter().any(|entry| entry.source == "job"));
    assert!(replayed
        .entries()
        .iter()
        .any(|entry| entry.source == "team"));
    assert!(replayed
        .entries()
        .iter()
        .any(|entry| entry.source == "schedule"));

    let reopened =
        CoreHandle::open_local(&root, Some(id), workspace.to_string_lossy(), &settings).unwrap();
    let reopened_timeline = reopened.lifecycle_timeline();
    assert_eq!(reopened_timeline, replayed.entries());
    reopened.shutdown().unwrap();
}

#[tokio::test]
async fn team_mailbox_send_wakes_idle_parent_and_runs_turn() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let team = aox_team::TeamHandle::open(temp.path().join("team.json"));
    let settings = CoreSettings {
        workspace: workspace.clone(),
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        team: Some(team.clone()),
        ..CoreSettings::default()
    };
    let root = temp.path().join("sessions");
    let core = CoreHandle::open_local(&root, None, workspace.to_string_lossy(), &settings).unwrap();
    core.when_idle().await.unwrap();
    let id = core.session_id();

    team.send("worker-1", "parent", "build finished cleanly")
        .unwrap();

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let events = JsonlSessionStore::new(&root)
            .open(id, Access::Read)
            .unwrap()
            .read_all()
            .unwrap();
        let saw_team_notice = events.iter().any(|event| {
            matches!(
                &event.data,
                SessionEventData::UserMessage { message }
                    if message.text().contains("build finished cleanly")
            )
        });
        let saw_reply = events
            .iter()
            .any(|event| matches!(&event.data, SessionEventData::AssistantMessage { .. }));
        if saw_team_notice && saw_reply {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "idle parent never woke for team message: {events:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    core.when_idle().await.unwrap();
    core.shutdown().unwrap();
}

#[tokio::test]
async fn m8_grant_skill_turn_tools_and_subagent_events() {
    use aox_api::{CoreEvent, RuntimeBuilder};
    use aox_llm::{MockAdapter, MockResponse};
    use aox_types::{PermissionMode, ToolCallId};
    use std::sync::Arc;

    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("hello.txt"), "world").unwrap();

    // 1. Default mode allows `task` without prompting and emits CoreEvent::Subagent.
    // 2. grant_skill_turn_tools enables a tool for the session.
    let settings = CoreSettings {
        workspace: workspace.clone(),
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        permission_mode: PermissionMode::Default,
        ..CoreSettings::default()
    };
    let adapter = Arc::new(MockAdapter::new(vec![
        MockResponse::tool_call(
            ToolCallId::new("call-task").unwrap(),
            "task",
            r#"{"prompt":"inspect","wait":true}"#,
        ),
        MockResponse::text("child report"),
        MockResponse::text("parent done"),
    ]));
    let root = temp.path().join("sessions");
    let core = CoreHandle::open_local_with_builder(
        &root,
        None,
        workspace.to_string_lossy(),
        &settings,
        RuntimeBuilder::new().with_adapter(adapter),
    )
    .unwrap();
    core.grant_skill_turn_tools(vec!["bash".to_string()])
        .unwrap();

    let mut events = core.subscribe();
    core.submit("delegate").unwrap();
    core.when_idle().await.unwrap();

    let mut subagent_actions = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let CoreEvent::Subagent(ev) = event {
            subagent_actions.push(ev.action);
        }
    }
    assert!(
        subagent_actions.iter().any(|a| a == "started"),
        "expected started CoreEvent::Subagent: {subagent_actions:?}"
    );
    assert!(
        subagent_actions
            .iter()
            .any(|a| a == "completed" || a == "failed" || a == "aborted"),
        "expected terminal CoreEvent::Subagent: {subagent_actions:?}"
    );
    assert!(core.snapshot().typed.pending_approval.is_none());
    core.shutdown().unwrap();
}

#[tokio::test]
async fn m8_team_permission_escalation_resolves_without_deadlock_and_fails_fast_when_headless() {
    use aox_types::ApprovalOutcome;

    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let team = aox_team::TeamHandle::open(temp.path().join("team.json"));
    let settings = CoreSettings {
        workspace: workspace.clone(),
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        team: Some(team.clone()),
        ..CoreSettings::default()
    };
    let root = temp.path().join("sessions");
    let core = CoreHandle::open_local(&root, None, workspace.to_string_lossy(), &settings).unwrap();
    core.when_idle().await.unwrap();

    // 1. Headless (no event subscribers): fast-fails instead of deadlocking for 120s.
    let headless_id = team
        .request_permission_to("worker-1", "parent", "bash", "headless check")
        .unwrap();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        if let Some(decision) = team.permission_decision(headless_id) {
            assert!(!decision);
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "headless team permission request deadlocked"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    // 2. Interactive (subscriber present): surfaces ApprovalView and responds without deadlock.
    let _rx = core.subscribe();
    let req_id = team
        .request_permission_to("worker-1", "parent", "write_file", "edit README")
        .unwrap();
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    let pending_id = loop {
        if let Some(pending) = core.snapshot().typed.pending_approval {
            assert_eq!(pending.tool_name, "write_file");
            assert!(pending.reason.contains("edit README"));
            break pending.id;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "interactive team permission request never surfaced"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    core.respond_permission(pending_id, ApprovalOutcome::AllowedOnce)
        .unwrap();

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        if let Some(decision) = team.permission_decision(req_id) {
            assert!(decision);
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "team permission decision never arrived after respond_permission"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }

    core.shutdown().unwrap();
}

#[tokio::test]
async fn m8_otlp_flushes_on_shutdown_and_max_steps_marks_turn_span_warn() {
    use aox_api::{OtlpConfig, OtlpTelemetry, RuntimeBuilder, TelemetryProvider, TelemetrySink};
    use aox_llm::{MockAdapter, MockResponse};
    use aox_types::ToolCallId;
    use std::sync::Arc;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    struct WiremockTelemetry(String);
    impl TelemetryProvider for WiremockTelemetry {
        fn build(&self) -> Option<Arc<dyn TelemetrySink>> {
            let mut cfg = OtlpConfig::new(self.0.clone());
            cfg.batch_size = 64;
            cfg.flush_interval = std::time::Duration::from_secs(60);
            OtlpTelemetry::with_config(cfg).map(|s| Arc::new(s) as Arc<dyn TelemetrySink>)
        }
    }

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/logs"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;

    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let file = workspace.join("a.txt");
    std::fs::write(&file, "abc").unwrap();

    // Force TurnEndReason::MaxSteps (max_steps = 1 with a tool call).
    let settings = CoreSettings {
        workspace: workspace.clone(),
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        max_steps: 1,
        ..CoreSettings::default()
    };
    let adapter = Arc::new(MockAdapter::new(vec![MockResponse::tool_call(
        ToolCallId::new("c1").unwrap(),
        "read_file",
        serde_json::json!({ "file_path": file.to_string_lossy() }).to_string(),
    )]));
    let endpoint = format!("{}/v1/logs", server.uri());
    let root = temp.path().join("sessions");
    let explicit_trace = temp.path().join("trace.jsonl");
    std::env::set_var(aox_api::TRACE_FILE_ENV, &explicit_trace);
    let core_res = CoreHandle::open_local_with_builder(
        &root,
        None,
        workspace.to_string_lossy(),
        &settings,
        RuntimeBuilder::new()
            .with_adapter(adapter)
            .with_telemetry(Arc::new(WiremockTelemetry(endpoint))),
    );
    std::env::remove_var(aox_api::TRACE_FILE_ENV);
    let core = core_res.unwrap();
    let trace_path = core.trace_path().unwrap();
    core.submit("step limit").unwrap();
    core.when_idle().await.unwrap();
    assert_eq!(core.metrics().turns_failed, 1);

    // CoreHandle::shutdown joins telemetry threads/tasks so OTLP flushes before exit.
    tokio::task::spawn_blocking(move || core.shutdown())
        .await
        .unwrap()
        .unwrap();

    let trace_text = std::fs::read_to_string(&trace_path).unwrap();
    assert!(
        trace_text.lines().any(|line| {
            line.contains("\"event\":\"turn\"")
                && line.contains("\"level\":\"warn\"")
                && line.contains("\"ok\":false")
        }),
        "expected warn ok=false turn span in trace: {trace_text}"
    );

    let requests = server.received_requests().await.unwrap();
    assert!(
        !requests.is_empty(),
        "expected CoreHandle::shutdown to flush OTLP records before returning"
    );
}
