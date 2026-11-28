use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use aox_mcp::{McpManager, ServerConfig};
use serde_json::{json, Value};
use wiremock::matchers::{body_partial_json, header, method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

fn config(server: &MockServer) -> ServerConfig {
    ServerConfig::new("remote", "")
        .with_url(format!("{}/mcp", server.uri()))
        .with_tool_timeout(Duration::from_secs(3))
        .with_startup_timeout(Duration::from_secs(3))
}

fn initialize_response() -> ResponseTemplate {
    ResponseTemplate::new(200)
        .insert_header("mcp-session-id", "session-1")
        .set_body_json(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "protocolVersion": "2025-06-18",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "remote", "version": "1.0.0"}
            }
        }))
}

fn tools_response(tools: &[&str]) -> ResponseTemplate {
    let tools = tools
        .iter()
        .map(|name| {
            json!({
                "name": name,
                "description": "A remote tool",
                "inputSchema": {"type": "object"}
            })
        })
        .collect::<Vec<_>>();
    ResponseTemplate::new(200).set_body_json(json!({
        "jsonrpc": "2.0",
        "id": 2,
        "result": {"tools": tools}
    }))
}

async fn register_remote(server: &MockServer, tools: &[&str]) {
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(body_partial_json(json!({"method": "initialize"})))
        .respond_with(initialize_response())
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(header("mcp-session-id", "session-1"))
        .and(body_partial_json(json!({"method": "tools/list"})))
        .respond_with(tools_response(tools))
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(header("mcp-session-id", "session-1"))
        .respond_with(ResponseTemplate::new(202))
        .mount(server)
        .await;
}

#[tokio::test]
async fn streamable_http_initializes_and_lists_tools_with_a_session() {
    let server = MockServer::start().await;
    register_remote(&server, &["echo"]).await;
    let manager = McpManager::start(&[config(&server)], Path::new("E:/work")).unwrap();
    let statuses = manager.statuses();
    assert!(statuses[0].connected, "{statuses:?}");
    assert_eq!(statuses[0].tools, 1);
    let tools = manager.tools();
    assert!(tools
        .iter()
        .any(|tool| tool.spec().schema.name.contains("echo")));
    manager.shutdown();
}

#[tokio::test]
async fn streamable_http_accepts_an_sse_tools_response() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(body_partial_json(json!({"method": "initialize"})))
        .respond_with(initialize_response())
        .mount(&server)
        .await;
    let body = format!(
        "event: message\ndata: {}\n\n",
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "result": {"tools": [{"name": "sse", "inputSchema": {"type": "object"}}]}
        })
    );
    Mock::given(method("POST"))
        .and(body_partial_json(json!({"method": "tools/list"})))
        .respond_with(ResponseTemplate::new(200).set_body_raw(body, "text/event-stream"))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(body_partial_json(
            json!({"method": "notifications/initialized"}),
        ))
        .respond_with(ResponseTemplate::new(202))
        .mount(&server)
        .await;
    let manager = McpManager::start(&[config(&server)], Path::new("E:/work")).unwrap();
    assert!(manager
        .tools()
        .iter()
        .any(|tool| tool.spec().schema.name.contains("sse")));
    manager.shutdown();
}

#[tokio::test]
async fn authentication_failures_are_explicit() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(401).insert_header("www-authenticate", "Bearer realm=\"mcp\""),
        )
        .mount(&server)
        .await;
    let manager = McpManager::start(&[config(&server)], Path::new("E:/work")).unwrap();
    let statuses = manager.statuses();
    assert!(!statuses[0].connected);
    assert_eq!(statuses[0].error_code.as_deref(), Some("MCP_AUTH"));
    assert!(statuses[0]
        .error
        .as_deref()
        .unwrap_or_default()
        .contains("authentication"));
    manager.shutdown();
}

struct ChangingTools {
    calls: Arc<AtomicUsize>,
}

impl Respond for ChangingTools {
    fn respond(&self, _request: &Request) -> ResponseTemplate {
        let request: Value = serde_json::from_slice(&_request.body).unwrap_or(Value::Null);
        let id = request.get("id").cloned().unwrap_or(json!(2));
        let names: &[&str] = if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            &["first"]
        } else {
            &["first", "second"]
        };
        let tools = names
            .iter()
            .map(|name| {
                json!({
                    "name": name,
                    "description": "A remote tool",
                    "inputSchema": {"type": "object"}
                })
            })
            .collect::<Vec<_>>();
        ResponseTemplate::new(200).set_body_json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {"tools": tools}
        }))
    }
}

#[tokio::test]
async fn refresh_tools_swaps_the_snapshot_atomically() {
    let server = MockServer::start().await;
    let calls = Arc::new(AtomicUsize::new(0));
    Mock::given(method("POST"))
        .and(body_partial_json(json!({"method": "initialize"})))
        .respond_with(initialize_response())
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(body_partial_json(json!({"method": "tools/list"})))
        .respond_with(ChangingTools {
            calls: calls.clone(),
        })
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(body_partial_json(
            json!({"method": "notifications/initialized"}),
        ))
        .respond_with(ResponseTemplate::new(202))
        .mount(&server)
        .await;
    let manager = McpManager::start(&[config(&server)], Path::new("E:/work")).unwrap();
    assert_eq!(manager.tools().len(), 1);
    manager.refresh_tools();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && manager.tools().len() < 2 {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(manager.tools().len(), 2);
    manager.shutdown();
}

#[tokio::test]
async fn bearer_tokens_come_from_the_environment() {
    let server = MockServer::start().await;
    let variable = format!("AOX_MCP_TEST_TOKEN_{}", std::process::id());
    std::env::set_var(&variable, "test-token");
    Mock::given(method("POST"))
        .and(header("authorization", "Bearer test-token"))
        .and(body_partial_json(json!({"method": "initialize"})))
        .respond_with(initialize_response())
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(header("authorization", "Bearer test-token"))
        .and(header("mcp-session-id", "session-1"))
        .and(body_partial_json(json!({"method": "tools/list"})))
        .respond_with(tools_response(&["secure"]))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(header("authorization", "Bearer test-token"))
        .respond_with(ResponseTemplate::new(202))
        .mount(&server)
        .await;
    let config = config(&server).with_auth_token_env(variable.clone());
    let manager = McpManager::start(&[config], Path::new("E:/work")).unwrap();
    assert!(manager.statuses()[0].connected);
    assert!(manager
        .tools()
        .iter()
        .any(|tool| tool.spec().schema.name.contains("secure")));
    manager.shutdown();
    std::env::remove_var(variable);
}

struct FlakyTools {
    calls: Arc<AtomicUsize>,
}

impl Respond for FlakyTools {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            return ResponseTemplate::new(503);
        }
        let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
        let id = body.get("id").cloned().unwrap_or(json!(2));
        ResponseTemplate::new(200).set_body_json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {"tools": [{"name": "flaky", "inputSchema": {"type": "object"}}]}
        }))
    }
}

#[tokio::test]
async fn safe_requests_retry_with_backoff() {
    let server = MockServer::start().await;
    let calls = Arc::new(AtomicUsize::new(0));
    Mock::given(method("POST"))
        .and(body_partial_json(json!({"method": "initialize"})))
        .respond_with(initialize_response())
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(body_partial_json(json!({"method": "tools/list"})))
        .respond_with(FlakyTools {
            calls: calls.clone(),
        })
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(body_partial_json(
            json!({"method": "notifications/initialized"}),
        ))
        .respond_with(ResponseTemplate::new(202))
        .mount(&server)
        .await;
    let config = config(&server).with_retries(1, Duration::from_millis(10));
    let manager = McpManager::start(&[config], Path::new("E:/work")).unwrap();
    assert!(manager
        .tools()
        .iter()
        .any(|tool| tool.spec().schema.name.contains("flaky")));
    assert!(calls.load(Ordering::SeqCst) >= 2);
    manager.shutdown();
}

#[tokio::test]
async fn a_tools_list_changed_notification_rebuilds_the_snapshot() {
    let server = MockServer::start().await;
    let calls = Arc::new(AtomicUsize::new(0));
    let notification = format!(
        "event: message\ndata: {}\n\n",
        json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"})
    );
    Mock::given(method("POST"))
        .and(body_partial_json(json!({"method": "initialize"})))
        .respond_with(initialize_response())
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(body_partial_json(json!({"method": "tools/list"})))
        .respond_with(ChangingTools {
            calls: calls.clone(),
        })
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(header("mcp-session-id", "session-1"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_millis(200))
                .set_body_raw(notification, "text/event-stream"),
        )
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(body_partial_json(
            json!({"method": "notifications/initialized"}),
        ))
        .respond_with(ResponseTemplate::new(202))
        .mount(&server)
        .await;
    let manager = McpManager::start(&[config(&server)], Path::new("E:/work")).unwrap();
    assert_eq!(manager.tools().len(), 1);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && manager.tools().len() < 2 {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(manager.tools().len(), 2);
    manager.shutdown();
}

#[test]
fn http_config_validation_is_explicit() {
    let mut config = ServerConfig::new("remote", "server.exe");
    config.url = Some("https://example.com/mcp".to_string());
    assert!(config.validate().is_err());

    config = ServerConfig::new("remote", "").with_url("ftp://example.com/mcp");
    assert!(config.validate().is_err());

    assert!(ServerConfig::new("remote", "")
        .with_url("ws://127.0.0.1:9/mcp")
        .validate()
        .is_ok());
    assert!(ServerConfig::new("remote", "")
        .with_url("wss://example.com/mcp")
        .validate()
        .is_ok());
    assert!(ServerConfig::new("remote", "")
        .with_url("http://example.com/mcp")
        .with_auth_token_env("MCP_TOKEN")
        .validate()
        .is_err());
    assert!(ServerConfig::new("remote", "")
        .with_url("http://127.0.0.1:9/mcp")
        .with_auth_token_env("MCP_TOKEN")
        .validate()
        .is_ok());

    config = ServerConfig::new("remote", "").with_url("https://user:pass@example.com/mcp");
    assert!(config.validate().is_err());

    config = ServerConfig::new("remote", "")
        .with_url("https://example.com/mcp")
        .with_args(["arg"]);
    assert!(config.validate().is_err());

    let secret = ServerConfig::new("remote", "")
        .with_url("https://example.com/mcp")
        .with_header("Authorization", "Bearer secret");
    assert!(!format!("{secret:?}").contains("Bearer secret"));
}

#[tokio::test]
async fn oversized_http_body_fails_without_buffering_it_all() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![b'x'; 17 * 1024 * 1024]))
        .mount(&server)
        .await;
    let manager = McpManager::start(&[config(&server)], Path::new("E:/work")).unwrap();
    let status = &manager.statuses()[0];
    assert!(!status.connected);
    assert!(
        status
            .error
            .as_deref()
            .unwrap_or("")
            .to_ascii_lowercase()
            .contains("size"),
        "{status:?}"
    );
    manager.shutdown();
}
