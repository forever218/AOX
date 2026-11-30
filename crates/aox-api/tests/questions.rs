use std::sync::Arc;
use std::time::Duration;

use aox_api::{
    CoreEvent, CoreHandle, CoreSettings, PermissionMode, QuestionOutcome, UserAnswer,
    UserAnswerBatch,
};
use aox_llm::{MockAdapter, MockResponse};
use aox_session::{Access, SessionEventData, SessionHandle, SessionStore};
use aox_session_jsonl::JsonlSessionStore;
use aox_types::ToolCallId;
use serde_json::json;
use tempfile::TempDir;

fn question_arguments() -> String {
    json!({
        "questions": [{
            "id": "q1",
            "header": "Pick",
            "question": "Which option?",
            "multiSelect": false,
            "options": [
                {"label": "A", "description": "first"},
                {"label": "B", "description": "second"}
            ]
        }]
    })
    .to_string()
}

fn settings(workspace: &std::path::Path) -> CoreSettings {
    CoreSettings {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        workspace: workspace.to_path_buf(),
        permission_mode: PermissionMode::Auto,
        ..CoreSettings::default()
    }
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

async fn next_question(
    core: &CoreHandle,
    events: &mut tokio::sync::broadcast::Receiver<CoreEvent>,
) -> aox_api::QuestionView {
    core.submit("ask me").unwrap();
    wait_question(events).await
}

#[tokio::test]
async fn an_answered_question_round_trips_through_the_core() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let root = temp.path().join("sessions");
    let adapter = Arc::new(MockAdapter::new(vec![
        MockResponse::tool_call(
            ToolCallId::new("call-q").unwrap(),
            "ask_user",
            question_arguments(),
        ),
        MockResponse::text("done"),
    ]));
    let settings = settings(&workspace);
    let agent = aox_api::local_agent(adapter, &settings).unwrap();
    let store = JsonlSessionStore::new(&root);
    let header = aox_session::SessionHeader::new(workspace.to_string_lossy());
    let id = header.id;
    store.create(header).unwrap();
    let core = CoreHandle::open_jsonl(store, id, agent).unwrap();
    let mut events = core.subscribe();

    let question = next_question(&core, &mut events).await;
    assert_eq!(question.questions.len(), 1);
    assert_eq!(question.questions[0].id, "q1");
    assert_eq!(question.questions[0].options[1].label, "B");

    core.respond_question(
        question.call_id,
        QuestionOutcome::Answered(UserAnswerBatch {
            answers: vec![UserAnswer {
                id: "q1".to_string(),
                selected: vec!["A".to_string()],
                custom: None,
            }],
        }),
    )
    .unwrap();
    core.when_idle().await.unwrap();
    core.shutdown().unwrap();

    let mut read = JsonlSessionStore::new(&root)
        .open(id, Access::Read)
        .unwrap();
    let events = read.read_all().unwrap();
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::ToolResult { result, .. }
            if !result.is_error && result.text_content().contains(r#""selected":["A"]"#)
    )));
}

#[tokio::test]
async fn two_questions_in_one_response_are_answered_in_order() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let root = temp.path().join("sessions");
    let second = || {
        json!({
            "questions": [{
                "id": "q2",
                "header": "Pick again",
                "question": "Second?",
                "options": [
                    {"label": "C", "description": "third"},
                    {"label": "D", "description": "fourth"}
                ]
            }]
        })
        .to_string()
    };
    let adapter = Arc::new(MockAdapter::new(vec![
        MockResponse::tool_call(
            ToolCallId::new("call-q1").unwrap(),
            "ask_user",
            question_arguments(),
        ),
        MockResponse::tool_call(ToolCallId::new("call-q2").unwrap(), "ask_user", second()),
        MockResponse::text("done"),
    ]));
    let settings = settings(&workspace);
    let agent = aox_api::local_agent(adapter, &settings).unwrap();
    let store = JsonlSessionStore::new(&root);
    let header = aox_session::SessionHeader::new(workspace.to_string_lossy());
    let id = header.id;
    store.create(header).unwrap();
    let core = CoreHandle::open_jsonl(store, id, agent).unwrap();
    let mut events = core.subscribe();

    core.submit("ask twice").unwrap();
    let first = wait_question(&mut events).await;
    assert_eq!(first.questions[0].id, "q1");
    core.respond_question(
        first.call_id,
        QuestionOutcome::Answered(UserAnswerBatch {
            answers: vec![UserAnswer {
                id: "q1".to_string(),
                selected: vec!["A".to_string()],
                custom: None,
            }],
        }),
    )
    .unwrap();
    let second = wait_question(&mut events).await;
    assert_eq!(second.questions[0].id, "q2");
    core.respond_question(
        second.call_id,
        QuestionOutcome::Answered(UserAnswerBatch {
            answers: vec![UserAnswer {
                id: "q2".to_string(),
                selected: vec!["C".to_string()],
                custom: None,
            }],
        }),
    )
    .unwrap();
    core.when_idle().await.unwrap();
    core.shutdown().unwrap();

    let mut read = JsonlSessionStore::new(&root)
        .open(id, Access::Read)
        .unwrap();
    let events = read.read_all().unwrap();
    let results = events
        .iter()
        .filter_map(|event| match &event.data {
            SessionEventData::ToolResult { result, .. } => Some(result.text_content()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(results.len(), 2, "{results:?}");
    assert!(results[0].contains(r#""q1""#));
    assert!(results[1].contains(r#""q2""#));
}

#[tokio::test]
async fn a_cancelled_question_returns_an_error_result() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let root = temp.path().join("sessions");
    let adapter = Arc::new(MockAdapter::new(vec![
        MockResponse::tool_call(
            ToolCallId::new("call-q2").unwrap(),
            "ask_user",
            question_arguments(),
        ),
        MockResponse::text("done"),
    ]));
    let settings = settings(&workspace);
    let agent = aox_api::local_agent(adapter, &settings).unwrap();
    let store = JsonlSessionStore::new(&root);
    let header = aox_session::SessionHeader::new(workspace.to_string_lossy());
    let id = header.id;
    store.create(header).unwrap();
    let core = CoreHandle::open_jsonl(store, id, agent).unwrap();
    let mut events = core.subscribe();

    let question = next_question(&core, &mut events).await;
    core.respond_question(question.call_id, QuestionOutcome::Cancelled)
        .unwrap();
    core.when_idle().await.unwrap();
    core.shutdown().unwrap();

    let mut read = JsonlSessionStore::new(&root)
        .open(id, Access::Read)
        .unwrap();
    let events = read.read_all().unwrap();
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::ToolResult { result, .. }
            if result.is_error && result.text_content().contains("cancelled")
    )));
}
