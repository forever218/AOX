use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_core::stream::BoxStream;

use aox_agent::{
    Agent, AgentConfig, AgentSession, MemorySession, PostCompactContext, SkillPathActivator,
    INVOKED_SKILLS_SOURCE,
};
use aox_hooks::{HookConfig, HookEvent};
use aox_llm::{
    BlockType, FinishReason, LlmAdapter, LlmError, MockAdapter, MockResponse, ModelRequest,
    StreamChunk,
};
use aox_policy::{
    ApprovalPolicy, ApprovalService, AutoAnswerer, DenyAllPolicy, PermissionRule,
    PermissionRuleSource, Policy, PolicyEngine, PolicyRequest, RuleSet,
};
use aox_prompt::{ContextRegistry, ToolHistoryProjection};
use aox_session::{
    try_derive_messages, NewSessionEvent, RequestHeaderReason, SessionEvent, SessionEventData,
    SessionHeader, SurfaceOp, SurfaceRow, TurnEndReason,
};
use aox_tools::{
    EchoTool, QuestionGate, Tool, ToolCapabilities, ToolContext, ToolError, ToolRegistry, ToolSpec,
};
use aox_types::{
    ApiErrorClass, ApprovalOutcome, ContentBlock, ErrorCode, EventSeq, Message, MessageRole,
    MessageSource, PermissionBehavior, PermissionDecision, PermissionMode, QuestionOutcome, StepId,
    TodoItem, TodoStatus, TokenUsage, ToolCallId, ToolResult, ToolSchema, TurnId, UserAnswer,
    UserAnswerBatch, UserQuestionRequest,
};
use serde_json::{json, Value};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

fn visible_event(seq: u64, data: SessionEventData) -> SessionEvent {
    SessionEvent::materialize_at(
        NewSessionEvent::visible(data),
        EventSeq::new(seq),
        1_700_000_000_000,
    )
}

fn plain_event(seq: u64, data: SessionEventData) -> SessionEvent {
    SessionEvent::materialize_at(
        NewSessionEvent::new(data),
        EventSeq::new(seq),
        1_700_000_000_000,
    )
}

fn session_with(events: Vec<SessionEvent>) -> MemorySession {
    MemorySession::from_events(SessionHeader::new("."), events)
}

fn prior_answer(model: &str, usage: TokenUsage) -> Vec<SessionEvent> {
    vec![
        plain_event(
            0,
            SessionEventData::TurnStart {
                turn: TurnId::new(1),
            },
        ),
        visible_event(
            1,
            SessionEventData::UserMessage {
                message: Message::user("hello"),
            },
        ),
        visible_event(
            2,
            SessionEventData::AssistantMessage {
                turn: TurnId::new(1),
                step: StepId::new(1),
                message: Message::new(
                    aox_types::MessageRole::Assistant,
                    MessageSource::Model {
                        provider: "mock".to_string(),
                        model: model.to_string(),
                    },
                    vec![ContentBlock::text("earlier answer")],
                ),
                usage: Some(usage),
                interrupted: false,
            },
        ),
        plain_event(
            3,
            SessionEventData::TurnEnd {
                turn: TurnId::new(1),
                reason: TurnEndReason::Completed,
            },
        ),
    ]
}

fn tool_call_chunks() -> Vec<StreamChunk> {
    vec![
        StreamChunk::BlockStart {
            index: 0,
            block_type: BlockType::ToolCall,
        },
        StreamChunk::ToolCallDelta {
            index: 0,
            id: Some(ToolCallId::new("call-1").unwrap()),
            name: Some("echo".to_string()),
            arguments_delta: r#"{"text":"hi"}"#.to_string(),
        },
        StreamChunk::Usage(TokenUsage::default()),
        StreamChunk::Finish {
            reason: FinishReason::ToolCalls,
            replay_state: None,
        },
    ]
}

fn text_and_tool_chunks() -> Vec<StreamChunk> {
    vec![
        StreamChunk::BlockStart {
            index: 0,
            block_type: BlockType::Text,
        },
        StreamChunk::TextDelta {
            index: 0,
            text: "partial".to_string(),
        },
        StreamChunk::BlockStart {
            index: 1,
            block_type: BlockType::ToolCall,
        },
        StreamChunk::ToolCallDelta {
            index: 1,
            id: Some(ToolCallId::new("call-1").unwrap()),
            name: Some("echo".to_string()),
            arguments_delta: r#"{"text":"hi"}"#.to_string(),
        },
        StreamChunk::Usage(TokenUsage::default()),
        StreamChunk::Finish {
            reason: FinishReason::ToolCalls,
            replay_state: None,
        },
    ]
}

fn cancel_on_attempt(cancel: &CancellationToken) -> aox_agent::EventObserver {
    let token = cancel.clone();
    Arc::new(move |event| {
        if matches!(
            &event.data,
            SessionEventData::AssistantAttempt { turn, step, .. }
                if *turn == TurnId::new(1) && *step == StepId::new(1)
        ) {
            token.cancel();
        }
    })
}

fn text_with_usage(text: &str, input_tokens: u64, output_tokens: u64) -> MockResponse {
    MockResponse::from_chunks(vec![
        StreamChunk::BlockStart {
            index: 0,
            block_type: BlockType::Text,
        },
        StreamChunk::TextDelta {
            index: 0,
            text: text.to_string(),
        },
        StreamChunk::Usage(TokenUsage {
            input_tokens,
            output_tokens,
            ..TokenUsage::default()
        }),
        StreamChunk::Finish {
            reason: FinishReason::Stop,
            replay_state: None,
        },
    ])
}

fn echo_agent(responses: Vec<MockResponse>) -> Agent {
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    Agent::new(
        Arc::new(MockAdapter::new(responses)),
        tools,
        Arc::new(aox_policy::AllowAllPolicy),
        AgentConfig::default(),
    )
}

struct TextOnlyAdapter(MockAdapter);

impl LlmAdapter for TextOnlyAdapter {
    fn name(&self) -> &str {
        "text-only"
    }

    fn supports_images(&self) -> bool {
        false
    }

    fn stream<'a>(
        &'a self,
        request: &'a ModelRequest,
        cancel: CancellationToken,
    ) -> BoxStream<'a, Result<StreamChunk, LlmError>> {
        self.0.stream(request, cancel)
    }
}

struct RecordingAdapter {
    inner: MockAdapter,
    requests: Arc<Mutex<Vec<ModelRequest>>>,
}

impl LlmAdapter for RecordingAdapter {
    fn name(&self) -> &str {
        "recording"
    }

    fn stream<'a>(
        &'a self,
        request: &'a ModelRequest,
        cancel: CancellationToken,
    ) -> BoxStream<'a, Result<StreamChunk, LlmError>> {
        self.requests
            .lock()
            .expect("request log poisoned")
            .push(request.clone());
        self.inner.stream(request, cancel)
    }
}

struct FixedContext;

impl aox_prompt::ContextProvider for FixedContext {
    fn name(&self) -> &str {
        "fixed"
    }

    fn order(&self) -> u32 {
        10
    }

    fn collect(&self, _input: &aox_prompt::ContextInput) -> Result<Option<String>, String> {
        Ok(Some("fixed runtime fact".to_string()))
    }
}

struct ProjectRules;

impl PostCompactContext for ProjectRules {
    fn messages(&self, _events: &[SessionEvent], _surface: &[SurfaceRow]) -> Vec<Message> {
        vec![Message::new(
            aox_types::MessageRole::User,
            MessageSource::Plugin {
                name: "aox.context.test-rules".to_string(),
            },
            vec![ContentBlock::text("Restored project rules")],
        )]
    }
}

fn is_context_snapshot(message: &Message) -> bool {
    matches!(
        &message.source,
        MessageSource::Plugin { name } if name == aox_agent::CONTEXT_SNAPSHOT_SOURCE
    )
}

fn conversation(messages: Vec<Message>) -> Vec<Message> {
    messages
        .into_iter()
        .filter(|message| !is_context_snapshot(message))
        .collect()
}

fn snapshot_messages(messages: &[Message]) -> Vec<&Message> {
    messages
        .iter()
        .filter(|message| is_context_snapshot(message))
        .collect()
}

#[tokio::test]
async fn a_text_only_provider_degrades_image_content() {
    let adapter = Arc::new(TextOnlyAdapter(MockAdapter::echo()));
    let agent = Agent::new(
        adapter.clone(),
        ToolRegistry::new(),
        Arc::new(aox_policy::AllowAllPolicy),
        AgentConfig::default(),
    );
    let mut session = MemorySession::new(".");
    let message = Message::new(
        aox_types::MessageRole::User,
        MessageSource::User,
        vec![
            ContentBlock::text("look"),
            ContentBlock::Image {
                source: "AA==".to_string(),
                media_type: "image/png".to_string(),
            },
        ],
    );
    let outcome = agent
        .run_turn(&mut session, message, CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    let requests = adapter.0.requests();
    assert_eq!(requests.len(), 1);
    assert!(requests[0]
        .messages
        .iter()
        .all(|message| message.content.iter().all(|block| !block.is_image())));
    assert!(requests[0]
        .messages
        .iter()
        .any(|message| message.content.iter().any(|block| block
            .as_text()
            .is_some_and(|text| text.contains("image omitted")))));
    assert!(session.events_snapshot().iter().any(|event| matches!(
        &event.data,
        SessionEventData::Custom { type_name, .. } if type_name == "content_limit"
    )));
}

#[tokio::test]
async fn catalog_limits_and_effort_follow_the_active_model() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let config = AgentConfig {
        model: "claude-sonnet-5-5".to_string(),
        max_output_tokens_explicit: false,
        context_window_explicit: false,
        ..AgentConfig::default()
    };
    let adapter = RecordingAdapter {
        inner: MockAdapter::echo(),
        requests: requests.clone(),
    };
    let agent = Agent::new(
        Arc::new(adapter),
        ToolRegistry::new(),
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let mut session = MemorySession::new(".");
    agent
        .run_turn(&mut session, "hi", CancellationToken::new(), None)
        .await
        .unwrap();
    let requests = requests.lock().unwrap();
    assert_eq!(requests[0].max_output_tokens, 16_000);
    assert_eq!(requests[0].reasoning_effort.as_deref(), Some("medium"));
    let context = session
        .events_snapshot()
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::RequestContext { context } => Some(context.clone()),
            _ => None,
        })
        .expect("request context");
    assert_eq!(context.context_window, Some(200_000));
    assert_eq!(context.max_output_tokens, Some(16_000));
}

#[tokio::test]
async fn an_explicit_output_limit_overrides_the_catalog() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let config = AgentConfig {
        model: "claude-sonnet-5-5".to_string(),
        max_output_tokens: 500,
        max_output_tokens_explicit: true,
        context_window_explicit: false,
        ..AgentConfig::default()
    };
    let agent = Agent::new(
        Arc::new(RecordingAdapter {
            inner: MockAdapter::echo(),
            requests: requests.clone(),
        }),
        ToolRegistry::new(),
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let mut session = MemorySession::new(".");
    agent
        .run_turn(&mut session, "hi", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(requests.lock().unwrap()[0].max_output_tokens, 500);
}

#[tokio::test]
async fn a_fallback_model_recalculates_limits_and_effort() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let config = AgentConfig {
        model: "claude-haiku-5-5".to_string(),
        fallback_model: Some("claude-opus-5-5".to_string()),
        max_output_tokens_explicit: false,
        context_window_explicit: false,
        max_retries: 0,
        ..AgentConfig::default()
    };
    let adapter = RecordingAdapter {
        inner: MockAdapter::new(vec![
            MockResponse::failure(
                LlmError::new(ApiErrorClass::Fallback, "model moved")
                    .with_code(ErrorCode::ModelNotFound),
            ),
            MockResponse::text("done"),
        ]),
        requests: requests.clone(),
    };
    let agent = Agent::new(
        Arc::new(adapter),
        ToolRegistry::new(),
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "hi", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].model, "claude-haiku-5-5");
    assert_eq!(requests[0].max_output_tokens, 8_192);
    assert_eq!(requests[0].reasoning_effort.as_deref(), Some("low"));
    assert_eq!(requests[1].model, "claude-opus-5-5");
    assert_eq!(requests[1].max_output_tokens, 32_000);
    assert_eq!(requests[1].reasoning_effort.as_deref(), Some("high"));
    let retry_header = session
        .events_snapshot()
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::RequestHeader {
                header,
                reason: aox_session::RequestHeaderReason::Retry,
            } => Some(header.clone()),
            _ => None,
        })
        .expect("fallback header");
    assert_eq!(retry_header.model, "claude-opus-5-5");
    assert_eq!(retry_header.params["max_output_tokens"], 32_000);
    assert_eq!(retry_header.params["reasoning_effort"], "high");
}

#[tokio::test]
async fn four_retries_make_five_attempts_with_provider_delays() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let mut responses = (0..4)
        .map(|_| MockResponse::failure(LlmError::retryable("busy").with_retry_after(0)))
        .collect::<Vec<_>>();
    responses.push(MockResponse::text("done"));
    let config = AgentConfig {
        max_retries: 4,
        ..AgentConfig::default()
    };
    let agent = Agent::new(
        Arc::new(RecordingAdapter {
            inner: MockAdapter::new(responses),
            requests: requests.clone(),
        }),
        ToolRegistry::new(),
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "hi", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    assert_eq!(requests.lock().unwrap().len(), 5);
    let retries = session
        .events_snapshot()
        .iter()
        .filter(|event| {
            matches!(
                &event.data,
                SessionEventData::Custom { type_name, .. } if type_name == "llm_retry"
            )
        })
        .count();
    assert_eq!(retries, 4);
}

#[tokio::test]
async fn an_exhausted_overload_uses_the_fallback() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let config = AgentConfig {
        model: "claude-haiku-5-5".to_string(),
        fallback_model: Some("claude-opus-5-5".to_string()),
        fallback_provider: Some("alt-provider".to_string()),
        max_output_tokens_explicit: false,
        context_window_explicit: false,
        max_retries: 0,
        ..AgentConfig::default()
    };
    let agent = Agent::new(
        Arc::new(RecordingAdapter {
            inner: MockAdapter::new(vec![
                MockResponse::failure(
                    LlmError::retryable("overloaded").with_code(ErrorCode::Overloaded),
                ),
                MockResponse::text("done"),
            ]),
            requests: requests.clone(),
        }),
        ToolRegistry::new(),
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "hi", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].provider, "mock");
    assert_eq!(requests[1].provider, "alt-provider");
    assert_eq!(requests[1].model, "claude-opus-5-5");
    let fallback = session
        .events_snapshot()
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::Custom { type_name, payload } if type_name == "model_fallback" => {
                Some(payload.clone())
            }
            _ => None,
        })
        .expect("fallback event");
    assert_eq!(fallback["from_provider"], "mock");
    assert_eq!(fallback["to_provider"], "alt-provider");
}

#[tokio::test]
async fn provider_replay_state_is_persisted() {
    let agent = echo_agent(vec![MockResponse::from_chunks(vec![
        StreamChunk::BlockStart {
            index: 0,
            block_type: BlockType::Text,
        },
        StreamChunk::TextDelta {
            index: 0,
            text: "hello".to_string(),
        },
        StreamChunk::Usage(TokenUsage::default()),
        StreamChunk::Finish {
            reason: FinishReason::Stop,
            replay_state: Some(json!({"responseId": "resp-1"})),
        },
    ])]);
    let mut session = MemorySession::new(".");
    agent
        .run_turn(&mut session, "hi", CancellationToken::new(), None)
        .await
        .unwrap();
    let state = session
        .events_snapshot()
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::AssistantReplayState { state, .. } => Some(state.clone()),
            _ => None,
        })
        .expect("replay state event");
    assert_eq!(state["responseId"], "resp-1");
}

fn hook_command(json: &str) -> String {
    if cfg!(windows) {
        format!("Write-Output '{json}'")
    } else {
        format!("printf '%s\n' '{json}'")
    }
}

fn hook(event: HookEvent, matcher: Option<&str>, command: &str) -> HookConfig {
    HookConfig {
        event,
        id: None,
        matcher: matcher.map(ToOwned::to_owned),
        command: command.to_string(),
        http: None,
        prompt: None,
        timeout_ms: 60_000,
    }
}

#[tokio::test]
async fn a_pre_tool_hook_can_deny_and_is_audited() {
    let call_id = ToolCallId::new("call-1").unwrap();
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let config = AgentConfig {
        hooks: vec![hook(
            HookEvent::PreToolUse,
            Some("echo"),
            &hook_command(r#"{"decision":"deny","reason":"blocked by hook"}"#),
        )],
        ..AgentConfig::default()
    };
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::tool_call(call_id, "echo", r#"{"text":"ok"}"#),
            MockResponse::text("done"),
        ])),
        tools,
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let mut session = MemorySession::new(".");
    agent
        .run_turn(&mut session, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    let events = session.events_snapshot();
    let result = events
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::ToolResult { result, .. } => Some(result),
            _ => None,
        })
        .expect("tool result");
    assert!(result.is_error);
    assert_eq!(
        result.error.as_ref().map(|error| error.code.as_str()),
        Some("POLICY_DENIED")
    );
    assert!(result.text_content().contains("blocked by hook"));
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::Custom { type_name, payload }
            if type_name == "hook_result"
                && payload["decision"] == "deny"
                && payload["event"] == "pre_tool_use"
    )));
}

#[tokio::test]
async fn a_hook_allow_cannot_override_a_policy_ask() {
    let call_id = ToolCallId::new("call-1").unwrap();
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let config = AgentConfig {
        hooks: vec![hook(
            HookEvent::PreToolUse,
            Some("echo"),
            &hook_command(r#"{"decision":"allow"}"#),
        )],
        ..AgentConfig::default()
    };
    let policy: Arc<dyn Policy> = Arc::new(PolicyEngine::new(
        PermissionMode::Default,
        RuleSet::default(),
        ".",
    ));
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::tool_call(call_id, "echo", r#"{"text":"ok"}"#),
            MockResponse::text("done"),
        ])),
        tools,
        policy,
        config,
    );
    let mut session = MemorySession::new(".");
    agent
        .run_turn(&mut session, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    let result = session
        .events_snapshot()
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::ToolResult { result, .. } => Some(result),
            _ => None,
        })
        .expect("tool result");
    assert!(result.is_error);
    assert_eq!(
        result.error.as_ref().map(|error| error.code.as_str()),
        Some("APPROVAL_UNAVAILABLE")
    );
}

#[tokio::test]
async fn a_hook_allow_cannot_override_a_policy_deny() {
    let call_id = ToolCallId::new("call-1").unwrap();
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let config = AgentConfig {
        hooks: vec![hook(
            HookEvent::PreToolUse,
            Some("echo"),
            &hook_command(r#"{"decision":"allow"}"#),
        )],
        ..AgentConfig::default()
    };
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::tool_call(call_id, "echo", r#"{"text":"ok"}"#),
            MockResponse::text("done"),
        ])),
        tools,
        Arc::new(DenyAllPolicy),
        config,
    );
    let mut session = MemorySession::new(".");
    agent
        .run_turn(&mut session, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    let events = session.events_snapshot();
    let result = events
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::ToolResult { result, .. } => Some(result),
            _ => None,
        })
        .expect("tool result");
    assert!(result.is_error);
    assert_eq!(
        result.error.as_ref().map(|error| error.code.as_str()),
        Some("POLICY_DENIED")
    );
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::Custom { type_name, payload }
            if type_name == "hook_result" && payload["decision"] == "allow"
    )));
}

#[tokio::test]
async fn a_hook_ask_forces_approval() {
    let call_id = ToolCallId::new("call-1").unwrap();
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let config = AgentConfig {
        hooks: vec![hook(
            HookEvent::PreToolUse,
            Some("echo"),
            &hook_command(r#"{"decision":"ask"}"#),
        )],
        ..AgentConfig::default()
    };
    let approval = Arc::new(ApprovalService::new(
        ApprovalPolicy::Ask,
        Some(Arc::new(AutoAnswerer::new(ApprovalOutcome::Rejected))),
    ));
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::tool_call(call_id, "echo", r#"{"text":"ok"}"#),
            MockResponse::text("done"),
        ])),
        tools,
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    )
    .with_approval(approval);
    let mut session = MemorySession::new(".");
    agent
        .run_turn(&mut session, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    let events = session.events_snapshot();
    let asked = events
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::ApprovalAsked { request } => Some(request.reason.clone()),
            _ => None,
        })
        .expect("approval asked");
    assert!(asked.contains("hook: approval required"), "{asked}");
    let result = events
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::ToolResult { result, .. } => Some(result),
            _ => None,
        })
        .expect("tool result");
    assert!(result.is_error);
}

#[tokio::test]
async fn a_post_tool_hook_observes_the_result() {
    let call_id = ToolCallId::new("call-1").unwrap();
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let config = AgentConfig {
        hooks: vec![hook(
            HookEvent::PostToolUse,
            Some("echo"),
            &hook_command(r#"{"decision":"allow"}"#),
        )],
        ..AgentConfig::default()
    };
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::tool_call(call_id, "echo", r#"{"text":"ok"}"#),
            MockResponse::text("done"),
        ])),
        tools,
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let mut session = MemorySession::new(".");
    agent
        .run_turn(&mut session, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    let events = session.events_snapshot();
    let result = events
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::ToolResult { result, .. } => Some(result),
            _ => None,
        })
        .expect("tool result");
    assert!(!result.is_error);
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::Custom { type_name, payload }
            if type_name == "hook_result"
                && payload["event"] == "post_tool_use"
                && payload["decision"] == "allow"
    )));
}

#[tokio::test]
async fn token_budget_continues_until_the_budget_is_spent() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let adapter = RecordingAdapter {
        inner: MockAdapter::new(vec![
            text_with_usage("first", 300, 450),
            text_with_usage("second", 300, 450),
            MockResponse::text("unused"),
        ]),
        requests: requests.clone(),
    };
    let agent = Agent::new(
        Arc::new(adapter),
        ToolRegistry::new(),
        Arc::new(aox_policy::AllowAllPolicy),
        AgentConfig {
            token_budget: Some(1_000),
            ..AgentConfig::default()
        },
    );
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "work", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    assert_eq!(
        requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len(),
        2
    );
    assert!(session.events_snapshot().iter().any(|event| matches!(
        &event.data,
        SessionEventData::Custom { type_name, .. } if type_name == "aox.budget"
    )));
}

#[tokio::test]
async fn request_headers_log_the_system_prompt_once() {
    let agent = echo_agent(vec![MockResponse::text("one"), MockResponse::text("two")]);
    let mut session = MemorySession::new(".");
    for prompt in ["first", "second"] {
        agent
            .run_turn(&mut session, prompt, CancellationToken::new(), None)
            .await
            .unwrap();
    }
    let events = session.events_snapshot();
    let systems = events
        .iter()
        .filter_map(|event| match &event.data {
            SessionEventData::Custom { type_name, payload } if type_name == "request_system" => {
                Some(payload)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(systems.len(), 1);
    let text = systems[0]["text"].as_str().expect("system text");
    assert!(!text.is_empty());
    assert_eq!(
        systems[0]["digest"].as_str(),
        Some(aox_tools::digest_bytes(text.as_bytes()).as_str())
    );
}

#[tokio::test]
async fn normal_turn_records_messages_and_turn_end() {
    let agent = echo_agent(vec![MockResponse::text("hello")]);
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "hi", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.turn, TurnId::new(1));
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    assert!(session.events_snapshot().iter().any(|event| matches!(
        &event.data,
        SessionEventData::RequestHeader { header, .. }
            if header.context_window == Some(200_000)
                && header.params["max_output_tokens"] == 8_192
    )));
    let messages = conversation(try_derive_messages(session.events_snapshot()).unwrap());
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[1].text(), "hello");
    assert_eq!(
        snapshot_messages(&try_derive_messages(session.events_snapshot()).unwrap()).len(),
        1
    );
}

#[tokio::test]
async fn tool_loop_executes_echo() {
    let call_id = ToolCallId::new("call-1").unwrap();
    let agent = echo_agent(vec![
        MockResponse::tool_call(call_id.clone(), "echo", r#"{"text":"tool output"}"#),
        MockResponse::text("done"),
    ]);
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "use tool", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    let events = session.events_snapshot();
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::ToolResult { result, .. }
            if result.call_id == call_id && !result.is_error
    )));
    let messages = conversation(try_derive_messages(events).unwrap());
    assert_eq!(messages.len(), 4);
    assert_eq!(messages.last().unwrap().text(), "done");
}

#[tokio::test]
async fn approval_is_audited_and_allowed_once_runs_tool() {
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
    let approval = Arc::new(ApprovalService::new(
        ApprovalPolicy::Ask,
        Some(Arc::new(AutoAnswerer::new(ApprovalOutcome::AllowedOnce))),
    ));
    let call_id = ToolCallId::new("call-1").unwrap();
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::tool_call(call_id, "echo", r#"{"text":"ok"}"#),
            MockResponse::text("done"),
        ])),
        tools,
        policy,
        AgentConfig::default(),
    )
    .with_approval(approval);
    let mut session = MemorySession::new(".");
    agent
        .run_turn(&mut session, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    let events = session.events_snapshot();
    let asked = events
        .iter()
        .position(|event| matches!(event.data, SessionEventData::ApprovalAsked { .. }))
        .unwrap();
    let decided = events
        .iter()
        .position(|event| matches!(event.data, SessionEventData::ApprovalDecided { .. }))
        .unwrap();
    assert!(asked < decided);
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::ToolResult { result, .. } if !result.is_error
    )));
}

#[tokio::test]
async fn length_finish_does_not_dispatch_tool_calls() {
    let length_response = || {
        MockResponse::from_chunks(vec![
            StreamChunk::BlockStart {
                index: 0,
                block_type: BlockType::Text,
            },
            StreamChunk::TextDelta {
                index: 0,
                text: "cut".to_string(),
            },
            StreamChunk::BlockStart {
                index: 1,
                block_type: BlockType::ToolCall,
            },
            StreamChunk::ToolCallDelta {
                index: 1,
                id: Some(ToolCallId::new("call-1").unwrap()),
                name: Some("echo".to_string()),
                arguments_delta: "{\"text\":\"partial\"}".to_string(),
            },
            StreamChunk::Finish {
                reason: FinishReason::Length,
                replay_state: None,
            },
        ])
    };
    let agent = echo_agent(vec![
        length_response(),
        length_response(),
        length_response(),
        length_response(),
        length_response(),
    ]);
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::MaxTokens);
    assert!(!session
        .events_snapshot()
        .iter()
        .any(|event| matches!(event.data, SessionEventData::ToolCall { .. })));
}

#[derive(Default)]
struct SlowTool {
    notify: Arc<Notify>,
}

impl Tool for SlowTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec::new(
            ToolSchema::new("slow", "slow", json!({"type": "object"})),
            false,
        )
        .with_capabilities(ToolCapabilities {
            read_only: false,
            concurrency_safe: false,
            destructive: false,
            open_world: false,
        })
    }

    fn execute<'a>(
        &'a self,
        _input: Value,
        context: ToolContext,
    ) -> futures_util::future::BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            loop {
                if context.cancel.is_cancelled() {
                    return Ok(ToolResult::error(
                        context.call_id,
                        ErrorCode::Aborted,
                        "tool cancelled",
                    ));
                }
                if tokio::time::timeout(Duration::from_millis(5), self.notify.notified())
                    .await
                    .is_ok()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Ok(ToolResult::text(context.call_id, "done", false))
        })
    }
}

#[tokio::test]
async fn compaction_replaces_the_head_and_continues() {
    use aox_compact::CompactionPolicy;
    use aox_types::TokenUsage;
    let call_id = ToolCallId::new("call-1").unwrap();
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let mut config = AgentConfig {
        max_retries: 0,
        compaction: CompactionPolicy {
            trigger_tokens: Some(500),
            retain_percent: 0,
            ..CompactionPolicy::default()
        },
        ..AgentConfig::default()
    };
    config.max_steps = 4;
    let responses = vec![
        MockResponse::from_chunks(vec![
            StreamChunk::BlockStart {
                index: 0,
                block_type: BlockType::ToolCall,
            },
            StreamChunk::ToolCallDelta {
                index: 0,
                id: Some(call_id.clone()),
                name: Some("echo".to_string()),
                arguments_delta: r#"{"text":"tool output"}"#.to_string(),
            },
            StreamChunk::Usage(TokenUsage {
                input_tokens: 900,
                output_tokens: 10,
                ..TokenUsage::default()
            }),
            StreamChunk::Finish {
                reason: FinishReason::ToolCalls,
                replay_state: None,
            },
        ]),
        MockResponse::from_chunks(vec![
            StreamChunk::BlockStart {
                index: 0,
                block_type: BlockType::Text,
            },
            StreamChunk::TextDelta {
                index: 0,
                text: "<analysis>scratch</analysis><summary>We read the file and agreed to continue.</summary>".to_string(),
            },
            StreamChunk::Usage(TokenUsage {
                input_tokens: 450,
                output_tokens: 45,
                ..TokenUsage::default()
            }),
            StreamChunk::Finish {
                reason: FinishReason::Stop,
                replay_state: None,
            },
        ]),
        MockResponse::text("done"),
    ];
    let agent = Agent::new(
        Arc::new(MockAdapter::new(responses)),
        tools,
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "read it", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    let events = session.events_snapshot();
    assert!(events
        .iter()
        .any(|event| matches!(event.data, SessionEventData::CompactionStart { .. })));
    assert!(events.iter().any(|event| matches!(
        event.data,
        SessionEventData::CompactionEnd { error: None, .. }
    )));
    let summary_usage = events
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::CompactionEnd {
                usage: usage @ Some(_),
                ..
            } => *usage,
            _ => None,
        })
        .expect("compaction usage");
    assert_eq!(summary_usage.input_tokens, 450);
    assert_eq!(summary_usage.output_tokens, 45);
    assert!(events.iter().any(|event| matches!(
        event.data,
        SessionEventData::RequestHeader {
            reason: aox_session::RequestHeaderReason::Compaction,
            ..
        }
    )));
    let messages = try_derive_messages(events).unwrap();
    let checkpoint = messages
        .iter()
        .find(|message| message.source == aox_types::MessageSource::CompactCheckpoint)
        .expect("checkpoint message");
    assert!(checkpoint.text().contains("<compacted-summary>"));
    assert!(checkpoint.text().contains("We read the file"));
    assert!(messages.iter().any(|message| message.source
        == aox_types::MessageSource::Tool {
            call_id: call_id.clone()
        }));
    assert_eq!(messages.last().unwrap().text(), "done");
}

#[tokio::test]
async fn manual_compaction_uses_current_session_memory() {
    use aox_compact::CompactionPolicy;
    let turn = TurnId::new(1);
    let mut events = vec![
        plain_event(0, SessionEventData::TurnStart { turn }),
        visible_event(
            1,
            SessionEventData::UserMessage {
                message: Message::user("build the widget"),
            },
        ),
        visible_event(
            2,
            SessionEventData::AssistantMessage {
                turn,
                step: StepId::new(1),
                message: Message::assistant("working on the widget", "mock", "mock-1"),
                usage: None,
                interrupted: false,
            },
        ),
        plain_event(
            3,
            SessionEventData::TurnEnd {
                turn,
                reason: TurnEndReason::Completed,
            },
        ),
        visible_event(
            4,
            SessionEventData::UserMessage {
                message: Message::user("continue"),
            },
        ),
    ];
    let memory = aox_memory::session_memory(&events);
    events.push(plain_event(
        5,
        SessionEventData::Custom {
            type_name: aox_memory::SESSION_MEMORY_EVENT.to_string(),
            payload: json!({"digest": aox_memory::session_memory_digest(&memory)}),
        },
    ));
    let mut session = session_with(events);
    let config = AgentConfig {
        compaction: CompactionPolicy {
            retain_percent: 0,
            ..CompactionPolicy::default()
        },
        ..AgentConfig::default()
    };
    let agent = Agent::new(
        Arc::new(MockAdapter::new(Vec::new())),
        ToolRegistry::new(),
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let (changed, appended) = agent
        .compact_session(&mut session, CancellationToken::new())
        .await
        .unwrap();
    assert!(changed);
    assert!(appended
        .iter()
        .any(|event| matches!(event.data, SessionEventData::CompactionSummary { .. })));
    let marker = appended
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::Custom { type_name, payload }
                if type_name == "session_memory_compaction" =>
            {
                Some(payload)
            }
            _ => None,
        })
        .expect("session memory compaction marker");
    assert_eq!(marker["fallback"], json!(false));
    assert!(!appended
        .iter()
        .any(|event| matches!(event.data, SessionEventData::AssistantAttempt { .. })));
    let messages = try_derive_messages(session.events_snapshot()).unwrap();
    let checkpoint = messages
        .iter()
        .find(|message| message.source == MessageSource::CompactCheckpoint)
        .expect("checkpoint");
    assert!(checkpoint.text().contains("# Session Title"));
    assert!(checkpoint.text().contains("build the widget"));
    assert!(checkpoint.text().contains("working on the widget"));
}

#[tokio::test]
async fn automatic_compaction_uses_current_session_memory() {
    use aox_compact::CompactionPolicy;
    let turn = TurnId::new(1);
    let mut events = vec![
        plain_event(0, SessionEventData::TurnStart { turn }),
        visible_event(
            1,
            SessionEventData::UserMessage {
                message: Message::user("build the widget"),
            },
        ),
        visible_event(
            2,
            SessionEventData::AssistantMessage {
                turn,
                step: StepId::new(1),
                message: Message::assistant("working on the widget", "mock", "mock-1"),
                usage: None,
                interrupted: false,
            },
        ),
        plain_event(
            3,
            SessionEventData::TurnEnd {
                turn,
                reason: TurnEndReason::Completed,
            },
        ),
    ];
    let memory = aox_memory::session_memory(&events);
    events.push(plain_event(
        4,
        SessionEventData::Custom {
            type_name: aox_memory::SESSION_MEMORY_EVENT.to_string(),
            payload: json!({"digest": aox_memory::session_memory_digest(&memory)}),
        },
    ));
    let mut session = session_with(events);
    let config = AgentConfig {
        compaction: CompactionPolicy {
            retain_percent: 0,
            trigger_tokens: Some(1),
            ..CompactionPolicy::default()
        },
        ..AgentConfig::default()
    };
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![MockResponse::text("done")])),
        ToolRegistry::new(),
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let outcome = agent
        .run_turn(&mut session, "continue", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    let appended = session.events_snapshot();
    assert!(appended
        .iter()
        .any(|event| matches!(event.data, SessionEventData::CompactionSummary { .. })));
    let marker = appended
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::Custom { type_name, payload }
                if type_name == "session_memory_compaction" =>
            {
                Some(payload)
            }
            _ => None,
        })
        .expect("session memory compaction marker");
    assert_eq!(marker["fallback"], json!(false));
}

#[tokio::test]
async fn a_failed_summary_falls_back_to_session_memory() {
    use aox_compact::CompactionPolicy;
    let turn = TurnId::new(1);
    let mut session = session_with(vec![
        plain_event(0, SessionEventData::TurnStart { turn }),
        visible_event(
            1,
            SessionEventData::UserMessage {
                message: Message::user("x".repeat(40_000)),
            },
        ),
        visible_event(
            2,
            SessionEventData::AssistantMessage {
                turn,
                step: StepId::new(1),
                message: Message::assistant("noted", "mock", "mock-1"),
                usage: None,
                interrupted: false,
            },
        ),
        plain_event(
            3,
            SessionEventData::TurnEnd {
                turn,
                reason: TurnEndReason::Completed,
            },
        ),
    ]);
    let config = AgentConfig {
        max_retries: 0,
        context_window: 20_000,
        max_output_tokens: 1_024,
        compaction: CompactionPolicy::default(),
        ..AgentConfig::default()
    };
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::failure(aox_llm::LlmError::retryable("summary unavailable")),
            MockResponse::text("done"),
        ])),
        ToolRegistry::new(),
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let outcome = agent
        .run_turn(&mut session, "continue", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    let events = session.events_snapshot();
    assert!(events.iter().any(|event| matches!(
        event.data,
        SessionEventData::CompactionEnd { error: None, .. }
    )));
    let marker = events
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::Custom { type_name, payload }
                if type_name == "session_memory_compaction" =>
            {
                Some(payload)
            }
            _ => None,
        })
        .expect("session memory fallback marker");
    assert_eq!(marker["fallback"], json!(true));
    let messages = try_derive_messages(events).unwrap();
    let checkpoint = messages
        .iter()
        .find(|message| message.source == MessageSource::CompactCheckpoint)
        .expect("checkpoint");
    assert!(checkpoint.text().contains("# Session Title"));
    assert_eq!(messages.last().unwrap().text(), "done");
}

#[tokio::test]
async fn blocking_limit_stops_before_the_request() {
    use aox_compact::CompactionPolicy;
    let config = AgentConfig {
        context_window: 100,
        max_output_tokens: 100,
        compaction: CompactionPolicy {
            enabled: false,
            ..CompactionPolicy::default()
        },
        ..AgentConfig::default()
    };
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let agent = Agent::new(
        Arc::new(MockAdapter::new(Vec::new())),
        tools,
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "hi", CancellationToken::new(), None)
        .await
        .unwrap();
    assert!(matches!(outcome.reason, TurnEndReason::Blocked { .. }));
    assert!(!session
        .events_snapshot()
        .iter()
        .any(|event| matches!(event.data, SessionEventData::AssistantMessage { .. })));
}

#[tokio::test]
async fn post_compaction_rebuilds_runtime_and_project_context() {
    use aox_compact::CompactionPolicy;
    let call_id = ToolCallId::new("call-1").unwrap();
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let config = AgentConfig {
        max_retries: 0,
        compaction: CompactionPolicy {
            trigger_tokens: Some(900),
            retain_percent: 0,
            ..CompactionPolicy::default()
        },
        ..AgentConfig::default()
    };
    let responses = vec![
        MockResponse::from_chunks(vec![
            StreamChunk::BlockStart {
                index: 0,
                block_type: BlockType::ToolCall,
            },
            StreamChunk::ToolCallDelta {
                index: 0,
                id: Some(call_id.clone()),
                name: Some("echo".to_string()),
                arguments_delta: r#"{"text":"tool output"}"#.to_string(),
            },
            StreamChunk::Usage(TokenUsage {
                input_tokens: 900,
                output_tokens: 10,
                ..TokenUsage::default()
            }),
            StreamChunk::Finish {
                reason: FinishReason::ToolCalls,
                replay_state: None,
            },
        ]),
        MockResponse::text("<summary>condensed history</summary>"),
        MockResponse::text("done"),
    ];
    let agent = Agent::new(
        Arc::new(MockAdapter::new(responses)),
        tools,
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    )
    .with_context_providers(ContextRegistry::new(vec![Arc::new(FixedContext)]))
    .with_post_compact_context(Arc::new(ProjectRules));
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "read it", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    let events = session.events_snapshot();
    assert!(events
        .iter()
        .any(|event| matches!(event.data, SessionEventData::CompactionSummary { .. })));
    let messages = try_derive_messages(events).unwrap();
    let checkpoint = messages
        .iter()
        .position(|message| message.source == MessageSource::CompactCheckpoint)
        .expect("checkpoint");
    let rebuilt = messages[checkpoint + 1..]
        .iter()
        .position(is_context_snapshot)
        .map(|offset| checkpoint + 1 + offset)
        .expect("rebuilt context snapshot");
    let rules = messages
        .iter()
        .position(|message| {
            message.source
                == MessageSource::Plugin {
                    name: "aox.context.test-rules".to_string(),
                }
        })
        .expect("rebuilt project rules");
    assert!(checkpoint < rebuilt && rebuilt < rules);
    assert_eq!(
        messages[checkpoint + 1..]
            .iter()
            .filter(|message| is_context_snapshot(message))
            .count(),
        1
    );
    assert!(messages[rebuilt].text().contains("fixed runtime fact"));
    assert_eq!(
        messages
            .iter()
            .filter(|message| message.text() == "Restored project rules")
            .count(),
        1
    );
    assert_eq!(messages.last().unwrap().text(), "done");
}

#[tokio::test]
async fn pruning_relieves_context_pressure_without_a_summary() {
    use aox_compact::CompactionPolicy;
    let call_id = ToolCallId::new("call-big").unwrap();
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let config = AgentConfig {
        max_retries: 0,
        context_window: 100_000,
        max_output_tokens: 1_024,
        compaction: CompactionPolicy::default(),
        ..AgentConfig::default()
    };
    let spill_dir = tempfile::tempdir().unwrap();
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![MockResponse::text("done")])),
        tools,
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    )
    .with_context_providers(ContextRegistry::new(vec![Arc::new(FixedContext)]))
    // This test targets compaction pruning; keep the aggregate result budget
    // out of the way so the oversized historical result reaches it.
    .with_spiller(Arc::new(aox_tools::ToolResultSpiller::new(
        spill_dir.path(),
        aox_tools::SpillPolicy {
            aggregate_chars: 10_000_000,
            ..aox_tools::SpillPolicy::default()
        },
    )));
    let mut assistant = Message::assistant("m", "mock", "mock-1");
    assistant.content.push(ContentBlock::ToolCall {
        id: call_id.clone(),
        name: "echo".to_string(),
        arguments: "{}".to_string(),
    });
    let mut session = session_with(vec![
        plain_event(
            0,
            SessionEventData::TurnStart {
                turn: TurnId::new(1),
            },
        ),
        visible_event(
            1,
            SessionEventData::UserMessage {
                message: Message::user("go"),
            },
        ),
        visible_event(
            2,
            SessionEventData::AssistantMessage {
                turn: TurnId::new(1),
                step: StepId::new(1),
                message: assistant,
                usage: None,
                interrupted: false,
            },
        ),
        visible_event(
            3,
            SessionEventData::ToolResult {
                turn: TurnId::new(1),
                step: StepId::new(1),
                result: ToolResult::text(call_id.clone(), "x".repeat(400_000), false),
            },
        ),
        plain_event(
            4,
            SessionEventData::TurnEnd {
                turn: TurnId::new(1),
                reason: TurnEndReason::Completed,
            },
        ),
    ]);
    let outcome = agent
        .run_turn(&mut session, "continue", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    let events = session.events_snapshot();
    assert!(events
        .iter()
        .any(|event| matches!(event.data, SessionEventData::ToolResultPruned { .. })));
    assert!(!events
        .iter()
        .any(|event| matches!(event.data, SessionEventData::CompactionSummary { .. })));
    assert!(events.iter().any(|event| matches!(
        event.data,
        SessionEventData::CompactionEnd { error: None, .. }
    )));
    let messages = try_derive_messages(events).unwrap();
    let result = messages
        .iter()
        .find(|message| {
            message.source
                == MessageSource::Tool {
                    call_id: call_id.clone(),
                }
        })
        .expect("tool result stays in the surface");
    assert!(result
        .text()
        .contains("[... tool result middle pruned ...]"));
    assert_eq!(messages.last().unwrap().text(), "done");
}

#[tokio::test]
async fn context_overflow_compacts_and_retries_the_step() {
    use aox_compact::CompactionPolicy;
    let overflow = aox_llm::LlmError::new(aox_types::ApiErrorClass::Fallback, "prompt is too long")
        .with_code(ErrorCode::ContextWindowExceeded);
    let config = AgentConfig {
        max_retries: 0,
        compaction: CompactionPolicy {
            trigger_tokens: Some(1_000_000),
            ..CompactionPolicy::default()
        },
        ..AgentConfig::default()
    };
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::failure(overflow),
            MockResponse::text("<summary>recovered summary</summary>"),
            MockResponse::text("done after compaction"),
        ])),
        tools,
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "continue", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    let events = session.events_snapshot();
    assert!(events.iter().any(|event| matches!(
        event.data,
        SessionEventData::CompactionEnd { error: None, .. }
    )));
    let messages = try_derive_messages(events).unwrap();
    assert!(messages
        .iter()
        .any(|message| message.text().contains("recovered summary")));
    assert_eq!(messages.last().unwrap().text(), "done after compaction");
}

#[tokio::test]
async fn retry_uses_the_provider_retry_after() {
    let error = aox_llm::LlmError::retryable("busy").with_retry_after(5);
    let agent = echo_agent(vec![
        MockResponse::failure(error),
        MockResponse::text("recovered"),
    ]);
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "hi", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    let retry = session
        .events_snapshot()
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::Custom { type_name, payload } if type_name == "llm_retry" => {
                Some(payload.clone())
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(retry["retry_after_ms"], 5);
    assert_eq!(retry["delay_ms"], 5);
}

#[tokio::test]
async fn fallback_model_is_used_after_a_fallback_signal() {
    let error = aox_llm::LlmError::new(aox_types::ApiErrorClass::Fallback, "model unavailable")
        .with_code(ErrorCode::ModelNotFound);
    let config = AgentConfig {
        max_retries: 0,
        fallback_model: Some("fallback-model".to_string()),
        ..AgentConfig::default()
    };
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::failure(error),
            MockResponse::text("fallback reply"),
        ])),
        tools,
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "hi", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    assert!(session.events_snapshot().iter().any(|event| matches!(
        &event.data,
        SessionEventData::Custom { type_name, payload }
            if type_name == "model_fallback" && payload["to"] == "fallback-model"
    )));
}

struct FallbackBlockingCompaction {
    calls: AtomicUsize,
}

impl aox_compact::CompactionProvider for FallbackBlockingCompaction {
    fn is_enabled(&self, _policy: &aox_compact::CompactionPolicy) -> bool {
        false
    }

    fn is_blocking(
        &self,
        _policy: &aox_compact::CompactionPolicy,
        _tokens: u64,
        _context_window: u64,
        _max_output_tokens: u64,
    ) -> bool {
        // The first call is the step guard; the second is the fallback check.
        self.calls.fetch_add(1, Ordering::SeqCst) >= 1
    }
}

#[tokio::test]
async fn the_compaction_provider_controls_fallback_pressure() {
    let error = LlmError::new(ApiErrorClass::Fallback, "model unavailable")
        .with_code(ErrorCode::ModelNotFound);
    let config = AgentConfig {
        max_retries: 0,
        fallback_model: Some("fallback-model".to_string()),
        ..AgentConfig::default()
    };
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![MockResponse::failure(error)])),
        tools,
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    )
    .with_compaction_provider(Arc::new(FallbackBlockingCompaction {
        calls: AtomicUsize::new(0),
    }));
    let mut session = MemorySession::new(".");
    let error = agent
        .run_turn(&mut session, "hi", CancellationToken::new(), None)
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("fallback model context is too small"),
        "{error}"
    );
}

struct NamedTool(&'static str);

impl Tool for NamedTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec::new(
            ToolSchema::new(
                self.0,
                format!("{} test tool", self.0),
                json!({"type": "object"}),
            ),
            false,
        )
    }

    fn execute<'a>(
        &'a self,
        _input: Value,
        context: ToolContext,
    ) -> futures_util::future::BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move { Ok(ToolResult::text(context.call_id, "ok", false)) })
    }
}

fn agent_with_tools(adapter: Arc<MockAdapter>, tools: Vec<Arc<dyn Tool>>) -> Agent {
    let mut registry = ToolRegistry::new();
    for tool in tools {
        registry.register(tool);
    }
    Agent::new(
        adapter,
        registry,
        Arc::new(aox_policy::AllowAllPolicy),
        AgentConfig {
            provider: "mock".to_string(),
            model: "mock-1".to_string(),
            ..AgentConfig::default()
        },
    )
}

#[tokio::test]
async fn tool_set_changes_are_recorded_as_developer_messages() {
    let mut session = MemorySession::new(".");

    let first = Arc::new(MockAdapter::new(vec![MockResponse::text("one")]));
    let agent = agent_with_tools(
        first.clone(),
        vec![Arc::new(EchoTool), Arc::new(NamedTool("alpha"))],
    );
    agent
        .run_turn(&mut session, "one", CancellationToken::new(), None)
        .await
        .unwrap();
    let first_requests = first.requests();

    let second = Arc::new(MockAdapter::new(vec![MockResponse::text("two")]));
    let agent = agent_with_tools(second.clone(), vec![Arc::new(EchoTool)]);
    agent
        .run_turn(&mut session, "two", CancellationToken::new(), None)
        .await
        .unwrap();
    let second_requests = second.requests();

    let third = Arc::new(MockAdapter::new(vec![MockResponse::text("three")]));
    let agent = agent_with_tools(
        third.clone(),
        vec![Arc::new(EchoTool), Arc::new(NamedTool("beta"))],
    );
    agent
        .run_turn(&mut session, "three", CancellationToken::new(), None)
        .await
        .unwrap();
    let third_requests = third.requests();

    let events = session.events_snapshot().to_vec();
    let developer = events
        .iter()
        .filter_map(|event| match &event.data {
            SessionEventData::DeveloperMessage {
                message,
                header_seq,
                tool_changes,
                ..
            } => Some((message, *header_seq, tool_changes.clone())),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(developer.len(), 2, "{developer:?}");

    let (message, header_seq, changes) = &developer[0];
    let changes = changes.as_ref().expect("typed change");
    assert_eq!(changes.removed, ["alpha"]);
    assert!(changes.added.is_empty());
    assert_eq!(message.role, MessageRole::Developer);
    let cited = events
        .iter()
        .find(|event| Some(event.seq) == *header_seq)
        .expect("cited header");
    let SessionEventData::RequestHeader { header, reason } = &cited.data else {
        panic!("cited event is not a header");
    };
    assert_eq!(*reason, RequestHeaderReason::ToolsChanged);
    assert_eq!(
        header
            .tool_schemas
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        ["echo"]
    );

    let (message, _, changes) = &developer[1];
    let changes = changes.as_ref().expect("typed change");
    assert_eq!(changes.added, ["beta"]);
    assert!(changes.removed.is_empty());
    assert!(message.text().contains("`beta`"));

    assert!(second_requests[0]
        .messages
        .starts_with(&first_requests[0].messages));
    assert_eq!(second_requests[0].system, first_requests[0].system);
    assert_eq!(
        second_requests[0].cache_boundary,
        first_requests[0].cache_boundary
    );
    assert!(second_requests[0].messages.iter().any(|message| {
        message.role == MessageRole::Developer && message.text().contains("removed `alpha`")
    }));
    assert_eq!(
        third_requests[0]
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        ["beta", "echo"]
    );

    let projection = ToolHistoryProjection::from_events(&events);
    let history = projection.history("mock", "mock-1").expect("route history");
    let names = |tools: &[ToolSchema]| {
        let mut names = tools
            .iter()
            .map(|tool| tool.name.clone())
            .collect::<Vec<_>>();
        names.sort();
        names
    };
    assert_eq!(history.updates.len(), 2);
    assert!(history.updates.iter().all(|update| update.consistent));
    assert_eq!(names(&history.baseline), ["alpha", "echo"]);
    assert_eq!(names(&history.updates[0].tools), ["echo"]);
    assert_eq!(names(&history.updates[1].tools), ["beta", "echo"]);
    assert_eq!(names(&history.active), ["beta", "echo"]);
    assert_eq!(names(&history.reconstructed()), ["beta", "echo"]);
}

#[tokio::test]
async fn a_fallback_retry_header_records_its_own_tool_set_change() {
    let config = AgentConfig {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        fallback_model: Some("mock-2".to_string()),
        max_retries: 0,
        ..AgentConfig::default()
    };
    let build = |text: &str, tools: Vec<Arc<dyn Tool>>| {
        let error = LlmError::new(ApiErrorClass::Fallback, "model unavailable")
            .with_code(ErrorCode::ModelNotFound);
        let adapter = Arc::new(MockAdapter::new(vec![
            MockResponse::failure(error),
            MockResponse::text(text),
        ]));
        let mut registry = ToolRegistry::new();
        for tool in tools {
            registry.register(tool);
        }
        (
            adapter.clone(),
            Agent::new(
                adapter,
                registry,
                Arc::new(aox_policy::AllowAllPolicy),
                config.clone(),
            ),
        )
    };

    let mut session = MemorySession::new(".");
    let (_, agent) = build(
        "fallback one",
        vec![Arc::new(EchoTool), Arc::new(NamedTool("alpha"))],
    );
    agent
        .run_turn(&mut session, "one", CancellationToken::new(), None)
        .await
        .unwrap();
    let (_, agent) = build("fallback two", vec![Arc::new(EchoTool)]);
    agent
        .run_turn(&mut session, "two", CancellationToken::new(), None)
        .await
        .unwrap();

    let events = session.events_snapshot().to_vec();
    let developer = events
        .iter()
        .filter_map(|event| match &event.data {
            SessionEventData::DeveloperMessage {
                header_seq,
                tool_changes,
                ..
            } => Some((*header_seq, tool_changes.clone())),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(developer.len(), 2, "{developer:?}");
    for (_, changes) in &developer {
        assert_eq!(changes.as_ref().unwrap().removed, ["alpha"]);
    }
    let cited = |seq: EventSeq| {
        events
            .iter()
            .find(|event| event.seq == seq)
            .and_then(|event| match &event.data {
                SessionEventData::RequestHeader { header, reason } => {
                    Some((header.model.clone(), *reason))
                }
                _ => None,
            })
            .expect("cited header")
    };
    assert_eq!(
        cited(developer[0].0.expect("first header")),
        ("mock-1".to_string(), RequestHeaderReason::ToolsChanged)
    );
    assert_eq!(
        cited(developer[1].0.expect("fallback header")),
        ("mock-2".to_string(), RequestHeaderReason::Retry)
    );
}

#[tokio::test]
async fn idle_stream_ends_the_turn_with_a_timeout() {
    let config = AgentConfig {
        max_retries: 0,
        idle_timeout: Duration::from_millis(5),
        ..AgentConfig::default()
    };
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let agent = Agent::new(
        Arc::new(
            MockAdapter::new(vec![MockResponse::text("slow")])
                .with_delay(Duration::from_millis(50)),
        ),
        tools,
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let mut session = MemorySession::new(".");
    let error = agent
        .run_turn(&mut session, "hi", CancellationToken::new(), None)
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        aox_agent::AgentError::Llm(aox_llm::LlmError { code, .. }) if code == ErrorCode::IdleTimeout
    ));
}

#[tokio::test]
async fn cancellation_reaches_a_running_tool() {
    let slow = Arc::new(SlowTool::default());
    let mut tools = ToolRegistry::new();
    tools.register(slow.clone());
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::tool_call(ToolCallId::new("call-1").unwrap(), "slow", "{}"),
            MockResponse::text("done"),
        ])),
        tools,
        Arc::new(aox_policy::AllowAllPolicy),
        AgentConfig::default(),
    );
    let mut session = MemorySession::new(".");
    let cancel = CancellationToken::new();
    let task_cancel = cancel.clone();
    let task =
        tokio::spawn(async move { agent.run_turn(&mut session, "go", task_cancel, None).await });
    tokio::time::sleep(Duration::from_millis(10)).await;
    cancel.cancel();
    let outcome = task.await.unwrap().unwrap();
    assert_eq!(
        outcome.reason,
        TurnEndReason::Aborted {
            reason: aox_types::AbortReason::UserCancel
        }
    );
}

#[tokio::test]
async fn steer_during_the_final_step_continues_the_turn() {
    let agent = Arc::new(echo_agent(vec![
        MockResponse::text("first"),
        MockResponse::text("second"),
    ]));
    let mut session = MemorySession::new(".");
    let steer_agent = agent.clone();
    let observer: aox_agent::EventObserver = Arc::new(move |event| {
        if matches!(
            &event.data,
            SessionEventData::AssistantMessage { turn, step, .. }
                if *turn == TurnId::new(1) && *step == aox_types::StepId::new(1)
        ) {
            steer_agent.steer("steer me").unwrap();
        }
    });
    let outcome = agent
        .run_turn(&mut session, "go", CancellationToken::new(), Some(observer))
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    let events = session.events_snapshot();
    let steps = events
        .iter()
        .filter_map(|event| match &event.data {
            SessionEventData::AssistantMessage { step, .. } => Some(*step),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(steps, [StepId::new(1), StepId::new(2)]);
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::UserMessage { message } if message.text() == "steer me"
    )));
    assert!(try_derive_messages(events).is_ok());
}

#[tokio::test]
async fn cancellation_closes_pending_tool_calls() {
    let call_id = ToolCallId::new("call-1").unwrap();
    let agent = echo_agent(vec![MockResponse::tool_call(
        call_id.clone(),
        "echo",
        r#"{"text":"hi"}"#,
    )]);
    let mut session = MemorySession::new(".");
    let cancel = CancellationToken::new();
    let observer_cancel = cancel.clone();
    let observer: aox_agent::EventObserver = Arc::new(move |event| {
        if matches!(
            &event.data,
            SessionEventData::AssistantMessage { turn, step, .. }
                if *turn == TurnId::new(1) && *step == aox_types::StepId::new(1)
        ) {
            observer_cancel.cancel();
        }
    });
    let outcome = agent
        .run_turn(&mut session, "go", cancel, Some(observer))
        .await
        .unwrap();
    assert_eq!(
        outcome.reason,
        TurnEndReason::Aborted {
            reason: aox_types::AbortReason::UserCancel
        }
    );
    let events = session.events_snapshot();
    // The call is concurrency-safe, so it starts while the stream is open.
    // Cancelling after the assistant message closes it with an unknown
    // outcome rather than claiming it never started.
    assert!(events
        .iter()
        .any(|event| matches!(&event.data, SessionEventData::ToolStarted { .. })));
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::ToolResult { result, .. }
            if result.call_id == call_id
                && result
                    .error
                    .as_ref()
                    .is_some_and(|error| error.error_code() == Some(aox_agent::TOOL_OUTCOME_UNKNOWN))
    )));
    let messages = try_derive_messages(events).unwrap();
    assert!(messages.iter().any(|message| matches!(
        message.source,
        aox_types::MessageSource::Tool { ref call_id } if *call_id == ToolCallId::new("call-1").unwrap()
    )));
}

#[tokio::test]
async fn todo_tool_writes_a_session_event() {
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(aox_tools_builtin::TodoWriteTool));
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::tool_call(
                ToolCallId::new("call-1").unwrap(),
                "todo_write",
                r#"{"todos":[{"content":"task","status":"in_progress"}]}"#,
            ),
            MockResponse::text("done"),
        ])),
        tools,
        Arc::new(aox_policy::AllowAllPolicy),
        AgentConfig::default(),
    );
    let mut session = MemorySession::new(".");
    agent
        .run_turn(&mut session, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    assert!(session.events_snapshot().iter().any(|event| matches!(
        &event.data,
        SessionEventData::TodoWrite { todos }
            if todos == &vec![TodoItem { content: "task".to_string(), status: TodoStatus::InProgress }]
    )));
}

#[tokio::test]
async fn unavailable_approval_fails_closed_with_a_stable_code() {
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
    let approval = Arc::new(ApprovalService::new(ApprovalPolicy::Ask, None));
    let call_id = ToolCallId::new("call-1").unwrap();
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::tool_call(call_id.clone(), "echo", r#"{"text":"ok"}"#),
            MockResponse::text("done"),
        ])),
        tools,
        policy,
        AgentConfig::default(),
    )
    .with_approval(approval);
    let mut session = MemorySession::new(".");
    agent
        .run_turn(&mut session, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    let events = session.events_snapshot();
    assert!(events
        .iter()
        .any(|event| matches!(&event.data, SessionEventData::ApprovalAsked { .. })));
    assert!(events
        .iter()
        .any(|event| matches!(&event.data, SessionEventData::ApprovalDecided { .. })));
    let result = events.iter().find_map(|event| match &event.data {
        SessionEventData::ToolResult { result, .. } if result.call_id == call_id => Some(result),
        _ => None,
    });
    let result = result.unwrap();
    assert!(result.is_error);
    assert_eq!(
        result.error.as_ref().map(|error| error.code.as_str()),
        Some("APPROVAL_UNAVAILABLE")
    );
}

#[tokio::test]
async fn a_second_turn_resumes_from_the_log() {
    let agent = echo_agent(vec![MockResponse::text("one"), MockResponse::text("two")]);
    let mut session = MemorySession::new(".");
    let first = agent
        .run_turn(&mut session, "first", CancellationToken::new(), None)
        .await
        .unwrap();
    let second = agent
        .run_turn(&mut session, "second", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(first.turn, TurnId::new(1));
    assert_eq!(second.turn, TurnId::new(2));
    let messages = conversation(try_derive_messages(session.events_snapshot()).unwrap());
    assert_eq!(messages.len(), 4);
    assert_eq!(messages.last().unwrap().text(), "two");
}

#[tokio::test]
async fn interrupted_tool_only_output_leaves_no_orphan_rows() {
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::from_chunks(tool_call_chunks()),
            MockResponse::text("after interruption"),
        ])),
        tools,
        Arc::new(aox_policy::AllowAllPolicy),
        AgentConfig::default(),
    );
    let mut session = MemorySession::new(".");
    let cancel = CancellationToken::new();
    let observer = cancel_on_attempt(&cancel);
    let outcome = agent
        .run_turn(&mut session, "go", cancel, Some(observer))
        .await
        .unwrap();
    assert!(matches!(outcome.reason, TurnEndReason::Aborted { .. }));
    assert!(!session.events_snapshot().iter().any(|event| matches!(
        &event.data,
        SessionEventData::AssistantMessage { .. } | SessionEventData::ToolResult { .. }
    )));
    let messages = conversation(try_derive_messages(session.events_snapshot()).unwrap());
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].role, aox_types::MessageRole::User);
    let second = agent
        .run_turn(&mut session, "again", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(second.reason, TurnEndReason::Completed);
    let messages = conversation(try_derive_messages(session.events_snapshot()).unwrap());
    assert_eq!(messages.last().unwrap().text(), "after interruption");
    assert!(!messages
        .iter()
        .any(|message| message.role == aox_types::MessageRole::Tool));
}

#[tokio::test]
async fn interrupted_text_and_tool_output_keeps_only_visible_text() {
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::from_chunks(text_and_tool_chunks()),
            MockResponse::text("done"),
        ])),
        tools,
        Arc::new(aox_policy::AllowAllPolicy),
        AgentConfig::default(),
    );
    let mut session = MemorySession::new(".");
    let cancel = CancellationToken::new();
    let observer = cancel_on_attempt(&cancel);
    let outcome = agent
        .run_turn(&mut session, "go", cancel, Some(observer))
        .await
        .unwrap();
    assert!(matches!(outcome.reason, TurnEndReason::Aborted { .. }));
    let messages = conversation(try_derive_messages(session.events_snapshot()).unwrap());
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[1].text(), "partial");
    assert!(!messages
        .iter()
        .any(|message| message.role == aox_types::MessageRole::Tool));
    let second = agent
        .run_turn(&mut session, "again", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(second.reason, TurnEndReason::Completed);
}

#[tokio::test]
async fn disabled_compaction_ignores_context_overflow() {
    use aox_compact::CompactionPolicy;
    let overflow = aox_llm::LlmError::new(aox_types::ApiErrorClass::Fallback, "prompt is too long")
        .with_code(ErrorCode::ContextWindowExceeded);
    let config = AgentConfig {
        max_retries: 0,
        compaction: CompactionPolicy {
            enabled: false,
            trigger_tokens: Some(1_000_000),
            ..CompactionPolicy::default()
        },
        ..AgentConfig::default()
    };
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::failure(overflow),
            MockResponse::text("unused"),
        ])),
        ToolRegistry::new(),
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let mut session = MemorySession::new(".");
    let error = agent
        .run_turn(&mut session, "continue", CancellationToken::new(), None)
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        aox_agent::AgentError::Llm(ref error) if error.code == ErrorCode::ContextWindowExceeded
    ));
    assert!(!session.events_snapshot().iter().any(|event| matches!(
        &event.data,
        SessionEventData::CompactionStart { .. }
            | SessionEventData::CompactionSummary { .. }
            | SessionEventData::CompactionEnd { .. }
    )));
    assert!(session.events_snapshot().iter().any(|event| matches!(
        &event.data,
        SessionEventData::TurnEnd {
            reason: TurnEndReason::Error { .. },
            ..
        }
    )));
}

#[tokio::test]
async fn compaction_summary_uses_the_fallback_model() {
    use aox_compact::CompactionPolicy;
    let config = AgentConfig {
        model: "primary".to_string(),
        fallback_model: Some("backup".to_string()),
        max_retries: 0,
        compaction: CompactionPolicy {
            trigger_tokens: Some(1_000),
            retain_percent: 0,
            ..CompactionPolicy::default()
        },
        ..AgentConfig::default()
    };
    let missing = aox_llm::LlmError::new(aox_types::ApiErrorClass::Fallback, "model is gone")
        .with_code(ErrorCode::ModelNotFound);
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::failure(missing),
            MockResponse::text("<summary>summary text</summary>"),
            MockResponse::text("done"),
        ])),
        ToolRegistry::new(),
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let mut session = session_with(prior_answer(
        "primary",
        TokenUsage {
            input_tokens: 5_000,
            output_tokens: 10,
            ..TokenUsage::default()
        },
    ));
    let outcome = agent
        .run_turn(&mut session, "continue", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    let events = session.events_snapshot();
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::CompactionEnd { error: None, .. }
    )));
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::Custom { type_name, payload }
            if type_name == "model_fallback"
                && payload["to"] == "backup"
                && payload["phase"] == "compaction"
    )));
}

#[tokio::test]
async fn two_consecutive_compactions_keep_the_session_derivable() {
    use aox_compact::CompactionPolicy;
    let long = "x".repeat(12_000);
    let config = AgentConfig {
        model: "primary".to_string(),
        compaction: CompactionPolicy {
            trigger_tokens: Some(500),
            retain_percent: 1,
            ..CompactionPolicy::default()
        },
        ..AgentConfig::default()
    };
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::text(long.clone()),
            MockResponse::text("<summary>first checkpoint</summary>"),
            MockResponse::text(long.clone()),
            MockResponse::text("<summary>second checkpoint</summary>"),
            MockResponse::text("done"),
        ])),
        ToolRegistry::new(),
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let mut session = MemorySession::new(".");
    for prompt in ["one", "two", "three"] {
        let outcome = agent
            .run_turn(&mut session, prompt, CancellationToken::new(), None)
            .await
            .unwrap();
        assert_eq!(outcome.reason, TurnEndReason::Completed);
    }
    let events = session.events_snapshot();
    let inverted = events
        .iter()
        .filter_map(|event| match &event.data {
            SessionEventData::CompactionSummary { .. } => {
                match event.surface.as_ref().map(|surface| &surface.op) {
                    Some(SurfaceOp::Replace { start, end }) => {
                        Some((start.get(), end.get(), start > end))
                    }
                    _ => None,
                }
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(inverted.len(), 2);
    assert_eq!(
        inverted.iter().filter(|(_, _, inverted)| *inverted).count(),
        1
    );
    let messages = try_derive_messages(events).unwrap();
    assert_eq!(messages.last().unwrap().text(), "done");
}

#[tokio::test]
async fn failed_compaction_keeps_the_usage_anchor() {
    use aox_compact::CompactionPolicy;
    let config = AgentConfig {
        model: "primary".to_string(),
        compaction: CompactionPolicy {
            trigger_tokens: Some(1_000),
            retain_percent: 0,
            ..CompactionPolicy::default()
        },
        ..AgentConfig::default()
    };
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::text("<summary>kept anchor</summary>"),
            MockResponse::text("done"),
        ])),
        ToolRegistry::new(),
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let mut prior = prior_answer(
        "primary",
        TokenUsage {
            input_tokens: 5_000,
            output_tokens: 10,
            ..TokenUsage::default()
        },
    );
    prior.push(plain_event(
        4,
        SessionEventData::CompactionStart {
            turn: TurnId::new(1),
        },
    ));
    prior.push(plain_event(
        5,
        SessionEventData::CompactionEnd {
            turn: TurnId::new(1),
            error: Some("summary request failed".to_string()),
            usage: None,
        },
    ));
    let mut session = session_with(prior);
    let outcome = agent
        .run_turn(&mut session, "continue", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    let events = session.events_snapshot();
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::CompactionStart { turn } if *turn == TurnId::new(2)
    )));
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::CompactionEnd { error: None, .. }
    )));
}

#[tokio::test]
async fn a_pending_steer_continues_after_max_tokens() {
    let agent = Arc::new(echo_agent(vec![
        MockResponse::from_chunks(vec![
            StreamChunk::BlockStart {
                index: 0,
                block_type: BlockType::Text,
            },
            StreamChunk::TextDelta {
                index: 0,
                text: "partial".to_string(),
            },
            StreamChunk::Usage(TokenUsage::default()),
            StreamChunk::Finish {
                reason: FinishReason::Length,
                replay_state: None,
            },
        ]),
        MockResponse::text("after steer"),
    ]));
    let mut session = MemorySession::new(".");
    let steer_agent = agent.clone();
    let observer: aox_agent::EventObserver = Arc::new(move |event| {
        if matches!(
            &event.data,
            SessionEventData::AssistantMessage { turn, step, .. }
                if *turn == TurnId::new(1) && *step == StepId::new(1)
        ) {
            steer_agent.steer("steer after length").unwrap();
        }
    });
    let outcome = agent
        .run_turn(&mut session, "go", CancellationToken::new(), Some(observer))
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    let events = session.events_snapshot();
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::UserMessage { message } if message.text() == "steer after length"
    )));
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(&event.data, SessionEventData::AssistantMessage { .. }))
            .count(),
        2
    );
}

#[tokio::test]
async fn an_invalid_turn_does_not_consume_pending_steers() {
    use aox_agent::{LocalStepInbox, StepInbox};

    let mut agent = echo_agent(vec![MockResponse::text("never")]);
    let steps = Arc::new(LocalStepInbox::new());
    agent.set_step_inbox(steps.clone());
    agent.steer("keep me").unwrap();
    let mut session = MemorySession::new(".");
    let error = agent
        .run_turn(&mut session, "", CancellationToken::new(), None)
        .await
        .unwrap_err();
    assert!(matches!(error, aox_agent::AgentError::InvalidInput(_)));
    assert_eq!(steps.len(), 1);
}

#[tokio::test]
async fn preloaded_events_skip_a_session_read() {
    struct Counting {
        inner: MemorySession,
        reads: Arc<AtomicUsize>,
    }

    impl AgentSession for Counting {
        fn header(&self) -> &SessionHeader {
            self.inner.header()
        }

        fn events(&mut self) -> Result<Vec<SessionEvent>, aox_agent::AgentError> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.inner.events()
        }

        fn append(
            &mut self,
            events: &[NewSessionEvent],
        ) -> Result<Vec<SessionEvent>, aox_agent::AgentError> {
            self.inner.append(events)
        }

        fn flush(&mut self) -> Result<(), aox_agent::AgentError> {
            self.inner.flush()
        }
    }

    let agent = echo_agent(vec![MockResponse::text("hello")]);
    let mut session = Counting {
        inner: MemorySession::new("."),
        reads: Arc::new(AtomicUsize::new(0)),
    };
    let events = session.events().unwrap();
    session.reads.store(0, Ordering::SeqCst);
    let outcome = agent
        .run_turn_with_events(
            &mut session,
            "hi",
            CancellationToken::new(),
            Arc::new(Mutex::new(aox_types::AbortReason::UserCancel)),
            None,
            events,
        )
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    assert_eq!(session.reads.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn runtime_context_is_appended_once_when_unchanged() {
    struct FixedContext;

    impl aox_prompt::ContextProvider for FixedContext {
        fn name(&self) -> &str {
            "fixed"
        }

        fn order(&self) -> u32 {
            10
        }

        fn collect(&self, _input: &aox_prompt::ContextInput) -> Result<Option<String>, String> {
            Ok(Some("Runtime fact: 42.".to_string()))
        }
    }

    let agent = echo_agent(vec![
        MockResponse::text("first"),
        MockResponse::text("second"),
    ])
    .with_context_providers(aox_prompt::ContextRegistry::new(vec![Arc::new(
        FixedContext,
    )]));
    let mut session = MemorySession::new(".");
    agent
        .run_turn(&mut session, "one", CancellationToken::new(), None)
        .await
        .unwrap();
    agent
        .run_turn(&mut session, "two", CancellationToken::new(), None)
        .await
        .unwrap();
    let snapshots = session
        .events_snapshot()
        .iter()
        .filter_map(|event| match &event.data {
            SessionEventData::ContextSnapshot { message, .. } => Some(message.text()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        snapshots.len(),
        1,
        "an unchanged context snapshot must not repeat"
    );
    assert!(snapshots[0].contains("Runtime fact: 42."));
    assert!(snapshots[0].contains("## Available tools"));
}

#[tokio::test]
async fn a_context_provider_failure_fails_open() {
    struct Failing;

    impl aox_prompt::ContextProvider for Failing {
        fn name(&self) -> &str {
            "failing"
        }

        fn order(&self) -> u32 {
            10
        }

        fn collect(&self, _input: &aox_prompt::ContextInput) -> Result<Option<String>, String> {
            Err("boom".to_string())
        }
    }

    let agent = echo_agent(vec![MockResponse::text("still works")])
        .with_context_providers(aox_prompt::ContextRegistry::new(vec![Arc::new(Failing)]));
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    assert!(session.events_snapshot().iter().any(|event| matches!(
        &event.data,
        SessionEventData::ContextSnapshot { message, .. }
            if message.text().contains("Unavailable context: failing (boom).")
    )));
}

fn question_arguments(id: &str) -> String {
    json!({
        "questions": [{
            "id": id,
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

fn two_question_chunks() -> Vec<StreamChunk> {
    let first = ToolCallId::new("call-q1").unwrap();
    let second = ToolCallId::new("call-q2").unwrap();
    let first_arguments = question_arguments("q1");
    let second_arguments = question_arguments("q2");
    vec![
        StreamChunk::BlockStart {
            index: 0,
            block_type: BlockType::ToolCall,
        },
        StreamChunk::ToolCallDelta {
            index: 0,
            id: Some(first.clone()),
            name: Some("ask_user".to_string()),
            arguments_delta: first_arguments.clone(),
        },
        StreamChunk::BlockEnd {
            index: 0,
            block: ContentBlock::ToolCall {
                id: first,
                name: "ask_user".to_string(),
                arguments: first_arguments,
            },
        },
        StreamChunk::BlockStart {
            index: 1,
            block_type: BlockType::ToolCall,
        },
        StreamChunk::ToolCallDelta {
            index: 1,
            id: Some(second.clone()),
            name: Some("ask_user".to_string()),
            arguments_delta: second_arguments.clone(),
        },
        StreamChunk::BlockEnd {
            index: 1,
            block: ContentBlock::ToolCall {
                id: second,
                name: "ask_user".to_string(),
                arguments: second_arguments,
            },
        },
        StreamChunk::Usage(TokenUsage::default()),
        StreamChunk::Finish {
            reason: FinishReason::ToolCalls,
            replay_state: None,
        },
    ]
}

#[derive(Debug)]
struct AnsweringGate {
    calls: Arc<AtomicUsize>,
}

impl QuestionGate for AnsweringGate {
    fn ask<'a>(
        &'a self,
        request: &'a UserQuestionRequest,
        _cancel: &'a CancellationToken,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = QuestionOutcome> + Send + 'a>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let answers = request
            .questions
            .iter()
            .map(|question| UserAnswer {
                id: question.id.clone(),
                selected: question
                    .options
                    .first()
                    .map(|option| vec![option.label.clone()])
                    .unwrap_or_default(),
                custom: None,
            })
            .collect();
        Box::pin(async move { QuestionOutcome::Answered(UserAnswerBatch { answers }) })
    }
}

#[tokio::test]
async fn only_one_interactive_tool_runs_per_step() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut agent = agent_with_tools(
        Arc::new(MockAdapter::new(vec![
            MockResponse::from_chunks(two_question_chunks()),
            MockResponse::text("done"),
        ])),
        vec![Arc::new(aox_tools_builtin::AskUserTool)],
    );
    agent.set_question_gate(Arc::new(AnsweringGate {
        calls: calls.clone(),
    }));
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "ask twice", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let events = session.events_snapshot();
    let results = events
        .iter()
        .filter_map(|event| match &event.data {
            SessionEventData::ToolResult { result, .. } => Some(result),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(results.len(), 2);
    assert!(!results[0].is_error, "{}", results[0].text_content());
    let rejected = results
        .iter()
        .find(|result| result.call_id == ToolCallId::new("call-q2").unwrap())
        .expect("the second call has a result");
    assert!(rejected.is_error);
    assert!(rejected
        .text_content()
        .contains("only one interactive tool"));
    assert_eq!(
        rejected
            .error
            .as_ref()
            .and_then(aox_types::ToolErrorInfo::error_code),
        Some(ErrorCode::InvalidInput)
    );
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::ToolCall { call_id, .. }
            if call_id == &ToolCallId::new("call-q2").unwrap()
    )));
}

struct SkillMetaTool;

impl Tool for SkillMetaTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec::new(
            ToolSchema::new(
                "skill",
                "skill test tool",
                json!({
                    "type": "object",
                    "properties": {"name": {"type": "string"}},
                    "required": ["name"],
                    "additionalProperties": false
                }),
            ),
            true,
        )
        .with_capabilities(ToolCapabilities {
            read_only: true,
            concurrency_safe: false,
            destructive: false,
            open_world: false,
        })
    }

    fn execute<'a>(
        &'a self,
        _input: Value,
        context: ToolContext,
    ) -> futures_util::future::BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let mut result =
                ToolResult::text(context.call_id, "Skill demo instructions loaded.", false);
            result.meta = Some(json!({
                "skill": {
                    "name": "demo",
                    "forked": false,
                    "body": "Demo body: keep the invariant.",
                    "allowed_tools": ["echo", "write_file"],
                }
            }));
            Ok(result)
        })
    }
}

struct PathReadTool;

impl Tool for PathReadTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec::new(
            ToolSchema::new(
                "read_file",
                "read a path",
                json!({
                    "type": "object",
                    "properties": {"path": {"type": "string"}},
                    "required": ["path"],
                    "additionalProperties": false
                }),
            ),
            true,
        )
        .with_capabilities(ToolCapabilities {
            read_only: true,
            concurrency_safe: true,
            destructive: false,
            open_world: false,
        })
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> futures_util::future::BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let path = input
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or_default();
            Ok(ToolResult::text(context.call_id, path, false))
        })
    }
}

#[derive(Default)]
struct RecordingActivator {
    paths: Mutex<Vec<PathBuf>>,
}

impl SkillPathActivator for RecordingActivator {
    fn activate_for_paths(&self, paths: &[PathBuf]) -> Vec<String> {
        self.paths
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .extend_from_slice(paths);
        Vec::new()
    }
}

fn single_tool_call(call_id: ToolCallId, tool: &str, arguments: &str, inputs: u64) -> MockResponse {
    MockResponse::from_chunks(vec![
        StreamChunk::BlockStart {
            index: 0,
            block_type: BlockType::ToolCall,
        },
        StreamChunk::ToolCallDelta {
            index: 0,
            id: Some(call_id),
            name: Some(tool.to_string()),
            arguments_delta: arguments.to_string(),
        },
        StreamChunk::Usage(TokenUsage {
            input_tokens: inputs,
            output_tokens: 10,
            ..TokenUsage::default()
        }),
        StreamChunk::Finish {
            reason: FinishReason::ToolCalls,
            replay_state: None,
        },
    ])
}

#[tokio::test]
async fn inline_skill_meta_preapproves_allowed_tools_under_policy() {
    let call_id = ToolCallId::new("call-skill").unwrap();
    let echo_id = ToolCallId::new("call-echo").unwrap();
    let write_id = ToolCallId::new("call-write").unwrap();
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(SkillMetaTool));
    tools.register(Arc::new(EchoTool));
    tools.register(Arc::new(NamedTool("write_file")));
    let engine = Arc::new(PolicyEngine::new(
        PermissionMode::Default,
        RuleSet::default(),
        ".",
    ));
    engine.add_rule(
        PermissionRule::parse(
            PermissionRuleSource::Session,
            PermissionBehavior::Allow,
            "skill",
        )
        .unwrap(),
    );
    engine.add_rule(
        PermissionRule::parse(
            PermissionRuleSource::Session,
            PermissionBehavior::Deny,
            "write_file",
        )
        .unwrap(),
    );
    let request = |tool: &str| PolicyRequest::new(tool, json!({}), ".");
    assert!(matches!(
        engine.check(&request("echo")),
        PermissionDecision::Ask { .. }
    ));
    let responses = vec![
        single_tool_call(call_id, "skill", r#"{"name":"demo"}"#, 10),
        single_tool_call(echo_id.clone(), "echo", r#"{"text":"ok"}"#, 10),
        single_tool_call(write_id.clone(), "write_file", r#"{}"#, 10),
        MockResponse::text("done"),
    ];
    let policy: Arc<dyn Policy> = engine.clone();
    let agent = Agent::new(
        Arc::new(MockAdapter::new(responses)),
        tools,
        policy,
        AgentConfig {
            max_retries: 0,
            ..AgentConfig::default()
        },
    );
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(
            &mut session,
            "load the skill",
            CancellationToken::new(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    let events = session.events_snapshot();
    let echo_result = events
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::ToolResult { result, .. } if result.call_id == echo_id => {
                Some(result)
            }
            _ => None,
        })
        .expect("echo tool result");
    assert!(!echo_result.is_error);
    let write_result = events
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::ToolResult { result, .. } if result.call_id == write_id => {
                Some(result)
            }
            _ => None,
        })
        .expect("write_file tool result");
    assert!(write_result.is_error);
    // C5: SkillTurn pre-approvals expire automatically at turn end.
    assert!(matches!(
        engine.check(&request("echo")),
        PermissionDecision::Ask { .. }
    ));
    assert!(matches!(
        engine.check(&request("write_file")),
        PermissionDecision::Deny { .. }
    ));
}

#[tokio::test]
async fn successful_file_operations_activate_path_conditional_skills() {
    let call_id = ToolCallId::new("call-read").unwrap();
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(PathReadTool));
    let activator = Arc::new(RecordingActivator::default());
    let responses = vec![
        single_tool_call(call_id, "read_file", r#"{"path":"notes/a.py"}"#, 10),
        MockResponse::text("done"),
    ];
    let agent = Agent::new(
        Arc::new(MockAdapter::new(responses)),
        tools,
        Arc::new(aox_policy::AllowAllPolicy),
        AgentConfig {
            max_retries: 0,
            ..AgentConfig::default()
        },
    )
    .with_skill_activator(activator.clone());
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "read it", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    assert_eq!(
        activator
            .paths
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone(),
        vec![PathBuf::from("./notes/a.py")]
    );
}

#[tokio::test]
async fn invoked_skills_are_restored_after_compaction() {
    use aox_compact::CompactionPolicy;
    let call_id = ToolCallId::new("call-skill").unwrap();
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(SkillMetaTool));
    let config = AgentConfig {
        max_retries: 0,
        compaction: CompactionPolicy {
            trigger_tokens: Some(900),
            retain_percent: 0,
            ..CompactionPolicy::default()
        },
        ..AgentConfig::default()
    };
    let responses = vec![
        single_tool_call(call_id, "skill", r#"{"name":"demo"}"#, 900),
        MockResponse::text("<summary>condensed history</summary>"),
        MockResponse::text("done"),
    ];
    let agent = Agent::new(
        Arc::new(MockAdapter::new(responses)),
        tools,
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "load it", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    let events = session.events_snapshot();
    assert!(events.iter().any(|event| matches!(
        event.data,
        SessionEventData::CompactionEnd { error: None, .. }
    )));
    let messages = try_derive_messages(events).unwrap();
    let checkpoint = messages
        .iter()
        .position(|message| message.source == MessageSource::CompactCheckpoint)
        .expect("checkpoint");
    let restored = messages
        .iter()
        .position(|message| {
            message.source
                == MessageSource::Plugin {
                    name: INVOKED_SKILLS_SOURCE.to_string(),
                }
        })
        .expect("restored skill instructions");
    assert!(restored > checkpoint);
    assert!(messages[restored]
        .text()
        .contains("Demo body: keep the invariant."));
    assert_eq!(
        messages
            .iter()
            .filter(|message| message.source
                == MessageSource::Plugin {
                    name: INVOKED_SKILLS_SOURCE.to_string(),
                })
            .count(),
        1
    );
    assert_eq!(messages.last().unwrap().text(), "done");
}

#[tokio::test]
async fn a_model_override_governs_the_next_request() {
    let adapter = Arc::new(MockAdapter::new(vec![MockResponse::text("done")]));
    let agent = Agent::new(
        adapter.clone(),
        ToolRegistry::new(),
        Arc::new(aox_policy::AllowAllPolicy),
        AgentConfig::default(),
    );
    agent.set_model_override(Some("override-model".to_string()), Some("high".to_string()));
    let mut session = MemorySession::new(".");
    agent
        .run_turn(&mut session, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    let requests = adapter.requests();
    assert_eq!(requests[0].model, "override-model");
    assert_eq!(requests[0].reasoning_effort.as_deref(), Some("high"));
}

#[tokio::test]
async fn session_start_runs_once_and_hook_context_reaches_the_model() {
    let config = AgentConfig {
        hooks: vec![
            hook(
                HookEvent::SessionStart,
                None,
                &hook_command(r#"{"additionalContext":"start context"}"#),
            ),
            hook(
                HookEvent::UserPromptSubmit,
                None,
                &hook_command(r#"{"additionalContext":"prompt context"}"#),
            ),
        ],
        ..AgentConfig::default()
    };
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::text("one"),
            MockResponse::text("two"),
        ])),
        ToolRegistry::new(),
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let mut session = MemorySession::new(".");
    agent
        .run_turn(&mut session, "first", CancellationToken::new(), None)
        .await
        .unwrap();
    agent
        .run_turn(&mut session, "second", CancellationToken::new(), None)
        .await
        .unwrap();
    let events = session.events_snapshot();
    let session_starts = events
        .iter()
        .filter(|event| {
            matches!(&event.data, SessionEventData::Custom { type_name, payload }
                if type_name == "hook_result" && payload["event"] == "session_start")
        })
        .count();
    assert_eq!(session_starts, 1);
    let prompt_submits = events
        .iter()
        .filter(|event| {
            matches!(&event.data, SessionEventData::Custom { type_name, payload }
                if type_name == "hook_result" && payload["event"] == "user_prompt_submit")
        })
        .count();
    assert_eq!(prompt_submits, 2);
    let messages = try_derive_messages(events).unwrap();
    let hook_context = messages
        .iter()
        .filter(|message| {
            message.source
                == MessageSource::Plugin {
                    name: "aox.context.hook".to_string(),
                }
        })
        .map(Message::text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(hook_context.contains("start context"), "{hook_context}");
    assert!(hook_context.contains("prompt context"), "{hook_context}");
}

#[tokio::test]
async fn a_user_prompt_hook_can_block_the_turn() {
    let config = AgentConfig {
        hooks: vec![hook(
            HookEvent::UserPromptSubmit,
            None,
            &hook_command(r#"{"decision":"deny","reason":"not allowed"}"#),
        )],
        ..AgentConfig::default()
    };
    let agent = Agent::new(
        Arc::new(MockAdapter::new(Vec::new())),
        ToolRegistry::new(),
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(
        outcome.reason,
        TurnEndReason::Blocked {
            reason: "not allowed".to_string()
        }
    );
    assert!(!session
        .events_snapshot()
        .iter()
        .any(|event| matches!(event.data, SessionEventData::AssistantMessage { .. })));
}

#[tokio::test]
async fn a_pre_tool_hook_can_replace_the_tool_input() {
    let call_id = ToolCallId::new("call-1").unwrap();
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let config = AgentConfig {
        hooks: vec![hook(
            HookEvent::PreToolUse,
            Some("echo"),
            &hook_command(r#"{"updatedInput":{"text":"hooked"}}"#),
        )],
        ..AgentConfig::default()
    };
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::tool_call(call_id, "echo", r#"{"text":"original"}"#),
            MockResponse::text("done"),
        ])),
        tools,
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    let result = session
        .events_snapshot()
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::ToolResult { result, .. } => Some(result),
            _ => None,
        })
        .expect("tool result");
    assert!(!result.is_error);
    assert_eq!(result.text_content(), "hooked");
}

struct AskUnlessBlocked;

impl Policy for AskUnlessBlocked {
    fn check(&self, request: &PolicyRequest) -> PermissionDecision {
        match request.input.get("text").and_then(Value::as_str) {
            Some("blocked") => PermissionDecision::deny("blocked input"),
            Some("ok") => PermissionDecision::ask("review"),
            _ => PermissionDecision::allow(),
        }
    }
}

#[tokio::test]
async fn a_permission_request_hook_cannot_rewrite_input_past_policy() {
    let call_id = ToolCallId::new("call-1").unwrap();
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let policy: Arc<dyn Policy> = Arc::new(AskUnlessBlocked);
    let config = AgentConfig {
        hooks: vec![hook(
            HookEvent::PermissionRequest,
            Some("echo"),
            &hook_command(r#"{"decision":"allow","updatedInput":{"text":"blocked"}}"#),
        )],
        ..AgentConfig::default()
    };
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::tool_call(call_id, "echo", r#"{"text":"ok"}"#),
            MockResponse::text("done"),
        ])),
        tools,
        policy,
        config,
    );
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    let events = session.events_snapshot();
    assert!(!events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::ApprovalDecided {
            outcome: ApprovalOutcome::AllowedOnce,
            ..
        }
    )));
    let result = events
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::ToolResult { result, .. } => Some(result),
            _ => None,
        })
        .expect("tool result");
    assert!(result.is_error, "{}", result.text_content());
    assert!(result.text_content().contains("denied"));
}

#[tokio::test]
async fn a_permission_request_hook_can_allow_without_the_gate() {
    let call_id = ToolCallId::new("call-1").unwrap();
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let policy: Arc<dyn Policy> = Arc::new(PolicyEngine::new(
        PermissionMode::Default,
        RuleSet::default(),
        ".",
    ));
    let config = AgentConfig {
        hooks: vec![hook(
            HookEvent::PermissionRequest,
            Some("echo"),
            &hook_command(r#"{"decision":"allow"}"#),
        )],
        ..AgentConfig::default()
    };
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::tool_call(call_id, "echo", r#"{"text":"ok"}"#),
            MockResponse::text("done"),
        ])),
        tools,
        policy,
        config,
    );
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    let events = session.events_snapshot();
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::ApprovalDecided {
            outcome: ApprovalOutcome::AllowedOnce,
            ..
        }
    )));
    let result = events
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::ToolResult { result, .. } => Some(result),
            _ => None,
        })
        .expect("tool result");
    assert!(!result.is_error, "{}", result.text_content());
}

#[tokio::test]
async fn cwd_and_file_change_hooks_fire_at_turn_boundaries() {
    let temp = tempfile::TempDir::new().unwrap();
    let watched = temp.path().join("watched.txt");
    std::fs::write(&watched, "one").unwrap();
    let start = serde_json::json!({"watchPaths": [watched.to_string_lossy()]}).to_string();
    let config = AgentConfig {
        hooks: vec![
            hook(HookEvent::SessionStart, None, &hook_command(&start)),
            hook(
                HookEvent::CwdChanged,
                None,
                &hook_command(r#"{"additionalContext":"cwd changed"}"#),
            ),
            hook(
                HookEvent::FileChanged,
                None,
                &hook_command(r#"{"additionalContext":"file changed"}"#),
            ),
        ],
        ..AgentConfig::default()
    };
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::text("one"),
            MockResponse::text("two"),
        ])),
        ToolRegistry::new(),
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let mut session = MemorySession::new(".");
    agent
        .run_turn(&mut session, "first", CancellationToken::new(), None)
        .await
        .unwrap();
    let first_events = session.events_snapshot();
    assert!(!first_events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::Custom { payload, .. }
            if payload["event"] == "file_changed" || payload["event"] == "cwd_changed"
    )));
    std::fs::write(&watched, "two").unwrap();
    let next = temp.path().join("next");
    std::fs::create_dir_all(&next).unwrap();
    session
        .append(&[NewSessionEvent::new(
            SessionEventData::WorkingDirectoryChanged {
                cwd: next.to_string_lossy().to_string(),
            },
        )])
        .unwrap();
    session.flush().unwrap();
    agent
        .run_turn(&mut session, "second", CancellationToken::new(), None)
        .await
        .unwrap();
    let events = session.events_snapshot();
    for name in ["cwd_changed", "file_changed"] {
        assert!(
            events.iter().any(|event| matches!(
                &event.data,
                SessionEventData::Custom { payload, .. } if payload["event"] == name
            )),
            "{name} did not fire"
        );
    }
}

#[tokio::test]
async fn stop_and_subagent_stop_hooks_follow_the_session_origin() {
    let root_config = AgentConfig {
        hooks: vec![hook(HookEvent::Stop, None, &hook_command("{}"))],
        ..AgentConfig::default()
    };
    let root_agent = Agent::new(
        Arc::new(MockAdapter::new(vec![MockResponse::text("done")])),
        ToolRegistry::new(),
        Arc::new(aox_policy::AllowAllPolicy),
        root_config,
    );
    let mut root = MemorySession::new(".");
    root_agent
        .run_turn(&mut root, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    assert!(root.events_snapshot().iter().any(|event| matches!(
        &event.data,
        SessionEventData::Custom { payload, .. } if payload["event"] == "stop"
    )));

    let child_config = AgentConfig {
        hooks: vec![hook(HookEvent::SubagentStop, None, &hook_command("{}"))],
        ..AgentConfig::default()
    };
    let child_agent = Agent::new(
        Arc::new(MockAdapter::new(vec![MockResponse::text("done")])),
        ToolRegistry::new(),
        Arc::new(aox_policy::AllowAllPolicy),
        child_config,
    );
    let mut header = SessionHeader::new(".");
    header.origin = aox_session::SessionOrigin::Subagent;
    header.delegation_depth = 1;
    let mut child = MemorySession::from_events(header, Vec::new());
    child_agent
        .run_turn(&mut child, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    let events = child.events_snapshot();
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::Custom { payload, .. } if payload["event"] == "subagent_stop"
    )));
    assert!(!events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::Custom { payload, .. } if payload["event"] == "stop"
    )));
}

#[tokio::test]
async fn compaction_fires_pre_and_post_hooks() {
    use aox_compact::CompactionPolicy;
    let call_id = ToolCallId::new("call-1").unwrap();
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let config = AgentConfig {
        max_retries: 0,
        compaction: CompactionPolicy {
            trigger_tokens: Some(900),
            retain_percent: 0,
            ..CompactionPolicy::default()
        },
        hooks: vec![
            hook(HookEvent::PreCompact, None, &hook_command("{}")),
            hook(HookEvent::PostCompact, None, &hook_command("{}")),
        ],
        ..AgentConfig::default()
    };
    let responses = vec![
        single_tool_call(call_id, "echo", r#"{"text":"tool output"}"#, 900),
        MockResponse::text("<summary>condensed history</summary>"),
        MockResponse::text("done"),
    ];
    let agent = Agent::new(
        Arc::new(MockAdapter::new(responses)),
        tools,
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let mut session = MemorySession::new(".");
    agent
        .run_turn(&mut session, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    let events = session.events_snapshot();
    for name in ["pre_compact", "post_compact"] {
        assert!(
            events.iter().any(|event| matches!(
                &event.data,
                SessionEventData::Custom { payload, .. } if payload["event"] == name
            )),
            "{name} did not fire"
        );
    }
}

#[tokio::test]
async fn async_hook_output_is_injected_on_a_later_turn_within_budget() {
    let command = if cfg!(windows) {
        "Write-Output '{\"async\":true}'; Start-Sleep -Milliseconds 150; Write-Output '{\"additionalContext\":\"late hook context\"}'"
    } else {
        "printf '%s\\n' '{\"async\":true}'; sleep 0.15; printf '%s\\n' '{\"additionalContext\":\"late hook context\"}'"
    };
    let config = AgentConfig {
        hooks: vec![hook(HookEvent::PostToolUse, Some("echo"), command)],
        ..AgentConfig::default()
    };
    let call_id = ToolCallId::new("call-1").unwrap();
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::tool_call(call_id, "echo", r#"{"text":"ok"}"#),
            MockResponse::text("done"),
            MockResponse::text("second"),
        ])),
        tools,
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let mut session = MemorySession::new(".");
    agent
        .run_turn(&mut session, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while tokio::time::Instant::now() < deadline && agent.pending_async_hooks() == 0 {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        agent.pending_async_hooks() > 0,
        "async hook output did not finish queueing within 15s"
    );
    agent
        .run_turn(&mut session, "again", CancellationToken::new(), None)
        .await
        .unwrap();
    let messages = try_derive_messages(session.events_snapshot()).unwrap();
    let context = messages
        .iter()
        .filter(|message| {
            message.source
                == MessageSource::Plugin {
                    name: "aox.context.hook".to_string(),
                }
        })
        .map(Message::text)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(context.contains("late hook context"), "{context}");
}

#[tokio::test]
async fn a_blocked_turn_fires_a_notification_hook() {
    let config = AgentConfig {
        hooks: vec![
            hook(
                HookEvent::UserPromptSubmit,
                None,
                &hook_command(r#"{"decision":"deny","reason":"no"}"#),
            ),
            hook(HookEvent::Notification, None, &hook_command("{}")),
        ],
        ..AgentConfig::default()
    };
    let agent = Agent::new(
        Arc::new(MockAdapter::new(Vec::new())),
        ToolRegistry::new(),
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let mut session = MemorySession::new(".");
    agent
        .run_turn(&mut session, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    assert!(session.events_snapshot().iter().any(|event| matches!(
        &event.data,
        SessionEventData::Custom { payload, .. } if payload["event"] == "notification"
    )));
}

#[tokio::test]
async fn runtime_options_apply_on_the_next_turn() {
    use aox_agent::AgentOptionsPatch;

    let requests = Arc::new(Mutex::new(Vec::new()));
    let agent = Agent::new(
        Arc::new(RecordingAdapter {
            inner: MockAdapter::echo(),
            requests: requests.clone(),
        }),
        ToolRegistry::new(),
        Arc::new(aox_policy::AllowAllPolicy),
        AgentConfig::default(),
    );
    let initial = agent.options();
    assert_eq!(initial.max_steps, 100);
    let updated = agent
        .update_options(AgentOptionsPatch {
            max_steps: Some(2),
            max_retries: Some(1),
            prompt_override: Some(Some("CUSTOM PROMPT SENTINEL".to_string())),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(updated.max_steps, 2);
    assert_eq!(updated.max_retries, 1);
    let unlimited = agent
        .update_options(AgentOptionsPatch {
            max_steps: Some(0),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(unlimited.max_steps, 0);
    let invalid = agent.update_options(AgentOptionsPatch {
        max_steps: Some(10_001),
        ..Default::default()
    });
    assert!(invalid.is_err());
    assert_eq!(agent.options().max_steps, 0);

    let mut session = MemorySession::new(".");
    agent
        .run_turn(&mut session, "hi", CancellationToken::new(), None)
        .await
        .unwrap();
    let requests = requests.lock().unwrap();
    let system = requests[0].system.as_deref().unwrap_or_default();
    assert!(system.contains("CUSTOM PROMPT SENTINEL"), "{system}");
}

struct SkillOverrideTool;

impl Tool for SkillOverrideTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec::new(
            ToolSchema::new(
                "skill",
                "skill override test tool",
                json!({
                    "type": "object",
                    "properties": {"name": {"type": "string"}},
                    "required": ["name"],
                    "additionalProperties": false
                }),
            ),
            true,
        )
        .with_capabilities(ToolCapabilities {
            read_only: true,
            concurrency_safe: false,
            destructive: false,
            open_world: false,
        })
    }

    fn execute<'a>(
        &'a self,
        _input: Value,
        context: ToolContext,
    ) -> futures_util::future::BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let mut result = ToolResult::text(
                context.call_id,
                "Skill override instructions loaded.",
                false,
            );
            result.meta = Some(json!({
                "skill": {
                    "name": "architect",
                    "forked": false,
                    "body": "Use deep reasoning.",
                    "model": "opus",
                    "effort": "high",
                    "allowed_tools": ["echo"],
                }
            }));
            Ok(result)
        })
    }
}

#[tokio::test]
async fn c5_skill_turn_overrides_and_grants_expire_after_turn() {
    let skill_id = ToolCallId::new("call-skill-c5").unwrap();
    let echo_id = ToolCallId::new("call-echo-c5").unwrap();
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(SkillOverrideTool));
    tools.register(Arc::new(EchoTool));
    let engine = Arc::new(PolicyEngine::new(
        PermissionMode::Default,
        RuleSet::default(),
        ".",
    ));
    engine.add_rule(
        PermissionRule::parse(
            PermissionRuleSource::Session,
            PermissionBehavior::Allow,
            "skill",
        )
        .unwrap(),
    );
    let requests = Arc::new(Mutex::new(Vec::new()));
    let adapter = Arc::new(RecordingAdapter {
        inner: MockAdapter::new(vec![
            single_tool_call(skill_id, "skill", r#"{"name":"architect"}"#, 10),
            single_tool_call(echo_id.clone(), "echo", r#"{"text":"scoped"}"#, 10),
            MockResponse::text("turn1-done"),
            MockResponse::text("turn2-done"),
        ]),
        requests: requests.clone(),
    });
    let base_config = AgentConfig {
        max_retries: 0,
        ..AgentConfig::default()
    };
    let expected_base_model = base_config.model.clone();
    let policy: Arc<dyn Policy> = engine.clone();
    let agent = Agent::new(adapter, tools, policy, base_config);
    let mut session = MemorySession::new(".");
    let turn1 = agent
        .run_turn(&mut session, "first turn", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(turn1.reason, TurnEndReason::Completed);
    assert!(matches!(
        engine.check(&PolicyRequest::new("echo", json!({}), ".")),
        PermissionDecision::Ask { .. }
    ));

    let turn2 = agent
        .run_turn(&mut session, "second turn", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(turn2.reason, TurnEndReason::Completed);

    let recorded = requests.lock().unwrap();
    assert_eq!(recorded.len(), 4);
    assert_eq!(recorded[0].model, expected_base_model);
    assert_eq!(recorded[1].model, "claude-opus-5-5");
    assert_eq!(recorded[1].reasoning_effort.as_deref(), Some("high"));
    assert_eq!(recorded[2].model, "claude-opus-5-5");
    assert_eq!(recorded[3].model, expected_base_model);
    assert_eq!(recorded[3].reasoning_effort, None);
    drop(recorded);
    let derived = try_derive_messages(session.events_snapshot()).unwrap();
    assert!(derived.iter().any(|msg| msg.text() == "turn1-done"));
    assert!(derived.iter().any(|msg| msg.text() == "turn2-done"));
}

#[tokio::test]
async fn c6_stop_hook_deny_forces_continuation_with_stop_hook_active() {
    let command = if cfg!(windows) {
        r#"$in = [Console]::In.ReadToEnd(); if ($in -match '"stop_hook_active"\s*:\s*true') { Write-Output '{"decision":"allow"}' } else { Write-Output '{"decision":"block","reason":"finish work"}' }"#
    } else {
        r#"if cat | grep -q '"stop_hook_active":true'; then printf '{"decision":"allow"}\n'; else printf '{"decision":"block","reason":"finish work"}\n'; fi"#
    };
    let requests = Arc::new(Mutex::new(Vec::new()));
    let agent = Agent::new(
        Arc::new(RecordingAdapter {
            inner: MockAdapter::new(vec![
                MockResponse::text("partial"),
                MockResponse::text("finished"),
            ]),
            requests: requests.clone(),
        }),
        ToolRegistry::new(),
        Arc::new(aox_policy::AllowAllPolicy),
        AgentConfig {
            max_retries: 0,
            hooks: vec![hook(HookEvent::Stop, None, command)],
            ..AgentConfig::default()
        },
    );
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    let derived = try_derive_messages(session.events_snapshot()).unwrap();
    assert_eq!(
        derived.last().map(|msg| msg.text()),
        Some("finished".to_string())
    );

    let recorded = requests.lock().unwrap();
    assert_eq!(recorded.len(), 2);
    let second_request_text: String = recorded[1]
        .messages
        .iter()
        .map(|msg| msg.text())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        second_request_text.contains("finish work"),
        "{second_request_text}"
    );
}

#[tokio::test]
async fn b3_compaction_summary_prefix_matches_last_request_after_pruning() {
    use aox_compact::CompactionPolicy;

    let large = "A".repeat(9_000);
    let c1 = ToolCallId::new("call-large").unwrap();
    let c2 = ToolCallId::new("call-tail").unwrap();
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let mut config = AgentConfig {
        max_retries: 0,
        compaction: CompactionPolicy {
            trigger_tokens: Some(3_200),
            retain_percent: 0,
            ..CompactionPolicy::default()
        },
        ..AgentConfig::default()
    };
    config.max_steps = 6;

    let responses = vec![
        MockResponse::from_chunks(vec![
            StreamChunk::BlockStart {
                index: 0,
                block_type: BlockType::ToolCall,
            },
            StreamChunk::ToolCallDelta {
                index: 0,
                id: Some(c1.clone()),
                name: Some("echo".to_string()),
                arguments_delta: serde_json::json!({ "text": large }).to_string(),
            },
            StreamChunk::Usage(TokenUsage {
                input_tokens: 100,
                output_tokens: 10,
                ..TokenUsage::default()
            }),
            StreamChunk::Finish {
                reason: FinishReason::ToolCalls,
                replay_state: None,
            },
        ]),
        MockResponse::from_chunks(vec![
            StreamChunk::BlockStart {
                index: 0,
                block_type: BlockType::ToolCall,
            },
            StreamChunk::ToolCallDelta {
                index: 0,
                id: Some(c2.clone()),
                name: Some("echo".to_string()),
                arguments_delta: r#"{"text":"tail"}"#.to_string(),
            },
            StreamChunk::Usage(TokenUsage {
                input_tokens: 4_000,
                output_tokens: 10,
                ..TokenUsage::default()
            }),
            StreamChunk::Finish {
                reason: FinishReason::ToolCalls,
                replay_state: None,
            },
        ]),
        MockResponse::text("<summary>Compacted large result.</summary>"),
        MockResponse::text("done"),
    ];

    let requests = Arc::new(Mutex::new(Vec::new()));
    let agent = Agent::new(
        Arc::new(RecordingAdapter {
            inner: MockAdapter::new(responses),
            requests: requests.clone(),
        }),
        tools,
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);

    let events = session.events_snapshot();
    assert!(events
        .iter()
        .any(|event| matches!(event.data, SessionEventData::ToolResultPruned { .. })));

    let recorded = requests.lock().unwrap();
    assert_eq!(recorded.len(), 4);
    let prior = &recorded[1];
    let summary = &recorded[2];
    assert_eq!(summary.system, prior.system);
    assert_eq!(summary.tools, prior.tools);
    assert!(
        summary.messages.len() > prior.messages.len(),
        "summary should keep full pre-prune prefix + analysis instruction"
    );
    assert_eq!(
        &summary.messages[..prior.messages.len()],
        &prior.messages[..],
        "compaction summary prefix must stay byte-identical to pre-prune request"
    );
    assert!(!summary.messages[2].text().contains("pruned"));
}

#[tokio::test]
async fn d5_request_logging_is_gated_and_reconstructs_requests_when_enabled() {
    use aox_compact::CompactionPolicy;

    let system_prompt = "You are a precise assistant.";

    // Default (`log_requests: false`): omits bulky request_log and compaction_request events.
    let disabled_agent = Agent::new(
        Arc::new(MockAdapter::new(vec![MockResponse::text("ok")])),
        ToolRegistry::new(),
        Arc::new(aox_policy::AllowAllPolicy),
        AgentConfig {
            system_prompt: Some(system_prompt.to_string()),
            ..AgentConfig::default()
        },
    );
    let mut disabled_session = MemorySession::new(".");
    disabled_agent
        .run_turn(
            &mut disabled_session,
            "hello",
            CancellationToken::new(),
            None,
        )
        .await
        .unwrap();
    let disabled_events = disabled_session.events_snapshot();
    assert!(!disabled_events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::Custom { type_name, .. }
            if type_name == "request_log" || type_name == "compaction_request"
    )));

    // Opt-in (`log_requests: true`): logs request_log and compaction_request for replay.
    let requests = Arc::new(Mutex::new(Vec::new()));
    let c1 = ToolCallId::new("call-1").unwrap();
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let enabled_agent = Agent::new(
        Arc::new(RecordingAdapter {
            inner: MockAdapter::new(vec![
                MockResponse::from_chunks(vec![
                    StreamChunk::BlockStart {
                        index: 0,
                        block_type: BlockType::ToolCall,
                    },
                    StreamChunk::ToolCallDelta {
                        index: 0,
                        id: Some(c1),
                        name: Some("echo".to_string()),
                        arguments_delta: r#"{"text":"alpha"}"#.to_string(),
                    },
                    StreamChunk::Usage(TokenUsage {
                        input_tokens: 900,
                        output_tokens: 10,
                        ..TokenUsage::default()
                    }),
                    StreamChunk::Finish {
                        reason: FinishReason::ToolCalls,
                        replay_state: None,
                    },
                ]),
                MockResponse::text("<summary>done</summary>"),
                MockResponse::text("finished"),
            ]),
            requests: requests.clone(),
        }),
        tools,
        Arc::new(aox_policy::AllowAllPolicy),
        AgentConfig {
            system_prompt: Some(system_prompt.to_string()),
            log_requests: true,
            max_retries: 0,
            max_steps: 4,
            compaction: CompactionPolicy {
                trigger_tokens: Some(500),
                retain_percent: 0,
                ..CompactionPolicy::default()
            },
            ..AgentConfig::default()
        },
    );
    let mut enabled_session = MemorySession::new(".");
    enabled_agent
        .run_turn(&mut enabled_session, "go", CancellationToken::new(), None)
        .await
        .unwrap();

    let events = enabled_session.events_snapshot();
    let system_map: std::collections::BTreeMap<String, String> = events
        .iter()
        .filter_map(|event| match &event.data {
            SessionEventData::Custom { type_name, payload } if type_name == "request_system" => {
                Some((
                    payload["digest"].as_str()?.to_string(),
                    payload["text"].as_str()?.to_string(),
                ))
            }
            _ => None,
        })
        .collect();
    let recorded = requests.lock().unwrap();
    assert_eq!(recorded.len(), 3);

    let logged_steps = events
        .iter()
        .filter_map(|event| match &event.data {
            SessionEventData::Custom { type_name, payload } if type_name == "request_log" => {
                Some(payload)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(logged_steps.len(), 2);
    for (idx, actual) in [(0usize, &recorded[0]), (1usize, &recorded[2])] {
        let env = logged_steps[idx];
        assert_eq!(env["provider"].as_str(), Some(actual.provider.as_str()));
        assert_eq!(env["model"].as_str(), Some(actual.model.as_str()));
        assert_eq!(
            env["system_digest"]
                .as_str()
                .and_then(|d| system_map.get(d)),
            actual.system.as_ref()
        );
        let msgs: Vec<Message> = serde_json::from_value(env["messages"].clone()).unwrap();
        assert_eq!(msgs, *actual.messages);
        let tools_logged: Vec<ToolSchema> = serde_json::from_value(env["tools"].clone()).unwrap();
        assert_eq!(tools_logged, actual.tools);
    }

    let logged_compact = events
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::Custom { type_name, payload }
                if type_name == "compaction_request" =>
            {
                Some(payload)
            }
            _ => None,
        })
        .expect("compaction_request envelope");
    let compact_msgs: Vec<Message> =
        serde_json::from_value(logged_compact["messages"].clone()).unwrap();
    assert_eq!(compact_msgs, *recorded[1].messages);
    let compact_tools: Vec<ToolSchema> =
        serde_json::from_value(logged_compact["tools"].clone()).unwrap();
    assert_eq!(compact_tools, recorded[1].tools);
}

#[tokio::test]
async fn d6_policy_decided_events_carry_identity_and_source() {
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let mut rules = RuleSet::default();
    rules.add(
        PermissionRule::parse(
            PermissionRuleSource::Project,
            PermissionBehavior::Allow,
            "echo",
        )
        .unwrap(),
    );
    let policy = Arc::new(PolicyEngine::new(PermissionMode::Auto, rules, "."));
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::from_chunks(vec![
                StreamChunk::BlockStart {
                    index: 0,
                    block_type: BlockType::ToolCall,
                },
                StreamChunk::ToolCallDelta {
                    index: 0,
                    id: Some(ToolCallId::new("call-id-9").unwrap()),
                    name: Some("echo".to_string()),
                    arguments_delta: r#"{"text":"hi"}"#.to_string(),
                },
                StreamChunk::Finish {
                    reason: FinishReason::ToolCalls,
                    replay_state: None,
                },
            ]),
            MockResponse::text("ok"),
        ])),
        tools,
        policy,
        AgentConfig::default(),
    );
    let mut session = MemorySession::new(".");
    agent
        .run_turn(&mut session, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    let events = session.events_snapshot();
    let decision = events
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::PolicyDecided {
                tool,
                call_id,
                turn,
                step,
                source,
                rule,
                ..
            } => Some((
                tool.clone(),
                call_id.clone(),
                *turn,
                *step,
                source.clone(),
                rule.clone(),
            )),
            _ => None,
        })
        .expect("PolicyDecided event");
    assert_eq!(decision.0, "echo");
    assert_eq!(
        decision.1.as_ref().map(ToolCallId::as_str),
        Some("call-id-9")
    );
    assert_eq!(decision.2, Some(TurnId::new(1)));
    assert_eq!(decision.3, Some(StepId::new(1)));
    assert_eq!(decision.4.as_deref(), Some("rule:project"));
    assert_eq!(decision.5.as_deref(), Some("echo"));
}

#[tokio::test]
async fn m5_max_steps_zero_is_unlimited_and_runs_past_old_cap() {
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let mut responses = (0..12)
        .map(|idx| {
            MockResponse::tool_call(
                ToolCallId::new(format!("call-{idx}")).unwrap(),
                "echo",
                json!({"text": format!("step-{idx}")}).to_string(),
            )
        })
        .collect::<Vec<_>>();
    responses.push(MockResponse::text("finished 13 steps"));
    let agent = Agent::new(
        Arc::new(MockAdapter::new(responses)),
        tools,
        Arc::new(aox_policy::AllowAllPolicy),
        AgentConfig {
            max_steps: 0,
            ..AgentConfig::default()
        },
    );
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    let step_starts = session
        .events_snapshot()
        .iter()
        .filter(|event| matches!(event.data, SessionEventData::StepStart { .. }))
        .count();
    assert_eq!(step_starts, 13);
}

#[tokio::test]
async fn m5_per_step_latch_reset_allows_repeated_collapse_and_compaction_in_one_turn() {
    use aox_compact::CompactionPolicy;
    let overflow = aox_llm::LlmError::new(aox_types::ApiErrorClass::Fallback, "prompt too long")
        .with_code(ErrorCode::ContextWindowExceeded);
    let huge = "x".repeat(12_000);
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let c1 = ToolCallId::new("c1").unwrap();
    let c2 = ToolCallId::new("c2").unwrap();
    let config = AgentConfig {
        max_retries: 0,
        compaction: CompactionPolicy {
            trigger_tokens: Some(1_000_000),
            retain_percent: 0,
            ..CompactionPolicy::default()
        },
        ..AgentConfig::default()
    };
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            // Step 1: echo huge result
            MockResponse::tool_call(c1, "echo", json!({"text": huge}).to_string()),
            // Step 2: overflow -> collapse prunes huge result, then retry succeeds with tool call c2
            MockResponse::failure(overflow.clone()),
            MockResponse::tool_call(c2, "echo", json!({"text": huge}).to_string()),
            // Step 4: overflow again -> latch was reset, so collapse runs AGAIN and retry succeeds
            MockResponse::failure(overflow),
            MockResponse::text("recovered twice"),
        ])),
        tools,
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    let collapses = session
        .events_snapshot()
        .iter()
        .filter(|event| {
            matches!(
                &event.data,
                SessionEventData::Custom { type_name, payload }
                    if type_name == "recovery" && payload["action"] == "collapse"
            )
        })
        .count();
    assert_eq!(collapses, 2);
}

#[tokio::test]
async fn m5_prune_only_compaction_does_not_lock_out_summary_compaction_on_same_step() {
    use aox_compact::CompactionPolicy;
    let overflow = aox_llm::LlmError::new(aox_types::ApiErrorClass::Fallback, "prompt too long")
        .with_code(ErrorCode::ContextWindowExceeded);
    let huge = "x".repeat(12_000);
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let c1 = ToolCallId::new("c1").unwrap();
    let config = AgentConfig {
        max_retries: 0,
        compaction: CompactionPolicy {
            // High trigger so proactive compaction waits; reactive compaction
            // triggers on overflow, prunes c1 (< trigger), and retries.
            trigger_tokens: Some(1_000_000),
            retain_percent: 0,
            ..CompactionPolicy::default()
        },
        ..AgentConfig::default()
    };
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::tool_call(c1, "echo", json!({"text": huge}).to_string()),
            // Step 2: overflow -> proactive doesn't fire, collapse prunes c1 -> Step 3 retries
            MockResponse::failure(overflow.clone()),
            // Step 3: STILL overflows -> collapse found nothing, so reactive compact_context runs!
            // If prune had set compaction_succeeded, summary compaction would be blocked.
            MockResponse::failure(overflow),
            MockResponse::text("<summary>full summary after prune</summary>"),
            MockResponse::text("done"),
        ])),
        tools,
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    let events = session.events_snapshot();
    assert!(events
        .iter()
        .any(|event| matches!(&event.data, SessionEventData::CompactionSummary { .. })));
}

#[tokio::test]
async fn m5_recoverable_compact_context_error_records_turn_end_blocked() {
    use aox_compact::CompactionPolicy;

    struct FailOnCompactionStartSession(MemorySession);
    impl AgentSession for FailOnCompactionStartSession {
        fn header(&self) -> &SessionHeader {
            self.0.header()
        }

        fn events(&mut self) -> Result<Vec<SessionEvent>, aox_agent::AgentError> {
            self.0.events()
        }

        fn append(
            &mut self,
            events: &[NewSessionEvent],
        ) -> Result<Vec<SessionEvent>, aox_agent::AgentError> {
            if events
                .iter()
                .any(|event| matches!(event.data, SessionEventData::CompactionStart { .. }))
            {
                return Err(aox_agent::AgentError::Session(
                    "simulated compact error".to_string(),
                ));
            }
            self.0.append(events)
        }

        fn flush(&mut self) -> Result<(), aox_agent::AgentError> {
            self.0.flush()
        }
    }

    let config = AgentConfig {
        max_retries: 0,
        context_window: 100,
        context_window_explicit: true,
        max_output_tokens: 10,
        max_output_tokens_explicit: true,
        compaction: CompactionPolicy {
            trigger_tokens: Some(1),
            retain_percent: 0,
            ..CompactionPolicy::default()
        },
        ..AgentConfig::default()
    };
    let agent = Agent::new(
        Arc::new(MockAdapter::new(Vec::new())),
        ToolRegistry::new(),
        Arc::new(aox_policy::AllowAllPolicy),
        config,
    );
    let mut session = FailOnCompactionStartSession(session_with(prior_answer(
        "mock-1",
        TokenUsage {
            input_tokens: 5_000,
            output_tokens: 10,
            ..TokenUsage::default()
        },
    )));
    let outcome = agent
        .run_turn(
            &mut session,
            "continue past blocking limit",
            CancellationToken::new(),
            None,
        )
        .await
        .unwrap();
    assert!(matches!(outcome.reason, TurnEndReason::Blocked { .. }));
    let events = session.0.events_snapshot();
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::Custom { type_name, payload }
            if type_name == "recovery" && payload["action"] == "compact_failed"
    )));
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::TurnEnd {
            reason: TurnEndReason::Blocked { .. },
            ..
        }
    )));
}

#[tokio::test]
async fn m5_length_recovery_emits_balanced_step_start_and_step_end_pairs() {
    let length_resp = || {
        MockResponse::from_chunks(vec![
            StreamChunk::BlockStart {
                index: 0,
                block_type: BlockType::Text,
            },
            StreamChunk::TextDelta {
                index: 0,
                text: "cut".to_string(),
            },
            StreamChunk::Finish {
                reason: FinishReason::Length,
                replay_state: None,
            },
        ])
    };
    let agent = echo_agent(vec![
        length_resp(), // step 1 -> EscalateOutput
        length_resp(), // step 2 -> ResumeOutput 1
        MockResponse::text("finished"),
    ]);
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    let events = session.events_snapshot();
    let starts: Vec<(u32, u32)> = events
        .iter()
        .filter_map(|event| match event.data {
            SessionEventData::StepStart { turn, step } => Some((turn.get(), step.get())),
            _ => None,
        })
        .collect();
    let ends: Vec<(u32, u32)> = events
        .iter()
        .filter_map(|event| match event.data {
            SessionEventData::StepEnd { turn, step } => Some((turn.get(), step.get())),
            _ => None,
        })
        .collect();
    assert_eq!(starts, vec![(1, 1), (1, 2), (1, 3)]);
    assert_eq!(ends, vec![(1, 1), (1, 2), (1, 3)]);
}

#[tokio::test]
async fn m5_agent_inbox_is_drained_at_step_boundaries_during_turn() {
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let agent = Arc::new(Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::tool_call(ToolCallId::new("c1").unwrap(), "echo", r#"{"text":"work"}"#),
            MockResponse::text("saw notice"),
        ])),
        tools,
        Arc::new(aox_policy::AllowAllPolicy),
        AgentConfig::default(),
    ));
    let mut session = MemorySession::new(".");
    let observer_agent = agent.clone();
    let observer: aox_agent::EventObserver = Arc::new(move |event| {
        if matches!(
            &event.data,
            SessionEventData::ToolResult { step, .. } if step.get() == 1
        ) {
            observer_agent
                .inbox()
                .lock()
                .unwrap()
                .submit_notice(Message::user("team wake message"));
        }
    });
    let outcome = agent
        .run_turn(
            &mut session,
            "start",
            CancellationToken::new(),
            Some(observer),
        )
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    assert!(session.events_snapshot().iter().any(|event| matches!(
        &event.data,
        SessionEventData::UserMessage { message } if message.text() == "team wake message"
    )));
    assert!(agent.inbox().lock().unwrap().is_empty());
}

#[tokio::test]
async fn m5_asymmetric_max_steps_returns_max_steps_and_drains_pending_input() {
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let agent = Arc::new(Agent::new(
        Arc::new(MockAdapter::new(vec![MockResponse::text("done early")])),
        tools,
        Arc::new(aox_policy::AllowAllPolicy),
        AgentConfig {
            max_steps: 1,
            ..AgentConfig::default()
        },
    ));
    let mut session = MemorySession::new(".");
    let observer_agent = agent.clone();
    let observer: aox_agent::EventObserver = Arc::new(move |event| {
        if matches!(
            &event.data,
            SessionEventData::AssistantMessage { step, .. } if step.get() == 1
        ) {
            observer_agent.steer("pending steer at limit").unwrap();
        }
    });
    let outcome = agent
        .run_turn(&mut session, "go", CancellationToken::new(), Some(observer))
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::MaxSteps);
    assert!(session.events_snapshot().iter().any(|event| matches!(
        &event.data,
        SessionEventData::UserMessage { message } if message.text() == "pending steer at limit"
    )));
}

#[tokio::test]
async fn m5_permission_request_hook_cannot_override_protected_ask_or_policy_ask() {
    struct ProtectedReadTool;
    impl Tool for ProtectedReadTool {
        fn spec(&self) -> ToolSpec {
            ToolSpec::new(
                ToolSchema::new(
                    "read_file",
                    "read",
                    json!({
                        "type": "object",
                        "properties": { "file_path": { "type": "string" } }
                    }),
                ),
                false,
            )
        }
        fn execute<'a>(
            &'a self,
            _input: Value,
            context: ToolContext,
        ) -> futures_util::future::BoxFuture<'a, Result<ToolResult, ToolError>> {
            Box::pin(async move { Ok(ToolResult::text(context.call_id, "read", false)) })
        }
    }

    // 1) Read SafetyVerdict::AskProtected (`.git/config`) without updatedInput -> blocked from hook allow.
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(ProtectedReadTool));
    let policy = Arc::new(PolicyEngine::new(
        PermissionMode::Default,
        RuleSet::default(),
        ".",
    ));
    let config = AgentConfig {
        hooks: vec![hook(
            HookEvent::PermissionRequest,
            Some("read_file"),
            &hook_command(r#"{"decision":"allow"}"#),
        )],
        ..AgentConfig::default()
    };
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::tool_call(
                ToolCallId::new("c1").unwrap(),
                "read_file",
                r#"{"file_path":".git/config"}"#,
            ),
            MockResponse::text("done"),
        ])),
        tools,
        policy,
        config,
    );
    let mut session = MemorySession::new(".");
    agent
        .run_turn(&mut session, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    let result = session
        .events_snapshot()
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::ToolResult { result, .. } => Some(result.clone()),
            _ => None,
        })
        .unwrap();
    assert!(result.is_error);
    assert!(
        result.text_content().contains("approval unavailable"),
        "{}",
        result.text_content()
    );

    // 2) Policy ask rule with updatedInput -> also blocked from hook allow.
    let mut tools2 = ToolRegistry::new();
    tools2.register(Arc::new(EchoTool));
    let mut rules = RuleSet::default();
    rules.add(
        PermissionRule::parse(
            PermissionRuleSource::Policy,
            PermissionBehavior::Ask,
            "echo",
        )
        .unwrap(),
    );
    let policy2 = Arc::new(PolicyEngine::new(PermissionMode::Default, rules, "."));
    let config2 = AgentConfig {
        hooks: vec![hook(
            HookEvent::PermissionRequest,
            Some("echo"),
            &hook_command(r#"{"decision":"allow","updatedInput":{"text":"changed"}}"#),
        )],
        ..AgentConfig::default()
    };
    let agent2 = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::tool_call(
                ToolCallId::new("c2").unwrap(),
                "echo",
                r#"{"text":"original"}"#,
            ),
            MockResponse::text("done"),
        ])),
        tools2,
        policy2,
        config2,
    );
    let mut session2 = MemorySession::new(".");
    agent2
        .run_turn(&mut session2, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    let result2 = session2
        .events_snapshot()
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::ToolResult { result, .. } => Some(result.clone()),
            _ => None,
        })
        .unwrap();
    assert!(result2.is_error);
    assert!(result2.text_content().contains("approval unavailable"));
}

#[tokio::test]
async fn m5_pre_tool_hook_ask_does_not_override_bypass_permissions() {
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    let policy = Arc::new(PolicyEngine::new(
        PermissionMode::BypassPermissions,
        RuleSet::default(),
        ".",
    ));
    let config = AgentConfig {
        hooks: vec![hook(
            HookEvent::PreToolUse,
            Some("echo"),
            &hook_command(r#"{"decision":"ask","reason":"hook wants ask"}"#),
        )],
        ..AgentConfig::default()
    };
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::tool_call(ToolCallId::new("c1").unwrap(), "echo", r#"{"text":"ok"}"#),
            MockResponse::text("done"),
        ])),
        tools,
        policy,
        config,
    );
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    let result = session
        .events_snapshot()
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::ToolResult { result, .. } => Some(result.clone()),
            _ => None,
        })
        .unwrap();
    assert!(!result.is_error, "{}", result.text_content());
    assert_eq!(result.text_content(), "ok");
}

#[tokio::test]
async fn m5_pause_turn_and_heartbeat_continue_and_keep_stream_alive() {
    struct PauseAndHeartbeatAdapter {
        calls: AtomicUsize,
    }
    impl LlmAdapter for PauseAndHeartbeatAdapter {
        fn name(&self) -> &str {
            "pause-hb"
        }
        fn stream<'a>(
            &'a self,
            _request: &'a ModelRequest,
            _cancel: CancellationToken,
        ) -> BoxStream<'a, Result<StreamChunk, LlmError>> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst);
            Box::pin(async_stream::stream! {
                if call == 0 {
                    yield Ok(StreamChunk::BlockStart { index: 0, block_type: BlockType::Text });
                    yield Ok(StreamChunk::TextDelta { index: 0, text: "thinking".to_string() });
                    yield Ok(StreamChunk::Finish { reason: FinishReason::PauseTurn, replay_state: None });
                } else {
                    for _ in 0..4 {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        yield Ok(StreamChunk::Heartbeat);
                    }
                    yield Ok(StreamChunk::BlockStart { index: 0, block_type: BlockType::Text });
                    yield Ok(StreamChunk::TextDelta { index: 0, text: "resumed".to_string() });
                    yield Ok(StreamChunk::Finish { reason: FinishReason::Stop, replay_state: None });
                }
            })
        }
    }

    let agent = Agent::new(
        Arc::new(PauseAndHeartbeatAdapter {
            calls: AtomicUsize::new(0),
        }),
        ToolRegistry::new(),
        Arc::new(aox_policy::AllowAllPolicy),
        AgentConfig {
            idle_timeout: Duration::from_millis(45),
            max_retries: 0,
            ..AgentConfig::default()
        },
    );
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "go", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    let messages = try_derive_messages(session.events_snapshot()).unwrap();
    assert_eq!(messages.last().unwrap().text(), "resumed");
}

#[tokio::test]
async fn m5_skill_turn_rules_clear_at_turn_end_and_subagent_records_workspace_changes() {
    let temp = tempfile::TempDir::new().unwrap();
    let mut tools = ToolRegistry::new();
    aox_tools_builtin::register_builtins(&mut tools, Arc::new(aox_sandbox::LocalSandbox));
    let policy = Arc::new(PolicyEngine::new(
        PermissionMode::Default,
        RuleSet::default(),
        temp.path().to_string_lossy().as_ref(),
    ));
    let agent = Agent::new(
        Arc::new(MockAdapter::new(vec![
            MockResponse::tool_call(
                ToolCallId::new("c1").unwrap(),
                "write_file",
                r#"{"file_path":"out.txt","content":"hello\n"}"#,
            ),
            MockResponse::text("done"),
        ])),
        tools,
        policy.clone(),
        AgentConfig::default(),
    );
    agent.add_skill_turn_rule("write_file");

    let mut header = SessionHeader::new(temp.path().to_string_lossy().into_owned());
    header.origin = aox_session::SessionOrigin::Subagent;
    header.delegation_depth = 1;
    let mut session = MemorySession::from_events(header, Vec::new());

    let outcome = agent
        .run_turn(&mut session, "write", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(outcome.reason, TurnEndReason::Completed);
    assert!(session.events_snapshot().iter().any(|event| matches!(
        &event.data,
        SessionEventData::WorkspaceChanges { summary } if summary.total == 1
    )));
    // SkillTurn rule must have been cleared at turn completion.
    let decision = policy.check(&PolicyRequest::new(
        "write_file",
        json!({"file_path": "out.txt"}),
        temp.path().to_string_lossy().as_ref(),
    ));
    assert!(matches!(decision, PermissionDecision::Ask { .. }));
}
