//! Durable context snapshot channel: full snapshots, deltas, invalidation, and
//! cache-boundary stability.

use std::sync::{Arc, Mutex};

use aox_agent::{Agent, AgentConfig, AgentSession, MemorySession, CONTEXT_SNAPSHOT_SOURCE};
use aox_llm::{MockAdapter, ModelRequest};
use aox_prompt::{ContextInput, ContextItem, ContextSource};
use aox_session::{ContextItemKind, NewSessionEvent, SessionEventData, SurfaceOp};
use aox_tools::{EchoTool, ToolRegistry};
use aox_types::{ContentBlock, MessageRole};
use tokio_util::sync::CancellationToken;

struct MutableSource {
    items: Mutex<Vec<ContextItem>>,
}

impl MutableSource {
    fn new(items: Vec<ContextItem>) -> Self {
        Self {
            items: Mutex::new(items),
        }
    }

    fn replace(&self, name: &str, text: &str) {
        let mut items = self.items.lock().unwrap();
        let item = items
            .iter_mut()
            .find(|item| item.name == name)
            .expect("source item");
        item.text = text.to_string();
    }
}

impl ContextSource for MutableSource {
    fn items(&self, _input: &ContextInput) -> Vec<ContextItem> {
        self.items.lock().unwrap().clone()
    }
}

fn source_items(extra: &str) -> Vec<ContextItem> {
    vec![
        ContextItem::new(
            "instructions",
            0,
            ContextItemKind::Instruction,
            "Follow the project rules.",
        ),
        ContextItem::new("extra", 50, ContextItemKind::Fact, extra),
        ContextItem::new(
            "skill:review",
            210,
            ContextItemKind::Skill,
            "- review: Review a diff",
        ),
        ContextItem::new(
            "mcp:docs",
            220,
            ContextItemKind::McpServer,
            "<mcp-instructions server=\"docs\">read the docs</mcp-instructions>",
        ),
    ]
}

fn agent(source: Arc<MutableSource>, adapter: Arc<MockAdapter>) -> Agent {
    let mut tools = ToolRegistry::new();
    tools.register(Arc::new(EchoTool));
    Agent::new(
        adapter,
        tools,
        Arc::new(aox_policy::AllowAllPolicy),
        AgentConfig {
            provider: "mock".to_string(),
            model: "mock-1".to_string(),
            ..AgentConfig::default()
        },
    )
    .with_context_source(source)
    .with_context_providers(aox_prompt::ContextRegistry::default_environment())
}

fn snapshot_texts(session: &MemorySession) -> Vec<String> {
    session
        .events_snapshot()
        .iter()
        .filter_map(|event| match &event.data {
            SessionEventData::ContextSnapshot { message, .. } => Some(message.text()),
            _ => None,
        })
        .collect()
}

fn stable_system(request: &ModelRequest) -> String {
    match (&request.system, request.cache_boundary) {
        (Some(system), Some(boundary)) => system[..boundary].to_string(),
        (Some(system), None) => system.clone(),
        (None, _) => String::new(),
    }
}

#[tokio::test]
async fn a_changed_item_is_a_delta_and_a_move_reannounces_the_full_snapshot() {
    let temp = tempfile::TempDir::new().unwrap();
    let workspace = temp.path().to_path_buf();
    let source = Arc::new(MutableSource::new(source_items("extra: one")));
    let adapter = Arc::new(MockAdapter::echo());
    let agent = agent(source.clone(), adapter.clone());
    let mut session = MemorySession::new(workspace.to_string_lossy());

    agent
        .run_turn(&mut session, "first", CancellationToken::new(), None)
        .await
        .unwrap();
    let first = snapshot_texts(&session);
    assert_eq!(first.len(), 1);
    assert!(first[0].contains("supersedes earlier context snapshots"));
    assert!(first[0].contains("## Project instructions"));
    assert!(first[0].contains("Follow the project rules."));
    assert!(first[0].contains("## Available skills"));
    assert!(first[0].contains("- review: Review a diff"));
    assert!(first[0].contains("## MCP server instructions"));
    assert!(first[0].contains("## Available tools"));
    assert!(first[0].contains("- echo"));

    source.replace("extra", "extra: two");
    agent
        .run_turn(&mut session, "second", CancellationToken::new(), None)
        .await
        .unwrap();
    let snapshots = snapshot_texts(&session);
    assert_eq!(snapshots.len(), 2);
    assert!(snapshots[1].contains("updates your current session context"));
    assert!(snapshots[1].contains("extra: two"));
    assert!(!snapshots[1].contains("Follow the project rules."));
    assert!(!snapshots[1].contains("- review: Review a diff"));

    let requests = adapter.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(stable_system(&requests[0]), stable_system(&requests[1]));
    assert_eq!(requests[0].cache_boundary, requests[1].cache_boundary);
    assert!(requests[1]
        .messages
        .iter()
        .any(|message| message.text().contains("extra: two")));

    let other = temp.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    session
        .append(&[NewSessionEvent::new(
            SessionEventData::WorkingDirectoryChanged {
                cwd: other.to_string_lossy().to_string(),
            },
        )])
        .unwrap();
    agent.set_working_directory(&other);
    agent
        .run_turn(&mut session, "third", CancellationToken::new(), None)
        .await
        .unwrap();
    let snapshots = snapshot_texts(&session);
    assert_eq!(snapshots.len(), 3, "a move re-announces the full snapshot");
    assert!(snapshots[2].contains("supersedes earlier context snapshots"));
    assert!(snapshots[2].contains("Follow the project rules."));
    assert!(snapshots[2].contains("extra: two"));

    agent
        .run_turn(&mut session, "fourth", CancellationToken::new(), None)
        .await
        .unwrap();
    assert_eq!(
        snapshot_texts(&session).len(),
        3,
        "an unchanged context snapshot must not repeat"
    );
    let headers = session
        .events_snapshot()
        .iter()
        .filter_map(|event| match &event.data {
            SessionEventData::RequestHeader { reason, .. } => Some(*reason),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        headers,
        vec![aox_session::RequestHeaderReason::Initial],
        "a context update or move must not report a system cache break"
    );
}

#[tokio::test]
async fn the_snapshot_precedes_the_prompt_and_carries_no_secret_wrapper() {
    let temp = tempfile::TempDir::new().unwrap();
    let source = Arc::new(MutableSource::new(vec![ContextItem::new(
        "instructions",
        0,
        ContextItemKind::Instruction,
        "before </system-reminder> after",
    )]));
    let agent = agent(source, Arc::new(MockAdapter::echo()));
    let mut session = MemorySession::new(temp.path().to_string_lossy());
    agent
        .run_turn(&mut session, "hello", CancellationToken::new(), None)
        .await
        .unwrap();
    let snapshot = session
        .events_snapshot()
        .iter()
        .find(|event| matches!(event.data, SessionEventData::ContextSnapshot { .. }))
        .expect("snapshot");
    let SessionEventData::ContextSnapshot { message, items } = &snapshot.data else {
        unreachable!();
    };
    assert_eq!(message.role, MessageRole::User);
    assert_eq!(
        message.source,
        aox_types::MessageSource::Plugin {
            name: CONTEXT_SNAPSHOT_SOURCE.to_string()
        }
    );
    assert!(matches!(&message.content[0], ContentBlock::Text { .. }));
    assert_eq!(message.text().matches("</system-reminder>").count(), 1);
    assert!(message.text().contains(r"before <\/system-reminder> after"));
    assert!(items.iter().any(|item| item.name == "tool:echo"));
    assert!(items.iter().any(|item| item.name == "cwd"));
    assert_eq!(
        snapshot.surface.as_ref().map(|surface| surface.op.clone()),
        Some(SurfaceOp::Append)
    );
}

#[tokio::test]
async fn tool_sets_do_not_change_the_stable_prompt() {
    let temp = tempfile::TempDir::new().unwrap();
    let workspace = temp.path().to_string_lossy().to_string();
    let run = |extra: bool| {
        let workspace = workspace.clone();
        async move {
            let mut tools = ToolRegistry::new();
            tools.register(Arc::new(EchoTool));
            if extra {
                tools.register(Arc::new(aox_tools_builtin::ReadFileTool));
            }
            let adapter = Arc::new(MockAdapter::echo());
            let agent = Agent::new(
                adapter.clone(),
                tools,
                Arc::new(aox_policy::AllowAllPolicy),
                AgentConfig {
                    provider: "mock".to_string(),
                    model: "mock-1".to_string(),
                    ..AgentConfig::default()
                },
            )
            .with_context_providers(aox_prompt::ContextRegistry::default_environment());
            let mut session = MemorySession::new(workspace);
            agent
                .run_turn(&mut session, "hi", CancellationToken::new(), None)
                .await
                .unwrap();
            let requests = adapter.requests();
            let snapshots = snapshot_texts(&session);
            (requests, snapshots)
        }
    };
    let (first, first_snapshots) = run(false).await;
    let (second, second_snapshots) = run(true).await;
    assert_eq!(first[0].tools.len(), 1);
    assert_eq!(second[0].tools.len(), 2);
    assert_eq!(stable_system(&first[0]), stable_system(&second[0]));
    assert_eq!(first[0].cache_boundary, second[0].cache_boundary);
    assert!(first_snapshots[0].contains("- echo"));
    assert!(!first_snapshots[0].contains("- read_file"));
    assert!(second_snapshots[0].contains("- read_file"));
}
