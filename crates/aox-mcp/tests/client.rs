use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use aox_mcp::{McpManager, ServerConfig};
use aox_tools::{Tool, ToolContext};
use aox_types::{ErrorCode, ToolCallId};
use serde_json::json;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

fn fixture() -> ServerConfig {
    ServerConfig::new("fixture", env!("CARGO_BIN_EXE_aox-mcp-fixture"))
        .with_tool_timeout(Duration::from_secs(5))
        .with_startup_timeout(Duration::from_secs(5))
        .with_fail_on_startup(true)
}

fn tool(manager: &McpManager, name: &str) -> Arc<dyn Tool> {
    manager
        .tools()
        .into_iter()
        .find(|tool| tool.spec().schema.name == name)
        .unwrap_or_else(|| panic!("tool {name} not found"))
}

fn context(workspace: &Path) -> ToolContext {
    ToolContext::new(ToolCallId::new("call-1").unwrap(), workspace.to_path_buf())
}

async fn run_tool(
    manager: &McpManager,
    workspace: &Path,
    name: &str,
    input: serde_json::Value,
) -> Result<aox_types::ToolResult, aox_tools::ToolError> {
    tool(manager, name).execute(input, context(workspace)).await
}

#[tokio::test]
async fn discovers_and_calls_tools() {
    let workspace = TempDir::new().unwrap();
    let manager = McpManager::start(&[fixture()], workspace.path()).unwrap();
    let names: Vec<String> = manager
        .tools()
        .iter()
        .map(|tool| tool.spec().schema.name)
        .collect();
    assert!(names.contains(&"mcp__fixture__echo".to_string()));
    assert!(names.contains(&"mcp__fixture__weird_tool".to_string()));
    assert!(names.contains(&"mcp__fixture__list_resources".to_string()));
    assert!(names.contains(&"mcp__fixture__read_resource".to_string()));

    let result = run_tool(
        &manager,
        workspace.path(),
        "mcp__fixture__echo",
        json!({"text": "hello"}),
    )
    .await
    .unwrap();
    assert!(!result.is_error);
    assert_eq!(result.text_content(), "echo: hello");
    assert_eq!(
        result.meta.as_ref().unwrap()["mcp"]["server"],
        serde_json::Value::String("fixture".to_string())
    );
    assert!(manager
        .instructions()
        .iter()
        .any(|(server, text)| server == "fixture" && text.contains("Fixture instructions")));
    manager.shutdown();
}

#[tokio::test]
async fn tool_errors_are_visible() {
    let workspace = TempDir::new().unwrap();
    let manager = McpManager::start(&[fixture()], workspace.path()).unwrap();
    let result = run_tool(&manager, workspace.path(), "mcp__fixture__fail", json!({}))
        .await
        .unwrap();
    assert!(result.is_error);
    assert!(result.text_content().contains("fixture failure"));
    manager.shutdown();
}

#[tokio::test]
async fn tool_calls_time_out() {
    let workspace = TempDir::new().unwrap();
    let config = fixture().with_tool_timeout(Duration::from_millis(100));
    let manager = McpManager::start(&[config], workspace.path()).unwrap();
    let error = run_tool(
        &manager,
        workspace.path(),
        "mcp__fixture__slow",
        json!({"ms": 2_000}),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::McpTimeout);
    manager.shutdown();
}

#[tokio::test]
async fn tool_calls_can_be_cancelled() {
    let workspace = TempDir::new().unwrap();
    let manager = McpManager::start(&[fixture()], workspace.path()).unwrap();
    let cancel = CancellationToken::new();
    let cancel_task = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        cancel_task.cancel();
    });
    let mut context = context(workspace.path());
    context.cancel = cancel;
    let error = tool(&manager, "mcp__fixture__slow")
        .execute(json!({"ms": 2_000}), context)
        .await
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Aborted);
    manager.shutdown();
}

#[tokio::test]
async fn child_environment_is_allowlisted() {
    let workspace = TempDir::new().unwrap();
    std::env::set_var("AOX_MCP_PARENT_SECRET", "parent-secret");
    let manager = McpManager::start(&[fixture()], workspace.path()).unwrap();
    let result = run_tool(
        &manager,
        workspace.path(),
        "mcp__fixture__environment",
        json!({"name": "AOX_MCP_PARENT_SECRET"}),
    )
    .await
    .unwrap();
    assert_eq!(result.text_content(), "<unset>");
    std::env::remove_var("AOX_MCP_PARENT_SECRET");

    let mut env = BTreeMap::new();
    env.insert(
        "AOX_MCP_EXPLICIT_SECRET".to_string(),
        "explicit-value".to_string(),
    );
    let configured = fixture().with_env(env);
    let manager = McpManager::start(&[configured], workspace.path()).unwrap();
    let result = run_tool(
        &manager,
        workspace.path(),
        "mcp__fixture__environment",
        json!({"name": "AOX_MCP_EXPLICIT_SECRET"}),
    )
    .await
    .unwrap();
    assert_eq!(result.text_content(), "explicit-value");
    manager.shutdown();
}

#[tokio::test]
async fn startup_failures_are_recorded() {
    let workspace = TempDir::new().unwrap();
    let config = ServerConfig::new("broken", "aox-mcp-command-that-does-not-exist")
        .with_startup_timeout(Duration::from_secs(2));
    let manager = McpManager::start(&[config], workspace.path()).unwrap();
    assert!(manager.tools().is_empty());
    assert!(manager
        .errors()
        .iter()
        .any(|error| error.contains("broken")));
    assert!(!manager.statuses()[0].connected);
    manager.shutdown();
}

#[tokio::test]
async fn resources_and_prompts_are_available() {
    let workspace = TempDir::new().unwrap();
    let manager = McpManager::start(&[fixture()], workspace.path()).unwrap();
    let listed = run_tool(
        &manager,
        workspace.path(),
        "mcp__fixture__list_resources",
        json!({}),
    )
    .await
    .unwrap();
    assert!(listed.text_content().contains("fixture://readme"));
    let read = run_tool(
        &manager,
        workspace.path(),
        "mcp__fixture__read_resource",
        json!({"uri": "fixture://readme"}),
    )
    .await
    .unwrap();
    assert!(read.text_content().contains("fixture resource text"));
    assert!(listed
        .text_content()
        .contains("[template]	fixture://item/{id}"));
    let image = run_tool(
        &manager,
        workspace.path(),
        "mcp__fixture__read_resource",
        json!({"uri": "fixture://image"}),
    )
    .await
    .unwrap();
    assert!(image
        .content
        .iter()
        .any(|block| matches!(block, aox_types::ContentBlock::Image { .. })));
    let binary = run_tool(
        &manager,
        workspace.path(),
        "mcp__fixture__read_resource",
        json!({"uri": "fixture://binary"}),
    )
    .await
    .unwrap();
    assert!(binary
        .text_content()
        .contains("binary content is not attached"));

    let prompts = run_tool(
        &manager,
        workspace.path(),
        "mcp__fixture__prompt",
        json!({"action": "list"}),
    )
    .await
    .unwrap();
    assert!(prompts
        .text_content()
        .contains("summarize (arguments: text*)"));
    let rendered = run_tool(
        &manager,
        workspace.path(),
        "mcp__fixture__prompt",
        json!({"action": "get", "name": "summarize", "arguments": {"text": "the diff"}}),
    )
    .await
    .unwrap();
    assert!(rendered.text_content().contains("summarize the diff"));

    let subscribed = run_tool(
        &manager,
        workspace.path(),
        "mcp__fixture__resource_subscription",
        json!({"action": "subscribe", "uri": "fixture://readme"}),
    )
    .await
    .unwrap();
    assert!(subscribed.text_content().contains("Subscribed"));

    let client = manager.client("fixture").unwrap();
    let prompts = client
        .list_prompts(Duration::from_secs(2), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(prompts[0].name, "summarize");
    assert_eq!(prompts[0].arguments[0].name, "text");
    assert!(prompts[0].arguments[0].required);
    let prompt = client
        .get_prompt(
            "summarize",
            json!({}),
            Duration::from_secs(2),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(prompt["messages"].is_array());
    manager.shutdown();
}

#[cfg(windows)]
#[tokio::test]
async fn batch_launchers_work() {
    let workspace = TempDir::new().unwrap();
    let launcher = workspace.path().join("launch.cmd");
    let executable = env!("CARGO_BIN_EXE_aox-mcp-fixture");
    std::fs::write(&launcher, format!("@echo off\r\n\"{executable}\" %*\r\n")).unwrap();
    let config = ServerConfig::new("batch", launcher.to_string_lossy())
        .with_tool_timeout(Duration::from_secs(5))
        .with_startup_timeout(Duration::from_secs(5))
        .with_fail_on_startup(true);
    let manager = McpManager::start(&[config], workspace.path()).unwrap();
    let result = run_tool(
        &manager,
        workspace.path(),
        "mcp__batch__echo",
        json!({"text": "batch"}),
    )
    .await
    .unwrap();
    assert_eq!(result.text_content(), "echo: batch");
    manager.shutdown();
}

#[test]
fn invalid_server_config_is_rejected() {
    let workspace = TempDir::new().unwrap();
    let config = ServerConfig::new("bad name", "cmd");
    assert!(McpManager::start(&[config], workspace.path()).is_err());
}
