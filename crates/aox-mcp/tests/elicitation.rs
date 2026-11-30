use std::sync::{Arc, Mutex};

use aox_mcp::{ElicitationHandler, ElicitationResult, McpManager, ServerConfig};
use aox_sandbox::LocalSandbox;
use aox_tools::{Tool, ToolContext};
use aox_types::ToolCallId;
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

struct Host {
    seen: Mutex<Vec<Value>>,
}

impl ElicitationHandler for Host {
    fn elicit<'a>(
        &'a self,
        _server: &'a str,
        params: Value,
        _cancel: CancellationToken,
    ) -> BoxFuture<'a, ElicitationResult> {
        self.seen
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(params.clone());
        Box::pin(async move {
            if params.get("mode").and_then(Value::as_str) == Some("url") {
                ElicitationResult::accept(json!({}))
            } else {
                ElicitationResult::accept(json!({"answer": "hello", "choice": "two"}))
            }
        })
    }
}

fn elicit_tool(manager: &McpManager) -> Arc<dyn Tool> {
    manager
        .tools()
        .into_iter()
        .find(|tool| tool.spec().schema.name.ends_with("__elicit"))
        .expect("elicit tool")
}

#[tokio::test]
async fn form_and_url_elicitation_reach_the_host() {
    let temp = tempfile::TempDir::new().unwrap();
    let config = ServerConfig::new("fixture", env!("CARGO_BIN_EXE_aox-mcp-fixture"));
    let manager =
        McpManager::start_with_sandbox(&[config], temp.path(), Arc::new(LocalSandbox)).unwrap();
    let host = Arc::new(Host {
        seen: Mutex::new(Vec::new()),
    });
    manager.set_elicitation_handler(Some(host.clone()));
    let tool = elicit_tool(&manager);
    let context = ToolContext::new(ToolCallId::new("call-elicit").unwrap(), temp.path());
    let result = tool
        .execute(json!({"mode": "form"}), context.clone())
        .await
        .unwrap();
    assert!(!result.is_error);
    let text = result.text_content();
    assert!(text.contains("accept"), "{text}");
    assert!(text.contains("hello"), "{text}");
    {
        let seen = host.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0]["mode"], "form");
        assert!(seen[0].get("requestedSchema").is_some());
    }

    let result = tool.execute(json!({"mode": "url"}), context).await.unwrap();
    assert!(!result.is_error);
    let text = result.text_content();
    assert!(text.contains("accept"), "{text}");
    {
        let seen = host.seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[1]["mode"], "url");
        assert_eq!(seen[1]["url"], "https://example.com/authorize");
    }
    manager.shutdown();
}

struct Decliner;

impl ElicitationHandler for Decliner {
    fn elicit<'a>(
        &'a self,
        _server: &'a str,
        _params: Value,
        _cancel: CancellationToken,
    ) -> BoxFuture<'a, ElicitationResult> {
        Box::pin(async move { ElicitationResult::decline() })
    }
}

#[tokio::test]
async fn a_declining_host_answers_without_accepting() {
    let temp = tempfile::TempDir::new().unwrap();
    let config = ServerConfig::new("fixture", env!("CARGO_BIN_EXE_aox-mcp-fixture"));
    let manager =
        McpManager::start_with_sandbox(&[config], temp.path(), Arc::new(LocalSandbox)).unwrap();
    manager.set_elicitation_handler(Some(Arc::new(Decliner)));
    let tool = elicit_tool(&manager);
    let context = ToolContext::new(ToolCallId::new("call-elicit").unwrap(), temp.path());
    let result = tool
        .execute(json!({"mode": "form"}), context)
        .await
        .unwrap();
    let text = result.text_content();
    assert!(text.contains("decline"), "{text}");
    assert!(!text.contains("accept"), "{text}");
    manager.shutdown();
}

#[tokio::test]
async fn annotations_map_to_safe_capabilities_and_on_demand_defers() {
    let temp = tempfile::TempDir::new().unwrap();
    let config =
        ServerConfig::new("fixture", env!("CARGO_BIN_EXE_aox-mcp-fixture")).with_on_demand(true);
    let manager =
        McpManager::start_with_sandbox(&[config], temp.path(), Arc::new(LocalSandbox)).unwrap();
    let annotated = manager
        .tools()
        .into_iter()
        .find(|tool| tool.spec().schema.name.ends_with("__annotated"))
        .expect("annotated tool");
    let spec = annotated.spec();
    assert!(spec.capabilities.read_only);
    assert!(!spec.capabilities.destructive);
    assert!(spec.capabilities.open_world);
    assert!(!spec.capabilities.concurrency_safe);
    assert!(spec.deferred);
    manager.shutdown();
}

#[tokio::test]
async fn the_manager_disables_enables_restarts_and_probes() {
    let temp = tempfile::TempDir::new().unwrap();
    let config = ServerConfig::new("fixture", env!("CARGO_BIN_EXE_aox-mcp-fixture"));
    let manager =
        McpManager::start_with_sandbox(&[config], temp.path(), Arc::new(LocalSandbox)).unwrap();
    let probe = manager.probe("fixture").unwrap();
    assert!(probe.ok, "{probe:?}");
    assert!(probe.tool_count > 0);

    manager.set_enabled("fixture", false).unwrap();
    let status = manager.statuses().into_iter().next().unwrap();
    assert_eq!(status.state, aox_mcp::McpServerState::Disabled);
    assert!(manager.tools().is_empty());

    manager.set_enabled("fixture", true).unwrap();
    let status = manager.statuses().into_iter().next().unwrap();
    assert!(status.connected);
    assert!(!manager.tools().is_empty());

    manager.restart("fixture").unwrap();
    let status = manager.statuses().into_iter().next().unwrap();
    assert!(status.connected);
    manager.shutdown();
}
