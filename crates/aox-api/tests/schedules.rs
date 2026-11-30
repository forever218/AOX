use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use aox_api::{CoreHandle, CoreSettings, PermissionMode};
use aox_llm::{MockAdapter, MockResponse};
use aox_session::{Access, SessionEventData, SessionHandle, SessionStore};
use aox_session_jsonl::JsonlSessionStore;
use aox_types::{
    MessageSource, ScheduleCreateRequest, ScheduleTargetRequest, ScheduleTiming, SessionId,
};
use tempfile::TempDir;

fn settings(workspace: &Path) -> CoreSettings {
    CoreSettings {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        workspace: workspace.to_path_buf(),
        permission_mode: PermissionMode::BypassPermissions,
        goal_round_driver: false,
        ..CoreSettings::default()
    }
}

fn open(
    workspace: &Path,
    root: &Path,
    responses: Vec<MockResponse>,
) -> (CoreHandle, Arc<MockAdapter>, SessionId) {
    let adapter = Arc::new(MockAdapter::new(responses));
    let agent = aox_api::local_agent(adapter.clone(), &settings(workspace)).unwrap();
    let store = JsonlSessionStore::new(root);
    let header = aox_session::SessionHeader::new(workspace.to_string_lossy());
    let id = header.id;
    store.create(header).unwrap();
    let core = CoreHandle::open_jsonl(store, id, agent).unwrap();
    core.set_goal_round_driver(false);
    (core, adapter, id)
}

fn reopen(
    workspace: &Path,
    root: &Path,
    id: SessionId,
    responses: Vec<MockResponse>,
) -> CoreHandle {
    let adapter = Arc::new(MockAdapter::new(responses));
    let agent = aox_api::local_agent(adapter, &settings(workspace)).unwrap();
    let core = CoreHandle::open_jsonl(JsonlSessionStore::new(root), id, agent).unwrap();
    core.set_goal_round_driver(false);
    core
}

fn after(seconds: u64, session: SessionId) -> ScheduleCreateRequest {
    ScheduleCreateRequest {
        title: "Reminder".to_string(),
        prompt: "Check the deployment.".to_string(),
        timing: ScheduleTiming::After {
            after_seconds: seconds,
        },
        target: Some(ScheduleTargetRequest::Session {
            session_id: session,
        }),
    }
}

fn read_events(root: &Path, id: SessionId) -> Vec<aox_session::SessionEvent> {
    let mut read = JsonlSessionStore::new(root).open(id, Access::Read).unwrap();
    read.read_all().unwrap()
}

#[tokio::test]
async fn run_now_delivers_a_scheduled_turn_to_the_current_session() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let root = temp.path().join("sessions");
    let (core, _adapter, id) = open(
        &workspace,
        &root,
        vec![MockResponse::text("reminder handled")],
    );
    let task = core.schedule().create(after(3_600, id), Some(id)).unwrap();
    let delivered = core.schedule().run_now(task.id).unwrap();
    assert!(delivered.last_delivery.is_some());
    tokio::time::timeout(Duration::from_secs(10), core.when_idle())
        .await
        .expect("reminder turn")
        .unwrap();
    core.shutdown().unwrap();

    let events = read_events(&root, id);
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::UserMessage { message }
            if matches!(
                &message.source,
                MessageSource::Schedule { schedule_id, .. } if *schedule_id == task.id
            ) && message.text().contains("Check the deployment.")
    )));
    let history = core.schedule().history(task.id, 10).unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].prompt, "Check the deployment.");
}

#[tokio::test]
async fn a_new_target_creates_a_session_with_the_reminder_queued() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let root = temp.path().join("sessions");
    let (core, _adapter, id) = open(&workspace, &root, Vec::new());
    let mut request = after(3_600, id);
    request.target = Some(ScheduleTargetRequest::New {
        cwd: Some(workspace.to_string_lossy().to_string()),
    });
    let task = core.schedule().create(request, Some(id)).unwrap();
    let delivered = core.schedule().run_now(task.id).unwrap();
    let target = delivered
        .last_delivery
        .expect("delivery receipt")
        .target_session_id;
    assert_ne!(target, id);
    let events = read_events(&root, target);
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::InboxSpliced { inserted, .. }
            if inserted.first().is_some_and(|message| matches!(
                message.source,
                MessageSource::Schedule { .. }
            ))
    )));
    core.shutdown().unwrap();
}

#[tokio::test]
async fn a_restart_catches_up_one_missed_occurrence() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let root = temp.path().join("sessions");
    let (core, _adapter, id) = open(&workspace, &root, Vec::new());
    core.schedule().create(after(2, id), Some(id)).unwrap();
    core.shutdown().unwrap();
    tokio::time::sleep(Duration::from_millis(2_200)).await;

    let core = reopen(&workspace, &root, id, vec![MockResponse::text("caught up")]);
    tokio::time::timeout(Duration::from_secs(10), core.when_idle())
        .await
        .expect("catch-up turn")
        .unwrap();
    let tasks = core.schedule().list();
    assert_eq!(tasks.len(), 1);
    assert_eq!(
        tasks[0].status,
        aox_api::ScheduleStatus::Ended,
        "the one-shot ended after its catch-up delivery"
    );
    let events = read_events(&root, id);
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::UserMessage { message }
            if matches!(message.source, MessageSource::Schedule { .. })
    )));
    core.shutdown().unwrap();
}
