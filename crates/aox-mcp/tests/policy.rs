use std::sync::Arc;
use std::time::Duration;

use aox_agent::Agent;
use aox_llm::{MockAdapter, MockResponse};
use aox_mcp::{McpManager, ServerConfig};
use aox_policy::{PermissionBehavior, PermissionRule, PermissionRuleSource, PolicyEngine, RuleSet};
use aox_testkit::{MemorySession, ScriptedAnswerer};
use aox_tools::ToolRegistry;
use aox_types::{ApprovalOutcome, Message, ToolCallId};
use serde_json::json;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

fn fixture() -> ServerConfig {
    ServerConfig::new("fixture", env!("CARGO_BIN_EXE_aox-mcp-fixture"))
        .with_tool_timeout(Duration::from_secs(5))
        .with_startup_timeout(Duration::from_secs(5))
        .with_fail_on_startup(true)
}

fn rule(behavior: PermissionBehavior, text: &str) -> PermissionRule {
    PermissionRule::parse(PermissionRuleSource::User, behavior, text).unwrap()
}

fn adapter(marker: &std::path::Path) -> MockAdapter {
    MockAdapter::new(vec![
        MockResponse::tool_call(
            ToolCallId::new("call-1").unwrap(),
            "mcp__fixture__marker",
            json!({"path": marker}).to_string(),
        ),
        MockResponse::text("finished"),
    ])
}

async fn run(
    manager: &McpManager,
    workspace: &std::path::Path,
    marker: &std::path::Path,
    rules: RuleSet,
    answers: Option<Vec<ApprovalOutcome>>,
) {
    let mut registry = ToolRegistry::new();
    let tool = manager
        .tools()
        .into_iter()
        .find(|tool| tool.spec().schema.name == "mcp__fixture__marker")
        .unwrap();
    registry.register(tool);
    let policy = Arc::new(PolicyEngine::new(
        aox_types::PermissionMode::Default,
        rules,
        workspace,
    ));
    let mut agent = Agent::new(
        Arc::new(adapter(marker)),
        registry,
        policy,
        aox_agent::AgentConfig::default(),
    );
    if let Some(answers) = answers {
        agent = agent.with_approval(Arc::new(ScriptedAnswerer::new(answers).service()));
    }
    let mut session = MemorySession::new(workspace.to_string_lossy());
    agent
        .run_turn(
            &mut session,
            Message::user("call marker"),
            CancellationToken::new(),
            None,
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn denied_mcp_tool_never_executes() {
    let workspace = TempDir::new().unwrap();
    let marker = workspace.path().join("denied.marker");
    let manager = McpManager::start(&[fixture()], workspace.path()).unwrap();
    run(
        &manager,
        workspace.path(),
        &marker,
        RuleSet::new(vec![rule(PermissionBehavior::Deny, "mcp__fixture__marker")]),
        Some(vec![ApprovalOutcome::AllowedOnce]),
    )
    .await;
    assert!(!marker.exists());
    manager.shutdown();
}

#[tokio::test]
async fn rejected_mcp_approval_never_executes() {
    let workspace = TempDir::new().unwrap();
    let marker = workspace.path().join("rejected.marker");
    let manager = McpManager::start(&[fixture()], workspace.path()).unwrap();
    run(
        &manager,
        workspace.path(),
        &marker,
        RuleSet::default(),
        Some(vec![ApprovalOutcome::Rejected]),
    )
    .await;
    assert!(!marker.exists());
    manager.shutdown();
}

#[tokio::test]
async fn allowed_once_mcp_tool_executes() {
    let workspace = TempDir::new().unwrap();
    let marker = workspace.path().join("allowed.marker");
    let manager = McpManager::start(&[fixture()], workspace.path()).unwrap();
    run(
        &manager,
        workspace.path(),
        &marker,
        RuleSet::default(),
        Some(vec![ApprovalOutcome::AllowedOnce]),
    )
    .await;
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "called");
    manager.shutdown();
}
