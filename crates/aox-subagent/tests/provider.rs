use std::sync::Arc;
use std::time::Duration;

use aox_agent::{Agent, AgentConfig, AgentSession, Inbox};
use aox_llm::{MockAdapter, MockResponse};
use aox_policy::{PolicyEngine, RuleSet};
use aox_session::{SessionHeader, TurnEndReason};
use aox_subagent::{
    AgentPreset, ChildFactory, ChildSession, Delivery, InProcessSubagentProvider,
    InterruptAgentTool, ListAgentsTool, SendMessageTool, SubagentError, SubagentProvider,
    SubagentStartRequest, SubagentStopReason, TaskTool, WaitAgentTool,
};
use aox_tools::{Tool, ToolContext, ToolRegistry};
use aox_types::{MessageSource, PermissionMode, SessionId, ToolCallId};
use tokio_util::sync::CancellationToken;

struct MockChildFactory {
    responses: Vec<MockResponse>,
    delay: Duration,
    parent: SessionHeader,
    seen_preset: Option<Arc<std::sync::Mutex<Option<String>>>>,
}

struct MockSession {
    header: SessionHeader,
    events: Vec<aox_session::SessionEvent>,
}

impl AgentSession for MockSession {
    fn header(&self) -> &SessionHeader {
        &self.header
    }

    fn events(&mut self) -> Result<Vec<aox_session::SessionEvent>, aox_agent::AgentError> {
        Ok(self.events.clone())
    }

    fn append(
        &mut self,
        events: &[aox_session::NewSessionEvent],
    ) -> Result<Vec<aox_session::SessionEvent>, aox_agent::AgentError> {
        let start = self.events.len() as u64;
        let mut out = Vec::new();
        for (index, event) in events.iter().enumerate() {
            let event = aox_session::SessionEvent::materialize_at(
                event.clone(),
                aox_types::EventSeq::new(start + index as u64),
                0,
            );
            self.events.push(event.clone());
            out.push(event);
        }
        Ok(out)
    }

    fn flush(&mut self) -> Result<(), aox_agent::AgentError> {
        Ok(())
    }
}

impl ChildFactory for MockChildFactory {
    fn create(
        &self,
        _parent: &SessionHeader,
        depth: u32,
        preset: Option<&AgentPreset>,
    ) -> Result<ChildSession, SubagentError> {
        if let (Some(slot), Some(preset)) = (&self.seen_preset, preset) {
            *slot.lock().unwrap() = Some(preset.name.clone());
        }
        let mut header = SessionHeader::new(self.parent.cwd.clone());
        header.parent = Some(self.parent.id);
        header.delegation_depth = depth;
        let session = MockSession {
            header: header.clone(),
            events: Vec::new(),
        };
        let policy = Arc::new(PolicyEngine::new(
            PermissionMode::Default,
            RuleSet::default(),
            &self.parent.cwd,
        ));
        let adapter = Arc::new(MockAdapter::new(self.responses.clone()).with_delay(self.delay));
        let agent = Agent::new(adapter, ToolRegistry::new(), policy, AgentConfig::default());
        Ok(ChildSession {
            agent,
            session: Box::new(session),
        })
    }
}

fn provider(
    factory: MockChildFactory,
    max_depth: u32,
    max_active: usize,
) -> (Arc<InProcessSubagentProvider>, Arc<std::sync::Mutex<Inbox>>) {
    let inbox = Arc::new(std::sync::Mutex::new(Inbox::new()));
    let provider = Arc::new(InProcessSubagentProvider::new(
        Arc::new(factory),
        SessionHeader::new("E:/work"),
        inbox.clone(),
        max_depth,
        max_active,
    ));
    (provider, inbox)
}

fn factory(responses: Vec<MockResponse>, delay: Duration) -> MockChildFactory {
    MockChildFactory {
        responses,
        delay,
        parent: SessionHeader::new("E:/work"),
        seen_preset: None,
    }
}

#[tokio::test]
async fn synchronous_subagent_returns_the_child_result() {
    let (provider, _) = provider(
        factory(vec![MockResponse::text("child result")], Duration::ZERO),
        1,
        2,
    );
    let run = provider
        .start(SubagentStartRequest {
            prompt: "investigate".to_string(),
            name: Some("scout".to_string()),
            preset: None,
            delivery: Delivery::Caller,
            cancel: CancellationToken::new(),
            cwd: None,
            output_schema: None,
            max_depth: None,
            model: None,
            isolation: None,
        })
        .await
        .unwrap();
    let result = run.result.await.unwrap();
    assert_eq!(result.output, "child result");
    assert_eq!(result.stop_reason, SubagentStopReason::Completed);
    assert_eq!(result.name, "scout");
    assert_eq!(result.tool_uses, 0);
    let tasks = provider.tasks();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].status, aox_subagent::SubagentTaskStatus::Completed);
    assert_eq!(tasks[0].output, "child result");
}

#[tokio::test]
async fn background_task_can_be_stopped_from_the_registry() {
    let (provider, _) = provider(
        factory(vec![MockResponse::text("slow")], Duration::from_secs(5)),
        1,
        2,
    );
    let run = provider
        .start(SubagentStartRequest {
            prompt: "long task".to_string(),
            name: Some("slow".to_string()),
            preset: None,
            delivery: Delivery::Parent,
            cancel: CancellationToken::new(),
            cwd: None,
            output_schema: None,
            max_depth: None,
            model: None,
            isolation: None,
        })
        .await
        .unwrap();
    assert!(provider.stop_task(run.child_id));
    let result = run.result.await.unwrap();
    assert_eq!(result.stop_reason, SubagentStopReason::Aborted);
    let tasks = provider.tasks();
    assert_eq!(tasks[0].status, aox_subagent::SubagentTaskStatus::Aborted);
}

#[tokio::test]
async fn background_subagent_submits_one_parent_notification() {
    let (provider, inbox) = provider(
        factory(
            vec![MockResponse::text("background result")],
            Duration::ZERO,
        ),
        1,
        2,
    );
    let run = provider
        .start(SubagentStartRequest {
            prompt: "background task".to_string(),
            name: Some("bg".to_string()),
            preset: None,
            delivery: Delivery::Parent,
            cancel: CancellationToken::new(),
            cwd: None,
            output_schema: None,
            max_depth: None,
            model: None,
            isolation: None,
        })
        .await
        .unwrap();
    let message = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(message) = inbox.lock().unwrap().take_next_message() {
                break message;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        message.source,
        MessageSource::Plugin {
            name: aox_subagent::NOTIFICATION_SOURCE.to_string()
        }
    );
    assert!(message.text().contains("background result"));
    assert!(message.text().contains(&run.child_id.to_string()));
    assert!(inbox.lock().unwrap().take_next_message().is_none());
}

#[tokio::test]
async fn cancelled_child_reports_aborted() {
    let (provider, _) = provider(
        factory(vec![MockResponse::text("slow")], Duration::from_secs(5)),
        1,
        2,
    );
    let cancel = CancellationToken::new();
    let run = provider
        .start(SubagentStartRequest {
            prompt: "slow task".to_string(),
            name: None,
            preset: None,
            delivery: Delivery::Caller,
            cancel: cancel.clone(),
            cwd: None,
            output_schema: None,
            max_depth: None,
            model: None,
            isolation: None,
        })
        .await
        .unwrap();
    cancel.cancel();
    let result = run.result.await.unwrap();
    assert!(!result.stop_reason.is_completed());
}

#[tokio::test]
async fn depth_and_capacity_are_enforced() {
    let (provider, _) = provider(factory(vec![MockResponse::text("x")], Duration::ZERO), 0, 1);
    let error = provider
        .start(SubagentStartRequest {
            prompt: "deep".to_string(),
            name: None,
            preset: None,
            delivery: Delivery::Caller,
            cancel: CancellationToken::new(),
            cwd: None,
            output_schema: None,
            max_depth: None,
            model: None,
            isolation: None,
        })
        .await;
    assert!(matches!(error, Err(SubagentError::DepthExceeded)));

    let (capacity_provider, _) = self::provider(
        factory(
            vec![MockResponse::text("one"), MockResponse::text("two")],
            Duration::from_millis(200),
        ),
        1,
        1,
    );
    let first = capacity_provider
        .start(SubagentStartRequest {
            prompt: "one".to_string(),
            name: None,
            preset: None,
            delivery: Delivery::Parent,
            cancel: CancellationToken::new(),
            cwd: None,
            output_schema: None,
            max_depth: None,
            model: None,
            isolation: None,
        })
        .await
        .unwrap();
    let second = capacity_provider
        .start(SubagentStartRequest {
            prompt: "two".to_string(),
            name: None,
            preset: None,
            delivery: Delivery::Parent,
            cancel: CancellationToken::new(),
            cwd: None,
            output_schema: None,
            max_depth: None,
            model: None,
            isolation: None,
        })
        .await;
    assert!(matches!(second, Err(SubagentError::Capacity)));
    let _ = first.result.await;
}

#[tokio::test]
async fn task_tool_waits_and_reports_metadata() {
    let (provider, _) = provider(
        factory(vec![MockResponse::text("tool result")], Duration::ZERO),
        1,
        2,
    );
    let task = TaskTool::new(provider);
    let context = ToolContext::new(ToolCallId::new("call-1").unwrap(), "E:/work");
    let result = task
        .execute(
            serde_json::json!({"prompt": "use the task tool", "name": "worker"}),
            context,
        )
        .await
        .unwrap();
    assert!(!result.is_error);
    assert!(result
        .content
        .iter()
        .filter_map(|block| block.as_text())
        .any(|text| text == "tool result"));
    assert_eq!(result.meta.as_ref().unwrap()["subagent"]["name"], "worker");
}

#[tokio::test]
async fn task_tool_selects_named_agents_and_defaults_to_explore() {
    let seen = Arc::new(std::sync::Mutex::new(None));
    let mut child_factory = factory(vec![MockResponse::text("child")], Duration::ZERO);
    child_factory.seen_preset = Some(seen.clone());
    let (provider, _) = provider(child_factory, 1, 4);
    let task = TaskTool::new(provider);

    let result = task
        .execute(
            serde_json::json!({"prompt": "review it", "agent": "review"}),
            ToolContext::new(ToolCallId::new("call-1").unwrap(), "E:/work"),
        )
        .await
        .unwrap();
    assert_eq!(result.meta.as_ref().unwrap()["subagent"]["agent"], "review");
    assert_eq!(
        seen.lock().unwrap().as_deref(),
        Some("review"),
        "the factory did not receive the selected preset"
    );

    task.execute(
        serde_json::json!({"prompt": "explore it"}),
        ToolContext::new(ToolCallId::new("call-2").unwrap(), "E:/work"),
    )
    .await
    .unwrap();
    assert_eq!(seen.lock().unwrap().as_deref(), Some("explore"));
}

#[tokio::test]
async fn task_tool_uses_a_discovered_project_catalog() {
    let temp = tempfile::TempDir::new().unwrap();
    let root = temp.path().join(".aox/agents");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("audit.md"),
        "---\nname: audit\ndescription: Audit the module\n---\nAudit carefully.\n",
    )
    .unwrap();
    let catalog = aox_subagent::AgentCatalog::discover(temp.path(), true);
    let seen = Arc::new(std::sync::Mutex::new(None));
    let mut child_factory = factory(vec![MockResponse::text("audited")], Duration::ZERO);
    child_factory.seen_preset = Some(seen.clone());
    let (provider, _) = provider(child_factory, 1, 2);
    let task = TaskTool::with_catalog(provider, Arc::new(catalog));
    assert!(task
        .spec()
        .schema
        .description
        .contains("audit: Audit the module"));
    task.execute(
        serde_json::json!({"prompt": "audit it", "agent": "audit"}),
        ToolContext::new(ToolCallId::new("call-1").unwrap(), "E:/work"),
    )
    .await
    .unwrap();
    assert_eq!(seen.lock().unwrap().as_deref(), Some("audit"));
}

#[tokio::test]
async fn task_tool_rejects_unknown_providers() {
    let (provider, _) = provider(
        factory(vec![MockResponse::text("never")], Duration::ZERO),
        1,
        2,
    );
    let task = TaskTool::new(provider);
    let error = task
        .execute(
            serde_json::json!({"prompt": "x", "provider": "remote"}),
            ToolContext::new(ToolCallId::new("call-1").unwrap(), "E:/work"),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, aox_types::ErrorCode::InvalidArguments);
    assert!(error.message.contains("unknown subagent provider"));
}

#[tokio::test]
async fn task_tool_rejects_unknown_agents() {
    let (provider, _) = provider(
        factory(vec![MockResponse::text("never")], Duration::ZERO),
        1,
        2,
    );
    let task = TaskTool::new(provider);
    let error = task
        .execute(
            serde_json::json!({"prompt": "x", "agent": "missing"}),
            ToolContext::new(ToolCallId::new("call-1").unwrap(), "E:/work"),
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, aox_types::ErrorCode::InvalidArguments);
    assert!(error.message.contains("unknown agent preset"));
    assert!(error.message.contains("explore"));
}

#[tokio::test]
async fn agent_tools_list_wait_and_interrupt() {
    let (provider, _) = provider(
        factory(vec![MockResponse::text("child result")], Duration::ZERO),
        1,
        2,
    );
    let run = provider
        .start(SubagentStartRequest {
            prompt: "inspect".to_string(),
            name: Some("worker".to_string()),
            preset: None,
            delivery: Delivery::Caller,
            cancel: CancellationToken::new(),
            cwd: None,
            output_schema: None,
            max_depth: None,
            model: None,
            isolation: None,
        })
        .await
        .unwrap();
    let _ = run.result.await.unwrap();

    let list = ListAgentsTool::new(provider.clone());
    let result = list
        .execute(
            serde_json::json!({}),
            ToolContext::new(ToolCallId::new("list-1").unwrap(), "E:/work"),
        )
        .await
        .unwrap();
    assert!(result.text_content().contains("worker"));
    assert!(result.text_content().contains("completed"));

    let wait = WaitAgentTool::new(provider.clone());
    let result = wait
        .execute(
            serde_json::json!({"target": "worker"}),
            ToolContext::new(ToolCallId::new("wait-1").unwrap(), "E:/work"),
        )
        .await
        .unwrap();
    assert_eq!(result.text_content(), "child result");

    let interrupt = InterruptAgentTool::new(provider.clone());
    let result = interrupt
        .execute(
            serde_json::json!({"target": "worker"}),
            ToolContext::new(ToolCallId::new("stop-1").unwrap(), "E:/work"),
        )
        .await
        .unwrap();
    assert!(result.is_error);

    let send = SendMessageTool::new(provider);
    let error = send
        .execute(
            serde_json::json!({"target": "worker", "message": "again"}),
            ToolContext::new(ToolCallId::new("send-1").unwrap(), "E:/work"),
        )
        .await
        .unwrap_err();
    assert!(error.message.contains("cannot resume"));
}

#[tokio::test]
async fn output_schemas_validate_the_child_json() {
    let schema = serde_json::json!({
        "type": "object",
        "properties": {"answer": {"type": "integer"}},
        "required": ["answer"],
        "additionalProperties": false
    });
    let (first, _) = provider(
        factory(
            vec![MockResponse::text(r#"{"answer": 42}"#)],
            Duration::ZERO,
        ),
        1,
        2,
    );
    let run = first
        .start(SubagentStartRequest {
            prompt: "answer".to_string(),
            name: None,
            preset: None,
            delivery: Delivery::Caller,
            cancel: CancellationToken::new(),
            cwd: None,
            output_schema: Some(schema.clone()),
            max_depth: None,
            model: None,
            isolation: None,
        })
        .await
        .unwrap();
    let result = run.result.await.unwrap();
    assert_eq!(result.stop_reason, SubagentStopReason::Completed);
    assert_eq!(result.structured, Some(serde_json::json!({"answer": 42})));

    let (second, _) = provider(
        factory(
            vec![MockResponse::text(r#"{"answer": "no"}"#)],
            Duration::ZERO,
        ),
        1,
        2,
    );
    let run = second
        .start(SubagentStartRequest {
            prompt: "answer".to_string(),
            name: None,
            preset: None,
            delivery: Delivery::Caller,
            cancel: CancellationToken::new(),
            cwd: None,
            output_schema: Some(schema),
            max_depth: None,
            model: None,
            isolation: None,
        })
        .await
        .unwrap();
    let result = run.result.await.unwrap();
    assert!(matches!(
        result.stop_reason,
        SubagentStopReason::Error { .. }
    ));
    assert!(result.structured.is_none());
}

#[test]
fn capability_descriptors_reject_unsupported_requests() {
    let capabilities = aox_subagent::SubagentCapabilities {
        agent_preset: false,
        output_schema: false,
        depth_limit: false,
        isolation: false,
    };
    let base = || SubagentStartRequest {
        prompt: "work".to_string(),
        name: None,
        preset: None,
        delivery: Delivery::Caller,
        cancel: CancellationToken::new(),
        cwd: None,
        output_schema: None,
        max_depth: None,
        model: None,
        isolation: None,
    };
    let request = SubagentStartRequest {
        preset: Some(AgentPreset {
            name: "explore".to_string(),
            description: "Explore".to_string(),
            prompt: "Explore.".to_string(),
            tools: None,
            disallowed_tools: Vec::new(),
            model: None,
            permission_mode: None,
            max_steps: None,
            workspace_write: false,
            shell_prefixes: Vec::new(),
            ..AgentPreset::default()
        }),
        ..base()
    };
    assert!(capabilities.check(&request).is_err());
    let request = SubagentStartRequest {
        output_schema: Some(serde_json::json!({"type": "object"})),
        ..base()
    };
    assert!(capabilities.check(&request).is_err());
}

#[test]
fn stop_reason_labels_are_stable() {
    assert_eq!(SubagentStopReason::Completed.label(), "completed");
    assert_eq!(SubagentStopReason::MaxTokens.label(), "max-tokens");
    let _ = TurnEndReason::Completed;
    let _ = SessionId::new();
}

#[tokio::test]
async fn send_message_steers_running_child_inbox_and_wait_agent_honors_cancel() {
    let captured_inbox = Arc::new(std::sync::Mutex::new(None));
    struct CapturingFactory {
        slot: Arc<std::sync::Mutex<Option<Arc<std::sync::Mutex<Inbox>>>>>,
    }
    impl ChildFactory for CapturingFactory {
        fn create(
            &self,
            parent: &SessionHeader,
            depth: u32,
            _preset: Option<&AgentPreset>,
        ) -> Result<ChildSession, SubagentError> {
            let mut header = SessionHeader::new(parent.cwd.clone());
            header.parent = Some(parent.id);
            header.delegation_depth = depth;
            let session = MockSession {
                header,
                events: Vec::new(),
            };
            let policy = Arc::new(PolicyEngine::new(
                PermissionMode::Default,
                RuleSet::default(),
                &parent.cwd,
            ));
            let adapter = Arc::new(
                MockAdapter::new(vec![MockResponse::text("finished")])
                    .with_delay(Duration::from_millis(500)),
            );
            let agent = Agent::new(adapter, ToolRegistry::new(), policy, AgentConfig::default());
            *self.slot.lock().unwrap() = Some(agent.inbox());
            Ok(ChildSession {
                agent,
                session: Box::new(session),
            })
        }
    }

    let provider = Arc::new(InProcessSubagentProvider::new(
        Arc::new(CapturingFactory {
            slot: captured_inbox.clone(),
        }),
        SessionHeader::new("E:/work"),
        Arc::new(std::sync::Mutex::new(Inbox::new())),
        aox_subagent::DEFAULT_MAX_DEPTH,
        4,
    ));
    let run = provider
        .start(SubagentStartRequest {
            prompt: "slow work".to_string(),
            name: Some("steerable".to_string()),
            preset: None,
            delivery: Delivery::Parent,
            cancel: CancellationToken::new(),
            cwd: None,
            output_schema: None,
            max_depth: None,
            model: None,
            isolation: None,
        })
        .await
        .unwrap();

    // SendMessageTool delivers to the running child's inbox immediately without blocking.
    let send = SendMessageTool::new(provider.clone());
    let steered = send
        .execute(
            serde_json::json!({"target": "steerable", "message": "focus on tests"}),
            ToolContext::new(ToolCallId::new("send-1").unwrap(), "E:/work"),
        )
        .await
        .unwrap();
    assert!(!steered.is_error);
    assert_eq!(steered.meta.as_ref().unwrap()["subagent"]["steered"], true);
    let inbox_msg = captured_inbox
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .lock()
        .unwrap()
        .take_next_message()
        .expect("running child inbox must receive steering message");
    assert_eq!(inbox_msg.text(), "focus on tests");

    // WaitAgentTool exits immediately when context.cancel is cancelled.
    let wait = WaitAgentTool::new(provider.clone());
    let wait_ctx = ToolContext::new(ToolCallId::new("wait-cancel").unwrap(), "E:/work");
    let cancel = wait_ctx.cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        cancel.cancel();
    });
    let cancelled = wait
        .execute(
            serde_json::json!({"target": "steerable", "timeout_ms": 10_000}),
            wait_ctx,
        )
        .await
        .unwrap();
    assert!(cancelled.is_error);
    assert_eq!(
        cancelled.error.as_ref().map(|e| e.code.as_str()),
        Some(aox_types::ErrorCode::Aborted.as_str())
    );

    // WaitAgentTool without cancel wakes as soon as child settles.
    let settled = wait
        .execute(
            serde_json::json!({"target": "steerable", "timeout_ms": 5_000}),
            ToolContext::new(ToolCallId::new("wait-done").unwrap(), "E:/work"),
        )
        .await
        .unwrap();
    assert!(!settled.is_error);
    assert_eq!(settled.text_content(), "finished");
    let _ = run.result.await;
}

#[tokio::test]
async fn task_tool_preserves_partial_output_on_max_tokens_and_validates_model_cwd_isolation() {
    struct LimitFactory {
        seen_model: Arc<std::sync::Mutex<Option<String>>>,
    }
    impl ChildFactory for LimitFactory {
        fn create(
            &self,
            parent: &SessionHeader,
            depth: u32,
            preset: Option<&AgentPreset>,
        ) -> Result<ChildSession, SubagentError> {
            *self.seen_model.lock().unwrap() = preset.and_then(|p| p.model.clone());
            let mut header = SessionHeader::new(parent.cwd.clone());
            header.parent = Some(parent.id);
            header.delegation_depth = depth;
            let session = MockSession {
                header,
                events: Vec::new(),
            };
            let policy = Arc::new(PolicyEngine::new(
                PermissionMode::Default,
                RuleSet::default(),
                &parent.cwd,
            ));
            let response = MockResponse::from_chunks(vec![
                aox_llm::StreamChunk::BlockStart {
                    index: 0,
                    block_type: aox_llm::BlockType::Text,
                },
                aox_llm::StreamChunk::TextDelta {
                    index: 0,
                    text: "partial findings before limit".to_string(),
                },
                aox_llm::StreamChunk::Usage(aox_types::TokenUsage::default()),
                aox_llm::StreamChunk::Finish {
                    reason: aox_llm::FinishReason::Length,
                    replay_state: None,
                },
            ]);
            let adapter = Arc::new(MockAdapter::new(vec![response]));
            let config = AgentConfig {
                max_steps: 1,
                ..AgentConfig::default()
            };
            let agent = Agent::new(adapter, ToolRegistry::new(), policy, config);
            Ok(ChildSession {
                agent,
                session: Box::new(session),
            })
        }
    }

    let seen_model = Arc::new(std::sync::Mutex::new(None));
    let provider = Arc::new(InProcessSubagentProvider::new(
        Arc::new(LimitFactory {
            seen_model: seen_model.clone(),
        }),
        SessionHeader::new("E:/work"),
        Arc::new(std::sync::Mutex::new(Inbox::new())),
        aox_subagent::DEFAULT_MAX_DEPTH,
        2,
    ));
    let task = TaskTool::new(provider);
    let result = task
        .execute(
            serde_json::json!({"prompt": "analyze", "agent": "general-purpose", "model": "sonnet"}),
            ToolContext::new(ToolCallId::new("call-limit").unwrap(), "E:/work"),
        )
        .await
        .unwrap();
    assert_eq!(seen_model.lock().unwrap().as_deref(), Some("sonnet"));
    assert!(result.is_error);
    assert_eq!(
        result.error.as_ref().map(|e| e.code.as_str()),
        Some(aox_types::ErrorCode::SubagentLimit.as_str())
    );
    assert!(
        result
            .text_content()
            .contains("partial findings before limit"),
        "partial output must be preserved: {}",
        result.text_content()
    );
    assert_eq!(
        result.meta.as_ref().unwrap()["subagent"]["output"],
        "partial findings before limit"
    );

    // Mutually exclusive cwd + isolation: "worktree" must fail validation.
    let err = task
        .execute(
            serde_json::json!({"prompt": "x", "cwd": "sub", "isolation": "worktree"}),
            ToolContext::new(ToolCallId::new("call-bad").unwrap(), "E:/work"),
        )
        .await
        .unwrap_err();
    assert_eq!(err.code, aox_types::ErrorCode::InvalidArguments);
}

#[tokio::test]
async fn resume_increments_run_seq_and_fork_preserves_name_and_timeout_triggers() {
    struct ResumableFactory {
        responses: Vec<MockResponse>,
        delay: Duration,
    }
    impl ChildFactory for ResumableFactory {
        fn create(
            &self,
            parent: &SessionHeader,
            depth: u32,
            _preset: Option<&AgentPreset>,
        ) -> Result<ChildSession, SubagentError> {
            self.build(parent, depth, SessionId::new())
        }

        fn resume(
            &self,
            parent: &SessionHeader,
            child: SessionId,
            fork: bool,
        ) -> Result<ChildSession, SubagentError> {
            let id = if fork { SessionId::new() } else { child };
            self.build(parent, 1, id)
        }
    }
    impl ResumableFactory {
        fn build(
            &self,
            parent: &SessionHeader,
            depth: u32,
            id: SessionId,
        ) -> Result<ChildSession, SubagentError> {
            let mut header = SessionHeader::new(parent.cwd.clone());
            header.id = id;
            header.parent = Some(parent.id);
            header.delegation_depth = depth;
            let session = MockSession {
                header,
                events: Vec::new(),
            };
            let policy = Arc::new(PolicyEngine::new(
                PermissionMode::Default,
                RuleSet::default(),
                &parent.cwd,
            ));
            let adapter = Arc::new(MockAdapter::new(self.responses.clone()).with_delay(self.delay));
            let agent = Agent::new(adapter, ToolRegistry::new(), policy, AgentConfig::default());
            Ok(ChildSession {
                agent,
                session: Box::new(session),
            })
        }
    }

    let inbox = Arc::new(std::sync::Mutex::new(Inbox::new()));
    let provider = Arc::new(InProcessSubagentProvider::new(
        Arc::new(ResumableFactory {
            responses: vec![MockResponse::text("done")],
            delay: Duration::ZERO,
        }),
        SessionHeader::new("E:/work"),
        inbox.clone(),
        2,
        4,
    ));

    let first = provider
        .start(SubagentStartRequest {
            prompt: "run 1".to_string(),
            name: Some("worker".to_string()),
            preset: None,
            delivery: Delivery::Parent,
            cancel: CancellationToken::new(),
            cwd: None,
            output_schema: None,
            max_depth: None,
            model: None,
            isolation: None,
        })
        .await
        .unwrap();
    let r1 = first.result.await.unwrap();
    assert_eq!(r1.run_seq, 1);
    let m1 = inbox.lock().unwrap().take_next_message().unwrap();

    // Resume increments run_seq -> distinct MessageId.
    let resumed = provider
        .continue_session(aox_subagent::SubagentContinueRequest {
            child_id: r1.child_id,
            prompt: "run 2".to_string(),
            fork: false,
            delivery: Delivery::Parent,
            cancel: CancellationToken::new(),
        })
        .await
        .unwrap();
    let r2 = resumed.result.await.unwrap();
    assert_eq!(r2.run_seq, 2);
    let m2 = inbox.lock().unwrap().take_next_message().unwrap();
    assert_ne!(m1.id, m2.id);

    // Fork preserves name.
    let forked = provider
        .continue_session(aox_subagent::SubagentContinueRequest {
            child_id: r1.child_id,
            prompt: "forked run".to_string(),
            fork: true,
            delivery: Delivery::Caller,
            cancel: CancellationToken::new(),
        })
        .await
        .unwrap();
    let r3 = forked.result.await.unwrap();
    assert_ne!(r3.child_id, r1.child_id);
    assert_eq!(r3.name, "worker");

    // Child turn timeout returns Timeout error stop_reason.
    let timeout_provider = Arc::new(
        InProcessSubagentProvider::new(
            Arc::new(ResumableFactory {
                responses: vec![MockResponse::text("too slow")],
                delay: Duration::from_secs(5),
            }),
            SessionHeader::new("E:/work"),
            Arc::new(std::sync::Mutex::new(Inbox::new())),
            2,
            2,
        )
        .with_turn_timeout(Duration::from_millis(40)),
    );
    let slow = timeout_provider
        .start(SubagentStartRequest {
            prompt: "slow".to_string(),
            name: None,
            preset: None,
            delivery: Delivery::Caller,
            cancel: CancellationToken::new(),
            cwd: None,
            output_schema: None,
            max_depth: None,
            model: None,
            isolation: None,
        })
        .await
        .unwrap();
    let slow_res = slow.result.await.unwrap();
    assert!(matches!(
        slow_res.stop_reason,
        SubagentStopReason::Error {
            code: aox_types::ErrorCode::Timeout,
            ..
        }
    ));
}

#[tokio::test]
async fn isolation_worktree_creates_isolated_copy_and_cleans_up_when_unchanged() {
    let temp = tempfile::TempDir::new().unwrap();
    let repo = temp.path();
    let init = std::process::Command::new("git")
        .args(["init"])
        .current_dir(repo)
        .output();
    if !init.is_ok_and(|out| out.status.success()) {
        return;
    }
    let _ = std::process::Command::new("git")
        .args(["config", "user.email", "test@example.com"])
        .current_dir(repo)
        .output();
    let _ = std::process::Command::new("git")
        .args(["config", "user.name", "Test"])
        .current_dir(repo)
        .output();
    std::fs::write(repo.join("README.md"), "hello\n").unwrap();
    let _ = std::process::Command::new("git")
        .args(["add", "."])
        .current_dir(repo)
        .output();
    let commit = std::process::Command::new("git")
        .args(["commit", "-m", "init"])
        .current_dir(repo)
        .output()
        .unwrap();
    assert!(commit.status.success());

    struct WorktreeFactory {
        seen_cwd: Arc<std::sync::Mutex<Option<String>>>,
        mutate_worktree: bool,
    }
    impl ChildFactory for WorktreeFactory {
        fn create(
            &self,
            parent: &SessionHeader,
            depth: u32,
            _preset: Option<&AgentPreset>,
        ) -> Result<ChildSession, SubagentError> {
            *self.seen_cwd.lock().unwrap() = Some(parent.cwd.clone());
            if self.mutate_worktree {
                std::fs::write(std::path::Path::new(&parent.cwd).join("new.txt"), "changed")
                    .unwrap();
            }
            let mut header = SessionHeader::new(parent.cwd.clone());
            header.parent = Some(parent.id);
            header.delegation_depth = depth;
            let session = MockSession {
                header,
                events: Vec::new(),
            };
            let policy = Arc::new(PolicyEngine::new(
                PermissionMode::Default,
                RuleSet::default(),
                &parent.cwd,
            ));
            let adapter = Arc::new(MockAdapter::new(vec![MockResponse::text("done")]));
            let agent = Agent::new(adapter, ToolRegistry::new(), policy, AgentConfig::default());
            Ok(ChildSession {
                agent,
                session: Box::new(session),
            })
        }
    }

    // Case 1: clean worktree is removed on settlement.
    let seen_clean = Arc::new(std::sync::Mutex::new(None));
    let clean_provider = Arc::new(InProcessSubagentProvider::new(
        Arc::new(WorktreeFactory {
            seen_cwd: seen_clean.clone(),
            mutate_worktree: false,
        }),
        SessionHeader::new(aox_types::display_path(repo)),
        Arc::new(std::sync::Mutex::new(Inbox::new())),
        2,
        2,
    ));
    let run = clean_provider
        .start(SubagentStartRequest {
            prompt: "inspect in worktree".to_string(),
            name: None,
            preset: None,
            delivery: Delivery::Caller,
            cancel: CancellationToken::new(),
            cwd: None,
            output_schema: None,
            max_depth: None,
            model: None,
            isolation: Some(aox_subagent::SubagentIsolation::Worktree),
        })
        .await
        .unwrap();
    let res = run.result.await.unwrap();
    let wt_path_clean = seen_clean.lock().unwrap().clone().unwrap();
    assert!(wt_path_clean.contains(".aox"));
    assert!(!std::path::Path::new(&wt_path_clean).exists());
    assert_eq!(res.output, "done");

    // Case 2: modified worktree is kept and reported in output.
    let seen_dirty = Arc::new(std::sync::Mutex::new(None));
    let dirty_provider = Arc::new(InProcessSubagentProvider::new(
        Arc::new(WorktreeFactory {
            seen_cwd: seen_dirty.clone(),
            mutate_worktree: true,
        }),
        SessionHeader::new(aox_types::display_path(repo)),
        Arc::new(std::sync::Mutex::new(Inbox::new())),
        2,
        2,
    ));
    let run = dirty_provider
        .start(SubagentStartRequest {
            prompt: "modify in worktree".to_string(),
            name: None,
            preset: None,
            delivery: Delivery::Caller,
            cancel: CancellationToken::new(),
            cwd: None,
            output_schema: None,
            max_depth: None,
            model: None,
            isolation: Some(aox_subagent::SubagentIsolation::Worktree),
        })
        .await
        .unwrap();
    let res = run.result.await.unwrap();
    let wt_path_dirty = seen_dirty.lock().unwrap().clone().unwrap();
    assert!(std::path::Path::new(&wt_path_dirty).exists());
    assert!(res.output.contains("Worktree kept with changes"));
}
