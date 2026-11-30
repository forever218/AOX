use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aox_api::{
    CoreEvent, CoreHandle, CoreSettings, ErrorCode, GoalActivation, GoalCommand, GoalPhase,
    PermissionMode, QuestionIntent, QuestionOutcome, SessionId, UserAnswer, UserAnswerBatch,
};
use aox_llm::{
    BlockType, FinishReason, LlmAdapter, LlmError, MockAdapter, MockResponse, ModelRequest,
    StreamChunk,
};
use aox_session::{Access, Projection, SessionEventData, SessionHandle, SessionStore};
use aox_session_jsonl::JsonlSessionStore;
use aox_tools::CancellationToken;
use aox_types::{
    ContentBlock, MessageSource, TokenUsage, ToolCallId, GOAL_BLOCK_APPROVE_LABEL,
    GOAL_BLOCK_QUESTION_ID,
};
use futures_core::stream::BoxStream;
use serde_json::json;
use tempfile::TempDir;

fn settings(workspace: &Path, goal_round_driver: bool) -> CoreSettings {
    CoreSettings {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        workspace: workspace.to_path_buf(),
        permission_mode: PermissionMode::Auto,
        goal_round_driver,
        ..CoreSettings::default()
    }
}

fn open(
    workspace: &Path,
    root: &Path,
    responses: Vec<MockResponse>,
    goal_round_driver: bool,
) -> (CoreHandle, Arc<MockAdapter>, SessionId) {
    let adapter = Arc::new(MockAdapter::new(responses));
    let agent =
        aox_api::local_agent(adapter.clone(), &settings(workspace, goal_round_driver)).unwrap();
    let store = JsonlSessionStore::new(root);
    let header = aox_session::SessionHeader::new(workspace.to_string_lossy());
    let id = header.id;
    store.create(header).unwrap();
    let core = CoreHandle::open_jsonl(store, id, agent).unwrap();
    core.set_goal_round_driver(goal_round_driver);
    (core, adapter, id)
}

fn read_events(root: &Path, id: SessionId) -> Vec<aox_session::SessionEvent> {
    let mut read = JsonlSessionStore::new(root).open(id, Access::Read).unwrap();
    read.read_all().unwrap()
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

async fn wait_goal_phase(
    events: &mut tokio::sync::broadcast::Receiver<CoreEvent>,
    phase: GoalPhase,
) -> aox_api::GoalView {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("goal event")
            .expect("event stream");
        if let CoreEvent::Conversation(view) = event {
            if let Some(goal) = view.goal {
                if goal.phase == phase {
                    return goal;
                }
            }
        } else if let CoreEvent::Error(notice) = event {
            eprintln!("core error: {notice:?}");
        }
    }
}

#[tokio::test]
async fn goal_commands_round_trip_with_compare_and_set() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let root = temp.path().join("sessions");
    let (core, _adapter, id) = open(&workspace, &root, Vec::new(), false);

    assert!(core.goal().is_none());
    let created = core
        .goal_command(GoalCommand::Create {
            objective: "ship the migration".to_string(),
            max_goal_rounds: Some(2),
        })
        .unwrap()
        .expect("created goal");
    assert_eq!(created.phase, GoalPhase::Active);
    assert_eq!(created.activation, GoalActivation::Armed);
    assert_eq!(created.max_goal_rounds, 2);

    let second = core
        .goal_command(GoalCommand::Create {
            objective: "second".to_string(),
            max_goal_rounds: None,
        })
        .unwrap_err();
    assert_eq!(second.code, ErrorCode::GoalAlreadyExists);

    let paused = core
        .goal_command(GoalCommand::Pause)
        .unwrap()
        .expect("paused goal");
    assert_eq!(paused.phase, GoalPhase::Paused);
    assert_eq!(paused.activation, GoalActivation::Disarmed);
    let resumed = core
        .goal_command(GoalCommand::Resume)
        .unwrap()
        .expect("resumed goal");
    assert_eq!(resumed.phase, GoalPhase::Active);
    assert_eq!(resumed.activation, GoalActivation::Armed);
    assert!(core.goal_command(GoalCommand::Clear).unwrap().is_none());
    assert!(core.goal().is_none());
    core.shutdown().unwrap();

    let events = read_events(&root, id);
    let operations = events
        .iter()
        .filter_map(|event| match &event.data {
            SessionEventData::GoalChange { change } => Some(change.operation().as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(operations, ["create", "pause", "resume", "clear"]);
    let snapshot = core_snapshot(&root, id);
    assert_eq!(snapshot["goal"], serde_json::Value::Null);
}

fn core_snapshot(root: &Path, id: SessionId) -> serde_json::Value {
    let mut read = JsonlSessionStore::new(root).open(id, Access::Read).unwrap();
    let events = read.read_all().unwrap();
    let projection = aox_goal::GoalProjection::from_events(&events);
    projection.snapshot()
}

#[tokio::test]
async fn a_resumed_goal_is_active_but_disarmed_until_resumed() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let root = temp.path().join("sessions");
    let (core, _adapter, id) = open(&workspace, &root, Vec::new(), false);
    core.goal_command(GoalCommand::Create {
        objective: "survive a restart".to_string(),
        max_goal_rounds: None,
    })
    .unwrap();
    core.shutdown().unwrap();

    let adapter = Arc::new(MockAdapter::new(Vec::new()));
    let agent = aox_api::local_agent(adapter, &settings(&workspace, false)).unwrap();
    let core = CoreHandle::open_jsonl(JsonlSessionStore::new(&root), id, agent).unwrap();
    core.set_goal_round_driver(false);
    let view = core.goal().expect("the goal survived the restart");
    assert_eq!(view.phase, GoalPhase::Active);
    assert_eq!(
        view.activation,
        GoalActivation::Disarmed,
        "a restart never grants automatic continuation"
    );
    let resumed = core
        .goal_command(GoalCommand::Resume)
        .unwrap()
        .expect("resumed goal");
    assert_eq!(resumed.activation, GoalActivation::Armed);
    core.shutdown().unwrap();
}

#[tokio::test]
async fn a_model_created_goal_is_appended_by_the_agent() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let root = temp.path().join("sessions");
    let (core, _adapter, id) = open(
        &workspace,
        &root,
        vec![
            MockResponse::tool_call(
                ToolCallId::new("call-goal").unwrap(),
                "create_goal",
                json!({"objective": "finish the feature"}).to_string(),
            ),
            MockResponse::text("goal created"),
        ],
        false,
    );
    core.submit("make this a goal").unwrap();
    core.when_idle().await.unwrap();
    let goal = core.goal().expect("goal from the tool");
    assert_eq!(goal.phase, GoalPhase::Active);
    assert_eq!(goal.objective, "finish the feature");
    core.shutdown().unwrap();

    let events = read_events(&root, id);
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::GoalChange { change }
            if change.operation() == aox_types::GoalOperation::Create
    )));
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::ToolResult { result, .. }
            if result.text_content().contains("\"activation\":\"armed\"")
    )));
}

#[tokio::test]
async fn a_goal_blocked_by_the_model_asks_the_user_first() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let root = temp.path().join("sessions");
    let args = Arc::new(Mutex::new(None::<String>));
    let adapter = Arc::new(GoalUpdateAdapter {
        args: args.clone(),
        calls: AtomicUsize::new(0),
    });
    let agent = aox_api::local_agent(adapter, &settings(&workspace, false)).unwrap();
    let store = JsonlSessionStore::new(&root);
    let header = aox_session::SessionHeader::new(workspace.to_string_lossy());
    let id = header.id;
    store.create(header).unwrap();
    let core = CoreHandle::open_jsonl(store, id, agent).unwrap();
    core.set_goal_round_driver(false);
    let mut events = core.subscribe();

    let goal = core
        .goal_command(GoalCommand::Create {
            objective: "ship".to_string(),
            max_goal_rounds: None,
        })
        .unwrap()
        .unwrap();
    *args.lock().unwrap() = Some(
        json!({
            "goal_id": goal.id.to_string(),
            "revision": goal.revision,
            "action": "blocked",
            "blocked_reason": "the provider is unavailable"
        })
        .to_string(),
    );

    core.submit("the provider is down; block the goal").unwrap();
    let question = wait_question(&mut events).await;
    assert_eq!(question.intent, QuestionIntent::Approval);
    assert_eq!(question.questions[0].id, GOAL_BLOCK_QUESTION_ID);
    assert!(question.questions[0]
        .question
        .contains("the provider is unavailable"));
    core.respond_question(
        question.call_id,
        QuestionOutcome::Answered(UserAnswerBatch {
            answers: vec![UserAnswer {
                id: GOAL_BLOCK_QUESTION_ID.to_string(),
                selected: vec![GOAL_BLOCK_APPROVE_LABEL.to_string()],
                custom: None,
            }],
        }),
    )
    .unwrap();
    core.when_idle().await.unwrap();
    let blocked = core.goal().unwrap();
    assert_eq!(blocked.phase, GoalPhase::Blocked);
    assert_eq!(
        blocked.blocked_reason.unwrap().message,
        "the provider is unavailable"
    );
    core.shutdown().unwrap();
}

struct GoalUpdateAdapter {
    args: Arc<Mutex<Option<String>>>,
    calls: AtomicUsize,
}

impl LlmAdapter for GoalUpdateAdapter {
    fn name(&self) -> &str {
        "goal-update"
    }

    fn stream<'a>(
        &'a self,
        _request: &'a ModelRequest,
        _cancel: CancellationToken,
    ) -> BoxStream<'a, Result<StreamChunk, LlmError>> {
        let first = self.calls.fetch_add(1, Ordering::SeqCst) == 0;
        let args = self.args.lock().unwrap().clone();
        Box::pin(async_stream::stream! {
            if first {
                let call = ToolCallId::new("call-update-goal").unwrap();
                let arguments = args.unwrap_or_else(|| "{}".to_string());
                yield Ok(StreamChunk::BlockStart { index: 0, block_type: BlockType::ToolCall });
                yield Ok(StreamChunk::ToolCallDelta {
                    index: 0,
                    id: Some(call.clone()),
                    name: Some("update_goal".to_string()),
                    arguments_delta: arguments.clone(),
                });
                yield Ok(StreamChunk::BlockEnd {
                    index: 0,
                    block: ContentBlock::ToolCall {
                        id: call,
                        name: "update_goal".to_string(),
                        arguments,
                    },
                });
                yield Ok(StreamChunk::Usage(TokenUsage::default()));
                yield Ok(StreamChunk::Finish { reason: FinishReason::ToolCalls, replay_state: None });
            } else {
                yield Ok(StreamChunk::BlockStart { index: 0, block_type: BlockType::Text });
                yield Ok(StreamChunk::TextDelta { index: 0, text: "blocked".to_string() });
                yield Ok(StreamChunk::Usage(TokenUsage::default()));
                yield Ok(StreamChunk::Finish { reason: FinishReason::Stop, replay_state: None });
            }
        })
    }
}

#[tokio::test]
async fn the_idle_driver_runs_a_round_and_blocks_at_the_cap() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let root = temp.path().join("sessions");
    let (core, _adapter, id) = open(
        &workspace,
        &root,
        vec![MockResponse::text("round one done")],
        true,
    );
    let mut events = core.subscribe();
    let goal = core
        .goal_command(GoalCommand::Create {
            objective: "one round".to_string(),
            max_goal_rounds: Some(1),
        })
        .unwrap()
        .unwrap();
    let blocked = wait_goal_phase(&mut events, GoalPhase::Blocked).await;
    assert_eq!(blocked.blocked_reason.unwrap().code, "round-limit");
    core.shutdown().unwrap();

    let events = read_events(&root, id);
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::UserMessage { message }
            if matches!(
                &message.source,
                MessageSource::Goal { goal_id, revision, round }
                    if *goal_id == goal.id && *revision == 1 && *round == 1
            )
    )));
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::GoalChange { change }
            if change.operation() == aox_types::GoalOperation::Block
    )));
}
