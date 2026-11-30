use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use aox_api::{
    CoreEvent, CoreHandle, CoreSettings, ErrorCode, PermissionMode, QuestionIntent,
    QuestionOutcome, SessionId, UserAnswer, UserAnswerBatch,
};
use aox_llm::{
    BlockType, FinishReason, LlmAdapter, LlmError, MockAdapter, MockResponse, ModelRequest,
    StreamChunk,
};
use aox_session::{Access, SessionEventData, SessionHandle, SessionStore};
use aox_session_jsonl::JsonlSessionStore;
use aox_tools::CancellationToken;
use aox_types::{ContentBlock, TokenUsage, ToolCallId};
use futures_core::stream::BoxStream;
use serde_json::json;
use tempfile::TempDir;
use tokio::sync::Notify;

fn settings(workspace: &Path) -> CoreSettings {
    CoreSettings {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        workspace: workspace.to_path_buf(),
        permission_mode: PermissionMode::Auto,
        ..CoreSettings::default()
    }
}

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

fn plan_arguments() -> String {
    json!({"plan": "# Plan\n\n- do it"}).to_string()
}

fn answer() -> QuestionOutcome {
    QuestionOutcome::Answered(UserAnswerBatch {
        answers: vec![UserAnswer {
            id: "q1".to_string(),
            selected: vec!["A".to_string()],
            custom: None,
        }],
    })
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
    (
        CoreHandle::open_jsonl(store, id, agent).unwrap(),
        adapter,
        id,
    )
}

fn open_existing(workspace: &Path, root: &Path, id: SessionId) -> CoreHandle {
    let adapter = Arc::new(MockAdapter::new(Vec::new()));
    let agent = aox_api::local_agent(adapter, &settings(workspace)).unwrap();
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
async fn entering_plan_mid_turn_refreshes_the_next_request() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let root = temp.path().join("sessions");
    let (core, adapter, _id) = open(
        &workspace,
        &root,
        vec![
            MockResponse::tool_call(
                ToolCallId::new("call-q").unwrap(),
                "ask_user",
                question_arguments(),
            ),
            MockResponse::text("done"),
        ],
    );
    let mut events = core.subscribe();

    core.submit("hello").unwrap();
    let question = wait_question(&mut events).await;
    assert_eq!(question.intent, QuestionIntent::Plain);

    core.set_permission_mode(PermissionMode::Plan);
    // The command channel is FIFO; a directory command with a reply is a
    // barrier proving the core processed the mode change while the turn runs.
    let _ = core.set_working_directory(&workspace);
    core.respond_question(question.call_id, answer()).unwrap();
    core.when_idle().await.unwrap();
    core.shutdown().unwrap();

    let requests = adapter.requests();
    let last = requests.last().expect("a request after the mode change");
    assert!(
        last.tools.iter().any(|tool| tool.name == "exit_plan_mode"),
        "entering plan mid-turn must expose exit_plan_mode on the next request"
    );
    assert!(
        last.system
            .as_deref()
            .is_some_and(|system| system.contains("You are in plan mode")),
        "entering plan mid-turn must add the plan guidance"
    );
}

#[tokio::test]
async fn leaving_plan_mid_turn_drops_the_plan_tool_and_prompt() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let root = temp.path().join("sessions");
    let (core, adapter, id) = open(
        &workspace,
        &root,
        vec![
            MockResponse::tool_call(
                ToolCallId::new("call-q").unwrap(),
                "ask_user",
                question_arguments(),
            ),
            MockResponse::tool_call(
                ToolCallId::new("call-plan").unwrap(),
                "exit_plan_mode",
                plan_arguments(),
            ),
            MockResponse::text("done"),
        ],
    );
    let mut events = core.subscribe();

    core.set_permission_mode(PermissionMode::Plan);
    core.submit("plan the work").unwrap();
    let question = wait_question(&mut events).await;

    core.set_permission_mode(PermissionMode::Auto);
    let _ = core.set_working_directory(&workspace);
    core.respond_question(question.call_id, answer()).unwrap();
    core.when_idle().await.unwrap();
    assert_eq!(core.permission_mode(), PermissionMode::Auto);
    core.shutdown().unwrap();

    let requests = adapter.requests();
    let last = requests.last().expect("a request after the mode change");
    assert!(
        !last.tools.iter().any(|tool| tool.name == "exit_plan_mode"),
        "leaving plan mid-turn must drop exit_plan_mode from the next request"
    );
    assert!(
        !last
            .system
            .as_deref()
            .is_some_and(|system| system.contains("You are in plan mode")),
        "leaving plan mid-turn must drop the plan guidance"
    );

    let events = read_events(&root, id);
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::ToolResult { result, .. }
            if result.error.as_ref().and_then(aox_types::ToolErrorInfo::error_code)
                == Some(ErrorCode::UnknownTool)
    )));
}

#[tokio::test]
async fn a_pending_mode_change_survives_shutdown() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let root = temp.path().join("sessions");
    let (core, _adapter, id) = open(
        &workspace,
        &root,
        vec![MockResponse::tool_call(
            ToolCallId::new("call-q").unwrap(),
            "ask_user",
            question_arguments(),
        )],
    );
    let mut events = core.subscribe();

    core.submit("hello").unwrap();
    let _question = wait_question(&mut events).await;
    core.set_permission_mode(PermissionMode::AcceptEdits);
    core.shutdown().unwrap();

    let events = read_events(&root, id);
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::PermissionModeChanged {
            mode: PermissionMode::AcceptEdits,
            ..
        }
    )));
    let core = open_existing(&workspace, &root, id);
    assert_eq!(core.permission_mode(), PermissionMode::AcceptEdits);
    core.shutdown().unwrap();
}

fn plan_chunks() -> Vec<StreamChunk> {
    let call = ToolCallId::new("call-plan").unwrap();
    let arguments = plan_arguments();
    vec![
        StreamChunk::BlockStart {
            index: 0,
            block_type: BlockType::ToolCall,
        },
        StreamChunk::ToolCallDelta {
            index: 0,
            id: Some(call.clone()),
            name: Some("exit_plan_mode".to_string()),
            arguments_delta: arguments.clone(),
        },
        StreamChunk::BlockEnd {
            index: 0,
            block: ContentBlock::ToolCall {
                id: call,
                name: "exit_plan_mode".to_string(),
                arguments,
            },
        },
        StreamChunk::Usage(TokenUsage::default()),
        StreamChunk::Finish {
            reason: FinishReason::ToolCalls,
            replay_state: None,
        },
    ]
}

fn text_chunks(text: &str) -> Vec<StreamChunk> {
    vec![
        StreamChunk::BlockStart {
            index: 0,
            block_type: BlockType::Text,
        },
        StreamChunk::TextDelta {
            index: 0,
            text: text.to_string(),
        },
        StreamChunk::Usage(TokenUsage::default()),
        StreamChunk::Finish {
            reason: FinishReason::Stop,
            replay_state: None,
        },
    ]
}

struct DelayedAdapter {
    started: Arc<Notify>,
    release: Arc<Notify>,
    calls: AtomicUsize,
}

impl LlmAdapter for DelayedAdapter {
    fn name(&self) -> &str {
        "delayed"
    }

    fn stream<'a>(
        &'a self,
        _request: &'a ModelRequest,
        _cancel: CancellationToken,
    ) -> BoxStream<'a, Result<StreamChunk, LlmError>> {
        let first = self.calls.fetch_add(1, Ordering::SeqCst) == 0;
        let started = self.started.clone();
        let release = self.release.clone();
        Box::pin(async_stream::stream! {
            if first {
                started.notify_one();
                release.notified().await;
                for chunk in plan_chunks() {
                    yield Ok(chunk);
                }
            } else {
                for chunk in text_chunks("done") {
                    yield Ok(chunk);
                }
            }
        })
    }
}

#[tokio::test]
async fn a_mode_change_during_streaming_cannot_open_a_stale_plan_review() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let root = temp.path().join("sessions");
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let adapter = Arc::new(DelayedAdapter {
        started: started.clone(),
        release: release.clone(),
        calls: AtomicUsize::new(0),
    });
    let agent = aox_api::local_agent(adapter.clone(), &settings(&workspace)).unwrap();
    let store = JsonlSessionStore::new(&root);
    let header = aox_session::SessionHeader::new(workspace.to_string_lossy());
    let id = header.id;
    store.create(header).unwrap();
    let core = CoreHandle::open_jsonl(store, id, agent).unwrap();

    core.set_permission_mode(PermissionMode::Plan);
    core.submit("plan the work").unwrap();
    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .expect("the first request starts");

    core.set_permission_mode(PermissionMode::Auto);
    let _ = core.set_working_directory(&workspace);
    release.notify_one();
    core.when_idle().await.unwrap();
    assert_eq!(core.permission_mode(), PermissionMode::Auto);
    core.shutdown().unwrap();

    let events = read_events(&root, id);
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::ToolResult { result, .. }
            if result.error.as_ref().and_then(aox_types::ToolErrorInfo::error_code)
                == Some(ErrorCode::UnknownTool)
    )));
    assert!(!events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::DeveloperMessage { message, .. }
            if message.text().contains("Plan mode is off")
    )));
}
