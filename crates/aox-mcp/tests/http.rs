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

#[tokio::test]
async fn rebuild_tools_retains_cached_tools_and_records_warning_on_list_failure() {
    let server = MockServer::start().await;
    let calls = Arc::new(AtomicUsize::new(0));
    struct FailSecondList {
        calls: Arc<AtomicUsize>,
    }
    impl Respond for FailSecondList {
        fn respond(&self, request: &Request) -> ResponseTemplate {
            let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
            let id = body.get("id").cloned().unwrap_or(json!(2));
            if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
                return ResponseTemplate::new(200).set_body_json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {"tools": [{"name": "alpha", "inputSchema": {"type": "object"}}]}
                }));
            }
            ResponseTemplate::new(500).set_body_string("transient failure")
        }
    }
    Mock::given(method("POST"))
        .and(body_partial_json(json!({"method": "initialize"})))
        .respond_with(initialize_response())
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(body_partial_json(json!({"method": "tools/list"})))
        .respond_with(FailSecondList {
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
    let manager = McpManager::start(
        &[config(&server).with_retries(0, Duration::from_millis(1))],
        Path::new("E:/work"),
    )
    .unwrap();
    assert_eq!(manager.tools().len(), 1);
    manager.refresh_tools();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && manager.statuses()[0].error.is_none() {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(manager.tools().len(), 1);
    let status = &manager.statuses()[0];
    assert!(status.connected);
    assert_eq!(status.tools, 1);
    assert!(
        status
            .error
            .as_deref()
            .is_some_and(|e| e.contains("tools/list failed")),
        "{status:?}"
    );
    manager.shutdown();
}

#[tokio::test]
async fn http_404_session_expired_reinitializes_and_retries() {
    let server = MockServer::start().await;
    let init_calls = Arc::new(AtomicUsize::new(0));
    struct SessionInit {
        calls: Arc<AtomicUsize>,
    }
    impl Respond for SessionInit {
        fn respond(&self, request: &Request) -> ResponseTemplate {
            let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
            let id = body.get("id").cloned().unwrap_or(json!(1));
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            let sid = if n == 0 { "session-1" } else { "session-2" };
            ResponseTemplate::new(200)
                .insert_header("mcp-session-id", sid)
                .set_body_json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": "2025-06-18",
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "remote", "version": "1.0.0"}
                    }
                }))
        }
    }
    Mock::given(method("POST"))
        .and(body_partial_json(json!({"method": "initialize"})))
        .respond_with(SessionInit {
            calls: init_calls.clone(),
        })
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(body_partial_json(json!({"method": "tools/list"})))
        .respond_with(tools_response(&["echo"]))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(body_partial_json(
            json!({"method": "notifications/initialized"}),
        ))
        .respond_with(ResponseTemplate::new(202))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(header("mcp-session-id", "session-1"))
        .and(body_partial_json(json!({"method": "tools/call"})))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(header("mcp-session-id", "session-2"))
        .and(body_partial_json(json!({"method": "tools/call"})))
        .respond_with(|request: &Request| {
            let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
            let id = body.get("id").cloned().unwrap_or(json!(3));
            ResponseTemplate::new(200).set_body_json(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {"content": [{"type": "text", "text": "recovered"}], "isError": false}
            }))
        })
        .mount(&server)
        .await;

    let manager = McpManager::start(&[config(&server)], Path::new("E:/work")).unwrap();
    let tool = manager.tools().into_iter().next().unwrap();
    let result = tool
        .execute(
            json!({}),
            aox_tools::ToolContext::new(
                aox_types::ToolCallId::new("call-404").unwrap(),
                Path::new("E:/work"),
            ),
        )
        .await
        .unwrap();
    assert_eq!(result.text_content(), "recovered");
    assert!(init_calls.load(Ordering::SeqCst) >= 2);
    manager.shutdown();
}

#[tokio::test]
async fn post_sse_streams_incrementally_before_eof() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (saw_sampling_reply_tx, saw_sampling_reply_rx) = tokio::sync::oneshot::channel::<()>();

    let server_task = tokio::spawn(async move {
        let mut saw_sampling_reply_tx = Some(saw_sampling_reply_tx);
        let mut sse_stream: Option<tokio::net::TcpStream> = None;
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 4096];
            let mut header_end = None;
            loop {
                let n = stream.read(&mut tmp).await.unwrap();
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = Some(pos + 4);
                    break;
                }
            }
            let Some(header_end) = header_end else {
                continue;
            };
            let headers = String::from_utf8_lossy(&buf[..header_end]);
            if headers.starts_with("GET ") {
                stream
                    .write_all(
                        b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await
                    .unwrap();
                continue;
            }
            let content_len = headers
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.trim()
                        .eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            while buf.len() - header_end < content_len {
                let n = stream.read(&mut tmp).await.unwrap();
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
            }
            let body: Value =
                serde_json::from_slice(&buf[header_end..header_end + content_len]).unwrap();
            let method_name = body.get("method").and_then(Value::as_str).unwrap_or("");
            let id = body.get("id").cloned();
            if method_name == "initialize" {
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": "2025-06-18",
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "stream", "version": "1"}
                    }
                })
                .to_string();
                let raw = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nMcp-Session-Id: s1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp.len(),
                    resp
                );
                stream.write_all(raw.as_bytes()).await.unwrap();
            } else if method_name == "notifications/initialized" {
                stream
                    .write_all(
                        b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await
                    .unwrap();
            } else if method_name == "tools/list" {
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {"tools": [{"name": "ask", "inputSchema": {"type": "object"}}]}
                })
                .to_string();
                let raw = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp.len(),
                    resp
                );
                stream.write_all(raw.as_bytes()).await.unwrap();
            } else if method_name == "tools/call" {
                let sampling_req = json!({
                    "jsonrpc": "2.0",
                    "id": "srv-1",
                    "method": "sampling/createMessage",
                    "params": {"messages": [], "maxTokens": 16}
                });
                let chunk = format!("event: message\ndata: {sampling_req}\n\n");
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{}\r\n",
                    chunk.len(),
                    chunk
                );
                stream.write_all(head.as_bytes()).await.unwrap();
                stream.flush().await.unwrap();
                sse_stream = Some(stream);
            } else if body.get("id") == Some(&json!("srv-1")) {
                stream
                    .write_all(
                        b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await
                    .unwrap();
                if let Some(tx) = saw_sampling_reply_tx.take() {
                    let _ = tx.send(());
                }
                if let Some(mut sse) = sse_stream.take() {
                    let tool_resp = json!({
                        "jsonrpc": "2.0",
                        "id": 3,
                        "result": {"content": [{"type": "text", "text": "streamed-ok"}], "isError": false}
                    });
                    let chunk = format!("event: message\ndata: {tool_resp}\n\n");
                    let tail = format!("{:x}\r\n{}\r\n0\r\n\r\n", chunk.len(), chunk);
                    sse.write_all(tail.as_bytes()).await.unwrap();
                    sse.flush().await.unwrap();
                }
                break;
            }
        }
    });

    struct DummySampler;
    impl aox_mcp::SamplingHandler for DummySampler {
        fn sample<'a>(
            &'a self,
            _server: &'a str,
            _params: Value,
            _cancel: tokio_util::sync::CancellationToken,
        ) -> futures_util::future::BoxFuture<'a, Result<Value, String>> {
            Box::pin(async move {
                Ok(json!({
                    "role": "assistant",
                    "content": {"type": "text", "text": "sampled"},
                    "model": "test"
                }))
            })
        }
    }

    let cfg = ServerConfig::new("stream", "")
        .with_url(format!("http://{addr}/mcp"))
        .with_tool_timeout(Duration::from_secs(3))
        .with_startup_timeout(Duration::from_secs(3));
    let manager =
        tokio::task::spawn_blocking(move || McpManager::start(&[cfg], Path::new("E:/work")))
            .await
            .unwrap()
            .unwrap();
    assert!(manager.statuses()[0].connected, "{:?}", manager.statuses());
    manager.set_sampling_handler(Some(Arc::new(DummySampler)));
    let tool = manager.tools().into_iter().next().unwrap();
    let result = tool
        .execute(
            json!({}),
            aox_tools::ToolContext::new(
                aox_types::ToolCallId::new("call-sse").unwrap(),
                Path::new("E:/work"),
            ),
        )
        .await
        .unwrap();
    assert_eq!(result.text_content(), "streamed-ok");
    saw_sampling_reply_rx.await.unwrap();
    tokio::task::spawn_blocking(move || manager.shutdown())
        .await
        .unwrap();
    server_task.await.unwrap();
}
