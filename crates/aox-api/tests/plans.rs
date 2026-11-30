use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use aox_api::{
    CoreEvent, CoreHandle, CoreSettings, PermissionMode, QuestionIntent, QuestionOutcome,
    SessionId, UserAnswer, UserAnswerBatch,
};
use aox_llm::{MockAdapter, MockResponse};
use aox_session::{Access, SessionEventData, SessionHandle, SessionStore, TurnEndReason};
use aox_session_jsonl::JsonlSessionStore;
use aox_types::ToolCallId;
use serde_json::json;
use tempfile::TempDir;

const PLAN: &str = "# Plan\n\n- step one\n- step two";

fn settings(workspace: &Path) -> CoreSettings {
    CoreSettings {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        workspace: workspace.to_path_buf(),
        permission_mode: PermissionMode::Auto,
        ..CoreSettings::default()
    }
}

fn plan_arguments() -> String {
    json!({"plan": PLAN}).to_string()
}

fn answer(selected: Vec<&str>, custom: Option<&str>) -> QuestionOutcome {
    QuestionOutcome::Answered(UserAnswerBatch {
        answers: vec![UserAnswer {
            id: "plan-review".to_string(),
            selected: selected.into_iter().map(str::to_string).collect(),
            custom: custom.map(str::to_string),
        }],
    })
}

fn adapter() -> Arc<MockAdapter> {
    Arc::new(MockAdapter::new(vec![
        MockResponse::tool_call(
            ToolCallId::new("call-plan").unwrap(),
            "exit_plan_mode",
            plan_arguments(),
        ),
        MockResponse::text("done"),
    ]))
}

fn open_new(workspace: &Path, root: &Path) -> (CoreHandle, SessionId) {
    let agent = aox_api::local_agent(adapter(), &settings(workspace)).unwrap();
    let store = JsonlSessionStore::new(root);
    let header = aox_session::SessionHeader::new(workspace.to_string_lossy());
    let id = header.id;
    store.create(header).unwrap();
    (CoreHandle::open_jsonl(store, id, agent).unwrap(), id)
}

fn open_existing(workspace: &Path, root: &Path, id: SessionId) -> CoreHandle {
    let agent = aox_api::local_agent(adapter(), &settings(workspace)).unwrap();
    CoreHandle::open_jsonl(JsonlSessionStore::new(root), id, agent).unwrap()
}

async fn wait_question(
    events: &mut tokio::sync::broadcast::Receiver<CoreEvent>,
) -> aox_api::QuestionView {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("conversation event")
            .expect("event stream");
        if let CoreEvent::Conversation(view) = event {
            if let Some(question) = view.pending_question {
                return question;
            }
        }
    }
}

fn read_events(root: &Path, id: SessionId) -> Vec<aox_session::SessionEvent> {
    let mut read = JsonlSessionStore::new(root).open(id, Access::Read).unwrap();
    read.read_all().unwrap()
}

#[tokio::test]
async fn an_approved_plan_leaves_plan_mode() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let root = temp.path().join("sessions");
    let (core, id) = open_new(&workspace, &root);
    let mut events = core.subscribe();

    core.set_permission_mode(PermissionMode::Plan);
    core.submit("plan the work").unwrap();
    let question = wait_question(&mut events).await;
    assert_eq!(question.intent, QuestionIntent::PlanReview);
    assert_eq!(question.detail.as_deref(), Some(PLAN));
    assert_eq!(question.questions.len(), 1);
    assert_eq!(question.questions[0].id, "plan-review");
    assert_eq!(question.questions[0].options[0].label, "Approve");

    core.respond_question(question.call_id, answer(vec!["Approve"], None))
        .unwrap();
    core.when_idle().await.unwrap();
    assert_eq!(core.permission_mode(), PermissionMode::Auto);
    core.shutdown().unwrap();

    let events = read_events(&root, id);
    let modes = events
        .iter()
        .filter_map(|event| match &event.data {
            SessionEventData::PermissionModeChanged { mode, previous } => Some((*mode, *previous)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        modes,
        [
            (PermissionMode::Plan, Some(PermissionMode::Auto)),
            (PermissionMode::Auto, Some(PermissionMode::Plan)),
        ]
    );
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::DeveloperMessage { message, .. }
            if message.text().contains("Plan mode is off")
    )));
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::ToolResult { result, .. }
            if result
                .meta
                .as_ref()
                .and_then(|meta| meta["plan_approved"].as_bool())
                == Some(true)
    )));
    let headers = events
        .iter()
        .filter_map(|event| match &event.data {
            SessionEventData::RequestHeader { header, .. } => Some(header),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(headers.len() >= 2, "{headers:?}");
    assert!(headers[0].tools.iter().any(|tool| tool == "exit_plan_mode"));
    assert!(!headers
        .last()
        .unwrap()
        .tools
        .iter()
        .any(|tool| tool == "exit_plan_mode"));
    assert_ne!(
        headers[0].system_digest,
        headers.last().unwrap().system_digest
    );
}

#[tokio::test]
async fn keeping_planning_keeps_plan_mode_and_carries_feedback() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let root = temp.path().join("sessions");
    let (core, id) = open_new(&workspace, &root);
    let mut events = core.subscribe();

    core.set_permission_mode(PermissionMode::Plan);
    core.submit("plan the work").unwrap();
    let question = wait_question(&mut events).await;
    core.respond_question(question.call_id, answer(Vec::new(), Some("add tests")))
        .unwrap();
    core.when_idle().await.unwrap();
    assert_eq!(core.permission_mode(), PermissionMode::Plan);
    core.shutdown().unwrap();

    let events = read_events(&root, id);
    let modes = events
        .iter()
        .filter(|event| matches!(event.data, SessionEventData::PermissionModeChanged { .. }))
        .count();
    assert_eq!(modes, 1, "only entering plan mode is recorded");
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::ToolResult { result, .. }
            if !result.is_error
                && result.text_content().contains("add tests")
                && result
                    .meta
                    .as_ref()
                    .and_then(|meta| meta["plan_approved"].as_bool())
                    == Some(false)
    )));
}

#[tokio::test]
async fn cancelling_plan_review_ends_the_turn_and_keeps_plan_mode() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let root = temp.path().join("sessions");
    let (core, id) = open_new(&workspace, &root);
    let mut events = core.subscribe();

    core.set_permission_mode(PermissionMode::Plan);
    core.submit("plan the work").unwrap();
    let question = wait_question(&mut events).await;
    core.respond_question(question.call_id, QuestionOutcome::Cancelled)
        .unwrap();
    core.when_idle().await.unwrap();
    assert_eq!(core.permission_mode(), PermissionMode::Plan);
    core.shutdown().unwrap();

    let events = read_events(&root, id);
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::TurnEnd {
            reason: TurnEndReason::Completed,
            ..
        }
    )));
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::ToolResult { result, .. }
            if result
                .meta
                .as_ref()
                .and_then(|meta| meta["plan_review_cancelled"].as_bool())
                == Some(true)
    )));
}

#[tokio::test]
async fn a_resumed_plan_review_restores_the_durable_pre_plan_mode() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let root = temp.path().join("sessions");
    let (core, id) = open_new(&workspace, &root);
    let mut events = core.subscribe();

    core.set_permission_mode(PermissionMode::Plan);
    core.submit("plan the work").unwrap();
    let _question = wait_question(&mut events).await;
    core.shutdown().unwrap();

    let core = open_existing(&workspace, &root, id);
    assert_eq!(core.permission_mode(), PermissionMode::Plan);
    let mut events = core.subscribe();
    core.submit("plan again").unwrap();
    let question = wait_question(&mut events).await;
    core.respond_question(question.call_id, answer(vec!["Approve"], None))
        .unwrap();
    core.when_idle().await.unwrap();
    assert_eq!(
        core.permission_mode(),
        PermissionMode::Auto,
        "the pre-plan mode is restored after a resume"
    );
    core.shutdown().unwrap();
}
