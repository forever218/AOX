//! V2-47 scripted acceptance flows over the ACP JSON-RPC server.

use std::process::Stdio;
use std::time::Duration;

use aox_session::{Access, SessionEventData, SessionHandle, SessionStore};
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
        self.call_with_reverse(method, params, None, Value::Null)
            .await
    }

    async fn call_with_reverse(
        &mut self,
        method: &str,
        params: Value,
        reverse_method: Option<&str>,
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
            if let Some(request_method) = value.get("method").and_then(Value::as_str) {
                if reverse_method == Some(request_method) {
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

const WRITE_TOOL_BODY: &str = concat!(
    "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-1\",\"function\":{\"name\":\"write_file\",\"arguments\":\"{\\\"file_path\\\":\\\"note.txt\\\",\\\"content\\\":\\\"ok\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
    "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
    "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5}}\n\n",
    "data: [DONE]\n\n",
);

const FINAL_BODY: &str = concat!(
    "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\n",
    "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":20,\"completion_tokens\":2}}\n\n",
    "data: [DONE]\n\n",
);

const PLAN_TOOL_BODY: &str = concat!(
    "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-plan\",\"function\":{\"name\":\"exit_plan_mode\",\"arguments\":\"{\\\"plan\\\":\\\"# Plan\\\\n\\\\n- step one\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
    "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
    "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5}}\n\n",
    "data: [DONE]\n\n",
);

async fn mount_stream(server: &wiremock::MockServer, body: &'static str, once: bool) {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, ResponseTemplate};

    let mock = Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body),
        );
    let mock = if once { mock.up_to_n_times(1) } else { mock };
    mock.mount(server).await;
}

fn openai_config(workspace: &TempDir, base_url: &str, key_env: &str) -> std::path::PathBuf {
    let root = workspace.path().join("sessions");
    let config = workspace.path().join("aox.toml");
    std::fs::write(
        &config,
        format!(
            "[provider]\nname = \"openai-compatible\"\nmodel = \"mock-1\"\nbase_url = \"{base_url}/v1\"\napi_key_env = \"{key_env}\"\n\n[session]\nroot = \"{}\"\n",
            root.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();
    config
}

#[tokio::test]
async fn acp_auto_session_writes_without_a_permission_request() {
    use wiremock::MockServer;

    let server = MockServer::start().await;
    mount_stream(&server, WRITE_TOOL_BODY, true).await;
    mount_stream(&server, FINAL_BODY, false).await;

    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let home_text = home.path().to_string_lossy().to_string();
    let config = openai_config(&workspace, &server.uri(), "AOX_ACP_ACCEPTANCE_KEY");
    let env = [
        ("AOX_ACP_ACCEPTANCE_KEY", "test"),
        ("HOME", home_text.as_str()),
        ("USERPROFILE", home_text.as_str()),
    ];
    let mut client = Client::start_with_env(&workspace, &config, &env).await;
    client.call("initialize", json!({})).await.unwrap();
    let new = client
        .call(
            "session/new",
            json!({"cwd": workspace.path(), "mcpServers": []}),
        )
        .await
        .unwrap();
    assert_eq!(new["modes"]["currentModeId"], "auto");
    let session = new["sessionId"].as_str().unwrap().to_string();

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
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("note.txt")).unwrap(),
        "ok"
    );
    assert!(
        !client.notifications.iter().any(|value| {
            value.get("method").and_then(Value::as_str) == Some("session/request_permission")
        }),
        "Auto must not ask for an in-workspace edit"
    );
    client
        .call("session/close", json!({"sessionId": session}))
        .await
        .unwrap();
    client.wait().await;
}

#[tokio::test]
async fn acp_cd_round_trip_is_durable_and_resumes_at_the_origin() {
    let workspace = TempDir::new().unwrap();
    let second = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let config = config(&workspace);
    let home_text = home.path().to_string_lossy().to_string();
    let env = [
        ("HOME", home_text.as_str()),
        ("USERPROFILE", home_text.as_str()),
    ];
    let origin = workspace.path().canonicalize().unwrap();
    let second_canonical = second.path().canonicalize().unwrap();
    let root = workspace.path().join("sessions");

    let mut client = Client::start_with_env(&workspace, &config, &env).await;
    client.call("initialize", json!({})).await.unwrap();
    let new = client
        .call(
            "session/new",
            json!({"cwd": workspace.path(), "mcpServers": []}),
        )
        .await
        .unwrap();
    let session = new["sessionId"].as_str().unwrap().to_string();
    let id = session.parse::<SessionId>().unwrap();

    let error = client
        .call(
            "session/set_working_directory",
            json!({"sessionId": session, "cwd": second.path()}),
        )
        .await
        .expect_err("a second project needs trust");
    assert_eq!(
        error["data"]["code"].as_str(),
        Some("WORKING_DIRECTORY_UNTRUSTED")
    );

    let changed = client
        .call(
            "session/set_working_directory",
            json!({"sessionId": session, "cwd": second.path(), "trust": true}),
        )
        .await
        .unwrap();
    assert_eq!(
        std::path::PathBuf::from(changed["cwd"].as_str().unwrap()),
        second_canonical
    );
    let back = client
        .call(
            "session/set_working_directory",
            json!({"sessionId": session, "cwd": origin}),
        )
        .await
        .unwrap();
    assert_eq!(
        std::path::PathBuf::from(back["cwd"].as_str().unwrap()),
        origin
    );
    client
        .call("session/close", json!({"sessionId": session}))
        .await
        .unwrap();

    let recorded = |id: SessionId| {
        JsonlSessionStore::new(&root)
            .open(id, Access::Read)
            .unwrap()
            .read_all()
            .unwrap()
            .into_iter()
            .filter_map(|event| match event.data {
                SessionEventData::WorkingDirectoryChanged { cwd } => Some(cwd),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        recorded(id),
        vec![
            second_canonical.to_string_lossy().to_string(),
            origin.to_string_lossy().to_string()
        ]
    );

    let resumed = client
        .call(
            "session/resume",
            json!({"sessionId": session, "cwd": workspace.path(), "mcpServers": []}),
        )
        .await
        .unwrap();
    assert_eq!(resumed["sessionId"], session);
    let here = client
        .call(
            "session/set_working_directory",
            json!({"sessionId": session, "cwd": "."}),
        )
        .await
        .unwrap();
    assert_eq!(
        std::path::PathBuf::from(here["cwd"].as_str().unwrap()),
        origin,
        "a relative move after resume resolves under the replayed directory"
    );
    client
        .call("session/close", json!({"sessionId": session}))
        .await
        .unwrap();
    client.wait().await;
}

#[tokio::test]
async fn acp_plan_review_round_trips_through_the_question_channel() {
    use wiremock::MockServer;

    let server = MockServer::start().await;
    mount_stream(&server, PLAN_TOOL_BODY, true).await;
    mount_stream(&server, FINAL_BODY, false).await;

    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let home_text = home.path().to_string_lossy().to_string();
    let config = openai_config(&workspace, &server.uri(), "AOX_ACP_ACCEPTANCE_KEY");
    let env = [
        ("AOX_ACP_ACCEPTANCE_KEY", "test"),
        ("HOME", home_text.as_str()),
        ("USERPROFILE", home_text.as_str()),
    ];
    let mut client = Client::start_with_env(&workspace, &config, &env).await;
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
        .call_with_reverse(
            "session/prompt",
            json!({
                "sessionId": session,
                "prompt": [{"type": "text", "text": "plan the work"}]
            }),
            Some("session/request_user_question"),
            json!({
                "answers": [{
                    "id": "plan-review",
                    "selected": ["Approve"],
                    "custom": null
                }]
            }),
        )
        .await
        .unwrap();
    assert_eq!(prompt["stopReason"], "end_turn");

    let question = client
        .server_requests
        .iter()
        .find(|request| request["method"] == "session/request_user_question")
        .expect("plan review question");
    assert_eq!(question["params"]["questions"][0]["id"], "plan-review");
    assert!(question["params"]["detail"]
        .as_str()
        .is_some_and(|detail| detail.contains("# Plan")));
    assert!(client.notifications.iter().any(|value| {
        value["params"]["update"]["sessionUpdate"] == "tool_call"
            && value["params"]["update"]["title"] == "exit_plan_mode"
    }));
    client
        .call("session/close", json!({"sessionId": session}))
        .await
        .unwrap();
    client.wait().await;
}
