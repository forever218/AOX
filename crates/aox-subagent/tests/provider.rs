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
