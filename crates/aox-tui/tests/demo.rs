use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use aox_agent::{Agent, AgentConfig, MemorySession};
use aox_api::{AgentStatus, CoreHandle};
use aox_i18n::{I18n, Locale};
use aox_llm::{MockAdapter, MockResponse};
use aox_policy::{
    AllowAllPolicy, PermissionBehavior, PermissionRule, PermissionRuleSource, PolicyEngine, RuleSet,
};
use aox_sandbox::LocalSandbox;
use aox_session::{
    Access, NewSessionEvent, SessionEventData, SessionHandle, SessionHeader, SessionStore,
    CURRENT_FORMAT_VERSION,
};
use aox_session_jsonl::JsonlSessionStore;
use aox_tools::ToolRegistry;
use aox_tools_builtin::register_builtins;
use aox_tui::app::App;
use aox_tui::keymap::Action;
use aox_tui::screens;
use aox_types::{ApprovalRequest, ToolCallId, TurnId};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn draw(app: &mut App) -> String {
    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|frame| screens::render(frame, app)).unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

async fn wait_for(app: &mut App, condition: impl Fn(&App) -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        app.drain_events();
        if condition(app) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("condition was not met before the deadline");
}

#[tokio::test]
async fn end_to_end_coding_task_with_approval() {
    let temp = tempfile::TempDir::new().unwrap();
    let workspace = temp.path().to_path_buf();
    let call_id = ToolCallId::new("call-1").unwrap();
    let mut tools = ToolRegistry::new();
    register_builtins(&mut tools, Arc::new(LocalSandbox));
    let mut rules = RuleSet::default();
    rules.add(
        PermissionRule::parse(
            PermissionRuleSource::Session,
            PermissionBehavior::Ask,
            "write_file",
        )
        .unwrap(),
    );
    let policy = Arc::new(PolicyEngine::new(
        aox_types::PermissionMode::Default,
        rules,
        workspace.clone(),
    ));
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::tool_call(
                call_id.clone(),
                "write_file",
                serde_json::json!({"file_path": "notes.txt", "content": "hello\n"}).to_string(),
            ),
            MockResponse::text("created notes.txt"),
            MockResponse::text("second turn complete"),
        ])),
        tools,
        policy,
        AgentConfig::default(),
    );
    let core = CoreHandle::new(
        Box::new(MemorySession::new(workspace.to_string_lossy())),
        agent,
    )
    .unwrap();
    let mut app = App::new(I18n::new(Locale::EnUs).unwrap()).with_core(core.clone());
    app.input = "create notes.txt".to_string();
    app.cursor = app.input.len();
    app.submit();

    wait_for(&mut app, |app| app.pending_approval.is_some()).await;
    let text = draw(&mut app);
    assert!(text.contains("Approval required"));
    assert!(text.contains("write_file"));
    app.handle_action(Action::ApprovalAllowOnce);

    wait_for(&mut app, |app| {
        app.status == AgentStatus::Idle
            && app
                .messages
                .last()
                .is_some_and(|message| message.text() == "created notes.txt")
    })
    .await;
    assert_eq!(
        std::fs::read_to_string(workspace.join("notes.txt")).unwrap(),
        "hello\n"
    );
    assert!(app
        .tool_cards
        .iter()
        .any(|card| card.call_id == call_id && card.status == aox_api::ToolCardStatus::Succeeded));
    assert!(app.messages.iter().all(|message| !message.is_error));

    app.input = "summarize the change".to_string();
    app.cursor = app.input.len();
    app.submit();
    wait_for(&mut app, |app| {
        app.messages
            .last()
            .is_some_and(|message| message.text() == "second turn complete")
    })
    .await;
    assert!(app.messages.len() >= 6);
    core.shutdown().unwrap();
}

#[tokio::test]
async fn crash_recovery_demo_reopens_and_continues() {
    let temp = tempfile::TempDir::new().unwrap();
    let root = temp.path().join("sessions");
    let store = JsonlSessionStore::new(&root);
    let call_id = ToolCallId::new("call-1").unwrap();
    let request = ApprovalRequest::new(call_id.clone(), "write_file", "needs approval");
    let id = {
        let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
        handle
            .append(&[
                NewSessionEvent::new(SessionEventData::TurnStart {
                    turn: TurnId::new(1),
                }),
                NewSessionEvent::visible(SessionEventData::UserMessage {
                    message: aox_api::Message::user("write the file"),
                }),
                NewSessionEvent::visible(SessionEventData::AssistantMessage {
                    turn: TurnId::new(1),
                    step: aox_types::StepId::new(1),
                    message: aox_api::Message::new(
                        aox_types::MessageRole::Assistant,
                        aox_types::MessageSource::Model {
                            provider: "mock".to_string(),
                            model: "mock-1".to_string(),
                        },
                        vec![aox_types::ContentBlock::ToolCall {
                            id: call_id.clone(),
                            name: "write_file".to_string(),
                            arguments: "{\"file_path\":\"a.txt\",\"content\":\"x\"}".to_string(),
                        }],
                    ),
                    usage: None,
                    interrupted: false,
                }),
                NewSessionEvent::new(SessionEventData::ToolCall {
                    turn: TurnId::new(1),
                    step: aox_types::StepId::new(1),
                    call_id: call_id.clone(),
                    name: "write_file".to_string(),
                    arguments: "{\"file_path\":\"a.txt\",\"content\":\"x\"}".to_string(),
                }),
                NewSessionEvent::new(SessionEventData::ApprovalAsked { request }),
            ])
            .unwrap();
        handle.flush().unwrap();
        let id = handle.header().id;
        handle.close().unwrap();
        id
    };
    let events_path = store
        .session_dir(id)
        .join(format!("events.v{CURRENT_FORMAT_VERSION}.jsonl"));
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&events_path)
        .unwrap();
    file.write_all(b"{\"truncated\":").unwrap();
    file.flush().unwrap();
    drop(file);

    let agent = Agent::new(
        Arc::new(MockAdapter::echo()),
        ToolRegistry::new(),
        Arc::new(AllowAllPolicy),
        AgentConfig::default(),
    );
    let core = CoreHandle::open_jsonl(store.clone(), id, agent).unwrap();
    let recovery = core.initial_recovery();
    assert!(recovery.recovered());
    assert!(recovery.interrupted_turn);
    assert_eq!(recovery.closed_tool_calls, 1);
    assert_eq!(recovery.closed_approvals, 1);
    assert!(recovery.truncated_tail_bytes > 0);

    let mut app = App::new(I18n::new(Locale::EnUs).unwrap()).with_core(core.clone());
    assert!(app.recovery_banner);
    let text = draw(&mut app);
    assert!(text.contains("Recovered session"));
    app.input = "continue".to_string();
    app.cursor = app.input.len();
    app.submit();
    wait_for(&mut app, |app| {
        app.messages
            .last()
            .is_some_and(|message| message.text().contains("Mock reply: continue"))
    })
    .await;
    assert!(!app.recovery_banner);
    assert!(app.pending_approval.is_none());

    let handle = store.open(id, Access::Read).unwrap();
    drop(handle);
    core.shutdown().unwrap();
}
