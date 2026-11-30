use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aox_agent::{Agent, AgentConfig, MemorySession};
use aox_llm::{BlockType, FinishReason, LlmAdapter, LlmError, ModelRequest, StreamChunk};
use aox_policy::AllowAllPolicy;
use aox_session::{try_derive_messages, SessionEvent, SessionEventData, TurnEndReason};
use aox_tools::{Tool, ToolCapabilities, ToolContext, ToolError, ToolRegistry, ToolSpec};
use aox_types::{ContentBlock, ErrorCode, TokenUsage, ToolCallId, ToolResult, ToolSchema};
use futures_core::stream::BoxStream;
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

fn probe_spec(name: &str, safe: bool) -> ToolSpec {
    ToolSpec::new(
        ToolSchema::new(name, "streaming probe", json!({"type": "object"})),
        safe,
    )
    .with_capabilities(ToolCapabilities {
        read_only: safe,
        concurrency_safe: safe,
        destructive: false,
        open_world: false,
    })
}

struct ProbeTool {
    name: &'static str,
    safe: bool,
    delay: Duration,
    runs: Arc<AtomicUsize>,
    started: Arc<Notify>,
    completion: Option<Arc<Mutex<Vec<String>>>>,
}

impl Tool for ProbeTool {
    fn spec(&self) -> ToolSpec {
        probe_spec(self.name, self.safe)
    }

    fn execute<'a>(
        &'a self,
        _input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            self.runs.fetch_add(1, Ordering::SeqCst);
            self.started.notify_one();
            if !self.delay.is_zero() {
                tokio::time::sleep(self.delay).await;
            }
            if let Some(completion) = &self.completion {
                completion.lock().unwrap().push(self.name.to_string());
            }
            Ok(ToolResult::text(context.call_id, self.name, false))
        })
    }
}

fn tool_chunks(index: u32, id: &str, name: &str, arguments: &str) -> Vec<StreamChunk> {
    let id = ToolCallId::new(id).unwrap();
    vec![
        StreamChunk::BlockStart {
            index,
            block_type: BlockType::ToolCall,
        },
        StreamChunk::ToolCallDelta {
            index,
            id: Some(id.clone()),
            name: Some(name.to_string()),
            arguments_delta: arguments.to_string(),
        },
        StreamChunk::BlockEnd {
            index,
            block: ContentBlock::ToolCall {
                id,
                name: name.to_string(),
                arguments: arguments.to_string(),
            },
        },
    ]
}

fn text_stream(text: &str) -> Vec<StreamChunk> {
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

async fn run(
    agent: Agent,
    observer: Option<aox_agent::EventObserver>,
) -> (MemorySession, TurnEndReason) {
    let mut session = MemorySession::new(".");
    let outcome = agent
        .run_turn(&mut session, "go", CancellationToken::new(), observer)
        .await
        .unwrap();
    (session, outcome.reason)
}

fn positions(events: &[SessionEvent], call_id: &str, wanted: &str) -> usize {
    let id = (wanted != "assistant").then(|| ToolCallId::new(call_id).unwrap());
    events
        .iter()
        .position(|event| match (&event.data, wanted) {
            (SessionEventData::AssistantMessage { .. }, "assistant") => true,
            (
                SessionEventData::ToolCall {
                    call_id: event_id, ..
                },
                "call",
            ) => Some(event_id) == id.as_ref(),
            (
                SessionEventData::ToolStarted {
                    call_id: event_id, ..
                },
                "started",
            ) => Some(event_id) == id.as_ref(),
            _ => false,
        })
        .unwrap_or_else(|| panic!("missing {wanted} for {call_id}"))
}

#[tokio::test]
async fn a_safe_tool_starts_before_the_model_stream_finishes() {
    struct GateAdapter {
        calls: AtomicUsize,
        started: Arc<Notify>,
        early: Arc<AtomicBool>,
    }

    impl LlmAdapter for GateAdapter {
        fn name(&self) -> &str {
            "gate"
        }

        fn stream<'a>(
            &'a self,
            _request: &'a ModelRequest,
            _cancel: CancellationToken,
        ) -> BoxStream<'a, Result<StreamChunk, LlmError>> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst);
            let stream: BoxStream<'a, Result<StreamChunk, LlmError>> = if call == 0 {
                let started = self.started.clone();
                let early = self.early.clone();
                Box::pin(async_stream::stream! {
                    for chunk in tool_chunks(0, "call-gate", "gated_read", "{}") {
                        yield Ok(chunk);
                    }
                    let started_before_finish =
                        tokio::time::timeout(Duration::from_secs(5), started.notified())
                            .await
                            .is_ok();
                    early.store(started_before_finish, Ordering::SeqCst);
                    yield Ok(StreamChunk::Usage(TokenUsage::default()));
                    yield Ok(StreamChunk::Finish {
                        reason: FinishReason::ToolCalls,
                        replay_state: None,
                    });
                })
            } else {
                Box::pin(async_stream::stream! {
                    for chunk in text_stream("done") {
                        yield Ok(chunk);
                    }
                })
            };
            stream
        }
    }

    let started = Arc::new(Notify::new());
    let early = Arc::new(AtomicBool::new(false));
    let runs = Arc::new(AtomicUsize::new(0));
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(ProbeTool {
        name: "gated_read",
        safe: true,
        delay: Duration::ZERO,
        runs: runs.clone(),
        started: started.clone(),
        completion: None,
    }));
    let agent = Agent::new(
        Arc::new(GateAdapter {
            calls: AtomicUsize::new(0),
            started,
            early: early.clone(),
        }),
        tools,
        Arc::new(AllowAllPolicy),
        AgentConfig::default(),
    );
    let (session, reason) = run(agent, None).await;
    assert_eq!(reason, TurnEndReason::Completed);
    assert!(
        early.load(Ordering::SeqCst),
        "the tool did not start while the stream was still open"
    );
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    let events = session.events_snapshot();
    let assistant = positions(events, "", "assistant");
    assert!(positions(events, "call-gate", "call") < assistant);
    assert!(positions(events, "call-gate", "started") < assistant);
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::ToolResult { result, .. }
            if !result.is_error && result.text_content().contains("gated_read")
    )));
}

#[tokio::test]
async fn a_non_safe_call_is_a_barrier_for_later_streamed_calls() {
    struct BatchAdapter {
        calls: AtomicUsize,
    }

    impl LlmAdapter for BatchAdapter {
        fn name(&self) -> &str {
            "batch"
        }

        fn stream<'a>(
            &'a self,
            _request: &'a ModelRequest,
            _cancel: CancellationToken,
        ) -> BoxStream<'a, Result<StreamChunk, LlmError>> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst);
            let stream: BoxStream<'a, Result<StreamChunk, LlmError>> = if call == 0 {
                Box::pin(async_stream::stream! {
                    for chunk in tool_chunks(0, "call-a", "read_a", "{}") {
                        yield Ok(chunk);
                    }
                    for chunk in tool_chunks(1, "call-b", "write_b", "{}") {
                        yield Ok(chunk);
                    }
                    for chunk in tool_chunks(2, "call-c", "read_c", "{}") {
                        yield Ok(chunk);
                    }
                    yield Ok(StreamChunk::Usage(TokenUsage::default()));
                    yield Ok(StreamChunk::Finish {
                        reason: FinishReason::ToolCalls,
                        replay_state: None,
                    });
                })
            } else {
                Box::pin(async_stream::stream! {
                    for chunk in text_stream("done") {
                        yield Ok(chunk);
                    }
                })
            };
            stream
        }
    }

    let started = Arc::new(Notify::new());
    let runs = Arc::new(AtomicUsize::new(0));
    let mut tools = ToolRegistry::new();
    for (name, safe, delay) in [
        ("read_a", true, 80),
        ("write_b", false, 0),
        ("read_c", true, 0),
    ] {
        tools.register(Arc::new(ProbeTool {
            name,
            safe,
            delay: Duration::from_millis(delay),
            runs: runs.clone(),
            started: started.clone(),
            completion: None,
        }));
    }
    let agent = Agent::new(
        Arc::new(BatchAdapter {
            calls: AtomicUsize::new(0),
        }),
        tools,
        Arc::new(AllowAllPolicy),
        AgentConfig::default(),
    );
    let (session, reason) = run(agent, None).await;
    assert_eq!(reason, TurnEndReason::Completed);
    let events = session.events_snapshot();
    let assistant = positions(events, "", "assistant");
    assert!(positions(events, "call-a", "started") < assistant);
    assert!(positions(events, "call-b", "call") > assistant);
    assert!(positions(events, "call-b", "started") > assistant);
    assert!(positions(events, "call-c", "started") > assistant);

    let result_order = events
        .iter()
        .filter_map(|event| match &event.data {
            SessionEventData::ToolResult { result, .. } => {
                Some(result.call_id.as_str().to_string())
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(result_order, ["call-a", "call-b", "call-c"]);
}

struct RetryAdapter {
    calls: AtomicUsize,
    started: Arc<Notify>,
    early: Arc<AtomicBool>,
    fallback: bool,
    requests: Mutex<Vec<String>>,
}

impl LlmAdapter for RetryAdapter {
    fn name(&self) -> &str {
        "retry"
    }

    fn stream<'a>(
        &'a self,
        request: &'a ModelRequest,
        _cancel: CancellationToken,
    ) -> BoxStream<'a, Result<StreamChunk, LlmError>> {
        self.requests.lock().unwrap().push(request.model.clone());
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        let stream: BoxStream<'a, Result<StreamChunk, LlmError>> = match call {
            0 => {
                let started = self.started.clone();
                let early = self.early.clone();
                Box::pin(async_stream::stream! {
                    for chunk in tool_chunks(0, "call-gate", "gated_read", "{}") {
                        yield Ok(chunk);
                    }
                    let started_before_failure =
                        tokio::time::timeout(Duration::from_secs(5), started.notified())
                            .await
                            .is_ok();
                    early.store(started_before_failure, Ordering::SeqCst);
                    let error = if self.fallback {
                        LlmError::new(
                            aox_types::ApiErrorClass::Fallback,
                            "stream failed after the tool started",
                        )
                    } else {
                        LlmError::retryable("stream failed after the tool started")
                    };
                    yield Err(error);
                })
            }
            1 => Box::pin(async_stream::stream! {
                for chunk in tool_chunks(0, "call-gate", "gated_read", "{}") {
                    yield Ok(chunk);
                }
                yield Ok(StreamChunk::Usage(TokenUsage::default()));
                yield Ok(StreamChunk::Finish {
                    reason: FinishReason::ToolCalls,
                    replay_state: None,
                });
            }),
            _ => Box::pin(async_stream::stream! {
                for chunk in text_stream("done") {
                    yield Ok(chunk);
                }
            }),
        };
        stream
    }
}

#[tokio::test]
async fn a_failed_stream_discards_started_calls_and_reissues_them() {
    let started = Arc::new(Notify::new());
    let early = Arc::new(AtomicBool::new(false));
    let runs = Arc::new(AtomicUsize::new(0));
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(ProbeTool {
        name: "gated_read",
        safe: true,
        delay: Duration::ZERO,
        runs: runs.clone(),
        started: started.clone(),
        completion: None,
    }));
    let adapter = Arc::new(RetryAdapter {
        calls: AtomicUsize::new(0),
        started,
        early: early.clone(),
        fallback: false,
        requests: Mutex::new(Vec::new()),
    });
    let agent = Agent::new(
        adapter.clone(),
        tools,
        Arc::new(AllowAllPolicy),
        AgentConfig {
            max_retries: 1,
            ..AgentConfig::default()
        },
    );
    let (session, reason) = run(agent, None).await;
    assert_eq!(
        adapter.requests.lock().unwrap().as_slice(),
        ["mock-1", "mock-1", "mock-1"]
    );
    assert_eq!(reason, TurnEndReason::Completed);
    assert!(early.load(Ordering::SeqCst));
    assert_eq!(
        runs.load(Ordering::SeqCst),
        2,
        "the discarded call must be reissued on the successful attempt"
    );
    let events = session.events_snapshot();
    let discarded = events
        .iter()
        .filter(|event| event.surface.is_none())
        .filter_map(|event| match &event.data {
            SessionEventData::ToolResult { result, .. } => Some(result),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(discarded.len(), 1);
    assert_eq!(discarded[0].call_id.as_str(), "call-gate");
    assert!(discarded[0]
        .error
        .as_ref()
        .is_some_and(|error| error.error_code() == Some(ErrorCode::ToolOutcomeUnknown)));
    let surfaced = events
        .iter()
        .filter_map(|event| match &event.data {
            SessionEventData::ToolResult { result, .. } if event.surface.is_some() => {
                Some(result.text_content())
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(surfaced, ["gated_read"]);
    let assistant_messages = events
        .iter()
        .filter_map(|event| match &event.data {
            SessionEventData::AssistantMessage { message, .. } => Some(message),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(assistant_messages.len(), 2);
    assert_eq!(
        assistant_messages
            .iter()
            .filter(|message| message
                .content
                .iter()
                .any(|block| matches!(block, ContentBlock::ToolCall { .. })))
            .count(),
        1
    );
    assert!(try_derive_messages(events).is_ok());
}

struct InterruptAdapter {
    calls: AtomicUsize,
}

impl LlmAdapter for InterruptAdapter {
    fn name(&self) -> &str {
        "interrupt"
    }

    fn stream<'a>(
        &'a self,
        _request: &'a ModelRequest,
        _cancel: CancellationToken,
    ) -> BoxStream<'a, Result<StreamChunk, LlmError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async_stream::stream! {
            for chunk in tool_chunks(0, "call-slow", "slow_read", "{}") {
                yield Ok(chunk);
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
            yield Ok(StreamChunk::Finish {
                reason: FinishReason::ToolCalls,
                replay_state: None,
            });
        })
    }
}

#[tokio::test]
async fn an_interrupt_discards_calls_started_during_the_stream() {
    let started = Arc::new(Notify::new());
    let runs = Arc::new(AtomicUsize::new(0));
    let completion = Arc::new(Mutex::new(Vec::new()));
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(ProbeTool {
        name: "slow_read",
        safe: true,
        delay: Duration::from_millis(200),
        runs: runs.clone(),
        started: started.clone(),
        completion: Some(completion.clone()),
    }));
    let agent = Arc::new(Agent::new(
        Arc::new(InterruptAdapter {
            calls: AtomicUsize::new(0),
        }),
        tools,
        Arc::new(AllowAllPolicy),
        AgentConfig::default(),
    ));
    let cancel = CancellationToken::new();
    let task_cancel = cancel.clone();
    let handle = tokio::spawn(async move {
        let mut session = MemorySession::new(".");
        let outcome = agent.run_turn(&mut session, "go", task_cancel, None).await;
        (outcome, session.events_snapshot().to_vec())
    });
    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .expect("the tool never started");
    cancel.cancel();
    let (outcome, events) = handle.await.unwrap();
    let outcome = outcome.unwrap();
    assert_eq!(
        outcome.reason,
        TurnEndReason::Aborted {
            reason: aox_types::AbortReason::UserCancel
        }
    );
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    let discarded = events
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::ToolResult { result, .. } if event.surface.is_none() => Some(result),
            _ => None,
        })
        .expect("the streamed call must be closed");
    assert!(discarded
        .error
        .as_ref()
        .is_some_and(|error| error.error_code() == Some(ErrorCode::ToolOutcomeUnknown)));
    assert!(!events.iter().any(|event| {
        event.surface.is_some() && matches!(&event.data, SessionEventData::ToolResult { .. })
    }));
    assert!(try_derive_messages(&events).is_ok());
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        completion.lock().unwrap().is_empty(),
        "the aborted early body completed after the turn"
    );
}

#[tokio::test]
async fn tool_progress_is_observed_before_the_result_is_committed() {
    struct ProgressTool {
        started: Arc<Notify>,
    }

    impl Tool for ProgressTool {
        fn spec(&self) -> ToolSpec {
            probe_spec("progress_tool", true)
        }

        fn execute<'a>(
            &'a self,
            _input: Value,
            context: ToolContext,
        ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
            Box::pin(async move {
                tokio::task::yield_now().await;
                context.report_progress("halfway");
                self.started.notify_one();
                Ok(ToolResult::text(context.call_id, "finished", false))
            })
        }
    }

    struct SingleAdapter {
        calls: AtomicUsize,
    }

    impl LlmAdapter for SingleAdapter {
        fn name(&self) -> &str {
            "single"
        }

        fn stream<'a>(
            &'a self,
            _request: &'a ModelRequest,
            _cancel: CancellationToken,
        ) -> BoxStream<'a, Result<StreamChunk, LlmError>> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst);
            let stream: BoxStream<'a, Result<StreamChunk, LlmError>> = if call == 0 {
                Box::pin(async_stream::stream! {
                    for chunk in tool_chunks(0, "call-progress", "progress_tool", "{}") {
                        yield Ok(chunk);
                    }
                    yield Ok(StreamChunk::Usage(TokenUsage::default()));
                    yield Ok(StreamChunk::Finish {
                        reason: FinishReason::ToolCalls,
                        replay_state: None,
                    });
                })
            } else {
                Box::pin(async_stream::stream! {
                    for chunk in text_stream("done") {
                        yield Ok(chunk);
                    }
                })
            };
            stream
        }
    }

    let saw_result = Arc::new(AtomicBool::new(false));
    let progress_before_result = Arc::new(AtomicBool::new(false));
    let progress = Arc::new(Mutex::new(Vec::new()));
    let started = Arc::new(Notify::new());
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(ProgressTool {
        started: started.clone(),
    }));
    let mut agent = Agent::new(
        Arc::new(SingleAdapter {
            calls: AtomicUsize::new(0),
        }),
        tools,
        Arc::new(AllowAllPolicy),
        AgentConfig::default(),
    );
    {
        let saw_result = saw_result.clone();
        let progress_before_result = progress_before_result.clone();
        let progress = progress.clone();
        agent.set_tool_progress_observer(Some(Arc::new(move |update: aox_tools::ToolProgress| {
            if !saw_result.load(Ordering::SeqCst) {
                progress_before_result.store(true, Ordering::SeqCst);
            }
            progress
                .lock()
                .unwrap()
                .push((update.call_id, update.tool, update.message));
        })));
    }
    let result_flag = saw_result.clone();
    let observer: aox_agent::EventObserver = Arc::new(move |event: &SessionEvent| {
        if matches!(&event.data, SessionEventData::ToolResult { .. }) {
            result_flag.store(true, Ordering::SeqCst);
        }
    });
    let (session, reason) = run(agent, Some(observer)).await;
    assert_eq!(reason, TurnEndReason::Completed);
    assert!(
        progress_before_result.load(Ordering::SeqCst),
        "progress arrived after the result was committed"
    );
    assert!(
        !format!("{:?}", session.events_snapshot()).contains("halfway"),
        "progress entered the session log"
    );
    let progress = progress.lock().unwrap();
    assert_eq!(progress.len(), 1);
    assert_eq!(progress[0].0.as_str(), "call-progress");
    assert_eq!(progress[0].1, "progress_tool");
    assert_eq!(progress[0].2, "halfway");
}

struct AskAdapter {
    calls: AtomicUsize,
}

impl LlmAdapter for AskAdapter {
    fn name(&self) -> &str {
        "ask"
    }

    fn stream<'a>(
        &'a self,
        _request: &'a ModelRequest,
        _cancel: CancellationToken,
    ) -> BoxStream<'a, Result<StreamChunk, LlmError>> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        let stream: BoxStream<'a, Result<StreamChunk, LlmError>> = if call == 0 {
            Box::pin(async_stream::stream! {
                for chunk in tool_chunks(0, "call-ask", "gated_read", "{}") {
                    yield Ok(chunk);
                }
                yield Ok(StreamChunk::Usage(TokenUsage::default()));
                yield Ok(StreamChunk::Finish {
                    reason: FinishReason::ToolCalls,
                    replay_state: None,
                });
            })
        } else {
            Box::pin(async_stream::stream! {
                for chunk in text_stream("done") {
                    yield Ok(chunk);
                }
            })
        };
        stream
    }
}

#[tokio::test]
async fn a_streamed_call_needing_approval_waits_for_the_post_stream_prompt() {
    use aox_policy::{
        ApprovalPolicy, ApprovalService, AutoAnswerer, PermissionRule, PermissionRuleSource,
        PolicyEngine, RuleSet,
    };
    use aox_types::{ApprovalOutcome, PermissionBehavior, PermissionMode};

    let mut rules = RuleSet::default();
    rules.add(
        PermissionRule::parse(
            PermissionRuleSource::Session,
            PermissionBehavior::Ask,
            "gated_read",
        )
        .unwrap(),
    );
    let policy = Arc::new(PolicyEngine::new(PermissionMode::Default, rules, "."));
    let approval = Arc::new(ApprovalService::new(
        ApprovalPolicy::Ask,
        Some(Arc::new(AutoAnswerer::new(ApprovalOutcome::AllowedOnce))),
    ));
    let started = Arc::new(Notify::new());
    let runs = Arc::new(AtomicUsize::new(0));
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(ProbeTool {
        name: "gated_read",
        safe: true,
        delay: Duration::ZERO,
        runs: runs.clone(),
        started,
        completion: None,
    }));
    let agent = Agent::new(
        Arc::new(AskAdapter {
            calls: AtomicUsize::new(0),
        }),
        tools,
        policy,
        AgentConfig::default(),
    )
    .with_approval(approval);
    let (session, reason) = run(agent, None).await;
    assert_eq!(reason, TurnEndReason::Completed);
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    let events = session.events_snapshot();
    let assistant = positions(events, "", "assistant");
    assert!(positions(events, "call-ask", "call") < assistant);
    assert!(positions(events, "call-ask", "started") > assistant);
    let asked = events
        .iter()
        .position(|event| matches!(event.data, SessionEventData::ApprovalAsked { .. }))
        .expect("approval prompt");
    assert!(asked > assistant);
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::ToolResult { result, .. } if !result.is_error
    )));
}

struct LengthAdapter {
    calls: AtomicUsize,
}

impl LlmAdapter for LengthAdapter {
    fn name(&self) -> &str {
        "length"
    }

    fn stream<'a>(
        &'a self,
        _request: &'a ModelRequest,
        _cancel: CancellationToken,
    ) -> BoxStream<'a, Result<StreamChunk, LlmError>> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        let stream: BoxStream<'a, Result<StreamChunk, LlmError>> = if call == 0 {
            Box::pin(async_stream::stream! {
                for chunk in tool_chunks(0, "call-len", "gated_read", "{}") {
                    yield Ok(chunk);
                }
                yield Ok(StreamChunk::Finish {
                    reason: FinishReason::Length,
                    replay_state: None,
                });
            })
        } else {
            Box::pin(async_stream::stream! {
                for chunk in text_stream("done") {
                    yield Ok(chunk);
                }
            })
        };
        stream
    }
}

#[tokio::test]
async fn a_length_finish_discards_calls_started_before_truncation() {
    let started = Arc::new(Notify::new());
    let runs = Arc::new(AtomicUsize::new(0));
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(ProbeTool {
        name: "gated_read",
        safe: true,
        delay: Duration::ZERO,
        runs: runs.clone(),
        started,
        completion: None,
    }));
    let agent = Agent::new(
        Arc::new(LengthAdapter {
            calls: AtomicUsize::new(0),
        }),
        tools,
        Arc::new(AllowAllPolicy),
        AgentConfig::default(),
    );
    let (session, reason) = run(agent, None).await;
    assert_eq!(reason, TurnEndReason::Completed);
    let events = session.events_snapshot();
    let discarded = events
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::ToolResult { result, .. } if event.surface.is_none() => Some(result),
            _ => None,
        })
        .expect("truncated call must be closed");
    assert!(discarded
        .error
        .as_ref()
        .is_some_and(|error| error.error_code() == Some(ErrorCode::ToolOutcomeUnknown)));
    assert!(!events.iter().any(|event| {
        event.surface.is_some() && matches!(&event.data, SessionEventData::ToolResult { .. })
    }));
    assert!(try_derive_messages(events).is_ok());
}

#[tokio::test]
async fn a_fallback_discards_started_calls_and_reissues_them() {
    let started = Arc::new(Notify::new());
    let early = Arc::new(AtomicBool::new(false));
    let runs = Arc::new(AtomicUsize::new(0));
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(ProbeTool {
        name: "gated_read",
        safe: true,
        delay: Duration::ZERO,
        runs: runs.clone(),
        started: started.clone(),
        completion: None,
    }));
    let adapter = Arc::new(RetryAdapter {
        calls: AtomicUsize::new(0),
        started,
        early: early.clone(),
        fallback: true,
        requests: Mutex::new(Vec::new()),
    });
    let agent = Agent::new(
        adapter.clone(),
        tools,
        Arc::new(AllowAllPolicy),
        AgentConfig {
            fallback_model: Some("fallback-model".to_string()),
            max_retries: 0,
            ..AgentConfig::default()
        },
    );
    let (session, reason) = run(agent, None).await;
    let requests = adapter.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[1], "fallback-model");
    assert_eq!(reason, TurnEndReason::Completed);
    assert!(early.load(Ordering::SeqCst));
    assert_eq!(
        runs.load(Ordering::SeqCst),
        2,
        "the fallback response must reissue the discarded call"
    );
    let events = session.events_snapshot();
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::Custom { type_name, payload }
            if type_name == "model_fallback" && payload["to"] == "fallback-model"
    )));
    assert!(events.iter().any(|event| {
        event.surface.is_none()
            && matches!(
                &event.data,
                SessionEventData::ToolResult { result, .. }
                    if result.error.as_ref().and_then(|error| error.error_code())
                        == Some(ErrorCode::ToolOutcomeUnknown)
            )
    }));
    assert!(events.iter().any(|event| {
        event.surface.is_some()
            && matches!(
                &event.data,
                SessionEventData::ToolResult { result, .. } if !result.is_error
            )
    }));
}

#[tokio::test]
async fn a_duplicate_tool_block_end_is_admitted_once() {
    struct DuplicateAdapter {
        calls: AtomicUsize,
    }

    impl LlmAdapter for DuplicateAdapter {
        fn name(&self) -> &str {
            "duplicate"
        }

        fn stream<'a>(
            &'a self,
            _request: &'a ModelRequest,
            _cancel: CancellationToken,
        ) -> BoxStream<'a, Result<StreamChunk, LlmError>> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst);
            let stream: BoxStream<'a, Result<StreamChunk, LlmError>> = if call == 0 {
                Box::pin(async_stream::stream! {
                    let chunks = tool_chunks(0, "call-dup", "gated_read", "{}");
                    for chunk in chunks {
                        yield Ok(chunk);
                    }
                    yield Ok(StreamChunk::BlockEnd {
                        index: 0,
                        block: ContentBlock::ToolCall {
                            id: ToolCallId::new("call-dup").unwrap(),
                            name: "gated_read".to_string(),
                            arguments: "{}".to_string(),
                        },
                    });
                    yield Ok(StreamChunk::Finish {
                        reason: FinishReason::ToolCalls,
                        replay_state: None,
                    });
                })
            } else {
                Box::pin(async_stream::stream! {
                    for chunk in text_stream("done") {
                        yield Ok(chunk);
                    }
                })
            };
            stream
        }
    }

    let started = Arc::new(Notify::new());
    let runs = Arc::new(AtomicUsize::new(0));
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(ProbeTool {
        name: "gated_read",
        safe: true,
        delay: Duration::ZERO,
        runs: runs.clone(),
        started,
        completion: None,
    }));
    let agent = Agent::new(
        Arc::new(DuplicateAdapter {
            calls: AtomicUsize::new(0),
        }),
        tools,
        Arc::new(AllowAllPolicy),
        AgentConfig::default(),
    );
    let (session, reason) = run(agent, None).await;
    assert_eq!(reason, TurnEndReason::Completed);
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    let events = session.events_snapshot();
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(&event.data, SessionEventData::ToolCall { .. }))
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(&event.data, SessionEventData::ToolStarted { .. }))
            .count(),
        1
    );
}

#[tokio::test]
async fn results_commit_in_tool_use_order_when_early_bodies_finish_out_of_order() {
    struct TwoCallAdapter {
        calls: AtomicUsize,
    }

    impl LlmAdapter for TwoCallAdapter {
        fn name(&self) -> &str {
            "two-call"
        }

        fn stream<'a>(
            &'a self,
            _request: &'a ModelRequest,
            _cancel: CancellationToken,
        ) -> BoxStream<'a, Result<StreamChunk, LlmError>> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst);
            let stream: BoxStream<'a, Result<StreamChunk, LlmError>> = if call == 0 {
                Box::pin(async_stream::stream! {
                    for chunk in tool_chunks(0, "call-slow", "slow_read", "{}") {
                        yield Ok(chunk);
                    }
                    for chunk in tool_chunks(1, "call-fast", "fast_read", "{}") {
                        yield Ok(chunk);
                    }
                    yield Ok(StreamChunk::Finish {
                        reason: FinishReason::ToolCalls,
                        replay_state: None,
                    });
                })
            } else {
                Box::pin(async_stream::stream! {
                    for chunk in text_stream("done") {
                        yield Ok(chunk);
                    }
                })
            };
            stream
        }
    }

    let completion = Arc::new(Mutex::new(Vec::new()));
    let started = Arc::new(Notify::new());
    let runs = Arc::new(AtomicUsize::new(0));
    let mut tools = ToolRegistry::new();
    for (name, delay) in [("slow_read", 80), ("fast_read", 0)] {
        tools.register(Arc::new(ProbeTool {
            name,
            safe: true,
            delay: Duration::from_millis(delay),
            runs: runs.clone(),
            started: started.clone(),
            completion: Some(completion.clone()),
        }));
    }
    let agent = Agent::new(
        Arc::new(TwoCallAdapter {
            calls: AtomicUsize::new(0),
        }),
        tools,
        Arc::new(AllowAllPolicy),
        AgentConfig::default(),
    );
    let (session, reason) = run(agent, None).await;
    assert_eq!(reason, TurnEndReason::Completed);
    assert_eq!(
        completion.lock().unwrap().as_slice(),
        ["fast_read", "slow_read"],
        "the fixture must finish out of order"
    );
    let results = session
        .events_snapshot()
        .iter()
        .filter_map(|event| match &event.data {
            SessionEventData::ToolResult { result, .. } if event.surface.is_some() => {
                Some(result.text_content())
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(results, ["slow_read", "fast_read"]);
}

#[tokio::test]
async fn a_delayed_mock_stream_admits_a_safe_call_before_the_stream_ends() {
    use aox_llm::{MockAdapter, MockResponse};

    let started = Arc::new(Notify::new());
    let runs = Arc::new(AtomicUsize::new(0));
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(ProbeTool {
        name: "gated_read",
        safe: true,
        delay: Duration::ZERO,
        runs: runs.clone(),
        started,
        completion: None,
    }));
    let agent = Agent::new(
        Arc::new(
            MockAdapter::new(vec![
                MockResponse::tool_call(
                    ToolCallId::new("call-delayed").unwrap(),
                    "gated_read",
                    "{}",
                ),
                MockResponse::text("done"),
            ])
            .with_delay(Duration::from_millis(30)),
        ),
        tools,
        Arc::new(AllowAllPolicy),
        AgentConfig::default(),
    );
    let (session, reason) = run(agent, None).await;
    assert_eq!(reason, TurnEndReason::Completed);
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    let events = session.events_snapshot();
    assert!(
        positions(events, "call-delayed", "started") < positions(events, "", "assistant"),
        "the delayed mock stream did not admit the call early"
    );
}

#[tokio::test]
async fn a_side_effecting_safe_tool_is_not_admitted_early() {
    struct SideEffectTool {
        runs: Arc<AtomicUsize>,
    }

    impl Tool for SideEffectTool {
        fn spec(&self) -> ToolSpec {
            ToolSpec::new(
                ToolSchema::new("delegate", "side effect", json!({"type": "object"})),
                true,
            )
            .with_capabilities(ToolCapabilities {
                read_only: false,
                concurrency_safe: true,
                destructive: false,
                open_world: false,
            })
        }

        fn execute<'a>(
            &'a self,
            _input: Value,
            context: ToolContext,
        ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
            Box::pin(async move {
                self.runs.fetch_add(1, Ordering::SeqCst);
                Ok(ToolResult::text(context.call_id, "delegated", false))
            })
        }
    }

    struct OneCallAdapter {
        calls: AtomicUsize,
    }

    impl LlmAdapter for OneCallAdapter {
        fn name(&self) -> &str {
            "one-call"
        }

        fn stream<'a>(
            &'a self,
            _request: &'a ModelRequest,
            _cancel: CancellationToken,
        ) -> BoxStream<'a, Result<StreamChunk, LlmError>> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst);
            let stream: BoxStream<'a, Result<StreamChunk, LlmError>> = if call == 0 {
                Box::pin(async_stream::stream! {
                    for chunk in tool_chunks(0, "call-delegate", "delegate", "{}") {
                        yield Ok(chunk);
                    }
                    yield Ok(StreamChunk::Finish {
                        reason: FinishReason::ToolCalls,
                        replay_state: None,
                    });
                })
            } else {
                Box::pin(async_stream::stream! {
                    for chunk in text_stream("done") {
                        yield Ok(chunk);
                    }
                })
            };
            stream
        }
    }

    let runs = Arc::new(AtomicUsize::new(0));
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(SideEffectTool { runs: runs.clone() }));
    let agent = Agent::new(
        Arc::new(OneCallAdapter {
            calls: AtomicUsize::new(0),
        }),
        tools,
        Arc::new(AllowAllPolicy),
        AgentConfig::default(),
    );
    let (session, reason) = run(agent, None).await;
    assert_eq!(reason, TurnEndReason::Completed);
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    let events = session.events_snapshot();
    let assistant = positions(events, "", "assistant");
    assert!(positions(events, "call-delegate", "call") > assistant);
    assert!(
        positions(events, "call-delegate", "started") > assistant,
        "a side-effecting safe tool must wait for the durable assistant message"
    );
}

#[tokio::test]
async fn an_interleaved_later_call_cannot_cross_an_earlier_barrier() {
    struct InterleavedAdapter {
        calls: AtomicUsize,
    }

    impl LlmAdapter for InterleavedAdapter {
        fn name(&self) -> &str {
            "interleaved"
        }

        fn stream<'a>(
            &'a self,
            _request: &'a ModelRequest,
            _cancel: CancellationToken,
        ) -> BoxStream<'a, Result<StreamChunk, LlmError>> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst);
            let stream: BoxStream<'a, Result<StreamChunk, LlmError>> = if call == 0 {
                let write = ToolCallId::new("call-write").unwrap();
                let read = ToolCallId::new("call-read").unwrap();
                Box::pin(async_stream::stream! {
                    yield Ok(StreamChunk::BlockStart {
                        index: 0,
                        block_type: BlockType::ToolCall,
                    });
                    yield Ok(StreamChunk::ToolCallDelta {
                        index: 0,
                        id: Some(write.clone()),
                        name: Some("write_file".to_string()),
                        arguments_delta: String::new(),
                    });
                    yield Ok(StreamChunk::BlockStart {
                        index: 1,
                        block_type: BlockType::ToolCall,
                    });
                    yield Ok(StreamChunk::ToolCallDelta {
                        index: 1,
                        id: Some(read.clone()),
                        name: Some("read_c".to_string()),
                        arguments_delta: "{}".to_string(),
                    });
                    yield Ok(StreamChunk::BlockEnd {
                        index: 1,
                        block: ContentBlock::ToolCall {
                            id: read,
                            name: "read_c".to_string(),
                            arguments: "{}".to_string(),
                        },
                    });
                    yield Ok(StreamChunk::ToolCallDelta {
                        index: 0,
                        id: None,
                        name: None,
                        arguments_delta: "{}".to_string(),
                    });
                    yield Ok(StreamChunk::BlockEnd {
                        index: 0,
                        block: ContentBlock::ToolCall {
                            id: write,
                            name: "write_file".to_string(),
                            arguments: "{}".to_string(),
                        },
                    });
                    yield Ok(StreamChunk::Finish {
                        reason: FinishReason::ToolCalls,
                        replay_state: None,
                    });
                })
            } else {
                Box::pin(async_stream::stream! {
                    for chunk in text_stream("done") {
                        yield Ok(chunk);
                    }
                })
            };
            stream
        }
    }

    let started = Arc::new(Notify::new());
    let runs = Arc::new(AtomicUsize::new(0));
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(ProbeTool {
        name: "write_file",
        safe: false,
        delay: Duration::ZERO,
        runs: runs.clone(),
        started: started.clone(),
        completion: None,
    }));
    tools.register(Arc::new(ProbeTool {
        name: "read_c",
        safe: true,
        delay: Duration::ZERO,
        runs: runs.clone(),
        started,
        completion: None,
    }));
    let agent = Agent::new(
        Arc::new(InterleavedAdapter {
            calls: AtomicUsize::new(0),
        }),
        tools,
        Arc::new(AllowAllPolicy),
        AgentConfig::default(),
    );
    let (session, reason) = run(agent, None).await;
    assert_eq!(reason, TurnEndReason::Completed);
    let events = session.events_snapshot();
    let assistant = positions(events, "", "assistant");
    assert!(positions(events, "call-write", "call") > assistant);
    assert!(positions(events, "call-read", "call") > assistant);
    assert!(positions(events, "call-read", "started") > assistant);
    let results = events
        .iter()
        .filter_map(|event| match &event.data {
            SessionEventData::ToolResult { result, .. } if event.surface.is_some() => {
                Some(result.call_id.as_str().to_string())
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(results, ["call-write", "call-read"]);
}
