use std::process::Stdio;
use std::time::Duration;

use aox_session::{
    Access, InboxTarget, NewSessionEvent, SessionEventData, SessionHandle, SessionStore,
};
use aox_session_jsonl::JsonlSessionStore;
use aox_types::SessionId;
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

struct Client {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    notifications: Vec<Value>,
    server_requests: Vec<Value>,
}

impl Client {
    async fn start(workspace: &TempDir, config: &std::path::Path) -> Self {
        Self::start_with_env(workspace, config, &[]).await
    }

    async fn start_with_env(
        workspace: &TempDir,
        config: &std::path::Path,
        env: &[(&str, &str)],
    ) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_aox-acp"));
        command
            .arg("--config")
            .arg(config)
            .current_dir(workspace.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for (name, value) in env {
            command.env(name, value);
        }
        let mut child = command.spawn().unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Self {
            child,
            stdin,
            stdout,
            next_id: 1,
            notifications: Vec::new(),
            server_requests: Vec::new(),
        }
    }

    async fn send(&mut self, value: Value) {
        let mut line = serde_json::to_vec(&value).unwrap();
        line.push(b'\n');
        self.stdin.write_all(&line).await.unwrap();
        self.stdin.flush().await.unwrap();
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value, Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;
        loop {
            let line = tokio::time::timeout(Duration::from_secs(15), self.readline())
                .await
                .expect("ACP response timed out");
            let value: Value = serde_json::from_str(&line).expect("ACP emitted a non-JSON line");
            if value.get("method").is_none() && value.get("id").and_then(Value::as_u64) == Some(id)
            {
                if let Some(error) = value.get("error") {
                    return Err(error.clone());
                }
                return Ok(value.get("result").cloned().unwrap_or(Value::Null));
            }
            if value.get("method").is_some() {
                self.notifications.push(value);
            }
        }
    }

    async fn call_with_permission(
        &mut self,
        method: &str,
        params: Value,
        answer: Value,
    ) -> Result<Value, Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;
        loop {
            let line = tokio::time::timeout(Duration::from_secs(15), self.readline())
                .await
                .expect("ACP response timed out");
            let value: Value = serde_json::from_str(&line).expect("ACP emitted a non-JSON line");
            if value.get("method").is_some() {
                if value.get("method").and_then(Value::as_str) == Some("session/request_permission")
                {
                    self.server_requests.push(value.clone());
                    let request_id = value.get("id").cloned().unwrap_or(Value::Null);
                    self.send(
                        json!({"jsonrpc": "2.0", "id": request_id, "result": answer.clone()}),
                    )
                    .await;
                } else {
                    self.notifications.push(value);
                }
                continue;
            }
            if value.get("id").and_then(Value::as_u64) == Some(id) {
                if let Some(error) = value.get("error") {
                    return Err(error.clone());
                }
                return Ok(value.get("result").cloned().unwrap_or(Value::Null));
            }
        }
    }

    async fn readline(&mut self) -> String {
        let mut line = String::new();
        let read = self.stdout.read_line(&mut line).await.unwrap();
        assert!(read > 0, "ACP server closed stdout");
        line.trim_end().to_string()
    }

    async fn wait(mut self) {
        drop(self.stdin);
        let status = tokio::time::timeout(Duration::from_secs(10), self.child.wait())
            .await
            .expect("ACP server did not exit")
            .unwrap();
        assert!(status.success(), "ACP server exited with {status}");
    }
}

fn config(workspace: &TempDir) -> std::path::PathBuf {
    let root = workspace.path().join("sessions");
    let config = workspace.path().join("aox.toml");
    std::fs::write(
        &config,
        format!(
            "[provider]\nname = \"mock\"\nmodel = \"mock-1\"\n\n[session]\nroot = \"{}\"\n",
            root.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();
    config
}

#[tokio::test]
async fn acp_outside_working_directory_requires_trust() {
    let workspace = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let config = config(&workspace);
    let home_text = home.path().to_string_lossy().to_string();
    let mut client = Client::start_with_env(&workspace, &config, &[("HOME", &home_text)]).await;
    client.call("initialize", json!({})).await.unwrap();
    let new = client
        .call(
            "session/new",
            json!({"cwd": workspace.path(), "mcpServers": []}),
        )
        .await
        .unwrap();
    let session = new["sessionId"].as_str().unwrap().to_string();
    let error = client
        .call(
            "session/set_working_directory",
            json!({"sessionId": session, "cwd": outside.path()}),
        )
        .await
        .expect_err("untrusted outside directory");
    assert_eq!(
        error["data"]["code"].as_str(),
        Some("WORKING_DIRECTORY_UNTRUSTED")
    );
    let changed = client
        .call(
            "session/set_working_directory",
            json!({"sessionId": session, "cwd": outside.path(), "trust": true}),
        )
        .await
        .unwrap();
    assert_eq!(
        changed["cwd"].as_str().unwrap(),
        outside.path().canonicalize().unwrap().to_string_lossy()
    );
    client.wait().await;
}

#[tokio::test]
async fn acp_runs_a_prompt_and_lists_and_resumes_sessions() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let config = config(&workspace);
    let home_text = home.path().to_string_lossy().to_string();
    let mut client = Client::start_with_env(
        &workspace,
        &config,
        &[("HOME", &home_text), ("USERPROFILE", &home_text)],
    )
    .await;

    let initialize = client.call("initialize", json!({})).await.unwrap();
    assert_eq!(initialize["protocolVersion"], 1);
    assert_eq!(initialize["agentCapabilities"]["loadSession"], true);
    assert_eq!(
        initialize["agentCapabilities"]["mcpCapabilities"]["http"],
        true
    );
    assert_eq!(
        initialize["agentCapabilities"]["promptCapabilities"]["image"],
        true
    );
    assert_eq!(
        initialize["agentCapabilities"]["promptCapabilities"]["embeddedContext"],
        true
    );

    let new = client
        .call(
            "session/new",
            json!({"cwd": workspace.path(), "mcpServers": []}),
        )
        .await
        .unwrap();
    let session = new["sessionId"].as_str().unwrap().to_string();
    assert!(!session.is_empty());
    assert_eq!(new["modes"]["currentModeId"], "auto");
    let mode = client
        .call(
            "session/set_mode",
            json!({"sessionId": session, "modeId": "plan"}),
        )
        .await
        .unwrap();
    assert_eq!(mode["modeId"], "plan");

    let prompt = client
        .call(
            "session/prompt",
            json!({
                "sessionId": session,
                "prompt": [{"type": "text", "text": "hello ACP"}]
            }),
        )
        .await
        .unwrap();
    assert_eq!(prompt["stopReason"], "end_turn");
    assert!(client.notifications.iter().any(|value| {
        value.get("params").is_some_and(|params| {
            params.get("update").is_some_and(|update| {
                update.get("sessionUpdate").and_then(Value::as_str) == Some("agent_message_chunk")
                    && update
                        .get("content")
                        .and_then(|content| content.get("text"))
                        .and_then(Value::as_str)
                        .is_some_and(|text| text.contains("Mock reply: hello ACP"))
            })
        })
    }));

    let list = client
        .call("session/list", json!({"cwd": workspace.path()}))
        .await
        .unwrap();
    assert!(list["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|summary| summary["sessionId"] == session));

    client
        .call("session/close", json!({"sessionId": session}))
        .await
        .unwrap();

    let resumed = client
        .call(
            "session/resume",
            json!({"sessionId": session, "cwd": workspace.path(), "mcpServers": []}),
        )
        .await
        .unwrap();
    assert_eq!(resumed["sessionId"], session);

    let prompt = client
        .call(
            "session/prompt",
            json!({
                "sessionId": session,
                "prompt": [{"type": "text", "text": "second turn"}]
            }),
        )
        .await
        .unwrap();
    assert_eq!(prompt["stopReason"], "end_turn");

    client
        .call("session/close", json!({"sessionId": session}))
        .await
        .unwrap();
    client.wait().await;
}

#[tokio::test]
async fn acp_rejects_a_resume_from_another_workspace() {
    let workspace = TempDir::new().unwrap();
    let config = config(&workspace);
    let other = TempDir::new().unwrap();
    let mut client = Client::start(&workspace, &config).await;

    client.call("initialize", json!({})).await.unwrap();
    let new = client
        .call(
            "session/new",
            json!({"cwd": workspace.path(), "mcpServers": []}),
        )
        .await
        .unwrap();
    let session = new["sessionId"].as_str().unwrap().to_string();
    client
        .call("session/close", json!({"sessionId": session}))
        .await
        .unwrap();

    let error = client
        .call(
            "session/resume",
            json!({"sessionId": session, "cwd": other.path(), "mcpServers": []}),
        )
        .await
        .unwrap_err();
    assert_eq!(error["code"], -32602);
    assert_eq!(error["data"]["code"], "INVALID_INPUT");
    assert_eq!(error["data"]["messageKey"], "error-invalid-input");
    assert!(error["message"]
        .as_str()
        .is_some_and(|message| message.contains("different workspace")));

    let resumed = client
        .call(
            "session/resume",
            json!({"sessionId": session, "cwd": workspace.path(), "mcpServers": []}),
        )
        .await
        .unwrap();
    assert_eq!(resumed["sessionId"], session);
    client
        .call("session/close", json!({"sessionId": session}))
        .await
        .unwrap();
    client.wait().await;
}

#[tokio::test]
async fn acp_grants_additional_directories_and_keeps_them_across_resume() {
    let workspace = TempDir::new().unwrap();
    let config = config(&workspace);
    let extra = workspace.path().join("extra");
    std::fs::create_dir_all(&extra).unwrap();
    let extra = extra.canonicalize().unwrap();
    let mut client = Client::start(&workspace, &config).await;
    client.call("initialize", json!({})).await.unwrap();

    let new = client
        .call(
            "session/new",
            json!({
                "cwd": workspace.path(),
                "mcpServers": [],
                "additionalDirectories": [extra.to_string_lossy()]
            }),
        )
        .await
        .unwrap();
    let session = new["sessionId"].as_str().unwrap().to_string();
    let id = session.parse::<SessionId>().unwrap();
    client
        .call("session/close", json!({"sessionId": session}))
        .await
        .unwrap();

    let store = JsonlSessionStore::new(workspace.path().join("sessions"));
    let recorded = |store: &JsonlSessionStore| {
        store
            .open(id, Access::Read)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter_map(|event| match event.data {
                SessionEventData::AdditionalDirectoriesChanged { roots } => Some(roots),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        recorded(&store),
        vec![vec![extra.to_string_lossy().to_string()]]
    );

    let resumed = client
        .call(
            "session/resume",
            json!({"sessionId": session, "cwd": workspace.path(), "mcpServers": []}),
        )
        .await
        .unwrap();
    assert_eq!(resumed["sessionId"], session);
    client
        .call("session/close", json!({"sessionId": session}))
        .await
        .unwrap();
    // Resume restores the recorded roots and does not append a duplicate.
    assert_eq!(
        recorded(&store),
        vec![vec![extra.to_string_lossy().to_string()]]
    );
    client.wait().await;
}

#[tokio::test]
async fn acp_rejects_invalid_additional_directories() {
    let workspace = TempDir::new().unwrap();
    let config = config(&workspace);
    let mut client = Client::start(&workspace, &config).await;
    client.call("initialize", json!({})).await.unwrap();

    let error = client
        .call(
            "session/new",
            json!({
                "cwd": workspace.path(),
                "mcpServers": [],
                "additionalDirectories": [workspace.path().join("missing")]
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(error["data"]["code"], "WORKING_DIRECTORY_NOT_FOUND");

    let error = client
        .call(
            "session/new",
            json!({
                "cwd": workspace.path(),
                "mcpServers": [],
                "additionalDirectories": ["relative"]
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(error["data"]["code"], "INVALID_INPUT");
    assert!(error["message"]
        .as_str()
        .is_some_and(|message| message.contains("not absolute")));
    client.wait().await;
}

#[tokio::test]
async fn acp_rejects_unknown_sessions_and_unsupported_prompts() {
    let workspace = TempDir::new().unwrap();
    let config = config(&workspace);
    let mut client = Client::start(&workspace, &config).await;

    let error = client
        .call(
            "session/prompt",
            json!({"sessionId": "not-a-session", "prompt": []}),
        )
        .await
        .unwrap_err();
    assert_eq!(error["code"], -32602);

    let error = client
        .call(
            "session/new",
            json!({
                "cwd": workspace.path(),
                "mcpServers": [{"name": "relative", "command": "server.exe"}]
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(error["code"], -32602);
    assert_eq!(error["data"]["code"], "INVALID_INPUT");
    assert_eq!(error["data"]["messageKey"], "error-invalid-input");

    let new = client
        .call("session/new", json!({"cwd": workspace.path()}))
        .await
        .unwrap();
    let session = new["sessionId"].as_str().unwrap().to_string();
    let error = client
        .call(
            "session/prompt",
            json!({"sessionId": session, "prompt": [{"type": "image", "data": "", "mimeType": "image/png"}]}),
        )
        .await
        .unwrap_err();
    assert_eq!(error["code"], -32602);
    client
        .call("session/close", json!({"sessionId": session}))
        .await
        .unwrap();
    client.wait().await;
}

#[tokio::test]
async fn acp_prompt_at_a_recovered_turn_limit_returns_an_error() {
    let workspace = TempDir::new().unwrap();
    let config = config(&workspace);
    let root = workspace.path().join("sessions");
    let session;
    {
        let mut client = Client::start(&workspace, &config).await;
        client.call("initialize", json!({})).await.unwrap();
        let new = client
            .call(
                "session/new",
                json!({"cwd": workspace.path(), "mcpServers": []}),
            )
            .await
            .unwrap();
        session = new["sessionId"].as_str().unwrap().to_string();
        client
            .call(
                "session/prompt",
                json!({
                    "sessionId": session,
                    "prompt": [{"type": "text", "text": "seed"}]
                }),
            )
            .await
            .unwrap();
        client
            .call("session/close", json!({"sessionId": session}))
            .await
            .unwrap();
        client.wait().await;
    }

    {
        let store = JsonlSessionStore::new(&root);
        let mut handle = store
            .open(session.parse::<SessionId>().unwrap(), Access::Write)
            .unwrap();
        handle
            .append(&[NewSessionEvent::new(SessionEventData::InboxSpliced {
                target: InboxTarget::NextTurn,
                start: 0,
                removed: 0,
                inserted: vec![aox_api::Message::user("one"), aox_api::Message::user("two")],
                outcome: None,
            })])
            .unwrap();
        handle.flush().unwrap();
    }

    let limited = workspace.path().join("limited.toml");
    std::fs::write(
        &limited,
        format!(
            "[provider]\nname = \"mock\"\nmodel = \"mock-1\"\n\n[session]\nroot = \"{}\"\n\n[agent]\nmax_turns = 1\n",
            root.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();

    let mut client = Client::start(&workspace, &limited).await;
    client.call("initialize", json!({})).await.unwrap();
    client
        .call(
            "session/resume",
            json!({"sessionId": session, "cwd": workspace.path(), "mcpServers": []}),
        )
        .await
        .unwrap();
    let error = client
        .call(
            "session/prompt",
            json!({
                "sessionId": session,
                "prompt": [{"type": "text", "text": "blocked"}]
            }),
        )
        .await
        .unwrap_err();
    assert!(
        error["message"]
            .as_str()
            .is_some_and(|message| message.contains("TURN_LIMIT")),
        "{error}"
    );
    assert_eq!(error["data"]["code"], "TURN_LIMIT");
    assert_eq!(error["data"]["messageKey"], "error-turn-limit");
    client
        .call("session/close", json!({"sessionId": session}))
        .await
        .unwrap();
    client.wait().await;
}

#[tokio::test]
async fn acp_set_mode_changes_the_next_tool_decision() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    let tool_body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-1\",\"function\":{\"name\":\"write_file\",\"arguments\":\"{\\\"file_path\\\":\\\"note.txt\\\",\\\"content\\\":\\\"ok\\\"}\"}}]},\"finish_reason\":null}]}

",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}

",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5}}

",
        "data: [DONE]

",
    );
    let final_body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}

",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":20,\"completion_tokens\":2}}

",
        "data: [DONE]

",
    );
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(tool_body),
        )
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(final_body),
        )
        .mount(&server)
        .await;

    let workspace = TempDir::new().unwrap();
    let root = workspace.path().join("sessions");
    let config = workspace.path().join("aox.toml");
    std::fs::write(
        &config,
        format!(
            "[provider]
name = \"openai-compatible\"
model = \"mock-1\"
base_url = \"{}/v1\"
api_key_env = \"AOX_ACP_TEST_KEY\"

[session]
root = \"{}\"
",
            server.uri(),
            root.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();

    let mut client =
        Client::start_with_env(&workspace, &config, &[("AOX_ACP_TEST_KEY", "test")]).await;
    client.call("initialize", json!({})).await.unwrap();
    let new = client
        .call(
            "session/new",
            json!({"cwd": workspace.path(), "mcpServers": []}),
        )
        .await
        .unwrap();
    let session = new["sessionId"].as_str().unwrap().to_string();
    let mode = client
        .call(
            "session/set_mode",
            json!({"sessionId": session, "modeId": "plan"}),
        )
        .await
        .unwrap();
    assert_eq!(mode["modeId"], "plan");

    let prompt = client
        .call(
            "session/prompt",
            json!({
                "sessionId": session,
                "prompt": [{"type": "text", "text": "write a note"}]
            }),
        )
        .await
        .unwrap();
    assert_eq!(prompt["stopReason"], "end_turn");
    assert!(
        !workspace.path().join("note.txt").exists(),
        "plan mode must block the write"
    );
    client
        .call("session/close", json!({"sessionId": session}))
        .await
        .unwrap();
    client.wait().await;
}

#[tokio::test]
async fn acp_permission_round_trip_executes_the_tool() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    let tool_body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-1\",\"function\":{\"name\":\"write_file\",\"arguments\":\"{\\\"file_path\\\":\\\"note.txt\\\",\\\"content\\\":\\\"ok\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5}}\n\n",
        "data: [DONE]\n\n",
    );
    let final_body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":20,\"completion_tokens\":2}}\n\n",
        "data: [DONE]\n\n",
    );
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(tool_body),
        )
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(final_body),
        )
        .mount(&server)
        .await;

    let workspace = TempDir::new().unwrap();
    let root = workspace.path().join("sessions");
    let config = workspace.path().join("aox.toml");
    std::fs::write(
        &config,
        format!(
            "[provider]\nname = \"openai-compatible\"\nmodel = \"mock-1\"\nbase_url = \"{}/v1\"\napi_key_env = \"AOX_ACP_TEST_KEY\"\n\n[session]\nroot = \"{}\"\n\n[permissions]\nmode = \"default\"\n",
            server.uri(),
            root.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();

    let mut client =
        Client::start_with_env(&workspace, &config, &[("AOX_ACP_TEST_KEY", "test")]).await;
    client.call("initialize", json!({})).await.unwrap();
    let new = client
        .call(
            "session/new",
            json!({"cwd": workspace.path(), "mcpServers": []}),
        )
        .await
        .unwrap();
    let session = new["sessionId"].as_str().unwrap().to_string();

    let prompt = client
        .call_with_permission(
            "session/prompt",
            json!({
                "sessionId": session,
                "prompt": [{"type": "text", "text": "write a note"}]
            }),
            json!({"outcome": {"outcome": "selected", "optionId": "allow_once"}}),
        )
        .await
        .unwrap();
    assert_eq!(prompt["stopReason"], "end_turn");

    let permission = client
        .server_requests
        .iter()
        .find(|request| request["method"] == "session/request_permission")
        .expect("permission request");
    assert!(permission["params"]["options"]
        .as_array()
        .unwrap()
        .iter()
        .any(|option| option["optionId"] == "allow_once"));
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("note.txt")).unwrap(),
        "ok"
    );
    assert!(client.notifications.iter().any(|value| {
        value["params"]["update"]["sessionUpdate"] == "tool_call"
            && value["params"]["update"]["title"] == "write_file"
    }));

    client
        .call("session/close", json!({"sessionId": session}))
        .await
        .unwrap();
    client.wait().await;
}

#[tokio::test]
async fn acp_paginates_session_list_and_loads_a_session() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let config = config(&workspace);
    let home_text = home.path().to_string_lossy().to_string();
    let mut client = Client::start_with_env(
        &workspace,
        &config,
        &[("HOME", &home_text), ("USERPROFILE", &home_text)],
    )
    .await;
    client.call("initialize", json!({})).await.unwrap();

    let mut sessions = Vec::new();
    for _ in 0..2 {
        let new = client
            .call(
                "session/new",
                json!({"cwd": workspace.path(), "mcpServers": []}),
            )
            .await
            .unwrap();
        sessions.push(new["sessionId"].as_str().unwrap().to_string());
    }

    let first = client
        .call("session/list", json!({"cwd": workspace.path(), "limit": 1}))
        .await
        .unwrap();
    assert_eq!(first["sessions"].as_array().unwrap().len(), 1);
    let cursor = first["nextCursor"]
        .as_str()
        .expect("a second page")
        .to_string();
    let second = client
        .call(
            "session/list",
            json!({"cwd": workspace.path(), "limit": 1, "cursor": cursor}),
        )
        .await
        .unwrap();
    assert_eq!(second["sessions"].as_array().unwrap().len(), 1);
    assert_ne!(
        first["sessions"][0]["sessionId"],
        second["sessions"][0]["sessionId"]
    );
    let error = client
        .call(
            "session/list",
            json!({"cwd": workspace.path(), "cursor": "not-a-cursor!"}),
        )
        .await
        .expect_err("a malformed cursor");
    assert!(error["message"].as_str().unwrap().contains("cursor"));

    for session in &sessions {
        client
            .call("session/close", json!({"sessionId": session}))
            .await
            .unwrap();
    }
    let loaded = client
        .call(
            "session/load",
            json!({"sessionId": sessions[0], "cwd": workspace.path(), "mcpServers": []}),
        )
        .await
        .unwrap();
    assert_eq!(loaded["sessionId"], sessions[0]);
    let prompt = client
        .call(
            "session/prompt",
            json!({
                "sessionId": sessions[0],
                "prompt": [{"type": "text", "text": "loaded"}]
            }),
        )
        .await
        .unwrap();
    assert_eq!(prompt["stopReason"], "end_turn");
    client.wait().await;
}

struct McpResponder;

impl wiremock::Respond for McpResponder {
    fn respond(&self, request: &wiremock::Request) -> ResponseTemplate {
        let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
        let id = body.get("id").cloned().unwrap_or(Value::Null);
        match body.get("method").and_then(Value::as_str) {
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
                "result": {"tools": []}
            })),
            Some("notifications/initialized") => ResponseTemplate::new(202),
            _ => ResponseTemplate::new(404),
        }
    }
}

#[tokio::test]
async fn acp_mounts_a_client_http_mcp_server() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .respond_with(McpResponder)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/mcp"))
        .respond_with(ResponseTemplate::new(405))
        .mount(&server)
        .await;

    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let config = config(&workspace);
    let home_text = home.path().to_string_lossy().to_string();
    let mut client = Client::start_with_env(
        &workspace,
        &config,
        &[("HOME", &home_text), ("USERPROFILE", &home_text)],
    )
    .await;
    client.call("initialize", json!({})).await.unwrap();
    let new = client
        .call(
            "session/new",
            json!({
                "cwd": workspace.path(),
                "mcpServers": [{
                    "name": "remote",
                    "type": "http",
                    "url": format!("{}/mcp", server.uri())
                }]
            }),
        )
        .await
        .unwrap();
    assert!(!new["sessionId"].as_str().unwrap().is_empty());
    let requests = server.received_requests().await.unwrap();
    assert!(requests.iter().any(|request| {
        serde_json::from_slice::<Value>(&request.body)
            .ok()
            .and_then(|body| body.get("method").cloned())
            == Some(json!("initialize"))
    }));
    client.wait().await;
}

#[tokio::test]
async fn acp_config_options_switch_model_and_effort() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let config = config(&workspace);
    let home_text = home.path().to_string_lossy().to_string();
    let mut client = Client::start_with_env(
        &workspace,
        &config,
        &[("HOME", &home_text), ("USERPROFILE", &home_text)],
    )
    .await;
    client.call("initialize", json!({})).await.unwrap();
    let new = client
        .call(
            "session/new",
            json!({"cwd": workspace.path(), "mcpServers": []}),
        )
        .await
        .unwrap();
    let session = new["sessionId"].as_str().unwrap().to_string();
    let options = new["configOptions"].as_array().unwrap();
    let model = options
        .iter()
        .find(|option| option["id"] == "model")
        .unwrap();
    assert_eq!(model["currentValue"], "legacy-mock/mock-1");
    assert!(model["options"]
        .as_array()
        .unwrap()
        .iter()
        .any(|value| value["value"] == "legacy-mock/mock-1"));
    assert!(options
        .iter()
        .any(|option| option["id"] == "reasoning_effort"));

    let selected = client
        .call(
            "session/set_config_option",
            json!({
                "sessionId": session,
                "configId": "model",
                "value": "legacy-mock/mock-1"
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        selected["selection"]["selected"]["provider_id"],
        "legacy-mock"
    );

    let effort = client
        .call(
            "session/set_config_option",
            json!({
                "sessionId": session,
                "configId": "reasoning_effort",
                "value": "low"
            }),
        )
        .await
        .unwrap();
    assert_eq!(effort["configId"], "reasoning_effort");

    let mode = client
        .call(
            "session/set_config_option",
            json!({"sessionId": session, "modeId": "plan"}),
        )
        .await
        .unwrap();
    assert_eq!(mode["modeId"], "plan");
}
