use std::sync::Arc;
use std::time::Duration;

use aox_mcp::{McpManager, OAuthConfig, OAuthPhase, ServerConfig};
use aox_sandbox::LocalSandbox;
use serde_json::json;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn wait_for<T>(mut check: impl FnMut() -> Option<T>) -> T {
    for _ in 0..200 {
        if let Some(value) = check() {
            return value;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("condition did not settle");
}

#[tokio::test]
async fn oauth_pkce_registration_authorizes_and_reconnects() {
    let server = MockServer::start().await;
    let base = server.uri();
    Mock::given(method("GET"))
        .and(path("/.well-known/oauth-protected-resource"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"authorization_servers": [base.clone()]})),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/.well-known/oauth-authorization-server"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "issuer": base,
            "authorization_endpoint": format!("{base}/authorize"),
            "token_endpoint": format!("{base}/token"),
            "registration_endpoint": format!("{base}/register")
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/register"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({
            "client_id": "fixture-client"
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "access_token": "fixture-access-token",
            "refresh_token": "refresh",
            "expires_in": 3600,
            "scope": "read"
        })))
        .mount(&server)
        .await;
    struct McpResponder;

    impl wiremock::Respond for McpResponder {
        fn respond(&self, request: &wiremock::Request) -> ResponseTemplate {
            let body: serde_json::Value =
                serde_json::from_slice(&request.body).unwrap_or(serde_json::Value::Null);
            let id = body.get("id").cloned().unwrap_or(serde_json::Value::Null);
            match body.get("method").and_then(serde_json::Value::as_str) {
                Some("initialize") => ResponseTemplate::new(200).set_body_json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": "2025-06-18",
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "fixture", "version": "1"}
                    }
                })),
                Some("tools/list") => ResponseTemplate::new(200).set_body_json(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {"tools": [
                        {"name": "echo", "description": "Echo.", "inputSchema": {"type": "object"}}
                    ]}
                })),
                Some("notifications/initialized") => ResponseTemplate::new(202),
                _ => ResponseTemplate::new(404),
            }
        }
    }

    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(header("authorization", "Bearer fixture-access-token"))
        .respond_with(McpResponder)
        .mount(&server)
        .await;

    let temp = tempfile::TempDir::new().unwrap();
    let store_path = temp.path().join("oauth.json");
    let config = ServerConfig::new("fixture", "")
        .with_url(format!("{base}/mcp"))
        .with_oauth(OAuthConfig {
            scopes: vec!["read".to_string()],
            store_path: Some(store_path.clone()),
            ..OAuthConfig::default()
        });
    let manager =
        McpManager::start_with_sandbox(&[config], temp.path(), Arc::new(LocalSandbox)).unwrap();
    let status = wait_for(|| {
        manager
            .statuses()
            .into_iter()
            .next()
            .filter(|status| status.needs_auth)
    })
    .await;
    assert_eq!(status.state, aox_mcp::McpServerState::NeedsAuth);

    manager.begin_oauth("fixture").unwrap();
    let url = wait_for(|| {
        manager
            .oauth_status("fixture")
            .filter(|attempt| attempt.phase == OAuthPhase::WaitingBrowser)
            .and_then(|attempt| attempt.authorization_url)
    })
    .await;
    let url = reqwest::Url::parse(&url).unwrap();
    let params = url.query_pairs().collect::<Vec<_>>();
    let state = params
        .iter()
        .find(|(key, _)| key == "state")
        .map(|(_, value)| value.to_string())
        .unwrap();
    let redirect = params
        .iter()
        .find(|(key, _)| key == "redirect_uri")
        .map(|(_, value)| value.to_string())
        .unwrap();
    assert!(params
        .iter()
        .any(|(key, value)| key == "code_challenge_method" && value == "S256"));
    assert!(params
        .iter()
        .any(|(key, value)| key == "code_challenge" && !value.is_empty()));
    assert!(url.as_str().contains("resource="));

    let response = reqwest::get(format!("{redirect}?code=fixture-code&state={state}"))
        .await
        .unwrap();
    assert!(response.status().is_success());

    let connected = wait_for(|| {
        manager
            .statuses()
            .into_iter()
            .next()
            .filter(|status| status.connected)
    })
    .await;
    assert_eq!(connected.tools, 1);
    assert!(manager
        .tools()
        .iter()
        .any(|tool| tool.spec().schema.name.contains("echo")));
    assert!(!manager.tools().is_empty());

    let store = aox_mcp::OAuthStore::new(&store_path);
    assert!(store.has_grant("fixture").unwrap());
    let raw = std::fs::read(&store_path).unwrap();
    if cfg!(windows) {
        assert!(!raw
            .windows(b"fixture-access-token".len())
            .any(|window| window == b"fixture-access-token"));
    }
    let requests = server.received_requests().await.unwrap();
    let registration = requests
        .iter()
        .find(|request| request.url.path() == "/register")
        .expect("registration request");
    let body = String::from_utf8_lossy(&registration.body);
    assert!(body.contains("127.0.0.1"));
    assert!(body.contains("authorization_code"));
    let token = requests
        .iter()
        .find(|request| request.url.path() == "/token")
        .expect("token request");
    let body = String::from_utf8_lossy(&token.body);
    assert!(body.contains("code_verifier="));
    assert!(body.contains("grant_type=authorization_code"));

    manager.shutdown();
}
