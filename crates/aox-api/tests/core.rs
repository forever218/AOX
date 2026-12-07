use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use aox_agent::{Agent, AgentConfig, AgentSession, MemorySession};
use aox_api::{
    local_agent, AgentStatus, ApprovalOutcome, ApprovalProjection, ApprovalRequest, CoreEvent,
    CoreHandle, CoreSettings, DeliverablesProjection, Message, QuestionProjection,
    StatusProjection, WorkspaceChangesProjection,
};
use aox_llm::{MockAdapter, MockResponse};
use aox_policy::{
    AllowAllPolicy, PermissionBehavior, PermissionRule, PermissionRuleSource, PolicyEngine, RuleSet,
};
use aox_sandbox::LocalSandbox;
use aox_session::{
    Access, InboxTarget, NewSessionEvent, PermissionProjection, ProjectionRegistry,
    RequestProjection, SessionEventData, SessionHandle, SessionHeader, SessionStore,
    TodoProjection, TurnProjection, UsageProjection, WorkingDirectoryProjection,
};
use aox_session_jsonl::JsonlSessionStore;
use aox_tools::{EchoTool, ToolRegistry};
use aox_tools_builtin::register_builtins;
use aox_types::{PermissionMode, ToolCallId};
use tempfile::TempDir;

#[test]
fn core_settings_copy_the_turn_budget() {
    let mut config = aox_config::AoxConfig::default();
    config.agent.max_turns = 3;
    config.agent.system_prompt = Some("custom prompt".to_string());
    let settings = CoreSettings::from_config(&config, std::path::PathBuf::from("E:/work"));
    assert_eq!(settings.max_turns, 3);
    assert_eq!(settings.system_prompt.as_deref(), Some("custom prompt"));
}

#[test]
fn the_auto_kill_switch_forces_manual_mode() {
    let mut config = aox_config::AoxConfig::default();
    config.permissions.mode = PermissionMode::Auto;
    config.permissions.auto.enabled = false;
    let settings = CoreSettings::from_config(&config, std::path::PathBuf::from("E:/work"));
    assert_eq!(settings.permission_mode, PermissionMode::Default);
}

#[test]
fn core_settings_resolve_catalog_limits_and_explicit_overrides() {
    let mut config = aox_config::AoxConfig::default();
    config.provider.model = "claude-sonnet-5-5".to_string();
    let settings = CoreSettings::from_config(&config, std::path::PathBuf::from("E:/work"));
    assert_eq!(settings.max_output_tokens, 16_000);
    assert!(!settings.max_output_tokens_explicit);
    assert_eq!(settings.context_window, 200_000);
    assert!(!settings.context_window_explicit);

    config.agent.max_output_tokens = Some(4_096);
    config.provider.context_window = Some(100_000);
    let settings = CoreSettings::from_config(&config, std::path::PathBuf::from("E:/work"));
    assert_eq!(settings.max_output_tokens, 4_096);
    assert!(settings.max_output_tokens_explicit);
    assert_eq!(settings.context_window, 100_000);
    assert!(settings.context_window_explicit);
}

#[tokio::test]
async fn mock_core_streams_a_reply_and_returns_idle() {
    let core = CoreHandle::mock().unwrap();
    let mut events = core.subscribe();
    core.submit("hello").unwrap();
    let mut messages = Arc::new(Vec::new());
    let mut idle = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        let event = tokio::time::timeout(Duration::from_millis(500), events.recv())
            .await
            .unwrap()
            .unwrap();
        match event {
            CoreEvent::Conversation(view) => {
                messages = view.messages;
                idle = view.status == AgentStatus::Idle;
            }
            CoreEvent::Status(status) => idle = status == AgentStatus::Idle,
            _ => {}
        }
        if idle
            && messages
                .iter()
                .any(|message| message.text() == "Mock reply: hello")
        {
            break;
        }
    }
    assert!(messages.len() >= 2);
    assert!(messages
        .iter()
        .any(|message| message.text() == "Mock reply: hello"));
    let metrics = core.metrics();
    assert!(metrics.turns_started >= 1);
    assert!(metrics.turns_completed >= 1);
    assert_eq!(metrics.provider_reachable, Some(true));
    core.shutdown().unwrap();
}

#[tokio::test]
async fn jsonl_handle_resumes_initial_messages() {
    let temp = TempDir::new().unwrap();
    let store = JsonlSessionStore::new(temp.path().join("sessions"));
    let header = SessionHeader::new(temp.path().to_string_lossy());
    let id = header.id;
    {
        let mut handle = store.create(header).unwrap();
        handle
            .append(&[NewSessionEvent::visible(SessionEventData::UserMessage {
                message: Message::user("previous"),
            })])
            .unwrap();
        handle
            .append(&[
                NewSessionEvent::visible(SessionEventData::AssistantMessage {
                    turn: aox_types::TurnId::new(1),
                    step: aox_types::StepId::new(1),
                    message: Message::assistant("reply", "mock", "mock-1"),
                    usage: Some(aox_api::TokenUsage {
                        input_tokens: 7,
                        output_tokens: 3,
                        ..aox_api::TokenUsage::default()
                    }),
                    interrupted: false,
                }),
                NewSessionEvent::new(SessionEventData::TurnEnd {
                    turn: aox_types::TurnId::new(1),
                    reason: aox_api::TurnEndReason::Completed,
                }),
            ])
            .unwrap();
        handle.close().unwrap();
    }
    let agent = Agent::new(
        std::sync::Arc::new(MockAdapter::new(vec![MockResponse::text("reply")])),
        aox_tools::ToolRegistry::new(),
        std::sync::Arc::new(AllowAllPolicy),
        AgentConfig::default(),
    );
    let core = CoreHandle::open_jsonl(store, id, agent).unwrap();
    assert_eq!(core.initial_messages().len(), 2);
    assert_eq!(core.initial_messages()[0].text(), "previous");
    assert_eq!(core.initial_usage().input_tokens, 7);
    assert_eq!(core.initial_usage().output_tokens, 3);
    assert_eq!(
        core.initial_turn_end(),
        Some(aox_api::TurnEndReason::Completed)
    );
    core.shutdown().unwrap();
}

#[tokio::test]
async fn a_resumed_interrupted_turn_continues_on_request() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let root = temp.path().join("sessions");
    let store = JsonlSessionStore::new(&root);
    let header = SessionHeader::new(workspace.to_string_lossy());
    let id = header.id;
    {
        let mut handle = store.create(header).unwrap();
        let turn = aox_types::TurnId::new(1);
        let step = aox_types::StepId::new(1);
        let call = ToolCallId::new("call-1").unwrap();
        let mut assistant = Message::assistant("", "mock", "mock-1");
        assistant.content.push(aox_types::ContentBlock::ToolCall {
            id: call.clone(),
            name: "echo".to_string(),
            arguments: "{}".to_string(),
        });
        handle
            .append(&[
                NewSessionEvent::new(SessionEventData::TurnStart { turn }),
                NewSessionEvent::new(SessionEventData::StepStart { turn, step }),
                NewSessionEvent::visible(SessionEventData::UserMessage {
                    message: Message::user("do the work"),
                }),
                NewSessionEvent::visible(SessionEventData::AssistantMessage {
                    turn,
                    step,
                    message: assistant,
                    usage: None,
                    interrupted: false,
                }),
                NewSessionEvent::new(SessionEventData::ToolStarted {
                    turn,
                    step,
                    call_id: call,
                }),
            ])
            .unwrap();
        handle.flush().unwrap();
    }
    let settings = CoreSettings {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        workspace: workspace.clone(),
        ..CoreSettings::default()
    };
    let adapter = Arc::new(MockAdapter::echo());
    let agent = local_agent(adapter.clone(), &settings).unwrap();
    let handle = store.open(id, Access::Write).unwrap();
    let core = CoreHandle::from_jsonl_handle(handle, agent).unwrap();
    assert_eq!(
        core.resume_state(),
        aox_session::ResumeState::InterruptedTurn
    );
    let continuation = core
        .continue_interrupted()
        .unwrap()
        .expect("an interrupted turn accepts one continuation");
    assert!(
        core.continue_interrupted().unwrap().is_none(),
        "a handle queues its continuation once"
    );
    core.when_idle().await.unwrap();
    core.shutdown().unwrap();

    let requests = adapter.requests();
    assert!(
        requests.iter().any(|request| request
            .messages
            .iter()
            .any(|message| message.text() == aox_session::CONTINUATION_TEXT)),
        "the continuation must reach the provider request"
    );
    let mut read = store.open(id, Access::Read).unwrap();
    let events = read.read_all().unwrap();
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::UserMessage { message }
            if message.id == continuation
                && message.text() == aox_session::CONTINUATION_TEXT
    )));
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::AssistantMessage { message, .. }
            if message.text() == format!("Mock reply: {}", aox_session::CONTINUATION_TEXT)
    )));
    read.close().unwrap();
}

#[test]
fn a_balanced_session_offers_no_continuation() {
    let turn = aox_types::TurnId::new(1);
    let step = aox_types::StepId::new(1);
    let events = vec![
        aox_session::SessionEvent::materialize_at(
            NewSessionEvent::new(SessionEventData::TurnStart { turn }),
            aox_types::EventSeq::new(0),
            0,
        ),
        aox_session::SessionEvent::materialize_at(
            NewSessionEvent::visible(SessionEventData::UserMessage {
                message: Message::user("hello"),
            }),
            aox_types::EventSeq::new(1),
            0,
        ),
        aox_session::SessionEvent::materialize_at(
            NewSessionEvent::visible(SessionEventData::AssistantMessage {
                turn,
                step,
                message: Message::assistant("done", "mock", "mock-1"),
                usage: None,
                interrupted: false,
            }),
            aox_types::EventSeq::new(2),
            0,
        ),
        aox_session::SessionEvent::materialize_at(
            NewSessionEvent::new(SessionEventData::TurnEnd {
                turn,
                reason: aox_api::TurnEndReason::Completed,
            }),
            aox_types::EventSeq::new(3),
            0,
        ),
    ];
    let session = MemorySession::from_events(SessionHeader::new("."), events);
    let agent = local_agent(Arc::new(MockAdapter::echo()), &CoreSettings::default()).unwrap();
    let core = CoreHandle::new(Box::new(session), agent).unwrap();
    assert_eq!(core.resume_state(), aox_session::ResumeState::Balanced);
    assert!(core.continue_interrupted().unwrap().is_none());
    core.shutdown().unwrap();
}

#[tokio::test]
async fn opening_a_missing_session_fails() {
    let temp = TempDir::new().unwrap();
    let store = JsonlSessionStore::new(temp.path().join("sessions"));
    let id = SessionHeader::new(".").id;
    let agent = Agent::new(
        std::sync::Arc::new(MockAdapter::new(Vec::new())),
        aox_tools::ToolRegistry::new(),
        std::sync::Arc::new(AllowAllPolicy),
        AgentConfig::default(),
    );
    assert!(CoreHandle::open_jsonl(store, id, agent).is_err());
}

#[tokio::test]
async fn product_core_executes_read_file_end_to_end() {
    let temp = TempDir::new().unwrap();
    std::fs::write(temp.path().join("notes.txt"), "alpha\nbeta\n").unwrap();
    let adapter = Arc::new(MockAdapter::new(vec![
        MockResponse::tool_call(
            ToolCallId::new("call-1").unwrap(),
            "read_file",
            serde_json::json!({"file_path": "notes.txt"}).to_string(),
        ),
        MockResponse::text("finished"),
    ]));
    let settings = CoreSettings {
        workspace: temp.path().to_path_buf(),
        ..CoreSettings::default()
    };
    let agent = local_agent(adapter, &settings).unwrap();
    let core = CoreHandle::new(
        Box::new(MemorySession::new(temp.path().to_string_lossy())),
        agent,
    )
    .unwrap();
    let mut events = core.subscribe();
    core.submit("read notes").unwrap();
    let mut messages = Arc::new(Vec::new());
    let mut saw_tool_result = false;
    let mut idle = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        let event = tokio::time::timeout(Duration::from_millis(500), events.recv())
            .await
            .unwrap()
            .unwrap();
        if let CoreEvent::Conversation(view) = event {
            messages = view.messages;
            saw_tool_result = messages
                .iter()
                .any(|message| message.text().contains("alpha"));
            idle = view.status == AgentStatus::Idle && messages.len() >= 4;
        }
        if idle && saw_tool_result {
            break;
        }
    }
    assert!(saw_tool_result, "tools were not reachable from the core");
    assert_eq!(messages.last().unwrap().text(), "finished");
    core.shutdown().unwrap();
}

#[tokio::test]
async fn cancel_preserves_the_caller_reason() {
    let adapter = Arc::new(
        MockAdapter::new(vec![MockResponse::text("slow")]).with_delay(Duration::from_millis(200)),
    );
    let agent = local_agent(adapter, &CoreSettings::default()).unwrap();
    let core = CoreHandle::new(Box::new(MemorySession::new(".")), agent).unwrap();
    let mut events = core.subscribe();
    core.submit("wait").unwrap();
    let mut running = false;
    let mut turn_end = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        let event = tokio::time::timeout(Duration::from_millis(500), events.recv())
            .await
            .unwrap()
            .unwrap();
        match event {
            CoreEvent::Status(AgentStatus::Running) if !running => {
                running = true;
                core.cancel(aox_api::AbortReason::Interrupt, true).unwrap();
            }
            CoreEvent::Conversation(view) if running => {
                if view.status == AgentStatus::Idle {
                    turn_end = view.last_turn_end;
                    break;
                }
            }
            _ => {}
        }
    }
    assert!(running);
    assert_eq!(
        turn_end,
        Some(aox_api::TurnEndReason::Aborted {
            reason: aox_api::AbortReason::Interrupt,
        })
    );
    core.shutdown().unwrap();
}

#[tokio::test]
async fn openai_wire_turn_executes_a_tool_through_the_core() {
    use aox_llm_openai::{OpenAiAdapter, OpenAiConfig};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    let tool_body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"file_path\\\":\\\"notes.txt\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5}}\n\n",
        "data: [DONE]\n\n",
    );
    let final_body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":20,\"completion_tokens\":2}}\n\n",
        "data: [DONE]\n\n",
    );
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(tool_body),
        )
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(final_body),
        )
        .mount(&server)
        .await;

    let temp = TempDir::new().unwrap();
    std::fs::write(temp.path().join("notes.txt"), "alpha\n").unwrap();
    let adapter =
        OpenAiAdapter::new(OpenAiConfig::new("test").with_base_url(format!("{}/v1", server.uri())))
            .unwrap();
    let settings = CoreSettings {
        provider: "openai".to_string(),
        model: "gpt-test".to_string(),
        workspace: temp.path().to_path_buf(),
        ..CoreSettings::default()
    };
    let agent = local_agent(Arc::new(adapter), &settings).unwrap();
    let core = CoreHandle::new(
        Box::new(MemorySession::new(temp.path().to_string_lossy())),
        agent,
    )
    .unwrap();
    let mut events = core.subscribe();
    core.submit("read notes").unwrap();
    let mut messages = Arc::new(Vec::new());
    let mut usage = aox_api::TokenUsage::default();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        let event = tokio::time::timeout(Duration::from_millis(500), events.recv())
            .await
            .unwrap()
            .unwrap();
        if let CoreEvent::Conversation(view) = event {
            messages = view.messages;
            usage = view.usage;
            if view.status == AgentStatus::Idle
                && messages
                    .last()
                    .is_some_and(|message| message.text() == "done")
            {
                break;
            }
        }
    }
    assert!(messages
        .iter()
        .any(|message| message.text().contains("alpha")));
    assert_eq!(messages.last().unwrap().text(), "done");
    assert_eq!(usage.input_tokens, 30);
    assert_eq!(usage.output_tokens, 7);
    core.shutdown().unwrap();
}

#[test]
fn open_local_requires_the_provider_key_before_creating_a_session() {
    let temp = TempDir::new().unwrap();
    let settings = CoreSettings {
        provider: "openai".to_string(),
        api_key_env: Some("AOX_TEST_KEY_THAT_DOES_NOT_EXIST".to_string()),
        ..CoreSettings::default()
    };
    let sessions = temp.path().join("sessions");
    let error =
        match CoreHandle::open_local(&sessions, None, temp.path().to_string_lossy(), &settings) {
            Ok(_) => panic!("missing key should fail"),
            Err(error) => error,
        };
    assert!(error
        .to_string()
        .contains("AOX_TEST_KEY_THAT_DOES_NOT_EXIST"));
    assert!(!sessions.exists());
}

#[test]
fn open_local_rejects_bad_rules_before_creating_a_session() {
    let temp = TempDir::new().unwrap();
    let settings = CoreSettings {
        allow: vec!["shell(".to_string()],
        ..CoreSettings::default()
    };
    let sessions = temp.path().join("sessions");
    let error =
        match CoreHandle::open_local(&sessions, None, temp.path().to_string_lossy(), &settings) {
            Ok(_) => panic!("malformed rule should fail"),
            Err(error) => error,
        };
    assert!(error.to_string().contains("parenthesis"));
    assert!(!sessions.exists());
}

#[tokio::test]
async fn persisted_always_allow_rules_apply_after_resume() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("sessions");
    let store = JsonlSessionStore::new(&root);
    let id = {
        let mut handle = store.create(SessionHeader::new(".")).unwrap();
        let request = ApprovalRequest::new(
            ToolCallId::new("call-old").unwrap(),
            "echo",
            "echo requires approval",
        );
        handle
            .append(&[
                NewSessionEvent::new(SessionEventData::ApprovalAsked {
                    request: request.clone(),
                }),
                NewSessionEvent::new(SessionEventData::ApprovalDecided {
                    id: request.id,
                    outcome: ApprovalOutcome::AllowedAlways,
                    rule: Some("echo".to_string()),
                }),
            ])
            .unwrap();
        handle.flush().unwrap();
        let id = handle.header().id;
        handle.close().unwrap();
        id
    };
    let agent = ask_agent(Arc::new(MockAdapter::new(vec![
        MockResponse::tool_call(
            ToolCallId::new("call-1").unwrap(),
            "echo",
            r#"{"text":"ok"}"#,
        ),
        MockResponse::text("done"),
    ])));
    let core = CoreHandle::open_jsonl(store, id, agent).unwrap();
    let mut events = core.subscribe();
    core.submit("go").unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut finished = false;
    while tokio::time::Instant::now() < deadline {
        let event = tokio::time::timeout(Duration::from_millis(500), events.recv())
            .await
            .unwrap()
            .unwrap();
        if let CoreEvent::Conversation(view) = event {
            assert!(
                view.pending_approval.is_none(),
                "the persisted rule did not suppress approval"
            );
            if view.status == AgentStatus::Idle && view.messages.len() >= 4 {
                finished = true;
                break;
            }
        }
    }
    assert!(finished, "the turn did not finish");
    core.shutdown().unwrap();
}

#[test]
fn session_admin_lists_forks_and_prunes() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("sessions");
    let store = JsonlSessionStore::new(&root);
    let id = {
        let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
        handle
            .append(&[NewSessionEvent::visible(SessionEventData::UserMessage {
                message: Message::user("session admin"),
            })])
            .unwrap();
        handle.flush().unwrap();
        handle.header().id
    };
    let sessions = aox_api::list_sessions(&root).unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].title.as_deref(), Some("session admin"));

    let fork = aox_api::fork_session(&root, id).unwrap();
    let sessions = aox_api::list_sessions(&root).unwrap();
    assert_eq!(sessions.len(), 2);
    let forked = sessions.iter().find(|session| session.id == fork).unwrap();
    assert_eq!(forked.parent, Some(id));

    let preview = aox_api::prune_sessions(&root, Some(id), 0, true).unwrap();
    assert_eq!(preview.sessions.len(), 1);
    assert_eq!(preview.sessions[0].id, fork);
    assert!(root.join(id.to_string()).exists());
    assert!(root.join(fork.to_string()).exists());

    aox_api::delete_session(&root, fork).unwrap();
    assert!(!root.join(fork.to_string()).exists());
    assert!(aox_api::delete_session(&root, fork).is_err());
}

#[test]
fn diagnostics_redacts_url_userinfo() {
    let temp = TempDir::new().unwrap();
    let settings = CoreSettings {
        provider: "openai-compatible".to_string(),
        api_key_env: Some(String::new()),
        base_url: Some("https://user:se@cret@example.com/v1".to_string()),
        workspace: temp.path().to_path_buf(),
        ..CoreSettings::default()
    };
    let core = CoreHandle::open_local(
        temp.path().join("sessions"),
        None,
        temp.path().to_string_lossy(),
        &settings,
    )
    .unwrap();
    let diagnostics = core.diagnostics();
    assert_eq!(
        diagnostics.base_url.as_deref(),
        Some("https://***@example.com/v1")
    );
    core.shutdown().unwrap();
}

#[test]
fn open_local_creates_a_jsonl_session() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().to_path_buf();
    let settings = CoreSettings {
        workspace: workspace.clone(),
        ..CoreSettings::default()
    };
    let core = CoreHandle::open_local(
        temp.path().join("sessions"),
        None,
        workspace.to_string_lossy(),
        &settings,
    )
    .unwrap();
    let id = core.session_id();
    assert!(temp
        .path()
        .join("sessions")
        .join(id.to_string())
        .join("header.json")
        .exists());
    core.shutdown().unwrap();
}

#[test]
fn open_local_rejects_an_unknown_provider() {
    let temp = TempDir::new().unwrap();
    let settings = CoreSettings {
        provider: "other".to_string(),
        ..CoreSettings::default()
    };
    let error = match CoreHandle::open_local(
        temp.path().join("sessions"),
        None,
        temp.path().to_string_lossy(),
        &settings,
    ) {
        Ok(_) => panic!("provider should be unavailable"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("unsupported provider"));
}

#[tokio::test]
async fn queued_inputs_stay_visible_while_a_turn_runs() {
    let adapter = Arc::new(
        MockAdapter::new(vec![
            MockResponse::text("first"),
            MockResponse::text("second"),
        ])
        .with_delay(Duration::from_millis(30)),
    );
    let settings = CoreSettings::default();
    let agent = local_agent(adapter, &settings).unwrap();
    let core = CoreHandle::new(Box::new(MemorySession::new(".")), agent).unwrap();
    let mut events = core.subscribe();
    core.submit("one").unwrap();
    let mut running = false;
    let mut saw_visible_queue = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        let event = tokio::time::timeout(Duration::from_millis(500), events.recv())
            .await
            .unwrap()
            .unwrap();
        match event {
            CoreEvent::Status(AgentStatus::Running) if !running => {
                running = true;
                core.submit("two").unwrap();
            }
            CoreEvent::QueueChanged(1) => saw_visible_queue = true,
            CoreEvent::Conversation(view) if view.queued_inputs == 1 => {
                saw_visible_queue = true;
            }
            _ => {}
        }
        if saw_visible_queue && running {
            break;
        }
    }
    assert!(saw_visible_queue);
    core.shutdown().unwrap();
}

#[tokio::test]
async fn mock_core_emits_transient_stream_deltas() {
    use aox_api::StreamDelta;
    let core = CoreHandle::mock().unwrap();
    let mut events = core.subscribe();
    core.submit("hello").unwrap();
    let mut streamed = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        let event = tokio::time::timeout(Duration::from_millis(500), events.recv())
            .await
            .unwrap()
            .unwrap();
        match event {
            CoreEvent::Stream(StreamDelta::Text(text)) => streamed.push_str(&text),
            CoreEvent::Conversation(view)
                if view.status == AgentStatus::Idle && !streamed.is_empty() =>
            {
                break;
            }
            _ => {}
        }
    }
    assert!(streamed.contains("Mock reply: hello"));
    core.shutdown().unwrap();
}

fn ask_agent(adapter: Arc<MockAdapter>) -> Agent {
    let mut rules = RuleSet::default();
    rules.add(
        PermissionRule::parse(
            PermissionRuleSource::Session,
            PermissionBehavior::Ask,
            "echo",
        )
        .unwrap(),
    );
    let policy = Arc::new(PolicyEngine::new(PermissionMode::Default, rules, "."));
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    Agent::new(adapter, tools, policy, AgentConfig::default())
}

async fn next_approval(
    events: &mut tokio::sync::broadcast::Receiver<CoreEvent>,
) -> aox_api::ApprovalView {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        let event = tokio::time::timeout(Duration::from_millis(500), events.recv())
            .await
            .unwrap()
            .unwrap();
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
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        let event = tokio::time::timeout(Duration::from_millis(500), events.recv())
            .await
            .unwrap()
            .unwrap();
        if let CoreEvent::Conversation(view) = event {
            if view.status == AgentStatus::Idle {
                return view;
            }
        }
    }
    panic!("turn did not become idle");
}

#[tokio::test]
async fn approval_round_trips_through_the_core() {
    let adapter = Arc::new(MockAdapter::new(vec![
        MockResponse::tool_call(
            ToolCallId::new("call-1").unwrap(),
            "echo",
            r#"{"text":"ok"}"#,
        ),
        MockResponse::text("done"),
    ]));
    let core = CoreHandle::new(Box::new(MemorySession::new(".")), ask_agent(adapter)).unwrap();
    let mut events = core.subscribe();
    core.submit("go").unwrap();
    let approval = next_approval(&mut events).await;
    assert_eq!(approval.tool_name, "echo");
    assert_eq!(approval.rule_preview, "echo");
    assert_eq!(approval.input["text"], "ok");
    core.respond_permission(approval.id, ApprovalOutcome::AllowedOnce)
        .unwrap();
    let view = wait_idle(&mut events).await;
    assert_eq!(view.messages.last().unwrap().text(), "done");
    assert!(view
        .messages
        .iter()
        .any(|message| message.text().contains("ok") && !message.is_error));
    core.shutdown().unwrap();
}

#[tokio::test]
async fn auto_mode_records_the_classifier_decision() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().to_path_buf();
    let root = temp.path().join("sessions");
    let store = JsonlSessionStore::new(&root);
    let mut handle = store
        .create(SessionHeader::new(workspace.to_string_lossy()))
        .unwrap();
    handle.flush().unwrap();
    let id = handle.header().id;
    handle.close().unwrap();

    let mut tools = ToolRegistry::new();
    register_builtins(&mut tools, Arc::new(LocalSandbox));
    let policy = Arc::new(PolicyEngine::new(
        PermissionMode::Auto,
        RuleSet::default(),
        &workspace,
    ));
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::tool_call(
                ToolCallId::new("call-1").unwrap(),
                "write_file",
                r#"{"file_path":"note.txt","content":"hello"}"#,
            ),
            MockResponse::text("done"),
        ])),
        tools,
        policy,
        AgentConfig::default(),
    );
    let core = CoreHandle::open_jsonl(store.clone(), id, agent).unwrap();
    let mut events = core.subscribe();
    core.submit("write").unwrap();
    let view = wait_idle(&mut events).await;
    assert_eq!(view.messages.last().unwrap().text(), "done");
    core.shutdown().unwrap();

    let mut handle = store.open(id, Access::Read).unwrap();
    let events = handle.read_all().unwrap();
    let decision = events.iter().find_map(|event| match &event.data {
        SessionEventData::PolicyDecided {
            tool,
            outcome,
            mode,
            signals,
            ..
        } => Some((tool.clone(), *outcome, *mode, signals.clone())),
        _ => None,
    });
    let (tool, outcome, mode, signals) = decision.expect("policy decision");
    assert_eq!(tool, "write_file");
    assert_eq!(outcome, aox_session::PolicyOutcome::Allow);
    assert_eq!(mode, PermissionMode::Auto);
    assert!(
        signals
            .iter()
            .any(|signal| signal.starts_with("path.in_workspace")),
        "{signals:?}"
    );
    handle.close().unwrap();
}

#[tokio::test]
async fn always_allow_records_the_previewed_rule() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().to_path_buf();
    let root = temp.path().join("sessions");
    let store = JsonlSessionStore::new(&root);
    let mut handle = store
        .create(SessionHeader::new(workspace.to_string_lossy()))
        .unwrap();
    handle.flush().unwrap();
    let id = handle.header().id;
    handle.close().unwrap();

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
        PermissionMode::Default,
        rules,
        &workspace,
    ));
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::tool_call(
                ToolCallId::new("call-1").unwrap(),
                "write_file",
                r#"{"file_path":"note.txt","content":"hello"}"#,
            ),
            MockResponse::text("done"),
        ])),
        tools,
        policy,
        AgentConfig::default(),
    );
    let core = CoreHandle::open_jsonl(store.clone(), id, agent).unwrap();
    let mut events = core.subscribe();
    core.submit("write").unwrap();
    let approval = next_approval(&mut events).await;
    let preview = approval.rule_preview.clone();
    core.respond_permission(approval.id, ApprovalOutcome::AllowedAlways)
        .unwrap();
    let view = wait_idle(&mut events).await;
    assert_eq!(view.messages.last().unwrap().text(), "done");
    core.shutdown().unwrap();

    let mut handle = store.open(id, Access::Read).unwrap();
    let events = handle.read_all().unwrap();
    let rule = events.iter().find_map(|event| match &event.data {
        SessionEventData::ApprovalDecided {
            outcome: ApprovalOutcome::AllowedAlways,
            rule: Some(rule),
            ..
        } => Some(rule.clone()),
        _ => None,
    });
    assert_eq!(rule.as_deref(), Some(preview.as_str()));
    handle.close().unwrap();
}

#[tokio::test]
async fn cancelling_an_approval_aborts_the_tool_and_turn() {
    let adapter = Arc::new(MockAdapter::new(vec![
        MockResponse::tool_call(
            ToolCallId::new("call-1").unwrap(),
            "echo",
            r#"{"text":"never"}"#,
        ),
        MockResponse::text("unused"),
    ]));
    let core = CoreHandle::new(Box::new(MemorySession::new(".")), ask_agent(adapter)).unwrap();
    let mut events = core.subscribe();
    core.submit("go").unwrap();
    let approval = next_approval(&mut events).await;
    core.cancel(aox_api::AbortReason::UserCancel, true).unwrap();
    let view = wait_idle(&mut events).await;
    assert_eq!(
        view.last_turn_end,
        Some(aox_api::TurnEndReason::Aborted {
            reason: aox_api::AbortReason::UserCancel,
        })
    );
    assert!(view.pending_approval.is_none());
    let card = view
        .tool_cards
        .iter()
        .find(|card| card.call_id == approval.call_id)
        .unwrap();
    assert_eq!(card.status, aox_api::ToolCardStatus::Aborted);
    core.shutdown().unwrap();
}

#[tokio::test]
async fn always_allow_adds_a_session_rule_for_later_calls() {
    let adapter = Arc::new(MockAdapter::new(vec![
        MockResponse::tool_call(
            ToolCallId::new("call-1").unwrap(),
            "echo",
            r#"{"text":"one"}"#,
        ),
        MockResponse::text("first done"),
        MockResponse::tool_call(
            ToolCallId::new("call-2").unwrap(),
            "echo",
            r#"{"text":"two"}"#,
        ),
        MockResponse::text("second done"),
    ]));
    let core = CoreHandle::new(Box::new(MemorySession::new(".")), ask_agent(adapter)).unwrap();
    let mut events = core.subscribe();
    core.submit("first").unwrap();
    let approval = next_approval(&mut events).await;
    core.respond_permission(approval.id, ApprovalOutcome::AllowedAlways)
        .unwrap();
    let view = wait_idle(&mut events).await;
    assert_eq!(view.messages.last().unwrap().text(), "first done");

    core.submit("second").unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut finished = None;
    while tokio::time::Instant::now() < deadline {
        let event = tokio::time::timeout(Duration::from_millis(500), events.recv())
            .await
            .unwrap()
            .unwrap();
        if let CoreEvent::Conversation(view) = event {
            assert!(
                view.pending_approval.is_none(),
                "always-allow rule did not suppress the second approval"
            );
            if view.status == AgentStatus::Idle
                && view
                    .messages
                    .last()
                    .is_some_and(|message| message.text() == "second done")
            {
                finished = Some(view);
                break;
            }
        }
    }
    assert!(finished.is_some());
    core.shutdown().unwrap();
}

#[test]
fn session_store_trait_is_used() {
    let temp = TempDir::new().unwrap();
    let store = JsonlSessionStore::new(temp.path());
    assert!(store.list().unwrap().is_empty());
    let mut handle = store.create(SessionHeader::new(".")).unwrap();
    let _ = handle.append(&[NewSessionEvent::new(SessionEventData::TurnStart {
        turn: aox_api::TurnId::new(1),
    })]);
    handle.close().unwrap();
    let _ = Access::Read;
    let _ = MemorySession::new(".");
}

#[test]
fn prune_selected_rechecks_age_keep_and_ids() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("sessions");
    let store = JsonlSessionStore::new(&root);
    let first = store
        .create(SessionHeader::new("E:/one"))
        .unwrap()
        .header()
        .id;
    let second = store
        .create(SessionHeader::new("E:/two"))
        .unwrap()
        .header()
        .id;
    // A huge retention puts the cutoff in the distant past; nothing is old
    // enough even though the id was previewed.
    aox_api::prune_selected(&root, &[first], None, u32::MAX).unwrap();
    assert!(root.join(first.to_string()).exists());
    // The kept session is protected even with no age filter.
    aox_api::prune_selected(&root, &[first], Some(first), 0).unwrap();
    assert!(root.join(first.to_string()).exists());
    // Only the given id is deleted.
    aox_api::prune_selected(&root, &[first], None, 0).unwrap();
    assert!(!root.join(first.to_string()).exists());
    assert!(root.join(second.to_string()).exists());
    // A repeated or unknown id is ignored.
    aox_api::prune_selected(&root, &[first], None, 0).unwrap();
}

struct TestChildFactory {
    adapter: Arc<MockAdapter>,
    parent: SessionHeader,
}

impl aox_subagent::ChildFactory for TestChildFactory {
    fn create(
        &self,
        parent: &SessionHeader,
        depth: u32,
        _preset: Option<&aox_subagent::AgentPreset>,
    ) -> Result<aox_subagent::ChildSession, aox_subagent::SubagentError> {
        let mut header = SessionHeader::new(parent.cwd.clone());
        header.parent = Some(parent.id);
        header.delegation_depth = depth;
        let policy = Arc::new(PolicyEngine::new(
            PermissionMode::BypassPermissions,
            RuleSet::default(),
            &self.parent.cwd,
        ));
        let agent = Agent::new(
            self.adapter.clone(),
            aox_tools::ToolRegistry::new(),
            policy,
            AgentConfig::default(),
        );
        Ok(aox_subagent::ChildSession {
            agent,
            session: Box::new(MemorySession::from_events(header, Vec::new())),
        })
    }
}

#[tokio::test]
async fn background_task_notification_starts_a_parent_turn() {
    let header = SessionHeader::new("E:/work");
    let parent_adapter = Arc::new(MockAdapter::new(vec![
        MockResponse::tool_call(
            ToolCallId::new("task-call").unwrap(),
            "task",
            r#"{"prompt":"child task","name":"helper","wait":false}"#,
        ),
        MockResponse::text("parent after tool"),
        MockResponse::text("notification handled"),
    ]));
    let child_adapter = Arc::new(MockAdapter::new(vec![MockResponse::text("child result")]));
    let policy = Arc::new(PolicyEngine::new(
        PermissionMode::BypassPermissions,
        RuleSet::default(),
        "E:/work",
    ));
    let mut agent = Agent::new(
        parent_adapter,
        ToolRegistry::new(),
        policy,
        AgentConfig::default(),
    );
    let provider = Arc::new(aox_subagent::InProcessSubagentProvider::new(
        Arc::new(TestChildFactory {
            adapter: child_adapter,
            parent: header.clone(),
        }),
        header.clone(),
        agent.inbox(),
        1,
        4,
    ));
    let provider_trait: Arc<dyn aox_subagent::SubagentProvider> = provider;
    agent = agent.with_tool(Arc::new(aox_subagent::TaskTool::new(provider_trait)));
    let core = CoreHandle::new(
        Box::new(MemorySession::from_events(header, Vec::new())),
        agent,
    )
    .unwrap();
    let mut events = core.subscribe();
    core.submit("start the task").unwrap();
    let mut saw_notice = false;
    let mut saw_ack = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline {
        let event = tokio::time::timeout(Duration::from_millis(500), events.recv()).await;
        let Ok(Ok(event)) = event else {
            continue;
        };
        if let CoreEvent::Conversation(view) = event {
            for message in view.messages.iter() {
                if matches!(
                    &message.source,
                    aox_api::MessageSource::Plugin { name }
                        if name == aox_subagent::NOTIFICATION_SOURCE
                ) && message.text().contains("child result")
                {
                    saw_notice = true;
                }
                if message.role == aox_api::MessageRole::Assistant
                    && message.text().contains("notification handled")
                {
                    saw_ack = true;
                }
            }
            if saw_notice && saw_ack && view.status == AgentStatus::Idle {
                break;
            }
        }
    }
    assert!(saw_notice, "parent did not receive the task notification");
    assert!(saw_ack, "notification did not start a parent turn");
    core.shutdown().unwrap();
}

#[tokio::test]
async fn project_instructions_enter_the_first_turn_snapshot() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(workspace.join(".aox/memory")).unwrap();
    std::fs::write(workspace.join("AGENTS.md"), "project context marker").unwrap();
    std::fs::write(
        workspace.join(".aox/memory/MEMORY.md"),
        "- [Project](project.md) — memory index marker\n",
    )
    .unwrap();
    let settings = CoreSettings {
        provider: "mock".to_string(),
        workspace: workspace.clone(),
        trust_project: true,
        ..CoreSettings::default()
    };
    let root = temp.path().join("sessions");
    let core = CoreHandle::open_local(&root, None, workspace.to_string_lossy(), &settings).unwrap();
    let id = core.session_id();
    assert!(core.initial_messages().iter().any(|message| {
        matches!(
            &message.source,
            aox_api::MessageSource::Plugin { name } if name == "aox.context.memory-index"
        ) && message.text().contains("memory index marker")
    }));
    core.submit("go").unwrap();
    core.when_idle().await.unwrap();
    core.shutdown().unwrap();

    let mut read = JsonlSessionStore::new(&root)
        .open(id, Access::Read)
        .unwrap();
    let events = read.read_all().unwrap();
    let snapshot = events
        .iter()
        .find(|event| matches!(event.data, SessionEventData::ContextSnapshot { .. }))
        .expect("first turn snapshot");
    let SessionEventData::ContextSnapshot { message, .. } = &snapshot.data else {
        unreachable!();
    };
    assert_eq!(
        message.source,
        aox_api::MessageSource::Plugin {
            name: "aox.context.snapshot".to_string()
        }
    );
    assert!(message.text().contains("project context marker"));
    assert!(message.text().contains("## Available tools"));
    let messages = aox_session::derive_messages(&events);
    let snapshot = messages
        .iter()
        .position(|message| message.text().contains("project context marker"))
        .expect("snapshot message");
    let prompt = messages
        .iter()
        .position(|message| message.text() == "go")
        .expect("user prompt");
    assert!(snapshot < prompt, "the snapshot precedes the user prompt");

    let reopened =
        CoreHandle::open_local(&root, Some(id), workspace.to_string_lossy(), &settings).unwrap();
    reopened.submit("again").unwrap();
    reopened.when_idle().await.unwrap();
    reopened.shutdown().unwrap();
    let mut read = JsonlSessionStore::new(&root)
        .open(id, Access::Read)
        .unwrap();
    let events = read.read_all().unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event.data, SessionEventData::ContextSnapshot { .. }))
            .count(),
        1,
        "a resumed turn reuses the retained snapshot"
    );
}

#[tokio::test]
async fn memory_recall_is_injected_before_a_user_turn() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(workspace.join(".aox/memory")).unwrap();
    std::fs::write(
        workspace.join(".aox/memory/project.md"),
        "---\nname: project\ndescription: zebra migration\ntype: project\n---\nThe zebra migration ships in November.\n",
    )
    .unwrap();
    let settings = CoreSettings {
        provider: "mock".to_string(),
        workspace: workspace.clone(),
        trust_project: true,
        ..CoreSettings::default()
    };
    let core = CoreHandle::open_local(
        temp.path().join("sessions"),
        None,
        workspace.to_string_lossy(),
        &settings,
    )
    .unwrap();
    let mut events = core.subscribe();
    core.submit("zebra status").unwrap();
    let mut recalled = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        let Ok(Ok(event)) = tokio::time::timeout(Duration::from_millis(300), events.recv()).await
        else {
            continue;
        };
        if let CoreEvent::Conversation(view) = event {
            recalled = view.messages.iter().any(|message| {
                matches!(
                    &message.source,
                    aox_api::MessageSource::Plugin { name } if name == "aox.context.memory-recall"
                ) && message.text().contains("zebra migration")
            });
            if recalled {
                break;
            }
        }
    }
    assert!(recalled, "memory recall was not injected");
    core.shutdown().unwrap();
}

#[tokio::test]
async fn completed_turns_update_session_memory() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let settings = CoreSettings {
        provider: "mock".to_string(),
        workspace: workspace.clone(),
        ..CoreSettings::default()
    };
    let root = temp.path().join("sessions");
    let core = CoreHandle::open_local(&root, None, workspace.to_string_lossy(), &settings).unwrap();
    let id = core.session_id();
    let mut events = core.subscribe();
    core.submit("remember this task").unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        let Ok(Ok(event)) = tokio::time::timeout(Duration::from_millis(300), events.recv()).await
        else {
            continue;
        };
        if let CoreEvent::Conversation(view) = event {
            if view.status == AgentStatus::Idle
                && view
                    .messages
                    .iter()
                    .any(|message| message.role == aox_api::MessageRole::Assistant)
            {
                break;
            }
        }
    }
    let summary = std::fs::read_to_string(root.join(id.to_string()).join("memory/summary.md"))
        .expect("session memory was not written");
    assert!(summary.contains("remember this task"));
    assert!(summary.contains("# Current State"));
    let mut handle = JsonlSessionStore::new(&root)
        .open(id, Access::Read)
        .unwrap();
    let events = handle.read_all().unwrap();
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::Custom { type_name, .. } if type_name == "session_memory_updated"
    )));
    handle.close().unwrap();
    core.shutdown().unwrap();
}

#[tokio::test]
async fn a_model_can_load_a_project_skill() {
    let workspace = TempDir::new().unwrap();
    let skill_dir = workspace.path().join(".aox/skills/review");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---
name: code-review
description: Review a diff
---

Check the diff for regressions.
",
    )
    .unwrap();
    let settings = CoreSettings {
        trust_project: true,
        workspace: workspace.path().to_path_buf(),
        ..CoreSettings::default()
    };
    let adapter = Arc::new(MockAdapter::new(vec![
        MockResponse::tool_call(
            ToolCallId::new("call-skill").unwrap(),
            "skill",
            serde_json::json!({"name": "code-review"}).to_string(),
        ),
        MockResponse::text("done"),
    ]));
    let agent = local_agent(adapter, &settings).unwrap();
    let session = MemorySession::new(workspace.path().to_string_lossy());
    let core = CoreHandle::new(Box::new(session), agent).unwrap();
    let mut events = core.subscribe();
    core.submit("review this").unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut completed = false;
    let mut skill_body = false;
    while tokio::time::Instant::now() < deadline {
        let Ok(Ok(event)) = tokio::time::timeout(Duration::from_millis(500), events.recv()).await
        else {
            continue;
        };
        match event {
            CoreEvent::Session(event) => {
                if let SessionEventData::ToolResult { result, .. } = &event.data {
                    skill_body |= result
                        .text_content()
                        .contains("Check the diff for regressions.");
                }
            }
            CoreEvent::Conversation(view) => {
                if view.status == AgentStatus::Idle
                    && view.messages.iter().any(|message| message.text() == "done")
                {
                    completed = true;
                    break;
                }
            }
            _ => {}
        }
    }
    assert!(completed, "the skill turn did not complete");
    assert!(skill_body, "the skill body was not returned to the model");
    core.shutdown().unwrap();
}

#[tokio::test]
async fn a_model_can_save_a_project_memory() {
    let workspace = TempDir::new().unwrap();
    let settings = CoreSettings {
        trust_project: true,
        workspace: workspace.path().to_path_buf(),
        ..CoreSettings::default()
    };
    let adapter = Arc::new(MockAdapter::new(vec![
        MockResponse::tool_call(
            ToolCallId::new("call-memory").unwrap(),
            "memory_write",
            serde_json::json!({
                "name": "reply_language",
                "description": "The user prefers Chinese replies",
                "type": "feedback",
                "content": "Reply in Chinese; code stays English."
            })
            .to_string(),
        ),
        MockResponse::text("saved"),
    ]));
    let agent = local_agent(adapter, &settings).unwrap();
    let session = MemorySession::new(workspace.path().to_string_lossy());
    let core = CoreHandle::new(Box::new(session), agent).unwrap();
    let mut events = core.subscribe();
    core.submit("remember that I prefer Chinese replies")
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut completed = false;
    while tokio::time::Instant::now() < deadline {
        let Ok(Ok(event)) = tokio::time::timeout(Duration::from_millis(500), events.recv()).await
        else {
            continue;
        };
        if let CoreEvent::Conversation(view) = event {
            if view.status == AgentStatus::Idle
                && view
                    .messages
                    .iter()
                    .any(|message| message.text() == "saved")
            {
                completed = true;
                break;
            }
        }
    }
    assert!(completed, "the memory turn did not complete");
    let memory = std::fs::read_to_string(workspace.path().join(".aox/memory/reply_language.md"))
        .expect("memory file");
    assert!(memory.contains("Reply in Chinese; code stays English."));
    assert!(memory.contains("type: feedback"));
    let index = std::fs::read_to_string(workspace.path().join(".aox/memory/MEMORY.md"))
        .expect("memory index");
    assert!(index.contains("](reply_language.md)"));
    core.shutdown().unwrap();
}

#[tokio::test]
async fn resumed_session_compacts_from_session_memory() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let settings = CoreSettings {
        provider: "mock".to_string(),
        workspace: workspace.clone(),
        compaction: aox_api::CompactionPolicy {
            retain_percent: 0,
            ..Default::default()
        },
        ..CoreSettings::default()
    };
    let root = temp.path().join("sessions");
    let core = CoreHandle::open_local(&root, None, workspace.to_string_lossy(), &settings).unwrap();
    let id = core.session_id();
    core.submit("remember this task").unwrap();
    core.when_idle().await.unwrap();
    let mut handle = JsonlSessionStore::new(&root)
        .open(id, Access::Read)
        .unwrap();
    let events = handle.read_all().unwrap();
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::Custom { type_name, .. } if type_name == "session_memory_updated"
    )));
    handle.close().unwrap();
    core.shutdown().unwrap();

    let core = CoreHandle::open_local(&root, Some(id), workspace.to_string_lossy(), &settings)
        .expect("resume session");
    let mut events = core.subscribe();
    core.compact().unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut summary = None;
    while tokio::time::Instant::now() < deadline {
        let Ok(Ok(event)) = tokio::time::timeout(Duration::from_millis(500), events.recv()).await
        else {
            continue;
        };
        if let CoreEvent::Session(event) = event {
            if let SessionEventData::CompactionSummary {
                summary: blocks, ..
            } = &event.data
            {
                summary = Some(
                    blocks
                        .iter()
                        .filter_map(aox_types::ContentBlock::as_text)
                        .collect::<String>(),
                );
                break;
            }
        }
    }
    let summary = summary.expect("session memory compaction did not run");
    assert!(summary.contains("# Session Title"));
    assert!(summary.contains("remember this task"));
    core.shutdown().unwrap();

    let mut handle = JsonlSessionStore::new(&root)
        .open(id, Access::Read)
        .unwrap();
    let events = handle.read_all().unwrap();
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::Custom { type_name, payload }
            if type_name == "session_memory_compaction"
                && payload.get("fallback").and_then(serde_json::Value::as_bool) == Some(false)
    )));
}

#[test]
fn open_local_refuses_subagent_sessions_as_roots() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("sessions");
    let store = JsonlSessionStore::new(&root);
    let mut header = SessionHeader::new(temp.path().to_string_lossy());
    header.origin = aox_session::SessionOrigin::Subagent;
    header.delegation_depth = 1;
    let id = store.create(header).unwrap().header().id;
    let settings = CoreSettings {
        provider: "mock".to_string(),
        workspace: temp.path().to_path_buf(),
        ..CoreSettings::default()
    };
    let error =
        match CoreHandle::open_local(&root, Some(id), temp.path().to_string_lossy(), &settings) {
            Ok(_) => panic!("subagent session was opened as a root"),
            Err(error) => error,
        };
    assert!(error.to_string().contains("subagent session"));
}

#[test]
fn untrusted_workspaces_omit_project_context() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(workspace.join(".aox/memory")).unwrap();
    std::fs::write(workspace.join("AGENTS.md"), "untrusted marker").unwrap();
    std::fs::write(
        workspace.join(".aox/memory/MEMORY.md"),
        "- [Secret](secret.md) — untrusted index\n",
    )
    .unwrap();
    let settings = CoreSettings {
        provider: "mock".to_string(),
        workspace: workspace.clone(),
        ..CoreSettings::default()
    };
    let core = CoreHandle::open_local(
        temp.path().join("sessions"),
        None,
        workspace.to_string_lossy(),
        &settings,
    )
    .unwrap();
    assert!(!core.initial_messages().iter().any(|message| {
        matches!(
            &message.source,
            aox_api::MessageSource::Plugin { name } if name.starts_with("aox.context.")
        )
    }));
    core.shutdown().unwrap();
}

#[tokio::test]
async fn a_persisted_trust_grant_enables_project_context() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("AGENTS.md"), "trusted marker").unwrap();
    let trust = aox_api::TrustStore::new(temp.path().join("trust.json"));
    trust.grant(&workspace).unwrap();
    let settings = CoreSettings {
        provider: "mock".to_string(),
        workspace: workspace.clone(),
        trust_store: Some(trust),
        ..CoreSettings::default()
    };
    let root = temp.path().join("sessions");
    let core = CoreHandle::open_local(&root, None, workspace.to_string_lossy(), &settings).unwrap();
    let id = core.session_id();
    core.submit("go").unwrap();
    core.when_idle().await.unwrap();
    core.shutdown().unwrap();

    let mut read = JsonlSessionStore::new(&root)
        .open(id, Access::Read)
        .unwrap();
    let events = read.read_all().unwrap();
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::ContextSnapshot { message, .. }
            if message.text().contains("trusted marker")
    )));
}

#[tokio::test]
async fn conditional_rules_enter_after_a_matching_tool_result() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(workspace.join(".aox/rules")).unwrap();
    std::fs::write(
        workspace.join(".aox/rules/rust.md"),
        "---\npaths:\n  - src/**/*.rs\n---\nconditional rule marker\n",
    )
    .unwrap();
    let root = temp.path().join("sessions");
    let store = JsonlSessionStore::new(&root);
    let mut handle = store
        .create(SessionHeader::new(workspace.to_string_lossy()))
        .unwrap();
    let id = handle.header().id;
    let turn = aox_api::TurnId::new(1);
    let step = aox_api::StepId::new(1);
    handle
        .append(&[
            NewSessionEvent::new(SessionEventData::TurnStart { turn }),
            NewSessionEvent::visible(SessionEventData::UserMessage {
                message: Message::user("read it"),
            }),
            NewSessionEvent::visible(SessionEventData::AssistantMessage {
                turn,
                step,
                message: Message::assistant("reading", "mock", "mock-1"),
                usage: None,
                interrupted: false,
            }),
            NewSessionEvent::new(SessionEventData::ToolCall {
                turn,
                step,
                call_id: ToolCallId::new("call-1").unwrap(),
                name: "read_file".to_string(),
                arguments: "{\"file_path\":\"src/lib.rs\"}".to_string(),
            }),
            NewSessionEvent::visible(SessionEventData::ToolResult {
                turn,
                step,
                result: aox_types::ToolResult::text(
                    ToolCallId::new("call-1").unwrap(),
                    "contents",
                    false,
                ),
            }),
            NewSessionEvent::new(SessionEventData::TurnEnd {
                turn,
                reason: aox_session::TurnEndReason::Completed,
            }),
        ])
        .unwrap();
    handle.flush().unwrap();
    handle.close().unwrap();
    let settings = CoreSettings {
        provider: "mock".to_string(),
        workspace: workspace.clone(),
        trust_project: true,
        ..CoreSettings::default()
    };
    let core =
        CoreHandle::open_local(&root, Some(id), workspace.to_string_lossy(), &settings).unwrap();
    let mut events = core.subscribe();
    core.submit("continue").unwrap();
    let mut seen = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        let Ok(Ok(event)) = tokio::time::timeout(Duration::from_millis(300), events.recv()).await
        else {
            continue;
        };
        if let CoreEvent::Conversation(view) = event {
            seen = view.messages.iter().any(|message| {
                matches!(
                    &message.source,
                    aox_api::MessageSource::Plugin { name }
                        if name.starts_with(aox_memory::RULE_SOURCE_PREFIX)
                ) && message.text().contains("conditional rule marker")
            });
            if seen {
                break;
            }
        }
    }
    assert!(seen, "conditional rule was not injected");
    core.shutdown().unwrap();
}

#[tokio::test]
async fn create_local_uses_the_chosen_id_and_receipts_the_user_message() {
    let temp = TempDir::new().unwrap();
    let id = aox_api::SessionId::from_seed("sdk-adapter-test");
    let settings = CoreSettings {
        workspace: temp.path().to_path_buf(),
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        ..CoreSettings::default()
    };
    let core = CoreHandle::create_local(
        temp.path().join("sessions"),
        id,
        temp.path().to_string_lossy(),
        &settings,
    )
    .unwrap();
    assert_eq!(core.session_id(), id);
    let mut events = core.subscribe();
    let receipt = core.submit_with_receipt("hello").unwrap();
    let mut saw_receipt = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < deadline {
        let event = tokio::time::timeout(Duration::from_millis(500), events.recv())
            .await
            .unwrap()
            .unwrap();
        if let CoreEvent::Session(event) = event {
            if let SessionEventData::UserMessage { message } = event.data {
                saw_receipt |= message.id == receipt;
            }
        }
        if saw_receipt && core.status() == AgentStatus::Idle {
            break;
        }
    }
    assert!(
        saw_receipt,
        "the receipt must identify the logged user message"
    );
    core.shutdown().unwrap();
}

#[tokio::test]
async fn jsonl_submit_writes_inbox_splices_and_claims_at_turn_start() {
    let temp = TempDir::new().unwrap();
    let store = JsonlSessionStore::new(temp.path().join("sessions"));
    let id = store
        .create(SessionHeader::new("E:/work"))
        .unwrap()
        .header()
        .id;
    let agent = local_agent(
        Arc::new(MockAdapter::new(vec![MockResponse::text("reply")])),
        &CoreSettings {
            workspace: temp.path().to_path_buf(),
            ..CoreSettings::default()
        },
    )
    .unwrap();
    let core = CoreHandle::open_jsonl(store.clone(), id, agent).unwrap();
    let mut events = core.subscribe();
    let message_id = core.submit_with_receipt("hello").unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut idle = false;
    while tokio::time::Instant::now() < deadline {
        let event = tokio::time::timeout(Duration::from_millis(500), events.recv())
            .await
            .unwrap()
            .unwrap();
        if let CoreEvent::Conversation(view) = event {
            if view.status == AgentStatus::Idle
                && view
                    .messages
                    .last()
                    .is_some_and(|message| message.text() == "reply")
            {
                idle = true;
                break;
            }
        }
    }
    assert!(idle, "the turn did not finish");
    core.shutdown().unwrap();

    let mut handle = store.open(id, Access::Read).unwrap();
    let events = handle.read_all().unwrap();
    let splices = events
        .iter()
        .filter_map(|event| match &event.data {
            SessionEventData::InboxSpliced {
                target,
                start,
                removed,
                ..
            } => Some((*target, *start, *removed)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        splices,
        [(InboxTarget::NextTurn, 0, 0), (InboxTarget::NextTurn, 0, 1)]
    );
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::UserMessage { message } if message.id == message_id
    )));
    drop(handle);

    let agent = local_agent(
        Arc::new(MockAdapter::echo()),
        &CoreSettings {
            workspace: temp.path().to_path_buf(),
            ..CoreSettings::default()
        },
    )
    .unwrap();
    let reopened = CoreHandle::open_jsonl(store, id, agent).unwrap();
    assert!(reopened.queue().unwrap().is_empty());
    reopened.shutdown().unwrap();
}

#[tokio::test]
async fn a_durable_next_turn_survives_reopen_and_runs() {
    let temp = TempDir::new().unwrap();
    let store = JsonlSessionStore::new(temp.path().join("sessions"));
    let pending_message = Message::user("pending after crash");
    let id = {
        let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
        handle
            .append(&[NewSessionEvent::new(SessionEventData::InboxSpliced {
                target: InboxTarget::NextTurn,
                start: 0,
                removed: 0,
                inserted: vec![pending_message.clone()],
                outcome: None,
            })])
            .unwrap();
        handle.flush().unwrap();
        handle.header().id
    };
    let agent = local_agent(
        Arc::new(MockAdapter::new(vec![MockResponse::text("reply")])),
        &CoreSettings {
            workspace: temp.path().to_path_buf(),
            ..CoreSettings::default()
        },
    )
    .unwrap();
    let core = CoreHandle::open_jsonl(store, id, agent).unwrap();
    assert_eq!(core.queue().unwrap().next_turn.len(), 1);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(core.status(), AgentStatus::Idle);
    assert_eq!(core.queue().unwrap().next_turn.len(), 1);
    let mut events = core.subscribe();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut idle = false;
    let mut saw_pending = false;
    while tokio::time::Instant::now() < deadline {
        let event = tokio::time::timeout(Duration::from_secs(2), events.recv())
            .await
            .unwrap()
            .unwrap();
        if let CoreEvent::Conversation(view) = event {
            saw_pending |= view.messages.iter().any(|candidate| {
                candidate.id == pending_message.id && candidate.text() == "pending after crash"
            });
            idle = view.status == AgentStatus::Idle
                && view
                    .messages
                    .last()
                    .is_some_and(|message| message.text() == "reply");
            if idle && saw_pending {
                break;
            }
        }
    }
    assert!(saw_pending, "the recovered message was not admitted");
    assert!(idle, "the recovered turn did not finish");
    assert!(core.queue().unwrap().is_empty());
    core.shutdown().unwrap();
}

#[tokio::test]
async fn a_steer_is_claimed_at_the_next_step_and_leaves_the_queue() {
    let adapter = Arc::new(
        MockAdapter::new(vec![
            MockResponse::text("first"),
            MockResponse::text("second"),
        ])
        .with_delay(Duration::from_millis(30)),
    );
    let agent = local_agent(adapter, &CoreSettings::default()).unwrap();
    let core = CoreHandle::new(Box::new(MemorySession::new(".")), agent).unwrap();
    let mut events = core.subscribe();
    core.submit("one").unwrap();
    let mut steered = false;
    let mut finished = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        let event = tokio::time::timeout(Duration::from_millis(500), events.recv())
            .await
            .unwrap()
            .unwrap();
        match event {
            CoreEvent::Stream(aox_api::StreamDelta::Text(_)) if !steered => {
                core.steer("steer me").unwrap();
                assert_eq!(core.queue().unwrap().next_step.len(), 1);
                steered = true;
            }
            CoreEvent::Conversation(view) => {
                finished = view.status == AgentStatus::Idle
                    && view
                        .messages
                        .last()
                        .is_some_and(|message| message.text() == "second");
            }
            _ => {}
        }
        if steered && finished {
            break;
        }
    }
    assert!(steered);
    assert!(finished, "the steer did not open another step");
    assert!(core.queue().unwrap().is_empty());
    core.shutdown().unwrap();
}

#[tokio::test]
async fn queue_edit_and_remove_affect_the_next_turn() {
    let adapter = Arc::new(MockAdapter::echo().with_delay(Duration::from_millis(30)));
    let agent = local_agent(adapter, &CoreSettings::default()).unwrap();
    let core = CoreHandle::new(Box::new(MemorySession::new(".")), agent).unwrap();
    let mut events = core.subscribe();
    core.submit("one").unwrap();
    let mut edited = false;
    let mut finished = false;
    let mut final_messages = Arc::new(Vec::new());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        let event = tokio::time::timeout(Duration::from_millis(500), events.recv())
            .await
            .unwrap()
            .unwrap();
        match event {
            CoreEvent::Status(AgentStatus::Running) if !edited => {
                let two = Message::user("two");
                let two_id = two.id;
                core.submit_message(two).unwrap();
                let three = Message::user("three");
                let three_id = three.id;
                core.submit_message(three).unwrap();
                assert_eq!(core.queue().unwrap().next_turn.len(), 2);
                core.edit_queued(two_id, "two edited").unwrap();
                core.remove_queued(three_id).unwrap();
                let queue = core.queue().unwrap();
                assert_eq!(queue.next_turn.len(), 1);
                assert_eq!(queue.next_turn[0].id, two_id);
                assert_eq!(queue.next_turn[0].text, "two edited");
                edited = true;
            }
            CoreEvent::Conversation(view) => {
                final_messages = view.messages.clone();
                finished = view.status == AgentStatus::Idle
                    && view
                        .messages
                        .last()
                        .is_some_and(|message| message.text().contains("two edited"));
            }
            _ => {}
        }
        if edited && finished {
            break;
        }
    }
    assert!(edited, "the queue was never edited");
    assert!(finished, "the edited message did not run");
    assert!(!final_messages
        .iter()
        .any(|message| message.text().contains("three")));
    assert!(matches!(
        core.remove_queued(Message::user("never queued").id),
        Err(aox_api::CoreError::NotPending)
    ));
    core.shutdown().unwrap();
}

#[tokio::test]
async fn jsonl_submit_during_a_turn_is_durable_and_runs_next() {
    let temp = TempDir::new().unwrap();
    let store = JsonlSessionStore::new(temp.path().join("sessions"));
    let id = store
        .create(SessionHeader::new("E:/work"))
        .unwrap()
        .header()
        .id;
    let agent = local_agent(
        Arc::new(
            MockAdapter::new(vec![
                MockResponse::text("first"),
                MockResponse::text("second"),
            ])
            .with_delay(Duration::from_millis(30)),
        ),
        &CoreSettings {
            workspace: temp.path().to_path_buf(),
            ..CoreSettings::default()
        },
    )
    .unwrap();
    let core = CoreHandle::open_jsonl(store.clone(), id, agent).unwrap();
    let mut events = core.subscribe();
    core.submit("one").unwrap();
    let mut submitted = false;
    let mut finished = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        let event = tokio::time::timeout(Duration::from_millis(500), events.recv())
            .await
            .unwrap()
            .unwrap();
        match event {
            CoreEvent::Stream(aox_api::StreamDelta::Text(_)) if !submitted => {
                core.submit("two").unwrap();
                assert_eq!(core.queue().unwrap().next_turn.len(), 1);
                submitted = true;
            }
            CoreEvent::Conversation(view) => {
                finished = view.status == AgentStatus::Idle
                    && view
                        .messages
                        .last()
                        .is_some_and(|message| message.text() == "second");
            }
            _ => {}
        }
        if submitted && finished {
            break;
        }
    }
    assert!(submitted, "the second submit never happened");
    assert!(finished, "the queued message did not run");
    assert!(core.queue().unwrap().is_empty());
    core.shutdown().unwrap();

    let mut handle = store.open(id, Access::Read).unwrap();
    let events = handle.read_all().unwrap();
    let mut inserts = 0;
    let mut removals = 0;
    for event in &events {
        if let SessionEventData::InboxSpliced {
            target: InboxTarget::NextTurn,
            removed,
            inserted,
            ..
        } = &event.data
        {
            if inserted.len() == 1 && *removed == 0 {
                inserts += 1;
            }
            if inserted.is_empty() && *removed == 1 {
                removals += 1;
            }
        }
    }
    assert_eq!(inserts, 2);
    assert_eq!(removals, 2);
}

#[tokio::test]
async fn a_corrupt_inbox_history_fails_the_open() {
    let temp = TempDir::new().unwrap();
    let store = JsonlSessionStore::new(temp.path().join("sessions"));
    let id = {
        let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
        handle
            .append(&[NewSessionEvent::new(SessionEventData::InboxSpliced {
                target: InboxTarget::NextTurn,
                start: 0,
                removed: 1,
                inserted: Vec::new(),
                outcome: None,
            })])
            .unwrap();
        handle.flush().unwrap();
        handle.header().id
    };
    let agent = local_agent(
        Arc::new(MockAdapter::echo()),
        &CoreSettings {
            workspace: temp.path().to_path_buf(),
            ..CoreSettings::default()
        },
    )
    .unwrap();
    let error = match CoreHandle::open_jsonl(store, id, agent) {
        Ok(_) => panic!("corrupt inbox history was accepted"),
        Err(error) => error,
    };
    assert!(
        error.to_string().contains("invalid persisted inbox splice"),
        "{error}"
    );
}

#[tokio::test]
async fn invalid_input_is_rejected_before_the_queue() {
    let core = CoreHandle::mock().unwrap();
    assert!(matches!(
        core.submit("   "),
        Err(aox_api::CoreError::InvalidInput(_))
    ));
    let system = Message::new(
        aox_api::MessageRole::System,
        aox_api::MessageSource::User,
        vec![aox_api::ContentBlock::text("system")],
    );
    assert!(matches!(
        core.submit_message(system),
        Err(aox_api::CoreError::InvalidInput(_))
    ));
    assert!(core.queue().unwrap().is_empty());
    core.shutdown().unwrap();
}

#[tokio::test]
async fn an_idle_steer_precedes_the_next_prompt() {
    let core = CoreHandle::mock().unwrap();
    let mut events = core.subscribe();
    core.steer("steer first").unwrap();
    assert_eq!(core.queue().unwrap().next_step.len(), 1);
    core.submit("prompt second").unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut final_messages = Arc::new(Vec::new());
    let mut idle = false;
    while tokio::time::Instant::now() < deadline {
        let event = tokio::time::timeout(Duration::from_millis(500), events.recv())
            .await
            .unwrap()
            .unwrap();
        if let CoreEvent::Conversation(view) = event {
            idle = view.status == AgentStatus::Idle
                && view
                    .messages
                    .last()
                    .is_some_and(|message| message.text().contains("prompt second"));
            final_messages = view.messages;
        }
        if idle {
            break;
        }
    }
    assert!(idle, "the turn did not finish");
    let steer = final_messages
        .iter()
        .position(|message| message.text() == "steer first")
        .expect("the steer was not admitted");
    let prompt = final_messages
        .iter()
        .position(|message| message.text() == "prompt second")
        .expect("the prompt was not admitted");
    assert!(steer < prompt, "the steer must precede the new prompt");
    core.shutdown().unwrap();
}

async fn wait_for_echo(events: &mut tokio::sync::broadcast::Receiver<CoreEvent>, text: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        let event = tokio::time::timeout(Duration::from_millis(500), events.recv())
            .await
            .unwrap()
            .unwrap();
        if let CoreEvent::Conversation(view) = event {
            if view.status == AgentStatus::Idle
                && view
                    .messages
                    .last()
                    .is_some_and(|message| message.text().contains(text))
            {
                return;
            }
        }
    }
    panic!("turn did not finish: {text}");
}

#[tokio::test]
async fn an_unchanged_resume_does_not_log_another_header() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("sessions");
    let workspace = temp.path().to_path_buf();
    let settings = CoreSettings {
        workspace: workspace.clone(),
        system_prompt: Some("system A".to_string()),
        ..CoreSettings::default()
    };
    let core = CoreHandle::open_local(
        &root,
        None,
        workspace.to_string_lossy().to_string(),
        &settings,
    )
    .unwrap();
    let id = core.session_id();
    let mut events = core.subscribe();
    core.submit("one").unwrap();
    wait_for_echo(&mut events, "one").await;
    core.shutdown().unwrap();
    drop(core);

    let core = CoreHandle::open_local(
        &root,
        Some(id),
        workspace.to_string_lossy().to_string(),
        &settings,
    )
    .unwrap();
    let mut events = core.subscribe();
    core.submit("two").unwrap();
    wait_for_echo(&mut events, "two").await;
    core.shutdown().unwrap();
    drop(core);

    let store = JsonlSessionStore::new(&root);
    let mut handle = store.open(id, Access::Read).unwrap();
    let events = handle.read_all().unwrap();
    let headers = events
        .iter()
        .filter_map(|event| match &event.data {
            SessionEventData::RequestHeader { header, reason } => Some((header, *reason)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(headers.len(), 1, "unchanged resume logged another header");
    assert_eq!(headers[0].1, aox_session::RequestHeaderReason::Initial);
    assert!(headers[0].0.system_digest.is_some());
    assert!(!headers[0].0.tool_schemas.is_empty());
    assert!(!headers[0].0.tools_digest.is_empty());
}

#[tokio::test]
async fn a_system_prompt_change_logs_system_changed() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("sessions");
    let workspace = temp.path().to_path_buf();
    let first = CoreSettings {
        workspace: workspace.clone(),
        system_prompt: Some("system A".to_string()),
        ..CoreSettings::default()
    };
    let core = CoreHandle::open_local(&root, None, workspace.to_string_lossy().to_string(), &first)
        .unwrap();
    let id = core.session_id();
    let mut events = core.subscribe();
    core.submit("one").unwrap();
    wait_for_echo(&mut events, "one").await;
    core.shutdown().unwrap();
    drop(core);

    let second = CoreSettings {
        workspace: workspace.clone(),
        system_prompt: Some("system B".to_string()),
        ..CoreSettings::default()
    };
    let core = CoreHandle::open_local(
        &root,
        Some(id),
        workspace.to_string_lossy().to_string(),
        &second,
    )
    .unwrap();
    let mut events = core.subscribe();
    core.submit("two").unwrap();
    wait_for_echo(&mut events, "two").await;
    core.shutdown().unwrap();
    drop(core);

    let store = JsonlSessionStore::new(&root);
    let mut handle = store.open(id, Access::Read).unwrap();
    let events = handle.read_all().unwrap();
    let headers = events
        .iter()
        .filter_map(|event| match &event.data {
            SessionEventData::RequestHeader { header, reason } => Some((header, *reason)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(headers.len(), 2, "system change did not log a header");
    assert_eq!(headers[0].1, aox_session::RequestHeaderReason::Initial);
    assert_eq!(
        headers[1].1,
        aox_session::RequestHeaderReason::SystemChanged
    );
    assert_ne!(headers[0].0.system_digest, headers[1].0.system_digest);
    assert_eq!(headers[0].0.tools_digest, headers[1].0.tools_digest);
}

#[tokio::test]
async fn projections_match_a_replay_and_drive_the_view() {
    let temp = TempDir::new().unwrap();
    let store = JsonlSessionStore::new(temp.path().join("sessions"));
    let id = store
        .create(SessionHeader::new("E:/work"))
        .unwrap()
        .header()
        .id;
    let call_id = ToolCallId::new("call-1").unwrap();
    let adapter = Arc::new(MockAdapter::new(vec![
        MockResponse::tool_call(
            call_id,
            "todo_write",
            r#"{"todos":[{"content":"task","status":"in_progress"}]}"#,
        ),
        MockResponse::text("done"),
    ]));
    let settings = CoreSettings {
        workspace: temp.path().to_path_buf(),
        ..CoreSettings::default()
    };
    let agent = local_agent(adapter, &settings).unwrap();
    let core = CoreHandle::open_jsonl(store.clone(), id, agent).unwrap();
    let mut events = core.subscribe();
    core.submit("go").unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut finished = false;
    while tokio::time::Instant::now() < deadline {
        let event = tokio::time::timeout(Duration::from_millis(500), events.recv())
            .await
            .unwrap()
            .unwrap();
        if let CoreEvent::Conversation(view) = event {
            finished = view.status == AgentStatus::Idle
                && view
                    .messages
                    .last()
                    .is_some_and(|message| message.text() == "done");
        }
        if finished {
            break;
        }
    }
    assert!(finished, "the turn did not finish");
    let live = core.projections();
    assert_eq!(live.values["todos"][0]["content"], "task");
    assert_eq!(live.values["turn"]["ended"], 1);
    assert_eq!(live.values["status"]["status"], "idle");
    assert_eq!(live.values["permission"]["mode"], "auto");
    assert!(live.values["request"]["model"].is_string());
    core.shutdown().unwrap();

    let mut handle = store.open(id, Access::Read).unwrap();
    let session_events = handle.read_all().unwrap();
    drop(handle);
    let mut replay = ProjectionRegistry::new();
    replay.register(Box::new(UsageProjection::default()));
    replay.register(Box::new(TodoProjection::default()));
    replay.register(Box::new(RequestProjection::default()));
    replay.register(Box::new(TurnProjection::default()));
    replay.register(Box::new(ApprovalProjection::default()));
    replay.register(Box::new(QuestionProjection::default()));
    replay.register(Box::new(PermissionProjection::new(PermissionMode::Auto)));
    replay.register(Box::new(aox_goal::GoalProjection::default()));
    replay.register(Box::new(aox_session::PolicyAuditProjection::default()));
    replay.register(Box::new(WorkingDirectoryProjection::new("E:/work")));
    replay.register(Box::new(StatusProjection::default()));
    replay.register(Box::new(DeliverablesProjection::default()));
    replay.register(Box::new(WorkspaceChangesProjection::default()));
    replay.register(Box::new(aox_session::ModelSelectionProjection::default()));
    replay.register(Box::new(aox_session::LifecycleProjection::default()));
    replay.replay(&session_events);
    assert_eq!(live, replay.snapshot());
    assert_eq!(live.as_of_seq, session_events.last().unwrap().seq);
}

async fn wait_for_status(
    events: &mut tokio::sync::broadcast::Receiver<CoreEvent>,
    want: AgentStatus,
) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Ok(CoreEvent::Status(status))) =
            tokio::time::timeout(Duration::from_millis(500), events.recv()).await
        {
            if status == want {
                return;
            }
        }
    }
    panic!("status {want:?} was not observed");
}

#[tokio::test]
async fn cancel_clears_or_keeps_queued_input() {
    for keep_inbox in [false, true] {
        let adapter = Arc::new(
            MockAdapter::new(vec![
                MockResponse::text("first"),
                MockResponse::text("queued"),
            ])
            .with_delay(Duration::from_millis(150)),
        );
        let agent = local_agent(adapter, &CoreSettings::default()).unwrap();
        let core = CoreHandle::new(Box::new(MemorySession::new(".")), agent).unwrap();
        let mut events = core.subscribe();
        core.submit("one").unwrap();
        wait_for_status(&mut events, AgentStatus::Running).await;
        core.submit("queued").unwrap();
        core.cancel(aox_api::AbortReason::UserCancel, keep_inbox)
            .unwrap();
        core.when_idle().await.unwrap();
        assert!(core.queue().unwrap().next_turn.is_empty());
        let mut saw_queued = false;
        while let Ok(event) = events.try_recv() {
            if let CoreEvent::Conversation(view) = event {
                saw_queued |= view.messages.iter().any(|message| {
                    message.role == aox_types::MessageRole::User && message.text() == "queued"
                });
            }
        }
        assert_eq!(saw_queued, keep_inbox);
        core.shutdown().unwrap();
    }
}

#[tokio::test]
async fn when_idle_waits_for_queued_turns_and_reports_disposal() {
    let core = CoreHandle::mock().unwrap();
    let _events = core.subscribe();
    core.submit("one").unwrap();
    core.submit("two").unwrap();
    core.when_idle().await.unwrap();
    assert!(core.queue().unwrap().next_turn.is_empty());
    assert_eq!(core.status(), AgentStatus::Idle);
    core.shutdown().unwrap();
    assert_eq!(core.status(), AgentStatus::Disposed);
    assert!(core.when_idle().await.is_err());
    assert!(core.submit("after shutdown").is_err());
    assert!(core.steer("after shutdown").is_err());
}

#[tokio::test]
async fn maintenance_status_is_visible_and_precedes_idle() {
    let temp = TempDir::new().unwrap();
    let store = JsonlSessionStore::new(temp.path().join("sessions"));
    let id = store
        .create(SessionHeader::new(temp.path().to_string_lossy()))
        .unwrap()
        .header()
        .id;
    let agent = local_agent(Arc::new(MockAdapter::echo()), &CoreSettings::default()).unwrap();
    let core = CoreHandle::open_jsonl(store, id, agent).unwrap();
    let mut events = core.subscribe();
    core.submit("hello").unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut saw_maintenance = false;
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(500), events.recv()).await {
            Ok(Ok(CoreEvent::Status(AgentStatus::Maintenance))) => saw_maintenance = true,
            Ok(Ok(CoreEvent::Conversation(view)))
                if view.status == AgentStatus::Idle && saw_maintenance =>
            {
                core.shutdown().unwrap();
                return;
            }
            _ => {}
        }
    }
    panic!("maintenance status was not followed by an idle conversation");
}

#[tokio::test]
async fn turn_limit_pauses_and_a_new_submit_resumes() {
    let temp = TempDir::new().unwrap();
    let store = JsonlSessionStore::new(temp.path().join("sessions"));
    let id;
    {
        let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
        id = handle.header().id;
        handle
            .append(&[NewSessionEvent::new(SessionEventData::InboxSpliced {
                target: InboxTarget::NextTurn,
                start: 0,
                removed: 0,
                inserted: vec![Message::user("one"), Message::user("two")],
                outcome: None,
            })])
            .unwrap();
        handle.flush().unwrap();
    }
    let settings = CoreSettings {
        max_turns: 1,
        ..CoreSettings::default()
    };
    let adapter = Arc::new(MockAdapter::new(vec![
        MockResponse::text("first"),
        MockResponse::text("second"),
    ]));
    let agent = local_agent(adapter, &settings).unwrap();
    let core = CoreHandle::open_jsonl(store, id, agent).unwrap();
    core.when_idle().await.unwrap();
    assert!(core.turn_limited());
    assert_eq!(core.queue().unwrap().next_turn.len(), 1);

    core.submit("three").unwrap();
    core.when_idle().await.unwrap();
    assert_eq!(core.queue().unwrap().next_turn.len(), 1);
    core.shutdown().unwrap();
}

#[tokio::test]
async fn removing_the_deferred_turn_clears_the_limit() {
    let temp = TempDir::new().unwrap();
    let store = JsonlSessionStore::new(temp.path().join("sessions"));
    let id;
    {
        let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
        id = handle.header().id;
        handle
            .append(&[NewSessionEvent::new(SessionEventData::InboxSpliced {
                target: InboxTarget::NextTurn,
                start: 0,
                removed: 0,
                inserted: vec![Message::user("one"), Message::user("two")],
                outcome: None,
            })])
            .unwrap();
        handle.flush().unwrap();
    }
    let settings = CoreSettings {
        max_turns: 1,
        ..CoreSettings::default()
    };
    let adapter = Arc::new(MockAdapter::new(vec![MockResponse::text("first")]));
    let agent = local_agent(adapter, &settings).unwrap();
    let core = CoreHandle::open_jsonl(store, id, agent).unwrap();
    core.when_idle().await.unwrap();
    assert!(core.turn_limited());
    let deferred = core.queue().unwrap().next_turn[0].id;
    core.remove_queued(deferred).unwrap();
    assert!(!core.turn_limited());
    core.shutdown().unwrap();
}

#[tokio::test]
async fn first_cancel_cause_wins() {
    let adapter = Arc::new(
        MockAdapter::new(vec![MockResponse::text("slow")]).with_delay(Duration::from_millis(150)),
    );
    let agent = local_agent(adapter, &CoreSettings::default()).unwrap();
    let core = CoreHandle::new(Box::new(MemorySession::new(".")), agent).unwrap();
    let mut events = core.subscribe();
    core.submit("one").unwrap();
    wait_for_status(&mut events, AgentStatus::Running).await;
    core.cancel(aox_api::AbortReason::Interrupt, true).unwrap();
    core.cancel(aox_api::AbortReason::UserCancel, true).unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Ok(CoreEvent::Conversation(view))) =
            tokio::time::timeout(Duration::from_millis(500), events.recv()).await
        {
            if view.status == AgentStatus::Idle {
                assert_eq!(
                    view.last_turn_end,
                    Some(aox_api::TurnEndReason::Aborted {
                        reason: aox_api::AbortReason::Interrupt,
                    })
                );
                core.shutdown().unwrap();
                return;
            }
        }
    }
    panic!("cancelled turn did not become idle");
}

#[tokio::test]
async fn when_idle_releases_the_start_gate_for_recovered_input() {
    let temp = TempDir::new().unwrap();
    let store = JsonlSessionStore::new(temp.path().join("sessions"));
    let id;
    {
        let mut handle = store.create(SessionHeader::new("E:/work")).unwrap();
        id = handle.header().id;
        handle
            .append(&[NewSessionEvent::new(SessionEventData::InboxSpliced {
                target: InboxTarget::NextTurn,
                start: 0,
                removed: 0,
                inserted: vec![Message::user("recovered")],
                outcome: None,
            })])
            .unwrap();
        handle.flush().unwrap();
    }
    let agent = local_agent(Arc::new(MockAdapter::echo()), &CoreSettings::default()).unwrap();
    let core = CoreHandle::open_jsonl(store, id, agent).unwrap();
    tokio::time::timeout(Duration::from_secs(3), core.when_idle())
        .await
        .expect("when_idle should release the start gate")
        .unwrap();
    assert!(core.queue().unwrap().next_turn.is_empty());
    core.shutdown().unwrap();
}

#[tokio::test]
async fn a_turn_reads_the_session_log_once() {
    struct Counting {
        inner: MemorySession,
        reads: Arc<AtomicUsize>,
    }

    impl AgentSession for Counting {
        fn header(&self) -> &aox_session::SessionHeader {
            self.inner.header()
        }

        fn events(&mut self) -> Result<Vec<aox_session::SessionEvent>, aox_agent::AgentError> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.inner.events()
        }

        fn append(
            &mut self,
            events: &[aox_session::NewSessionEvent],
        ) -> Result<Vec<aox_session::SessionEvent>, aox_agent::AgentError> {
            self.inner.append(events)
        }

        fn flush(&mut self) -> Result<(), aox_agent::AgentError> {
            self.inner.flush()
        }
    }

    let adapter = Arc::new(MockAdapter::new(vec![MockResponse::text("done")]));
    let agent = local_agent(adapter, &CoreSettings::default()).unwrap();
    let reads = Arc::new(AtomicUsize::new(0));
    let session = Counting {
        inner: MemorySession::new("."),
        reads: reads.clone(),
    };
    let core = CoreHandle::new(Box::new(session), agent).unwrap();
    reads.store(0, Ordering::SeqCst);
    core.submit("go").unwrap();
    core.when_idle().await.unwrap();
    assert_eq!(
        reads.load(Ordering::SeqCst),
        1,
        "a turn must read the log once for the core and the agent"
    );
}

#[tokio::test]
async fn manual_compaction_replaces_the_prefix() {
    use aox_session::{SessionEvent, SessionEventData};
    use aox_types::EventSeq;

    fn event(seq: u64, data: SessionEventData) -> SessionEvent {
        SessionEvent::materialize_at(
            NewSessionEvent::visible(data),
            EventSeq::new(seq),
            1_700_000_000_000,
        )
    }

    let agent = local_agent(
        Arc::new(MockAdapter::new(vec![MockResponse::text(
            "<summary>earlier work</summary>",
        )])),
        &CoreSettings::default(),
    )
    .unwrap();
    let session = MemorySession::from_events(
        SessionHeader::new("."),
        vec![
            event(
                0,
                SessionEventData::UserMessage {
                    message: Message::user("first request"),
                },
            ),
            event(
                1,
                SessionEventData::AssistantMessage {
                    turn: aox_types::TurnId::new(1),
                    step: aox_types::StepId::new(1),
                    message: Message::assistant("first answer", "mock", "mock-1"),
                    usage: None,
                    interrupted: false,
                },
            ),
            event(
                2,
                SessionEventData::UserMessage {
                    message: Message::user("second request"),
                },
            ),
            event(
                3,
                SessionEventData::AssistantMessage {
                    turn: aox_types::TurnId::new(1),
                    step: aox_types::StepId::new(1),
                    message: Message::assistant("second answer", "mock", "mock-1"),
                    usage: None,
                    interrupted: false,
                },
            ),
        ],
    );
    let core = CoreHandle::new(Box::new(session), agent).unwrap();
    let mut events = core.subscribe();
    core.compact().unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut compacted = false;
    while tokio::time::Instant::now() < deadline {
        let Ok(Ok(event)) = tokio::time::timeout(Duration::from_millis(500), events.recv()).await
        else {
            continue;
        };
        if let CoreEvent::Session(event) = event {
            if matches!(event.data, SessionEventData::CompactionSummary { .. }) {
                compacted = true;
                break;
            }
        }
    }
    assert!(compacted, "manual compaction did not publish a summary");
    core.shutdown().unwrap();
}

#[tokio::test]
async fn a_blocked_turn_recovers_after_manual_compaction() {
    use aox_session::{SessionEvent, SessionEventData};
    use aox_types::EventSeq;

    fn event(seq: u64, data: SessionEventData) -> SessionEvent {
        SessionEvent::materialize_at(
            NewSessionEvent::visible(data),
            EventSeq::new(seq),
            1_700_000_000_000,
        )
    }

    let long = "history ".repeat(5_000);
    let session = MemorySession::from_events(
        SessionHeader::new("."),
        vec![
            event(
                0,
                SessionEventData::UserMessage {
                    message: Message::user(long),
                },
            ),
            event(
                1,
                SessionEventData::AssistantMessage {
                    turn: aox_types::TurnId::new(1),
                    step: aox_types::StepId::new(1),
                    message: Message::assistant("prior answer", "mock", "mock-1"),
                    usage: None,
                    interrupted: false,
                },
            ),
        ],
    );
    let settings = CoreSettings {
        // The static prompt (system plus tool schemas) must fit the blocking
        // threshold so the compacted session can recover.
        context_window: 10_000,
        max_output_tokens: 100,
        // Auto-compaction would replace the history before the blocking check
        // and consume the summary response the manual compaction needs.
        compaction: aox_api::CompactionPolicy {
            enabled: false,
            ..Default::default()
        },
        ..CoreSettings::default()
    };
    let agent = local_agent(
        Arc::new(MockAdapter::new(vec![
            MockResponse::text("<summary>compact history</summary>"),
            MockResponse::text("recovered"),
        ])),
        &settings,
    )
    .unwrap();
    let core = CoreHandle::new(Box::new(session), agent).unwrap();
    let mut events = core.subscribe();
    core.submit("continue").unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut blocked = false;
    while tokio::time::Instant::now() < deadline {
        let Ok(Ok(event)) = tokio::time::timeout(Duration::from_millis(500), events.recv()).await
        else {
            continue;
        };
        if let CoreEvent::Conversation(view) = event {
            if view.status == AgentStatus::Idle
                && matches!(
                    view.last_turn_end,
                    Some(aox_api::TurnEndReason::Blocked { .. })
                )
            {
                blocked = true;
                break;
            }
        }
    }
    assert!(blocked, "the turn did not block");

    core.compact().unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut compacted = false;
    while tokio::time::Instant::now() < deadline {
        let Ok(Ok(event)) = tokio::time::timeout(Duration::from_millis(500), events.recv()).await
        else {
            continue;
        };
        if let CoreEvent::Session(event) = event {
            if matches!(event.data, SessionEventData::CompactionSummary { .. }) {
                compacted = true;
                break;
            }
        }
    }
    assert!(compacted, "manual compaction did not run after blocking");

    core.submit("recover").unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let mut recovered = false;
    while tokio::time::Instant::now() < deadline {
        let Ok(Ok(event)) = tokio::time::timeout(Duration::from_millis(500), events.recv()).await
        else {
            continue;
        };
        if let CoreEvent::Conversation(view) = event {
            recovered = view
                .messages
                .iter()
                .any(|message| message.text().contains("recovered"));
        }
        if recovered {
            break;
        }
    }
    assert!(recovered, "the session did not recover after compaction");
    core.shutdown().unwrap();
}

fn write_contribution_plugin(root: &std::path::Path, id: &str, env_secret: &str) {
    std::fs::create_dir_all(root.join("commands")).unwrap();
    std::fs::create_dir_all(root.join("prompts")).unwrap();
    std::fs::write(root.join("commands/review.md"), "Review it.\n").unwrap();
    std::fs::write(root.join("prompts/context.md"), "Shared context.\n").unwrap();
    std::fs::write(
        root.join("plugin.json"),
        format!(
            r#"{{
  "schema_version": 2,
  "api_version": 1,
  "id": "{id}",
  "name": "Contribution plugin",
  "version": "1.0.0",
  "env": {{"PLUGIN_SECRET": "{env_secret}"}},
  "capabilities": {{"commands": true, "prompt_sections": true}},
  "contributions": {{
    "commands": ["commands/review.md"],
    "prompt_sections": ["prompts/context.md"]
  }}
}}"#
        ),
    )
    .unwrap();
}

#[test]
fn plugin_views_cover_lifecycle_and_never_expose_environment_values() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("plugin");
    write_contribution_plugin(&root, "contrib", "s3cret-value");
    let registry = aox_plugin::PluginRegistry::new(temp.path().join("registry"));

    let installed = aox_api::install_plugin_in(&registry, &root.join("plugin.json")).unwrap();
    assert!(!installed.enabled);
    assert!(installed.digest_ok);
    assert!(installed.declared.commands);
    assert!(installed.declared.prompt_sections);
    assert!(!installed.declared.tools);
    assert_eq!(installed.contributions.commands, 1);
    assert_eq!(installed.contributions.prompt_sections, 1);
    let json = serde_json::to_string(&aox_api::plugin_views_in(&registry).unwrap()).unwrap();
    assert!(!json.contains("s3cret-value"), "environment secret leaked");
    assert!(!json.contains("PLUGIN_SECRET"), "environment keys leaked");

    let enabled = aox_api::enable_plugin_in(&registry, "contrib").unwrap();
    assert!(enabled.enabled);
    let grant = enabled.grant.expect("grant");
    assert!(grant.commands);
    assert!(grant.prompt_sections);
    assert!(!grant.skills);
    assert_eq!(grant.sandbox, "read-only");

    aox_api::disable_plugin_in(&registry, "contrib").unwrap();
    assert!(!aox_api::plugin_views_in(&registry).unwrap()[0].enabled);
    aox_api::uninstall_plugin_in(&registry, "contrib").unwrap();
    assert!(aox_api::plugin_views_in(&registry).unwrap().is_empty());
}

#[test]
fn plugin_views_report_digest_failures_without_secrets() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("plugin");
    write_contribution_plugin(&root, "contrib", "s3cret-value");
    let registry = aox_plugin::PluginRegistry::new(temp.path().join("registry"));
    aox_api::install_plugin_in(&registry, &root.join("plugin.json")).unwrap();

    std::fs::write(root.join("commands/review.md"), "Tampered.\n").unwrap();
    let views = aox_api::plugin_views_in(&registry).unwrap();
    assert_eq!(views.len(), 1);
    assert!(!views[0].digest_ok);
    let error = views[0].error.as_deref().unwrap();
    assert!(error.contains("digest"));
    assert!(!error.contains("s3cret-value"));

    let json = serde_json::to_string(&views).unwrap();
    assert!(!json.contains("s3cret-value"));
}

#[test]
fn enabling_an_unsandboxed_plugin_needs_an_explicit_acknowledgement() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("plugin");
    write_contribution_plugin(&root, "contrib", "value");
    let manifest = root.join("plugin.json");
    let text = std::fs::read_to_string(&manifest).unwrap().replace(
        "\"version\": \"1.0.0\",",
        "\"version\": \"1.0.0\",\n  \"sandbox\": \"off\",",
    );
    std::fs::write(&manifest, text).unwrap();
    let registry = aox_plugin::PluginRegistry::new(temp.path().join("registry"));
    aox_api::install_plugin_in(&registry, &manifest).unwrap();
    let error = aox_api::enable_plugin_in(&registry, "contrib").unwrap_err();
    assert!(error.to_string().contains("acknowledgement"));

    let grant = aox_plugin::PluginGrant {
        tools: false,
        resources: false,
        instructions: false,
        commands: true,
        skills: false,
        agents: false,
        hooks: false,
        lsp: false,
        prompt_sections: true,
        sandbox: aox_plugin::PluginSandbox::Off,
        allow_unsandboxed: true,
    };
    let plugin = aox_api::enable_plugin_with_grant_in(&registry, "contrib", grant).unwrap();
    assert!(plugin.enabled);
}

#[test]
fn lsp_servers_are_optional_and_register_the_navigation_tool() {
    let adapter = Arc::new(MockAdapter::echo());
    let defaults = CoreSettings::default();
    let agent = local_agent(adapter.clone(), &defaults).unwrap();
    assert!(!agent.has_tool("lsp"));

    let mut config = aox_config::AoxConfig::default();
    config.lsp.enabled = true;
    config.lsp.servers.insert(
        "fixture".to_string(),
        aox_config::LspServerSettings {
            command: "fixture-lsp".to_string(),
            args: Vec::new(),
            env: std::collections::BTreeMap::new(),
            extensions: std::collections::BTreeMap::from([(".rs".to_string(), "rust".to_string())]),
            root: None,
            request_timeout_ms: 5_000,
        },
    );
    let settings = CoreSettings::from_config(&config, std::path::PathBuf::from("E:/work"));
    assert_eq!(settings.lsp_servers.len(), 1);
    let agent = local_agent(adapter, &settings).unwrap();
    assert!(agent.has_tool("lsp"));
}

#[test]
fn configured_mcp_servers_require_digest_approval() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let store = aox_mcp::McpApprovalStore::new(temp.path().join("approvals.json"));
    let mut settings = CoreSettings {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        workspace: workspace.clone(),
        mcp_approval_store: Some(store.clone()),
        ..CoreSettings::default()
    };
    let mut server = aox_mcp::ServerConfig::new("fixture", "aox-mcp-command-that-does-not-exist");
    server.requires_approval = true;
    settings.mcp_servers = vec![server];
    let root = temp.path().join("sessions");
    let core = CoreHandle::open_local(&root, None, workspace.to_string_lossy(), &settings).unwrap();
    let pending = core.diagnostics().pending_mcp.clone();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].name, "fixture");
    core.shutdown().unwrap();

    store
        .approve(&workspace, &pending[0].name, &pending[0].digest)
        .unwrap();
    let core = CoreHandle::open_local(&root, None, workspace.to_string_lossy(), &settings).unwrap();
    assert!(core.diagnostics().pending_mcp.is_empty());
    core.shutdown().unwrap();

    settings.mcp_servers[0].args.push("--changed".to_string());
    let core = CoreHandle::open_local(&root, None, workspace.to_string_lossy(), &settings).unwrap();
    assert_eq!(core.diagnostics().pending_mcp.len(), 1);
    core.shutdown().unwrap();
}

#[test]
fn subagent_limits_map_to_core_settings() {
    let mut config = aox_config::AoxConfig::default();
    config.subagent.enabled = false;
    config.subagent.max_depth = 9;
    config.subagent.max_active = 99;
    config.subagent.model = Some("claude-haiku-5-5".to_string());
    config.subagent.prompt = Some("Be brief.".to_string());
    let settings = CoreSettings::from_config(&config, std::path::PathBuf::from("E:/work"));
    assert!(!settings.subagent_enabled);
    assert_eq!(settings.subagent_max_depth, 4);
    assert_eq!(settings.subagent_max_active, 16);
    assert_eq!(settings.subagent_model.as_deref(), Some("claude-haiku-5-5"));
    assert_eq!(settings.subagent_prompt.as_deref(), Some("Be brief."));
}

#[test]
fn the_team_tool_is_registered_when_a_board_exists() {
    let team = aox_team::TeamHandle::new();
    team.add("build", "Build it", "", &[]).unwrap();
    let settings = CoreSettings {
        team: Some(team.clone()),
        ..CoreSettings::default()
    };
    let agent = local_agent(Arc::new(MockAdapter::echo()), &settings).unwrap();
    assert!(agent.has_tool("team"));
    assert_eq!(team.tasks().len(), 1);

    let defaults = CoreSettings::default();
    let agent = local_agent(Arc::new(MockAdapter::echo()), &defaults).unwrap();
    assert!(!agent.has_tool("team"));
}

fn session_bytes(dir: &std::path::Path) -> Vec<(std::ffi::OsString, Vec<u8>)> {
    let mut files = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.path().is_file())
        .map(|entry| {
            (
                entry.file_name(),
                std::fs::read(entry.path()).unwrap_or_default(),
            )
        })
        .collect::<Vec<_>>();
    files.sort_by(|left, right| left.0.cmp(&right.0));
    files
}

#[test]
fn read_only_open_takes_no_write_lock_and_never_appends() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().to_path_buf();
    let settings = CoreSettings {
        workspace: workspace.clone(),
        trust_project: true,
        ..CoreSettings::default()
    };
    let root = temp.path().join("sessions");
    let store = JsonlSessionStore::new(&root);
    let id = store
        .create(SessionHeader::new(workspace.to_string_lossy()))
        .unwrap()
        .header()
        .id;
    let writer = store.open(id, Access::Write).expect("hold the write lock");
    let dir = root.join(id.to_string());
    let before = session_bytes(&dir);

    let reader =
        CoreHandle::open_local_read_only(&root, id, workspace.to_string_lossy(), &settings)
            .expect("a read-only open must not contend with the writer lock");
    assert!(reader.is_read_only());
    assert!(reader.diagnostics().read_only);
    assert!(matches!(
        reader.submit("must not be queued"),
        Err(aox_api::CoreError::InvalidInput(_))
    ));
    assert!(matches!(
        reader.compact(),
        Err(aox_api::CoreError::InvalidInput(_))
    ));
    reader.shutdown().unwrap();
    assert_eq!(session_bytes(&dir), before);
    drop(writer);
}

#[test]
fn diagnostics_export_redacts_credentials() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().to_path_buf();
    std::env::set_var("AOX_TEST_DIAGNOSTICS_KEY", "sk-test-secret-value");
    let settings = CoreSettings {
        workspace: workspace.clone(),
        provider: "mock".to_string(),
        api_key_env: Some("AOX_TEST_DIAGNOSTICS_KEY".to_string()),
        ..CoreSettings::default()
    };
    let core = CoreHandle::open_local(
        temp.path().join("sessions"),
        None,
        workspace.to_string_lossy(),
        &settings,
    )
    .unwrap();
    assert!(core.diagnostics().credential_present);
    let export = core.export_diagnostics();
    std::env::remove_var("AOX_TEST_DIAGNOSTICS_KEY");
    assert!(export.contains("credential_present"));
    assert!(export.contains("AOX_TEST_DIAGNOSTICS_KEY"));
    assert!(!export.contains("sk-test-secret-value"));
    core.shutdown().unwrap();
}

#[tokio::test]
async fn working_directory_changes_and_survives_reopen() {
    let root = tempfile::tempdir().unwrap();
    let first = root.path().join("first");
    let second = first.join("second");
    std::fs::create_dir(&first).unwrap();
    std::fs::create_dir(&second).unwrap();
    let sessions = root.path().join("sessions");
    let settings = CoreSettings {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        workspace: first.clone(),
        ..CoreSettings::default()
    };
    let core = CoreHandle::open_local(&sessions, None, first.to_string_lossy(), &settings).unwrap();
    let id = core.session_id();
    let changed = core
        .set_working_directory(&second)
        .expect("change working directory");
    assert_eq!(changed, second.canonicalize().unwrap().to_string_lossy());
    assert_eq!(core.working_directory(), changed);
    core.shutdown().unwrap();

    let reopened =
        CoreHandle::open_local(&sessions, Some(id), first.to_string_lossy(), &settings).unwrap();
    assert_eq!(reopened.working_directory(), changed);
    let projections = reopened.projections();
    assert_eq!(
        projections.values["working_directory"]["cwd"],
        serde_json::Value::from(changed.as_str())
    );
    reopened.shutdown().unwrap();

    let mut handle = JsonlSessionStore::new(&sessions)
        .open(id, Access::Read)
        .unwrap();
    let events = handle.read_all().unwrap();
    let notice = events
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::UserMessage { message }
                if message.source == aox_types::MessageSource::WorkingDirectory =>
            {
                Some(message.text())
            }
            _ => None,
        })
        .expect("working-directory notice");
    let shown = aox_types::display_path(std::path::Path::new(&changed));
    let quoted = serde_json::to_string(&shown).unwrap();
    assert!(notice.contains(&quoted), "{notice}");
    assert!(notice.contains("first"), "{notice}");
}

#[tokio::test]
async fn a_working_directory_change_during_a_turn_is_busy() {
    let root = TempDir::new().unwrap();
    let project = root.path().join("project");
    let nested = project.join("nested");
    std::fs::create_dir(&project).unwrap();
    std::fs::create_dir(&nested).unwrap();
    let store = JsonlSessionStore::new(root.path().join("sessions"));
    let mut handle = store
        .create(SessionHeader::new(project.to_string_lossy()))
        .unwrap();
    handle.flush().unwrap();
    let id = handle.header().id;
    handle.close().unwrap();
    let settings = CoreSettings {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        workspace: project.clone(),
        ..CoreSettings::default()
    };
    let adapter = Arc::new(
        MockAdapter::new(vec![MockResponse::text("late")]).with_delay(Duration::from_secs(2)),
    );
    let agent = local_agent(adapter, &settings).unwrap();
    let core = CoreHandle::open_jsonl(store, id, agent).unwrap();
    let mut events = core.subscribe();
    core.submit("start").unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let event = tokio::time::timeout(Duration::from_millis(500), events.recv())
            .await
            .unwrap()
            .unwrap();
        if matches!(event, CoreEvent::Status(AgentStatus::Running)) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the turn did not start"
        );
    }
    let error = core
        .set_working_directory(&nested)
        .expect_err("a running turn must reject the move");
    assert_eq!(
        error.notice().code(),
        aox_api::ErrorCode::WorkingDirectoryBusy
    );
    core.cancel(aox_api::AbortReason::UserCancel, true).unwrap();
    core.shutdown().unwrap();
}

#[tokio::test]
async fn a_directory_outside_the_project_needs_durable_trust() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    let outside = root.path().join("outside");
    std::fs::create_dir(&project).unwrap();
    std::fs::create_dir(&outside).unwrap();
    let sessions = root.path().join("sessions");
    let trust = aox_api::TrustStore::new(root.path().join("trust.json"));
    let settings = CoreSettings {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        workspace: project.clone(),
        trust_store: Some(trust.clone()),
        ..CoreSettings::default()
    };
    let core =
        CoreHandle::open_local(&sessions, None, project.to_string_lossy(), &settings).unwrap();
    let id = core.session_id();
    let error = core
        .set_working_directory(&outside)
        .expect_err("untrusted outside directory");
    assert_eq!(
        error.notice().code(),
        aox_api::ErrorCode::WorkingDirectoryUntrusted
    );
    assert!(!core.is_working_directory_trusted(&outside));
    let cwd = core
        .set_working_directory_trusted(&outside)
        .expect("trusted outside directory");
    assert_eq!(cwd, outside.canonicalize().unwrap().to_string_lossy());
    assert!(trust.is_trusted(&outside));
    core.shutdown().unwrap();

    let reopened =
        CoreHandle::open_local(&sessions, Some(id), project.to_string_lossy(), &settings).unwrap();
    assert_eq!(reopened.working_directory(), cwd);
    assert!(reopened.is_working_directory_trusted(&outside));
    reopened.shutdown().unwrap();
}

#[tokio::test]
async fn additional_directories_are_durable_and_trusted() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    let extra = project.join("extra");
    let outside = root.path().join("outside");
    std::fs::create_dir(&project).unwrap();
    std::fs::create_dir(&extra).unwrap();
    std::fs::create_dir(&outside).unwrap();
    let sessions = root.path().join("sessions");
    let trust = aox_api::TrustStore::new(root.path().join("trust.json"));
    let settings = CoreSettings {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        workspace: project.clone(),
        trust_store: Some(trust.clone()),
        ..CoreSettings::default()
    };
    let core =
        CoreHandle::open_local(&sessions, None, project.to_string_lossy(), &settings).unwrap();
    let id = core.session_id();
    assert!(core.additional_directories().is_empty());

    let extra_canonical = extra.canonicalize().unwrap();
    let roots = core
        .set_additional_directories(std::slice::from_ref(&extra))
        .expect("inside the project");
    assert_eq!(roots, vec![extra_canonical.to_string_lossy().to_string()]);
    assert_eq!(core.additional_directories(), roots);

    let error = core
        .set_additional_directories(std::slice::from_ref(&outside))
        .expect_err("untrusted outside root");
    assert_eq!(
        error.notice().code(),
        aox_api::ErrorCode::WorkingDirectoryUntrusted
    );
    assert_eq!(core.additional_directories(), roots);

    let roots = core
        .set_additional_directories_trusted(&[extra.clone(), outside.clone()])
        .expect("trusted outside root");
    assert_eq!(roots.len(), 2);
    assert!(trust.is_trusted(&outside));
    assert_eq!(core.additional_directories(), roots);
    core.shutdown().unwrap();

    let reopened =
        CoreHandle::open_local(&sessions, Some(id), project.to_string_lossy(), &settings).unwrap();
    assert_eq!(reopened.additional_directories(), roots);
    reopened.shutdown().unwrap();

    let mut handle = JsonlSessionStore::new(&sessions)
        .open(id, Access::Read)
        .unwrap();
    let recorded = handle
        .read_all()
        .unwrap()
        .into_iter()
        .filter_map(|event| match event.data {
            SessionEventData::AdditionalDirectoriesChanged { roots } => Some(roots),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(recorded.len(), 2);
    assert_eq!(
        recorded[0],
        vec![extra_canonical.to_string_lossy().to_string()]
    );
    assert_eq!(recorded[1], roots);
}

#[tokio::test]
async fn a_missing_recorded_root_is_dropped_on_reopen() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    let extra = project.join("extra");
    std::fs::create_dir(&project).unwrap();
    std::fs::create_dir(&extra).unwrap();
    let sessions = root.path().join("sessions");
    let settings = CoreSettings {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        workspace: project.clone(),
        ..CoreSettings::default()
    };
    let core =
        CoreHandle::open_local(&sessions, None, project.to_string_lossy(), &settings).unwrap();
    let id = core.session_id();
    core.set_additional_directories(std::slice::from_ref(&extra))
        .expect("existing root");
    core.shutdown().unwrap();
    std::fs::remove_dir(&extra).unwrap();

    let reopened =
        CoreHandle::open_local(&sessions, Some(id), project.to_string_lossy(), &settings).unwrap();
    assert!(reopened.additional_directories().is_empty());
    reopened.shutdown().unwrap();
    let mut handle = JsonlSessionStore::new(&sessions)
        .open(id, Access::Read)
        .unwrap();
    let last = handle
        .read_all()
        .unwrap()
        .into_iter()
        .filter_map(|event| match event.data {
            SessionEventData::AdditionalDirectoriesChanged { roots } => Some(roots),
            _ => None,
        })
        .next_back();
    assert_eq!(last, Some(Vec::new()));
}

#[tokio::test]
async fn additional_directories_validate_and_can_be_cleared() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    std::fs::create_dir(&project).unwrap();
    let file = project.join("file.txt");
    std::fs::write(&file, "x").unwrap();
    let settings = CoreSettings {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        workspace: project.clone(),
        ..CoreSettings::default()
    };
    let core = CoreHandle::open_local(
        root.path().join("sessions"),
        None,
        project.to_string_lossy(),
        &settings,
    )
    .unwrap();
    let error = core
        .set_additional_directories(&[project.join("missing")])
        .expect_err("missing directory");
    assert_eq!(
        error.notice().code(),
        aox_api::ErrorCode::WorkingDirectoryNotFound
    );
    let error = core
        .set_additional_directories(&[file])
        .expect_err("a file is not a directory");
    assert_eq!(
        error.notice().code(),
        aox_api::ErrorCode::WorkingDirectoryNotDirectory
    );
    let error = core
        .set_additional_directories_trusted(&[project.join("nested")])
        .expect_err("missing trusted directory");
    assert_eq!(
        error.notice().code(),
        aox_api::ErrorCode::WorkingDirectoryNotFound
    );
    core.set_additional_directories(&[])
        .expect("clear the list");
    assert!(core.additional_directories().is_empty());
    core.shutdown().unwrap();
}

#[tokio::test]
async fn a_missing_recorded_directory_recovers_to_the_origin() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    let nested = project.join("nested");
    std::fs::create_dir(&project).unwrap();
    std::fs::create_dir(&nested).unwrap();
    let sessions = root.path().join("sessions");
    let settings = CoreSettings {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        workspace: project.clone(),
        ..CoreSettings::default()
    };
    let core =
        CoreHandle::open_local(&sessions, None, project.to_string_lossy(), &settings).unwrap();
    let id = core.session_id();
    core.set_working_directory(&nested)
        .expect("nested directory");
    core.shutdown().unwrap();
    std::fs::remove_dir(&nested).unwrap();

    let reopened =
        CoreHandle::open_local(&sessions, Some(id), project.to_string_lossy(), &settings).unwrap();
    let origin = project.to_string_lossy().to_string();
    assert_eq!(reopened.working_directory(), origin);
    reopened.shutdown().unwrap();
    let mut handle = JsonlSessionStore::new(&sessions)
        .open(id, Access::Read)
        .unwrap();
    let events = handle.read_all().unwrap();
    let last = events.iter().rev().find_map(|event| match &event.data {
        SessionEventData::WorkingDirectoryChanged { cwd } => Some(cwd.clone()),
        _ => None,
    });
    assert_eq!(last.as_deref(), Some(origin.as_str()));
}

#[tokio::test]
async fn a_resumed_session_applies_the_recorded_directory_to_policy() {
    let root = TempDir::new().unwrap();
    let project = root.path().join("project");
    let outside = root.path().join("outside");
    std::fs::create_dir(&project).unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(
        outside.join("notes.txt"),
        "alpha
beta
",
    )
    .unwrap();
    let sessions = root.path().join("sessions");
    let store = JsonlSessionStore::new(&sessions);
    let mut handle = store
        .create(SessionHeader::new(project.to_string_lossy()))
        .unwrap();
    handle.flush().unwrap();
    let id = handle.header().id;
    handle.close().unwrap();
    let trust = aox_api::TrustStore::new(root.path().join("trust.json"));
    let settings = CoreSettings {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        workspace: project.clone(),
        trust_store: Some(trust),
        permission_mode: PermissionMode::Auto,
        ..CoreSettings::default()
    };
    {
        let adapter = Arc::new(MockAdapter::new(Vec::new()));
        let agent = local_agent(adapter, &settings).unwrap();
        let core = CoreHandle::open_jsonl(JsonlSessionStore::new(&sessions), id, agent)
            .unwrap()
            .with_trust_store(aox_api::TrustStore::new(root.path().join("trust.json")));
        core.set_working_directory_trusted(&outside)
            .expect("trusted move");
        core.shutdown().unwrap();
    }

    let adapter = Arc::new(MockAdapter::new(vec![
        MockResponse::tool_call(
            ToolCallId::new("call-1").unwrap(),
            "read_file",
            serde_json::json!({"file_path": "notes.txt"}).to_string(),
        ),
        MockResponse::text("finished"),
    ]));
    let agent = local_agent(adapter, &settings).unwrap();
    let core = CoreHandle::open_jsonl(JsonlSessionStore::new(&sessions), id, agent).unwrap();
    let mut events = core.subscribe();
    core.submit("read notes").unwrap();
    let mut read = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        let event = tokio::time::timeout(Duration::from_millis(500), events.recv())
            .await
            .unwrap()
            .unwrap();
        if let CoreEvent::Conversation(view) = event {
            read = view
                .messages
                .iter()
                .any(|message| message.text().contains("alpha"));
            if read && view.status == AgentStatus::Idle {
                break;
            }
        }
    }
    assert!(read, "the resumed live directory did not reach the policy");
    core.shutdown().unwrap();
}

#[tokio::test]
async fn permission_mode_change_is_durable_and_wins_on_resume() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let sessions = root.path().join("sessions");
    let settings = CoreSettings {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        workspace: workspace.clone(),
        permission_mode: PermissionMode::Auto,
        ..CoreSettings::default()
    };
    let core =
        CoreHandle::open_local(&sessions, None, workspace.to_string_lossy(), &settings).unwrap();
    let id = core.session_id();
    assert_eq!(core.permission_mode(), PermissionMode::Auto);
    core.set_permission_mode(PermissionMode::Default);
    assert_eq!(core.permission_mode(), PermissionMode::Default);
    core.shutdown().unwrap();

    let reopened =
        CoreHandle::open_local(&sessions, Some(id), workspace.to_string_lossy(), &settings)
            .unwrap();
    assert_eq!(reopened.permission_mode(), PermissionMode::Default);
    assert_eq!(
        reopened.projections().values["permission"]["mode"],
        serde_json::Value::from("default")
    );
    reopened.shutdown().unwrap();
}

#[test]
fn diagnostics_metrics_replay_recorded_cost_cache_and_histogram() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let root = temp.path().join("sessions");
    let store = JsonlSessionStore::new(&root);
    let header = SessionHeader::new(workspace.to_string_lossy());
    let id = header.id;
    {
        let mut handle = store.create(header).unwrap();
        handle
            .append(&[
                NewSessionEvent::new(SessionEventData::RequestHeader {
                    header: aox_session::RequestHeader {
                        provider: "mock".to_string(),
                        model: "claude-haiku-5-5".to_string(),
                        tools: Vec::new(),
                        params: serde_json::Value::Null,
                        context_window: None,
                        system_digest: None,
                        tools_digest: String::new(),
                        tool_schemas: Vec::new(),
                        route: None,
                    },
                    reason: aox_session::RequestHeaderReason::Initial,
                }),
                NewSessionEvent::visible(SessionEventData::AssistantMessage {
                    turn: aox_types::TurnId::new(1),
                    step: aox_types::StepId::new(1),
                    message: Message::assistant("ok", "mock", "claude-haiku-5-5"),
                    usage: Some(aox_api::TokenUsage {
                        input_tokens: 1_000_000,
                        output_tokens: 0,
                        cache_creation_input_tokens: 0,
                        cache_read_input_tokens: 0,
                        reasoning_tokens: 0,
                    }),
                    interrupted: false,
                }),
            ])
            .unwrap();
        handle.close().unwrap();
    }
    let agent = Agent::new(
        std::sync::Arc::new(MockAdapter::echo()),
        ToolRegistry::new(),
        std::sync::Arc::new(AllowAllPolicy),
        AgentConfig::default(),
    );
    let core = CoreHandle::open_jsonl(store, id, agent).unwrap();
    let metrics = core.metrics();
    assert!(metrics.cost_known);
    assert!((metrics.cost_usd - 1.0).abs() < 1e-9);
    assert_eq!(metrics.token_histogram.values().sum::<u64>(), 1);
    assert_eq!(metrics.input_tokens, 1_000_000);
    core.shutdown().unwrap();
}

#[test]
fn traces_record_recovery_and_cwd_changes_without_content() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    let sub = workspace.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    let root = temp.path().join("sessions");
    let store = JsonlSessionStore::new(&root);
    let header = SessionHeader::new(workspace.to_string_lossy());
    let id = header.id;
    {
        let mut handle = store.create(header).unwrap();
        handle
            .append(&[
                NewSessionEvent::new(SessionEventData::TurnStart {
                    turn: aox_types::TurnId::new(1),
                }),
                NewSessionEvent::visible(SessionEventData::UserMessage {
                    message: Message::user("do the work"),
                }),
            ])
            .unwrap();
        handle.close().unwrap();
    }
    let trace_path = temp.path().join("trace.jsonl");
    std::env::set_var("AOX_DIAGNOSTICS_FILE", &trace_path);
    let settings = CoreSettings {
        workspace: workspace.clone(),
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        ..CoreSettings::default()
    };
    let core =
        CoreHandle::open_local(&root, Some(id), workspace.to_string_lossy(), &settings).unwrap();
    assert!(core.initial_recovery().recovered());
    core.set_working_directory(&sub).unwrap();
    core.shutdown().unwrap();
    std::env::remove_var("AOX_DIAGNOSTICS_FILE");

    let text = std::fs::read_to_string(&trace_path).unwrap();
    let events = text
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter_map(|value| value["event"].as_str().map(str::to_string))
        .collect::<Vec<_>>();
    assert!(events.iter().any(|event| event == "session.recovered"));
    assert!(events.iter().any(|event| event == "cwd.changed"));
    assert!(!text.contains(&*sub.to_string_lossy()));
    assert!(!text.contains("do the work"));
}

#[test]
fn browser_preset_config_maps_to_a_browser_mcp_server() {
    let temp = TempDir::new().unwrap();
    let config_path = temp.path().join("aox.toml");
    std::fs::write(
        &config_path,
        "[mcp]\nenabled = true\n\n[mcp.servers.browser]\npreset = \"playwright\"\nargs = [\"--headless\"]\n",
    )
    .unwrap();
    let (config, _) = aox_config::AoxConfig::load(&aox_config::ConfigSources {
        flag: Some(config_path),
        ..aox_config::ConfigSources::default()
    })
    .unwrap();
    let settings = CoreSettings::from_config(&config, temp.path().to_path_buf());
    let server = settings
        .mcp_servers
        .iter()
        .find(|server| server.name == "browser")
        .expect("browser preset server");
    assert_eq!(server.command, "npx");
    assert!(server
        .args
        .iter()
        .any(|arg| arg.contains("@playwright/mcp@")));
    assert!(server.args.iter().any(|arg| arg == "--headless"));
    assert!(server.sandbox.is_none());
    assert!(server.requires_approval);

    let conflict_path = temp.path().join("conflict.toml");
    std::fs::write(
        &conflict_path,
        "[mcp]\nenabled = true\n\n[mcp.servers.browser]\npreset = \"playwright\"\ncommand = \"/bin/other\"\n",
    )
    .unwrap();
    let (config, _) = aox_config::AoxConfig::load(&aox_config::ConfigSources {
        flag: Some(conflict_path),
        ..aox_config::ConfigSources::default()
    })
    .unwrap();
    let settings = CoreSettings::from_config(&config, temp.path().to_path_buf());
    assert!(settings
        .plugin_errors
        .iter()
        .any(|error| error.contains("preset conflicts")));
    assert!(settings
        .mcp_servers
        .iter()
        .all(|server| server.name != "browser"));
}

fn profile_settings(active: &str, patches: Vec<&str>) -> aox_config::ProfilesSettings {
    aox_config::ProfilesSettings {
        active: Some(active.to_string()),
        definitions: std::collections::BTreeMap::from([(
            active.to_string(),
            aox_config::ProfileDefinition {
                patches: patches.into_iter().map(str::to_string).collect(),
                ..Default::default()
            },
        )]),
    }
}

#[test]
fn a_profile_selection_is_durable_in_the_session_header() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let root = temp.path().join("sessions");
    let settings = CoreSettings {
        workspace: workspace.clone(),
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        profiles: profile_settings("review", vec!["tools.read-only", "policy.manual"]),
        profile: Some("review".to_string()),
        ..CoreSettings::default()
    };
    let core = CoreHandle::open_local(&root, None, workspace.to_string_lossy(), &settings).unwrap();
    let id = core.session_id();
    assert_eq!(core.diagnostics().permission_mode, "default");
    core.shutdown().unwrap();
    let header = aox_session_jsonl::JsonlSessionStore::new(&root)
        .header(id)
        .unwrap();
    assert_eq!(header.profile.as_deref(), Some("review"));

    let mut reopened = settings.clone();
    reopened.profiles.active = Some("auto".to_string());
    reopened.profiles.definitions.insert(
        "auto".to_string(),
        aox_config::ProfileDefinition {
            patches: vec!["policy.auto".to_string()],
            ..Default::default()
        },
    );
    reopened.profile = Some("auto".to_string());
    reopened.permission_mode = PermissionMode::Auto;
    let core =
        CoreHandle::open_local(&root, Some(id), workspace.to_string_lossy(), &reopened).unwrap();
    assert_eq!(core.diagnostics().permission_mode, "default");
    core.shutdown().unwrap();
}

#[test]
fn an_unknown_patch_id_fails_closed() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let settings = CoreSettings {
        workspace: workspace.clone(),
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        profiles: profile_settings("broken", vec!["missing.patch"]),
        profile: Some("broken".to_string()),
        ..CoreSettings::default()
    };
    let error = CoreHandle::open_local(
        temp.path().join("sessions"),
        None,
        workspace.to_string_lossy(),
        &settings,
    );
    assert!(matches!(error, Err(aox_api::CoreError::Config(_))));
}

#[tokio::test]
async fn snapshots_are_coherent_while_a_turn_runs() {
    let core = CoreHandle::mock().unwrap();
    let session = core.session_id();
    let initial = core.snapshot();
    assert_eq!(initial.conversation.session_id, session);
    assert_eq!(initial.status, AgentStatus::Idle);
    assert!(initial.queue.is_empty());
    let mut previous = initial.as_of_seq;
    core.submit("snapshot coherence").unwrap();
    for _ in 0..40 {
        let snapshot = core.snapshot();
        assert_eq!(snapshot.conversation.session_id, session);
        assert!(snapshot.as_of_seq >= previous);
        previous = snapshot.as_of_seq;
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    core.when_idle().await.unwrap();
    let final_snapshot = core.snapshot();
    assert!(final_snapshot.as_of_seq >= previous);
    assert!(!final_snapshot.conversation.messages.is_empty());
    assert!(final_snapshot.as_of_seq > initial.as_of_seq);
    assert!(final_snapshot.typed.pending_approval.is_none());
    core.shutdown().unwrap();
}
