//! V2-47 scripted acceptance flows that span more than one subsystem.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use aox_api::{
    AgentStatus, ApprovalOutcome, CoreEvent, CoreHandle, CoreSettings, PermissionMode,
    RuntimeBuilder,
};
use aox_llm::{MockAdapter, MockResponse};
use aox_session::{Access, SessionEventData, SessionHandle, SessionStore};
use aox_session_jsonl::JsonlSessionStore;
use aox_types::ToolCallId;
use serde_json::json;
use tempfile::TempDir;

fn read_events(root: &Path, id: aox_api::SessionId) -> Vec<aox_session::SessionEvent> {
    let mut read = JsonlSessionStore::new(root).open(id, Access::Read).unwrap();
    read.read_all().unwrap()
}

async fn next_approval(
    events: &mut tokio::sync::broadcast::Receiver<CoreEvent>,
) -> aox_api::ApprovalView {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        let event = match tokio::time::timeout(Duration::from_millis(500), events.recv()).await {
            Ok(Ok(event)) => event,
            Ok(Err(error)) => panic!("event stream: {error}"),
            Err(_) => continue,
        };
        if let CoreEvent::Conversation(view) = event {
            if let Some(approval) = view.pending_approval {
                return approval;
            }
        }
    }
    panic!("approval request did not arrive");
}

async fn wait_idle(
    events: &mut tokio::sync::broadcast::Receiver<CoreEvent>,
) -> aox_api::ConversationView {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        let event = match tokio::time::timeout(Duration::from_millis(500), events.recv()).await {
            Ok(Ok(event)) => event,
            Ok(Err(error)) => panic!("event stream: {error}"),
            Err(_) => continue,
        };
        if let CoreEvent::Conversation(view) = event {
            if view.status == AgentStatus::Idle {
                return view;
            }
        }
    }
    panic!("turn did not become idle");
}

#[tokio::test]
async fn a_fresh_auto_session_writes_without_a_prompt() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let config = aox_config::AoxConfig::default();
    assert_eq!(
        config.permissions.mode,
        PermissionMode::Auto,
        "the shipped default mode is Auto"
    );
    let settings = CoreSettings {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        workspace: workspace.clone(),
        permission_mode: config.permissions.mode,
        ..CoreSettings::default()
    };
    let adapter = Arc::new(MockAdapter::new(vec![
        MockResponse::tool_call(
            ToolCallId::new("call-write").unwrap(),
            "write_file",
            json!({"file_path": "note.txt", "content": "auto edit"}).to_string(),
        ),
        MockResponse::text("written"),
    ]));
    let core = CoreHandle::open_local_with_builder(
        temp.path().join("sessions"),
        None,
        workspace.to_string_lossy(),
        &settings,
        RuntimeBuilder::new().with_adapter(adapter),
    )
    .unwrap();
    let id = core.session_id();
    assert_eq!(core.permission_mode(), PermissionMode::Auto);
    core.submit("write a note").unwrap();
    core.when_idle().await.unwrap();
    core.shutdown().unwrap();

    assert_eq!(
        std::fs::read_to_string(workspace.join("note.txt")).unwrap(),
        "auto edit"
    );
    let events = read_events(&temp.path().join("sessions"), id);
    assert!(
        !events
            .iter()
            .any(|event| matches!(event.data, SessionEventData::ApprovalAsked { .. })),
        "an in-workspace edit must not prompt in Auto"
    );
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::PolicyDecided { tool, outcome, mode, .. }
            if tool.as_str() == "write_file"
                && *outcome == aox_session::PolicyOutcome::Allow
                && *mode == PermissionMode::Auto
    )));
    let summary = events
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::WorkspaceChanges { summary } => Some(summary.clone()),
            _ => None,
        })
        .expect("workspace changes summary");
    assert_eq!(summary.files.len(), 1);
    assert_eq!(summary.files[0].display, "note.txt");
    assert!(summary.added >= 1, "{summary:?}");
}

#[tokio::test]
async fn protected_paths_deny_writes_and_ask_before_reads() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(workspace.join(".git")).unwrap();
    std::fs::write(workspace.join(".git/config"), "original\n").unwrap();
    let settings = CoreSettings {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        workspace: workspace.clone(),
        permission_mode: PermissionMode::Auto,
        ..CoreSettings::default()
    };
    let adapter = Arc::new(MockAdapter::new(vec![
        MockResponse::tool_call(
            ToolCallId::new("call-write").unwrap(),
            "write_file",
            json!({"file_path": ".git/config", "content": "mutated"}).to_string(),
        ),
        MockResponse::tool_call(
            ToolCallId::new("call-read").unwrap(),
            "read_file",
            json!({"file_path": ".git/config"}).to_string(),
        ),
        MockResponse::text("done"),
    ]));
    let core = CoreHandle::open_local_with_builder(
        temp.path().join("sessions"),
        None,
        workspace.to_string_lossy(),
        &settings,
        RuntimeBuilder::new().with_adapter(adapter),
    )
    .unwrap();
    let id = core.session_id();
    let mut events = core.subscribe();
    core.submit("touch .git/config").unwrap();
    let approval = next_approval(&mut events).await;
    assert_eq!(
        approval.tool_name, "read_file",
        "only the protected read asks"
    );
    core.respond_permission(approval.id, ApprovalOutcome::Rejected)
        .unwrap();
    let view = wait_idle(&mut events).await;
    assert_eq!(view.messages.last().unwrap().text(), "done");
    core.shutdown().unwrap();

    assert_eq!(
        std::fs::read_to_string(workspace.join(".git/config")).unwrap(),
        "original\n",
        "a protected write never reaches the file"
    );
    let events = read_events(&temp.path().join("sessions"), id);
    let write = events
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::ToolResult { result, .. }
                if result.call_id == ToolCallId::new("call-write").unwrap() =>
            {
                Some(result)
            }
            _ => None,
        })
        .expect("write result");
    assert!(write.is_error);
    assert!(
        write.text_content().contains("protected"),
        "{}",
        write.text_content()
    );
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::ApprovalAsked { request } if request.tool_name == "read_file"
    )));
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::ApprovalDecided { outcome, .. }
            if *outcome == ApprovalOutcome::Rejected
    )));
}

#[tokio::test]
async fn cd_to_a_second_project_and_back_replays_on_resume() {
    let root = TempDir::new().unwrap();
    let first = root.path().join("first");
    let second = root.path().join("second");
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(&second).unwrap();
    let first_canonical = first.canonicalize().unwrap().to_string_lossy().to_string();
    let second_canonical = second.canonicalize().unwrap().to_string_lossy().to_string();
    let sessions = root.path().join("sessions");
    let settings = CoreSettings {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        workspace: first.clone(),
        trust_store: Some(aox_api::TrustStore::new(root.path().join("trust.json"))),
        ..CoreSettings::default()
    };
    let core = CoreHandle::open_local(&sessions, None, first.to_string_lossy(), &settings).unwrap();
    let id = core.session_id();
    let error = core
        .set_working_directory(&second)
        .expect_err("a second project needs trust");
    assert_eq!(
        error.notice().code(),
        aox_api::ErrorCode::WorkingDirectoryUntrusted
    );
    assert_eq!(
        core.set_working_directory_trusted(&second).unwrap(),
        second_canonical
    );
    assert_eq!(core.set_working_directory(&first).unwrap(), first_canonical);
    assert_eq!(core.working_directory(), first_canonical);
    core.shutdown().unwrap();

    let reopened =
        CoreHandle::open_local(&sessions, Some(id), first.to_string_lossy(), &settings).unwrap();
    assert_eq!(reopened.working_directory(), first_canonical);
    reopened.shutdown().unwrap();

    let events = read_events(&sessions, id);
    let changes = events
        .into_iter()
        .filter_map(|event| match event.data {
            SessionEventData::WorkingDirectoryChanged { cwd } => Some(cwd),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(changes, vec![second_canonical, first_canonical]);
}

#[tokio::test]
async fn a_team_task_round_trips_through_the_model_tool() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let board = temp.path().join("team.json");
    let team = aox_team::TeamHandle::open(board.clone());
    let settings = CoreSettings {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        workspace: workspace.clone(),
        permission_mode: PermissionMode::BypassPermissions,
        team: Some(team.clone()),
        ..CoreSettings::default()
    };
    let adapter = Arc::new(MockAdapter::new(vec![
        MockResponse::tool_call(
            ToolCallId::new("call-team-add").unwrap(),
            "team",
            json!({"action": "add", "id": "build", "subject": "Build it"}).to_string(),
        ),
        MockResponse::tool_call(
            ToolCallId::new("call-team-claim").unwrap(),
            "team",
            json!({"action": "claim", "id": "build", "expected_version": 1}).to_string(),
        ),
        MockResponse::text("claimed"),
    ]));
    let core = CoreHandle::open_local_with_builder(
        temp.path().join("sessions"),
        None,
        workspace.to_string_lossy(),
        &settings,
        RuntimeBuilder::new().with_adapter(adapter),
    )
    .unwrap();
    core.submit("add and claim a team task").unwrap();
    core.when_idle().await.unwrap();
    core.shutdown().unwrap();

    let tasks = team.tasks();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].id, "build");
    assert_eq!(tasks[0].status, aox_team::TeamTaskStatus::InProgress);
    assert_eq!(tasks[0].owner.as_deref(), Some("parent"));

    let reloaded = aox_team::TeamHandle::open(board);
    let tasks = reloaded.tasks();
    assert_eq!(tasks.len(), 1, "the durable board was written");
    assert_eq!(tasks[0].version, 2);
}
