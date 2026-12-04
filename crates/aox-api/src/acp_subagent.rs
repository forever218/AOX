//! Out-of-process subagent provider speaking the Agent Client Protocol.
//!
//! Each run starts a fresh child process, drives `initialize`/`session/new`
//! (or `session/load` when resuming), sends one `session/prompt`, collects
//! committed agent text chunks, and maps the child's stop reason. Permission
//! requests are answered by configuration, never by a human.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aox_agent::Inbox;
use aox_config::{AcpPermission, AcpSettings};
use aox_session::SessionHeader;
use aox_subagent::{
    Delivery, SubagentCapabilities, SubagentContinueRequest, SubagentError, SubagentFuture,
    SubagentProvider, SubagentResult, SubagentRun, SubagentStartRequest, SubagentStopReason,
    SubagentTaskStatus, SubagentTaskView,
};
use aox_types::{
    ContentBlock, ErrorCode, Message, MessageRole, MessageSource, SessionId, TokenUsage,
};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

const MAX_PROMPT_CHARS: usize = 16_000;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
const PROMPT_TIMEOUT: Duration = Duration::from_secs(600);

type PendingMap = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, Value>>>>>;

struct AcpProcess {
    child: Child,
    stdin: Arc<tokio::sync::Mutex<ChildStdin>>,
    pending: PendingMap,
    next_id: AtomicU64,
    text: Arc<Mutex<String>>,
    reader: tokio::task::JoinHandle<()>,
    stderr: tokio::task::JoinHandle<()>,
}

impl AcpProcess {
    fn spawn(config: &AcpSettings, cwd: &Path) -> Result<Self, String> {
        let mut command = tokio::process::Command::new(&config.command);
        command
            .args(&config.args)
            .current_dir(cwd)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        for (name, _) in std::env::vars_os() {
            if credential_shaped(&name.to_string_lossy()) {
                command.env_remove(&name);
            }
        }
        let credentials = aox_credentials::default_provider();
        let mut env = std::collections::BTreeMap::new();
        for (name, value) in &config.env {
            let value = aox_config::expand_credential_references(value, credentials.as_ref())
                .map_err(|error| format!("ACP environment value {name}: {error}"))?;
            env.insert(name.clone(), value);
        }
        command.envs(&env);
        let mut child = command
            .spawn()
            .map_err(|error| format!("failed to start the ACP agent: {error}"))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "the ACP agent has no stdin".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "the ACP agent has no stdout".to_string())?;
        let stderr_pipe = child.stderr.take();
        let stdin = Arc::new(tokio::sync::Mutex::new(stdin));
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let text = Arc::new(Mutex::new(String::new()));
        let permission = config.permission;
        let reader_stdin = stdin.clone();
        let reader_pending = pending.clone();
        let reader_text = text.clone();
        let reader = tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(value) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let id = value.get("id").cloned();
                match (id, value.get("method").and_then(Value::as_str)) {
                    (Some(id), Some(method)) => {
                        let response = if method == "session/request_permission" {
                            let option = if permission == AcpPermission::Allow {
                                value
                                    .pointer("/params/options")
                                    .and_then(Value::as_array)
                                    .and_then(|options| {
                                        options.iter().find(|option| {
                                            matches!(
                                                option.get("kind").and_then(Value::as_str),
                                                Some("allow_once" | "allow_always")
                                            )
                                        })
                                    })
                                    .and_then(|option| option.get("optionId").cloned())
                            } else {
                                None
                            };
                            match option {
                                Some(option) => json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": {
                                        "outcome": {
                                            "outcome": "selected",
                                            "optionId": option,
                                        }
                                    }
                                }),
                                None => json!({
                                    "jsonrpc": "2.0",
                                    "id": id,
                                    "result": {
                                        "outcome": {"outcome": "cancelled"}
                                    }
                                }),
                            }
                        } else {
                            json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "error": {"code": -32601, "message": "method not supported"}
                            })
                        };
                        send_line(&reader_stdin, &response).await;
                    }
                    (Some(id), None) => {
                        let Some(id) = id.as_u64() else {
                            continue;
                        };
                        if let Some(sender) = reader_pending
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .remove(&id)
                        {
                            let result = match value.get("error") {
                                Some(error) => Err(error.clone()),
                                None => Ok(value.get("result").cloned().unwrap_or(Value::Null)),
                            };
                            let _ = sender.send(result);
                        }
                    }
                    (None, Some("session/update")) => {
                        let update = value.pointer("/params/update");
                        if update
                            .and_then(|update| update.get("sessionUpdate"))
                            .and_then(Value::as_str)
                            == Some("agent_message_chunk")
                        {
                            if let Some(text) = update
                                .and_then(|update| update.pointer("/content/text"))
                                .and_then(Value::as_str)
                            {
                                let mut collected = reader_text
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                                collected.push_str(text);
                            }
                        }
                    }
                    _ => {}
                }
            }
        });
        let stderr = tokio::spawn(async move {
            let Some(stderr) = stderr_pipe else {
                return;
            };
            let mut reader = BufReader::new(stderr);
            let mut line = String::new();
            let mut total = 0usize;
            while let Ok(read) = reader.read_line(&mut line).await {
                if read == 0 || total > 8_192 {
                    break;
                }
                total += read;
                line.clear();
            }
        });
        Ok(Self {
            child,
            stdin,
            pending,
            next_id: AtomicU64::new(1),
            text,
            reader,
            stderr,
        })
    }

    async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (sender, receiver) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(id, sender);
        send_line(
            &self.stdin,
            &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}),
        )
        .await;
        match tokio::time::timeout(timeout, receiver).await {
            Ok(Ok(Ok(result))) => Ok(result),
            Ok(Ok(Err(error))) => Err(format!(
                "{method} failed: {}",
                error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("agent error")
            )),
            Ok(Err(_)) => Err(format!("{method} response channel closed")),
            Err(_) => Err(format!("{method} timed out")),
        }
    }

    async fn notify(&self, method: &str, params: Value) {
        send_line(
            &self.stdin,
            &json!({"jsonrpc": "2.0", "method": method, "params": params}),
        )
        .await;
    }

    async fn finish(mut self) {
        let _ = self.stdin.lock().await.shutdown().await;
        if tokio::time::timeout(Duration::from_secs(2), self.child.wait())
            .await
            .is_err()
        {
            let _ = self.child.kill().await;
        }
        let _ = self.reader.await;
        let _ = self.stderr.await;
    }
}

async fn send_line(stdin: &Arc<tokio::sync::Mutex<ChildStdin>>, value: &Value) {
    let Ok(mut line) = serde_json::to_vec(value) else {
        return;
    };
    line.push(b'\n');
    let _ = stdin.lock().await.write_all(&line).await;
}

fn credential_shaped(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    ["TOKEN", "SECRET", "PASSWORD", "CREDENTIAL", "API_KEY"]
        .iter()
        .any(|marker| upper.contains(marker))
        || upper.ends_with("_KEY")
}

#[derive(Clone)]
struct AcpSessionRecord {
    acp_session_id: String,
    cwd: PathBuf,
    name: String,
}

struct AcpTaskRecord {
    name: String,
    prompt: String,
    status: SubagentTaskStatus,
    output: String,
    started: Instant,
    duration: Option<Duration>,
}

/// Registry provider named `acp`.
pub struct AcpSubagentProvider {
    config: AcpSettings,
    parent: SessionHeader,
    inbox: Arc<Mutex<Inbox>>,
    sessions: Mutex<HashMap<SessionId, AcpSessionRecord>>,
    tasks: Mutex<HashMap<SessionId, CancellationToken>>,
    records: Arc<Mutex<HashMap<SessionId, AcpTaskRecord>>>,
}

impl AcpSubagentProvider {
    #[must_use]
    pub fn new(config: AcpSettings, parent: SessionHeader, inbox: Arc<Mutex<Inbox>>) -> Self {
        Self {
            config,
            parent,
            inbox,
            sessions: Mutex::new(HashMap::new()),
            tasks: Mutex::new(HashMap::new()),
            records: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn start_run(
        &self,
        child_id: SessionId,
        name: String,
        prompt: String,
        record: AcpSessionRecord,
        process: AcpProcess,
        delivery: Delivery,
        cancel: CancellationToken,
    ) -> SubagentRun {
        let (sender, receiver) = oneshot::channel();
        let run_cancel = cancel.clone();
        {
            self.tasks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(child_id, cancel.clone());
            self.records
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(
                    child_id,
                    AcpTaskRecord {
                        name: name.clone(),
                        prompt: truncate(&prompt, 2_000),
                        status: SubagentTaskStatus::Running,
                        output: String::new(),
                        started: Instant::now(),
                        duration: None,
                    },
                );
        }
        self.sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(child_id, record.clone());
        let inbox = self.inbox.clone();
        let records = self.records.clone();
        let text = process.text.clone();
        let record_name = name.clone();
        let acp_session = record.acp_session_id.clone();
        let task_cancel = cancel;
        tokio::spawn(async move {
            let started = Instant::now();
            let response = tokio::select! {
                _ = task_cancel.cancelled() => {
                    process.notify("session/cancel", json!({"sessionId": acp_session})).await;
                    None
                }
                response = process.request(
                    "session/prompt",
                    json!({
                        "sessionId": acp_session,
                        "prompt": [{"type": "text", "text": prompt}],
                    }),
                    PROMPT_TIMEOUT,
                ) => Some(response),
            };
            process.finish().await;
            let output = text
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            let stop_reason = match response {
                None => SubagentStopReason::Aborted,
                Some(Err(error)) => SubagentStopReason::Error {
                    code: ErrorCode::SubagentFailed,
                    message: truncate(&error, 1_000),
                },
                Some(Ok(value)) => map_stop_reason(
                    value
                        .get("stopReason")
                        .and_then(Value::as_str)
                        .unwrap_or("error"),
                ),
            };
            let result = SubagentResult {
                child_id,
                name: record_name,
                output,
                structured: None,
                usage: TokenUsage::default(),
                tool_uses: 0,
                stop_reason,
                duration: started.elapsed(),
            };
            if let Some(record) = records
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .get_mut(&child_id)
            {
                record.status = status_for(&result.stop_reason);
                record.output = truncate(&result.output, 2_000);
                record.duration = Some(result.duration);
            }
            if delivery == Delivery::Parent {
                inbox
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .submit_notice(notification(&result));
            }
            let _ = sender.send(result);
        });
        SubagentRun {
            child_id,
            name,
            cancel: run_cancel,
            result: receiver,
        }
    }
}

impl SubagentProvider for AcpSubagentProvider {
    fn capabilities(&self) -> SubagentCapabilities {
        SubagentCapabilities {
            agent_preset: false,
            output_schema: false,
            depth_limit: false,
        }
    }

    fn start<'a>(&'a self, request: SubagentStartRequest) -> SubagentFuture<'a> {
        Box::pin(async move {
            self.capabilities().check(&request)?;
            if request.prompt.trim().is_empty() || request.prompt.chars().count() > MAX_PROMPT_CHARS
            {
                return Err(SubagentError::Invalid(format!(
                    "prompt must be 1-{MAX_PROMPT_CHARS} characters"
                )));
            }
            let cwd = match &request.cwd {
                Some(cwd) if cwd.is_absolute() => cwd.clone(),
                Some(cwd) => Path::new(&self.parent.cwd).join(cwd),
                None => PathBuf::from(&self.parent.cwd),
            };
            let name = request
                .name
                .unwrap_or_else(|| format!("acp-{}", &uuid_like()[..8]));
            let process = AcpProcess::spawn(&self.config, &cwd).map_err(SubagentError::Agent)?;
            let _ = process
                .request(
                    "initialize",
                    json!({
                        "protocolVersion": 1,
                        "clientCapabilities": {
                            "fs": {"readTextFile": false, "writeTextFile": false},
                            "terminal": false,
                        }
                    }),
                    HANDSHAKE_TIMEOUT,
                )
                .await
                .map_err(SubagentError::Agent)?;
            let created = process
                .request(
                    "session/new",
                    json!({"cwd": display_path(&cwd), "mcpServers": []}),
                    HANDSHAKE_TIMEOUT,
                )
                .await
                .map_err(SubagentError::Agent)?;
            let acp_session_id = created
                .get("sessionId")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .ok_or_else(|| {
                    SubagentError::Agent("the ACP agent returned no session id".to_string())
                })?
                .to_string();
            let child_id = SessionId::new();
            let record = AcpSessionRecord {
                acp_session_id,
                cwd,
                name: name.clone(),
            };
            Ok(self.start_run(
                child_id,
                name,
                request.prompt,
                record,
                process,
                request.delivery,
                request.cancel,
            ))
        })
    }

    fn continue_session<'a>(&'a self, request: SubagentContinueRequest) -> SubagentFuture<'a> {
        Box::pin(async move {
            if request.fork {
                return Err(SubagentError::Invalid(
                    "the ACP subagent provider cannot fork a child".to_string(),
                ));
            }
            if request.prompt.trim().is_empty() || request.prompt.chars().count() > MAX_PROMPT_CHARS
            {
                return Err(SubagentError::Invalid(format!(
                    "prompt must be 1-{MAX_PROMPT_CHARS} characters"
                )));
            }
            let record = self
                .sessions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .get(&request.child_id)
                .cloned()
                .ok_or_else(|| {
                    SubagentError::Invalid(format!(
                        "ACP child {} is not resumable",
                        request.child_id
                    ))
                })?;
            let process =
                AcpProcess::spawn(&self.config, &record.cwd).map_err(SubagentError::Agent)?;
            process
                .request(
                    "initialize",
                    json!({
                        "protocolVersion": 1,
                        "clientCapabilities": {
                            "fs": {"readTextFile": false, "writeTextFile": false},
                            "terminal": false,
                        }
                    }),
                    HANDSHAKE_TIMEOUT,
                )
                .await
                .map_err(SubagentError::Agent)?;
            process
                .request(
                    "session/load",
                    json!({
                        "sessionId": record.acp_session_id,
                        "cwd": display_path(&record.cwd),
                        "mcpServers": [],
                    }),
                    HANDSHAKE_TIMEOUT,
                )
                .await
                .map_err(SubagentError::Agent)?;
            let record_name = record.name.clone();
            Ok(self.start_run(
                request.child_id,
                record_name,
                request.prompt,
                record,
                process,
                request.delivery,
                request.cancel,
            ))
        })
    }

    fn tasks(&self) -> Vec<SubagentTaskView> {
        let records = self
            .records
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        records
            .iter()
            .map(|(id, record)| SubagentTaskView {
                id: *id,
                name: record.name.clone(),
                prompt: record.prompt.clone(),
                status: record.status,
                output: record.output.clone(),
                usage: TokenUsage::default(),
                tool_uses: 0,
                duration_ms: record
                    .duration
                    .unwrap_or_else(|| record.started.elapsed())
                    .as_millis(),
                last_activity: None,
                recent_tools: Vec::new(),
                interrupted: false,
            })
            .collect()
    }

    fn stop_task(&self, id: SessionId) -> bool {
        self.tasks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&id)
            .is_some_and(|token| {
                token.cancel();
                true
            })
    }
}

fn status_for(reason: &SubagentStopReason) -> SubagentTaskStatus {
    match reason {
        SubagentStopReason::Completed => SubagentTaskStatus::Completed,
        SubagentStopReason::Aborted => SubagentTaskStatus::Aborted,
        SubagentStopReason::Error { .. } => SubagentTaskStatus::Error,
        SubagentStopReason::Blocked(_) => SubagentTaskStatus::Blocked,
        SubagentStopReason::MaxTokens => SubagentTaskStatus::MaxTokens,
        SubagentStopReason::MaxTurns => SubagentTaskStatus::MaxTurns,
    }
}

fn map_stop_reason(reason: &str) -> SubagentStopReason {
    match reason {
        "end_turn" => SubagentStopReason::Completed,
        "max_tokens" => SubagentStopReason::MaxTokens,
        "cancelled" => SubagentStopReason::Aborted,
        other => SubagentStopReason::Error {
            code: ErrorCode::SubagentFailed,
            message: format!("ACP child stopped: {other}"),
        },
    }
}

fn display_path(path: &Path) -> String {
    aox_types::display_path(path)
}

fn truncate(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

fn uuid_like() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("{now:032x}")
}

fn notification(result: &SubagentResult) -> Message {
    Message::new(
        MessageRole::User,
        MessageSource::Plugin {
            name: aox_subagent::NOTIFICATION_SOURCE.to_string(),
        },
        vec![ContentBlock::text(format!(
            "Subagent \"{}\" {}.",
            result.name,
            result.stop_reason.label()
        ))],
    )
}
