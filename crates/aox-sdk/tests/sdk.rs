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
        Self::start_in_dir_with_env(workspace.path(), config, env).await
    }

    async fn start_in_dir_with_env(
        process_dir: &std::path::Path,
        config: &std::path::Path,
        env: &[(&str, &str)],
    ) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_aox-sdk"));
        command
            .arg("--config")
            .arg(config)
            .current_dir(process_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if !env.iter().any(|(name, _)| *name == "HOME") {
            command.env("HOME", process_dir);
        }
        if !env.iter().any(|(name, _)| *name == "USERPROFILE") {
            let fallback = env
                .iter()
                .find(|(name, _)| *name == "HOME")
                .map(|(_, value)| std::path::Path::new(*value))
                .unwrap_or(process_dir);
            command.env("USERPROFILE", fallback);
        }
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
                .expect("SDK response timed out");
            let value: Value = serde_json::from_str(&line).expect("SDK emitted a non-JSON line");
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

    async fn call_with_approval(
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
                .expect("SDK response timed out");
            let value: Value = serde_json::from_str(&line).expect("SDK emitted a non-JSON line");
            if value.get("method").is_some() {
                if value.get("method").and_then(Value::as_str) == Some("approval/request") {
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

    async fn call_with_hook(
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
                .expect("SDK response timed out");
            let value: Value = serde_json::from_str(&line).expect("SDK emitted a non-JSON line");
            if value.get("method").is_some() {
                if value.get("method").and_then(Value::as_str) == Some("hook/prompt") {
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
        assert!(read > 0, "SDK server closed stdout");
        line.trim_end().to_string()
    }

    async fn shutdown(mut self) {
        self.call("shutdown", json!({})).await.unwrap();
        let status = tokio::time::timeout(Duration::from_secs(10), self.child.wait())
            .await
            .expect("SDK server did not exit")
            .unwrap();
        assert!(status.success(), "SDK server exited with {status}");
    }
}

fn config(workspace: &TempDir) -> std::path::PathBuf {
    config_with_root(workspace, &workspace.path().join("sessions"))
}

fn config_with_root(workspace: &TempDir, root: &std::path::Path) -> std::path::PathBuf {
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

fn session_id() -> String {
    "018f4e2a-7b3c-7abc-8def-0123456789ab".to_string()
}

async fn initialize(client: &mut Client, workspace: &TempDir) {
    let result = client
        .call(
            "initialize",
            json!({
                "cwd": workspace.path(),
                "provider": "mock",
                "model": "mock-1",
                "approvalRequests": false
            }),
        )
        .await
        .unwrap();
    assert_eq!(result["serverInfo"]["name"], "aox-sdk-runtime");
}

#[tokio::test]
async fn sdk_query_returns_the_final_assistant_text() {
    let workspace = TempDir::new().unwrap();
    let config = config(&workspace);
    let mut client = Client::start(&workspace, &config).await;
    initialize(&mut client, &workspace).await;

    let result = client
        .call(
            "session/query",
            json!({
                "sessionId": session_id(),
                "contentBlocks": [{"type": "text", "text": "query me"}]
            }),
        )
        .await
        .unwrap();
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("Mock reply: query me"));
}

#[tokio::test]
async fn sdk_runs_prompts_waits_and_reports_events() {
    let workspace = TempDir::new().unwrap();
    let config = config(&workspace);
    let mut client = Client::start(&workspace, &config).await;
    initialize(&mut client, &workspace).await;

    let id = session_id();
    let prompt = client
        .call(
            "session/prompt",
            json!({
                "sessionId": id,
                "contentBlocks": [{"type": "text", "text": "hello SDK"}]
            }),
        )
        .await
        .unwrap();
    let receipt = prompt["messageId"].as_str().unwrap().to_string();
    assert!(!receipt.is_empty());

    let waited = client
        .call("session/wait", json!({"sessionId": id}))
        .await
        .unwrap();
    assert_eq!(waited, json!({}));

    let user_messages = client
        .notifications
        .iter()
        .filter_map(|value| {
            let event = value.get("params")?.get("event")?;
            let data = event.get("data")?;
            (data.get("type").and_then(Value::as_str) == Some("user_message"))
                .then(|| data.pointer("/data/message/id").and_then(Value::as_str))
                .flatten()
        })
        .collect::<Vec<_>>();
    assert!(user_messages.contains(&receipt.as_str()));

    let events = client
        .notifications
        .iter()
        .filter(|value| value.get("method").and_then(Value::as_str) == Some("session.event"))
        .collect::<Vec<_>>();
    assert!(events.iter().any(|value| serde_json::to_string(value)
        .unwrap()
        .contains("Mock reply: hello SDK")));
    assert!(client.notifications.iter().any(|value| {
        value.get("method").and_then(Value::as_str) == Some("session.status")
            && value.pointer("/params/status").and_then(Value::as_str) == Some("running")
    }));
    assert!(client.notifications.iter().any(|value| {
        value.get("method").and_then(Value::as_str) == Some("session.status")
            && value.pointer("/params/status").and_then(Value::as_str) == Some("idle")
    }));

    let cwd = client
        .call("session/working-directory/get", json!({"sessionId": id}))
        .await
        .unwrap();
    assert_eq!(
        std::path::PathBuf::from(cwd["cwd"].as_str().unwrap()),
        workspace.path().canonicalize().unwrap()
    );

    client.shutdown().await;
}

#[tokio::test]
async fn sdk_resumes_a_persisted_session() {
    let workspace = TempDir::new().unwrap();
    let config = config(&workspace);
    let id = "arbitrary-sdk-session-name".to_string();
    {
        let mut client = Client::start(&workspace, &config).await;
        initialize(&mut client, &workspace).await;
        client
            .call(
                "session/prompt",
                json!({
                    "sessionId": id,
                    "contentBlocks": [{"type": "text", "text": "first"}]
                }),
            )
            .await
            .unwrap();
        client
            .call("session/wait", json!({"sessionId": id}))
            .await
            .unwrap();
        client.shutdown().await;
    }

    let mut client = Client::start(&workspace, &config).await;
    initialize(&mut client, &workspace).await;
    client
        .call("session/resume", json!({"sessionId": id}))
        .await
        .unwrap();
    assert!(!client
        .notifications
        .iter()
        .any(|value| value.get("method").and_then(Value::as_str) == Some("session.event")));
    let prompt = client
        .call(
            "session/prompt",
            json!({
                "sessionId": id,
                "contentBlocks": [{"type": "text", "text": "second"}]
            }),
        )
        .await
        .unwrap();
    assert!(prompt["messageId"].as_str().is_some());
    client
        .call("session/wait", json!({"sessionId": id}))
        .await
        .unwrap();
    assert!(client
        .notifications
        .iter()
        .any(|value| serde_json::to_string(value)
            .unwrap()
            .contains("Mock reply: second")));
    client.shutdown().await;
}

#[tokio::test]
async fn sdk_rejects_unknown_sessions_and_unsupported_methods() {
    let workspace = TempDir::new().unwrap();
    let config = config(&workspace);
    let mut client = Client::start(&workspace, &config).await;
    initialize(&mut client, &workspace).await;

    let error = client
        .call("session/wait", json!({"sessionId": "missing"}))
        .await
        .unwrap_err();
    assert_eq!(error["code"], -32602);
    assert_eq!(error["data"]["code"], "SESSION_NOT_FOUND");
    assert_eq!(error["data"]["messageKey"], "error-session-not-found");

    let error = client
        .call(
            "session/prompt",
            json!({"sessionId": "missing", "contentBlocks": []}),
        )
        .await
        .unwrap_err();
    assert_eq!(error["code"], -32602);

    let error = client
        .call(
            "session/query",
            json!({"sessionId": "missing", "contentBlocks": []}),
        )
        .await
        .unwrap_err();
    assert_eq!(error["code"], -32602);

    let changed = client
        .call(
            "session/working-directory/set",
            json!({"sessionId": "missing", "path": "."}),
        )
        .await
        .unwrap();
    assert!(changed["cwd"].as_str().is_some_and(|cwd| !cwd.is_empty()));

    let error = client
        .call(
            "initialize",
            json!({
                "cwd": workspace.path(),
                "provider": "mock",
                "model": "mock-1"
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(error["code"], -32602);

    let id = session_id();
    let error = client
        .call(
            "session/prompt",
            json!({
                "sessionId": id,
                "contentBlocks": [{"type": "image", "data": "AA==", "mimeType": "image/png"}]
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(error["code"], -32602);

    client.shutdown().await;
}

#[tokio::test]
async fn sdk_refuses_to_resume_a_session_from_another_workspace() {
    let first = TempDir::new().unwrap();
    let second = TempDir::new().unwrap();
    let shared_root = first.path().join("shared-sessions");
    let config = config_with_root(&first, &shared_root);
    let id = session_id();
    {
        let mut client = Client::start(&first, &config).await;
        initialize(&mut client, &first).await;
        client
            .call(
                "session/prompt",
                json!({
                    "sessionId": id,
                    "contentBlocks": [{"type": "text", "text": "first"}]
                }),
            )
            .await
            .unwrap();
        client
            .call("session/wait", json!({"sessionId": id}))
            .await
            .unwrap();
        client.shutdown().await;
    }

    let second_config = config_with_root(&second, &shared_root);
    let mut client = Client::start(&second, &second_config).await;
    initialize(&mut client, &second).await;
    let error = client
        .call("session/resume", json!({"sessionId": id}))
        .await
        .unwrap_err();
    assert_eq!(error["code"], -32602);
    client.shutdown().await;
}

#[tokio::test]
async fn sdk_wait_fails_at_a_recovered_turn_limit() {
    let workspace = TempDir::new().unwrap();
    let config = config(&workspace);
    let id = session_id();
    {
        let mut client = Client::start(&workspace, &config).await;
        initialize(&mut client, &workspace).await;
        client
            .call(
                "session/prompt",
                json!({
                    "sessionId": id,
                    "contentBlocks": [{"type": "text", "text": "seed"}]
                }),
            )
            .await
            .unwrap();
        client
            .call("session/wait", json!({"sessionId": id}))
            .await
            .unwrap();
        client.shutdown().await;
    }

    let root = workspace.path().join("sessions");
    {
        let store = JsonlSessionStore::new(&root);
        let mut handle = store
            .open(id.parse::<SessionId>().unwrap(), Access::Write)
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
    initialize(&mut client, &workspace).await;
    client
        .call("session/resume", json!({"sessionId": id}))
        .await
        .unwrap();
    let error = client
        .call("session/wait", json!({"sessionId": id}))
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
    client.shutdown().await;
}

#[tokio::test]
async fn sdk_reverse_approval_allows_the_tool() {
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
            "[provider]\nname = \"openai-compatible\"\nmodel = \"mock-1\"\nbase_url = \"{}/v1\"\napi_key_env = \"AOX_SDK_TEST_KEY\"\n\n[session]\nroot = \"{}\"\n\n[permissions]\nmode = \"default\"\n",
            server.uri(),
            root.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();

    let mut client =
        Client::start_with_env(&workspace, &config, &[("AOX_SDK_TEST_KEY", "test")]).await;
    client
        .call(
            "initialize",
            json!({
                "cwd": workspace.path(),
                "provider": "openai-compatible",
                "model": "mock-1",
                "approvalRequests": true
            }),
        )
        .await
        .unwrap();

    let id = session_id();
    let answer = json!({"outcome": "allowed-once"});
    let prompt = client
        .call_with_approval(
            "session/prompt",
            json!({
                "sessionId": id,
                "contentBlocks": [{"type": "text", "text": "write a note"}]
            }),
            answer.clone(),
        )
        .await
        .unwrap();
    assert!(prompt["messageId"]
        .as_str()
        .is_some_and(|id| !id.is_empty()));

    client
        .call_with_approval("session/wait", json!({"sessionId": id}), answer)
        .await
        .unwrap();

    let approval = client
        .server_requests
        .iter()
        .find(|request| request["method"] == "approval/request")
        .expect("approval request");
    assert_eq!(approval["params"]["toolName"], "write_file");
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("note.txt")).unwrap(),
        "ok"
    );

    client.shutdown().await;
}

#[tokio::test]
async fn sdk_outside_working_directory_requires_trust() {
    let workspace = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let config = config(&workspace);
    let home_text = home.path().to_string_lossy().to_string();
    let mut client = Client::start_with_env(&workspace, &config, &[("HOME", &home_text)]).await;
    initialize(&mut client, &workspace).await;
    let id = session_id();
    let error = client
        .call(
            "session/working-directory/set",
            json!({"sessionId": id, "path": outside.path()}),
        )
        .await
        .expect_err("untrusted outside directory");
    assert_eq!(
        error["data"]["code"].as_str(),
        Some("WORKING_DIRECTORY_UNTRUSTED")
    );
    let changed = client
        .call(
            "session/working-directory/set",
            json!({"sessionId": id, "path": outside.path(), "trust": true}),
        )
        .await
        .unwrap();
    assert_eq!(
        changed["cwd"].as_str().unwrap(),
        outside.path().canonicalize().unwrap().to_string_lossy()
    );
    client.shutdown().await;
}

#[tokio::test]
async fn sdk_changes_the_working_directory() {
    let workspace = TempDir::new().unwrap();
    let nested = workspace.path().join("nested");
    std::fs::create_dir(&nested).unwrap();
    let config = config(&workspace);
    let mut client = Client::start(&workspace, &config).await;
    initialize(&mut client, &workspace).await;
    let id = session_id();
    let changed = client
        .call(
            "session/working-directory/set",
            json!({"sessionId": id, "path": "nested"}),
        )
        .await
        .unwrap();
    assert_eq!(
        changed["cwd"].as_str().unwrap(),
        nested.canonicalize().unwrap().to_string_lossy()
    );
    let read = client
        .call("session/working-directory/get", json!({"sessionId": id}))
        .await
        .unwrap();
    assert_eq!(read["cwd"], changed["cwd"]);
    client.shutdown().await;
}

#[tokio::test]
async fn sdk_lists_dispatches_and_reloads_native_commands() {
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
    initialize(&mut client, &workspace).await;

    let listed = client.call("commands/list", json!({})).await.unwrap();
    let names = listed["commands"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|command| command["name"].as_str())
        .collect::<Vec<_>>();
    assert!(names.contains(&"plan"));
    assert!(names.contains(&"goal"));
    assert!(names.contains(&"review"));
    assert!(!names.contains(&"cost"));

    let id = session_id();
    let entered = client
        .call(
            "commands/dispatch",
            json!({"sessionId": id, "name": "plan"}),
        )
        .await
        .unwrap();
    assert_eq!(entered["kind"], "native");
    assert_eq!(entered["command"], "plan");
    assert_eq!(entered["permissionMode"], "plan");

    let result = client
        .call(
            "commands/dispatch",
            json!({"sessionId": id, "name": "plan", "arguments": "off"}),
        )
        .await
        .unwrap();
    assert_eq!(result["kind"], "native");
    assert_eq!(result["command"], "plan");
    assert_ne!(result["permissionMode"], "plan");
    assert!(!client.notifications.iter().any(|value| {
        value
            .get("params")
            .and_then(|params| params.get("event"))
            .and_then(|event| event.get("type"))
            .and_then(Value::as_str)
            .is_some_and(|kind| kind.contains("message"))
    }));

    let command_dir = home.path().join(".config/aox/commands");
    std::fs::create_dir_all(&command_dir).unwrap();
    std::fs::write(
        command_dir.join("extra.md"),
        "---\ndescription: Extra command\n---\nRun $ARGUMENTS.\n",
    )
    .unwrap();
    let reloaded = client
        .call("commands/reload", json!({"sessionId": id}))
        .await
        .unwrap();
    assert!(reloaded["commands"].as_u64().unwrap() > 0);
    let listed = client
        .call("commands/list", json!({"sessionId": id}))
        .await
        .unwrap();
    assert!(listed["commands"]
        .as_array()
        .unwrap()
        .iter()
        .any(|command| command["name"] == "extra"));
}

#[tokio::test]
async fn sdk_forwards_prompt_hooks_to_the_host() {
    let workspace = TempDir::new().unwrap();
    let root = workspace.path().join("sessions");
    let config = workspace.path().join("aox.toml");
    std::fs::write(
        &config,
        format!(
            "[provider]\nname = \"mock\"\nmodel = \"mock-1\"\n\n[session]\nroot = \"{}\"\n\n[[hooks]]\nevent = \"user_prompt_submit\"\n\n[hooks.prompt]\nprompt = \"Should this proceed?\"\n",
            root.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();
    let mut client = Client::start(&workspace, &config).await;
    client
        .call(
            "initialize",
            json!({
                "cwd": workspace.path(),
                "provider": "mock",
                "model": "mock-1",
                "hostHooks": true
            }),
        )
        .await
        .unwrap();
    let result = client
        .call_with_hook(
            "session/query",
            json!({
                "sessionId": session_id(),
                "contentBlocks": [{"type": "text", "text": "hooked"}]
            }),
            json!({"ok": true}),
        )
        .await
        .unwrap();
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("Mock reply: hooked"));
    assert!(client
        .server_requests
        .iter()
        .any(|request| request["method"] == "hook/prompt"));
}

#[tokio::test]
async fn sdk_reloads_the_plugin_catalog() {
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
    initialize(&mut client, &workspace).await;
    let result = client.call("plugins/reload", json!({})).await.unwrap();
    assert_eq!(result["plugins"], json!([]));
    assert_eq!(result["servers"], 0);
}

#[tokio::test]
async fn sdk_lists_selects_and_persists_models() {
    let workspace = TempDir::new().unwrap();
    let config = config_with_root(&workspace, &workspace.path().join("sessions"));
    let mut client = Client::start(&workspace, &config).await;
    initialize(&mut client, &workspace).await;

    let list = client.call("models/list", json!({})).await.unwrap();
    let providers = list["providers"].as_array().unwrap();
    assert!(providers
        .iter()
        .any(|provider| provider["id"] == "legacy-mock"));
    assert_eq!(list["default"]["provider"], "legacy-mock");

    let id = session_id();
    client
        .call(
            "session/prompt",
            json!({
                "sessionId": id,
                "contentBlocks": [{"type": "text", "text": "open"}]
            }),
        )
        .await
        .unwrap();
    client
        .call("session/wait", json!({"sessionId": id}))
        .await
        .unwrap();

    let selected = client
        .call(
            "models/select",
            json!({
                "sessionId": id,
                "provider": "legacy-mock",
                "model": "mock-1",
                "scope": "session"
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        selected["selection"]["selected"]["provider_id"],
        "legacy-mock"
    );
    assert_eq!(selected["selection"]["pending"], true);

    let got = client
        .call("session/model/get", json!({"sessionId": id}))
        .await
        .unwrap();
    assert_eq!(got["selected"]["model_key"], "mock-1");

    let error = client
        .call(
            "models/select",
            json!({
                "sessionId": id,
                "provider": "legacy-mock",
                "model": "missing-model",
                "scope": "session"
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(error["data"]["code"], "MODEL_NOT_FOUND");

    let default = client
        .call(
            "models/default/set",
            json!({
                "sessionId": id,
                "provider": "legacy-mock",
                "model": "mock-1"
            }),
        )
        .await
        .unwrap();
    assert_eq!(default["default"]["provider"], "legacy-mock");
    let text = std::fs::read_to_string(&config).unwrap();
    assert!(text.contains("[provider.default]"));

    assert!(client
        .notifications
        .iter()
        .any(|value| value["method"] == "session/model/changed"));
}

#[tokio::test]
async fn a5_sdk_bypass_requires_explicit_acknowledgement() {
    let workspace = TempDir::new().unwrap();
    let cfg = config(&workspace);
    let mut client = Client::start(&workspace, &cfg).await;
    let init_err = client
        .call(
            "initialize",
            json!({
                "cwd": workspace.path(),
                "provider": "mock",
                "model": "mock-1",
                "permissionMode": "bypass_permissions"
            }),
        )
        .await
        .unwrap_err();
    assert!(init_err["message"]
        .as_str()
        .unwrap_or_default()
        .contains("bypassAcknowledged"));

    initialize(&mut client, &workspace).await;
    let id = session_id();
    let _ = client
        .call(
            "session/prompt",
            json!({
                "sessionId": id,
                "contentBlocks": [{"type": "text", "text": "hello"}]
            }),
        )
        .await
        .unwrap();
    client
        .call("session/wait", json!({"sessionId": id}))
        .await
        .unwrap();
    client.shutdown().await;

    let mut resume_client = Client::start(&workspace, &cfg).await;
    initialize(&mut resume_client, &workspace).await;
    let resume_err = resume_client
        .call(
            "session/resume",
            json!({
                "sessionId": id,
                "permissionMode": "bypass_permissions"
            }),
        )
        .await
        .unwrap_err();
    assert!(resume_err["message"]
        .as_str()
        .unwrap_or_default()
        .contains("bypassAcknowledged"));
    let ok = resume_client
        .call(
            "session/resume",
            json!({
                "sessionId": id,
                "permissionMode": "bypass_permissions",
                "bypassAcknowledged": true
            }),
        )
        .await
        .unwrap();
    assert!(ok.is_object());
    resume_client.shutdown().await;
}

#[tokio::test]
async fn d4_sdk_sessions_query_forwards_filters() {
    let workspace = TempDir::new().unwrap();
    let cfg = config(&workspace);
    let mut client = Client::start(&workspace, &cfg).await;
    initialize(&mut client, &workspace).await;

    let id1 = "018f4e2a-7b3c-7abc-8def-0123456789ab".to_string();
    let _ = client
        .call(
            "session/prompt",
            json!({
                "sessionId": id1,
                "contentBlocks": [{"type": "text", "text": "Release Audit"}]
            }),
        )
        .await
        .unwrap();
    client
        .call("session/wait", json!({"sessionId": id1}))
        .await
        .unwrap();

    let id2 = "018f4e2a-7b3c-7abc-8def-0123456789ac".to_string();
    let _ = client
        .call(
            "session/prompt",
            json!({
                "sessionId": id2,
                "contentBlocks": [{"type": "text", "text": "beta task"}]
            }),
        )
        .await
        .unwrap();
    client
        .call("session/wait", json!({"sessionId": id2}))
        .await
        .unwrap();
    client.shutdown().await;

    let mut q_client = Client::start(&workspace, &cfg).await;
    initialize(&mut q_client, &workspace).await;
    let res = q_client
        .call(
            "sessions/query",
            json!({
                "title": "Release",
                "origin": "user",
                "errorsOnly": false,
                "sinceMs": 0
            }),
        )
        .await
        .unwrap();
    let list = res["sessions"].as_array().expect("sessions array");
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["sessionId"], id1);

    let beta_res = q_client
        .call("sessions/query", json!({"title": "beta"}))
        .await
        .unwrap();
    let beta_list = beta_res["sessions"].as_array().expect("beta sessions");
    assert_eq!(beta_list.len(), 1);
    assert_eq!(beta_list[0]["sessionId"], id2);

    let miss_res = q_client
        .call("sessions/query", json!({"title": "nonexistent-title-xyz"}))
        .await
        .unwrap();
    assert!(miss_res["sessions"].as_array().unwrap().is_empty());

    let err_res = q_client
        .call("sessions/query", json!({"errorsOnly": true}))
        .await
        .unwrap();
    assert!(err_res["sessions"].as_array().unwrap().is_empty());
    q_client.shutdown().await;
}

#[tokio::test]
async fn sdk_resolves_relative_file_blocks_against_workspace_not_process_cwd() {
    let process_dir = TempDir::new().unwrap();
    let workspace = TempDir::new().unwrap();
    std::fs::create_dir_all(process_dir.path().join("notes")).unwrap();
    std::fs::write(process_dir.path().join("notes/readme.txt"), "wrong").unwrap();
    std::fs::create_dir_all(workspace.path().join("notes")).unwrap();
    let expected = b"workspace-file-bytes-unique";
    std::fs::write(workspace.path().join("notes/readme.txt"), expected).unwrap();

    let cfg = config(&workspace);
    let mut client = Client::start_in_dir_with_env(process_dir.path(), &cfg, &[]).await;
    initialize(&mut client, &workspace).await;

    let id = session_id();
    let outside = client
        .call(
            "session/prompt",
            json!({
                "sessionId": id,
                "contentBlocks": [
                    {"type": "text", "text": "check outside"},
                    {"type": "file", "path": "../outside.txt"}
                ]
            }),
        )
        .await
        .unwrap_err();
    assert_eq!(outside["code"], -32602);

    client
        .call(
            "session/prompt",
            json!({
                "sessionId": id,
                "contentBlocks": [
                    {"type": "text", "text": "read relative"},
                    {"type": "file", "path": "notes/readme.txt"}
                ]
            }),
        )
        .await
        .unwrap();
    client
        .call("session/wait", json!({"sessionId": id}))
        .await
        .unwrap();
    client.shutdown().await;

    let store = JsonlSessionStore::new(workspace.path().join("sessions"));
    let mut handle = store
        .open(id.parse::<SessionId>().unwrap(), Access::Read)
        .unwrap();
    let events = handle.read_all().unwrap();
    let has_workspace_attachment = events.iter().any(|event| match &event.data {
        SessionEventData::UserMessage { message } => message.content.iter().any(|block| {
            matches!(
                block,
                aox_types::ContentBlock::FileRef { attachment }
                    if attachment.name == "readme.txt"
                        && attachment.bytes == expected.len() as u64
            )
        }),
        _ => false,
    });
    assert!(
        has_workspace_attachment,
        "relative file block must resolve against workspace, not process cwd"
    );
}

#[tokio::test]
async fn sdk_streams_deltas_and_cancels_active_turn() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"streamed \"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"reply\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":2}}\n\n",
        "data: [DONE]\n\n",
    );
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body),
        )
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_delay(Duration::from_secs(5))
                .set_body_string(body),
        )
        .mount(&server)
        .await;

    let workspace = TempDir::new().unwrap();
    let root = workspace.path().join("sessions");
    let cfg = workspace.path().join("aox.toml");
    std::fs::write(
        &cfg,
        format!(
            "[provider]\nname = \"openai-compatible\"\nmodel = \"mock-1\"\nbase_url = \"{}/v1\"\napi_key_env = \"AOX_SDK_STREAM_KEY\"\n\n[session]\nroot = \"{}\"\n",
            server.uri(),
            root.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();

    let mut client =
        Client::start_with_env(&workspace, &cfg, &[("AOX_SDK_STREAM_KEY", "test")]).await;
    client
        .call(
            "initialize",
            json!({
                "cwd": workspace.path(),
                "provider": "openai-compatible",
                "model": "mock-1",
                "approvalRequests": false
            }),
        )
        .await
        .unwrap();

    let id = session_id();
    client
        .call(
            "session/prompt",
            json!({
                "sessionId": id,
                "contentBlocks": [{"type": "text", "text": "hello"}]
            }),
        )
        .await
        .unwrap();
    client
        .call("session/wait", json!({"sessionId": id}))
        .await
        .unwrap();

    let streamed: String = client
        .notifications
        .iter()
        .filter(|value| value.get("method").and_then(Value::as_str) == Some("session/stream"))
        .filter_map(|value| {
            let delta = value.pointer("/params/delta")?;
            (delta.get("type").and_then(Value::as_str) == Some("text"))
                .then(|| delta.get("data").and_then(Value::as_str))
                .flatten()
        })
        .collect();
    assert!(
        streamed.contains("streamed reply"),
        "expected session/stream text deltas, got {streamed:?}"
    );

    client
        .call(
            "session/prompt",
            json!({
                "sessionId": id,
                "contentBlocks": [{"type": "text", "text": "slow"}]
            }),
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let cancel_res = client
        .call("session/cancel", json!({"sessionId": id}))
        .await
        .unwrap();
    assert_eq!(cancel_res, json!({}));
    tokio::time::timeout(
        Duration::from_secs(3),
        client.call("session/wait", json!({"sessionId": id})),
    )
    .await
    .expect("session/wait should finish promptly after session/cancel")
    .unwrap();

    let missing_cancel = client
        .call("session/cancel", json!({"sessionId": "nonexistent"}))
        .await
        .unwrap_err();
    assert_eq!(missing_cancel["data"]["code"], "SESSION_NOT_FOUND");
    client.shutdown().await;
}

#[tokio::test]
async fn sdk_emits_real_time_subagent_notifications_during_task_wait() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    let task_body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-sub\",\"function\":{\"name\":\"task\",\"arguments\":\"{\\\"name\\\":\\\"explorer\\\",\\\"prompt\\\":\\\"inspect\\\",\\\"agent\\\":\\\"explore\\\",\\\"wait\\\":true}\"}}]},\"finish_reason\":null}]}\n\n",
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
                .set_body_string(task_body),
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
    let cfg = workspace.path().join("aox.toml");
    std::fs::write(
        &cfg,
        format!(
            "[provider]\nname = \"openai-compatible\"\nmodel = \"mock-1\"\nbase_url = \"{}/v1\"\napi_key_env = \"AOX_SDK_SUBAGENT_KEY\"\n\n[session]\nroot = \"{}\"\n",
            server.uri(),
            root.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();

    let mut client =
        Client::start_with_env(&workspace, &cfg, &[("AOX_SDK_SUBAGENT_KEY", "test")]).await;
    client
        .call(
            "initialize",
            json!({
                "cwd": workspace.path(),
                "provider": "openai-compatible",
                "model": "mock-1",
                "approvalRequests": false
            }),
        )
        .await
        .unwrap();

    let id = session_id();
    client
        .call(
            "session/prompt",
            json!({
                "sessionId": id,
                "contentBlocks": [{"type": "text", "text": "delegate"}]
            }),
        )
        .await
        .unwrap();
    client
        .call("session/wait", json!({"sessionId": id}))
        .await
        .unwrap();

    let started = client
        .notifications
        .iter()
        .position(|value| value.get("method").and_then(Value::as_str) == Some("subagent.started"))
        .expect("subagent.started notification");
    let finished = client
        .notifications
        .iter()
        .position(|value| value.get("method").and_then(Value::as_str) == Some("subagent.finished"))
        .expect("subagent.finished notification");
    assert!(started < finished);
    assert_eq!(
        client.notifications[started]["params"]["parentSessionId"],
        id
    );
    assert_eq!(
        client.notifications[finished]["params"]["parentSessionId"],
        id
    );
    assert_eq!(client.notifications[finished]["params"]["status"], "ok");
    client.shutdown().await;
}
