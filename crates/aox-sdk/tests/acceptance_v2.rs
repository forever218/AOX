//! V2-47 scripted acceptance flows over the SDK JSON-RPC server.

use std::process::Stdio;
use std::time::Duration;

use aox_session::{Access, NewSessionEvent, SessionEventData, SessionHandle, SessionStore};
use aox_session_jsonl::JsonlSessionStore;
use aox_types::{ContentBlock, SessionId, StepId, ToolCallId, TurnId};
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
}

impl Client {
    async fn start_with_env(
        workspace: &TempDir,
        config: &std::path::Path,
        env: &[(&str, &str)],
    ) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_aox-sdk"));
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
    let root = workspace.path().join("sessions");
    config_with_root(workspace, &root)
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
    client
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

#[tokio::test]
async fn sdk_auto_session_writes_without_an_approval() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(WRITE_TOOL_BODY),
        )
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(FINAL_BODY),
        )
        .mount(&server)
        .await;

    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let home_text = home.path().to_string_lossy().to_string();
    let root = workspace.path().join("sessions");
    let config = workspace.path().join("aox.toml");
    std::fs::write(
        &config,
        format!(
            "[provider]\nname = \"openai-compatible\"\nmodel = \"mock-1\"\nbase_url = \"{}/v1\"\napi_key_env = \"AOX_SDK_ACCEPTANCE_KEY\"\n\n[session]\nroot = \"{}\"\n",
            server.uri(),
            root.to_string_lossy().replace('\\', "/")
        ),
    )
    .unwrap();
    let env = [
        ("AOX_SDK_ACCEPTANCE_KEY", "test"),
        ("HOME", home_text.as_str()),
        ("USERPROFILE", home_text.as_str()),
    ];
    let mut client = Client::start_with_env(&workspace, &config, &env).await;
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
    let prompt = client
        .call(
            "session/prompt",
            json!({
                "sessionId": id,
                "contentBlocks": [{"type": "text", "text": "write a note"}]
            }),
        )
        .await
        .unwrap();
    assert!(prompt["messageId"]
        .as_str()
        .is_some_and(|id| !id.is_empty()));
    client
        .call("session/wait", json!({"sessionId": id}))
        .await
        .unwrap();

    assert_eq!(
        std::fs::read_to_string(workspace.path().join("note.txt")).unwrap(),
        "ok"
    );
    assert!(
        !client.notifications.iter().any(|value| {
            value.get("method").and_then(Value::as_str) == Some("approval/request")
        }),
        "Auto must not ask for an in-workspace edit"
    );
    client.shutdown().await;
}

#[tokio::test]
async fn sdk_cd_round_trip_and_resume_replay_the_working_directory() {
    let workspace = TempDir::new().unwrap();
    let second = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let config = config(&workspace);
    let home_text = home.path().to_string_lossy().to_string();
    let env = [
        ("HOME", home_text.as_str()),
        ("USERPROFILE", home_text.as_str()),
    ];
    let id = "sdk-acceptance-cwd".to_string();
    let origin = workspace.path().canonicalize().unwrap();

    {
        let mut client = Client::start_with_env(&workspace, &config, &env).await;
        initialize(&mut client, &workspace).await;
        let read = client
            .call("session/working-directory/get", json!({"sessionId": id}))
            .await
            .unwrap();
        assert_eq!(
            std::path::PathBuf::from(read["cwd"].as_str().unwrap()),
            origin
        );

        let error = client
            .call(
                "session/working-directory/set",
                json!({"sessionId": id, "path": second.path()}),
            )
            .await
            .expect_err("a second project needs trust");
        assert_eq!(
            error["data"]["code"].as_str(),
            Some("WORKING_DIRECTORY_UNTRUSTED")
        );

        let changed = client
            .call(
                "session/working-directory/set",
                json!({"sessionId": id, "path": second.path(), "trust": true}),
            )
            .await
            .unwrap();
        assert_eq!(
            std::path::PathBuf::from(changed["cwd"].as_str().unwrap()),
            second.path().canonicalize().unwrap()
        );

        let back = client
            .call(
                "session/working-directory/set",
                json!({"sessionId": id, "path": origin}),
            )
            .await
            .unwrap();
        assert_eq!(
            std::path::PathBuf::from(back["cwd"].as_str().unwrap()),
            origin
        );
        client.shutdown().await;
    }

    let mut client = Client::start_with_env(&workspace, &config, &env).await;
    initialize(&mut client, &workspace).await;
    client
        .call("session/resume", json!({"sessionId": id}))
        .await
        .unwrap();
    let read = client
        .call("session/working-directory/get", json!({"sessionId": id}))
        .await
        .unwrap();
    assert_eq!(
        std::path::PathBuf::from(read["cwd"].as_str().unwrap()),
        origin,
        "resume replays the last recorded working directory"
    );
    client.shutdown().await;
}

#[tokio::test]
async fn sdk_resume_continues_an_interrupted_turn() {
    let workspace = TempDir::new().unwrap();
    let home = TempDir::new().unwrap();
    let home_text = home.path().to_string_lossy().to_string();
    let config = config(&workspace);
    let root = workspace.path().join("sessions");
    let id = session_id();
    let local_id = id.parse::<SessionId>().unwrap();
    {
        let store = JsonlSessionStore::new(&root);
        let mut header = aox_session::SessionHeader::new(
            workspace.path().canonicalize().unwrap().to_string_lossy(),
        );
        header.id = local_id;
        let mut handle = store.create(header).unwrap();
        let turn = TurnId::new(1);
        let step = StepId::new(1);
        let call = ToolCallId::new("call-interrupted").unwrap();
        let mut assistant = aox_api::Message::assistant("", "mock", "mock-1");
        assistant.content.push(ContentBlock::ToolCall {
            id: call.clone(),
            name: "echo".to_string(),
            arguments: "{}".to_string(),
        });
        handle
            .append(&[
                NewSessionEvent::new(SessionEventData::TurnStart { turn }),
                NewSessionEvent::new(SessionEventData::StepStart { turn, step }),
                NewSessionEvent::visible(SessionEventData::UserMessage {
                    message: aox_api::Message::user("do the work"),
                }),
                NewSessionEvent::visible(SessionEventData::AssistantMessage {
                    turn,
                    step,
                    message: assistant,
                    usage: None,
                    interrupted: false,
                }),
                NewSessionEvent::new(SessionEventData::ToolStarted {
                    turn,
                    step,
                    call_id: call,
                }),
            ])
            .unwrap();
        handle.flush().unwrap();
        handle.close().unwrap();
    }

    let env = [
        ("HOME", home_text.as_str()),
        ("USERPROFILE", home_text.as_str()),
    ];
    let mut client = Client::start_with_env(&workspace, &config, &env).await;
    initialize(&mut client, &workspace).await;
    let resumed = client
        .call(
            "session/resume",
            json!({"sessionId": id, "continueInterrupted": true}),
        )
        .await
        .unwrap();
    assert!(
        resumed["continuation"]
            .as_str()
            .is_some_and(|id| !id.is_empty()),
        "the resumed session accepts one continuation"
    );
    client
        .call("session/wait", json!({"sessionId": id}))
        .await
        .unwrap();
    client.shutdown().await;

    let mut read = JsonlSessionStore::new(&root)
        .open(local_id, Access::Read)
        .unwrap();
    let events = read.read_all().unwrap();
    assert!(
        events.iter().any(|event| matches!(
            &event.data,
            SessionEventData::UserMessage { message }
                if message.text() == aox_session::CONTINUATION_TEXT
        )),
        "the continuation was logged"
    );
    assert!(
        events.iter().any(|event| matches!(
            &event.data,
            SessionEventData::AssistantMessage { message, .. }
                if message.text().contains("Mock reply:")
        )),
        "the continuation reached the provider"
    );
}
