//! Out-of-process subagent provider speaking the Agent Client Protocol.
//!
//! Each run starts a fresh child process, drives `initialize`/`session/new`
//! (or `session/load` when resuming), sends one `session/prompt`, collects
//! committed agent text chunks, and maps the child's stop reason. Permission
//! requests are answered by configuration, never by a human.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aox_agent::Inbox;
use aox_config::{AcpPermission, AcpSettings};
use aox_sandbox::{SandboxExecutionPolicy, SandboxMode, SandboxProvider};
use aox_session::SessionHeader;
use aox_subagent::{
    Delivery, SubagentCapabilities, SubagentContinueRequest, SubagentError, SubagentFuture,
    SubagentProvider, SubagentResult, SubagentRun, SubagentStartRequest, SubagentStopReason,
    SubagentTaskStatus, SubagentTaskView,
};
use aox_types::{
    ContentBlock, ErrorCode, Message, MessageId, MessageRole, MessageSource, SessionId, TokenUsage,
};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

const MAX_PROMPT_CHARS: usize = 16_000;
const MAX_RECORDS: usize = 64;
const MAX_RECENT_TOOLS: usize = 5;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
const PROMPT_TIMEOUT: Duration = Duration::from_secs(600);

const SAFE_ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "PATHEXT",
    "SYSTEMROOT",
    "SYSTEMDRIVE",
    "WINDIR",
    "COMSPEC",
    "TEMP",
    "TMP",
    "TMPDIR",
    "USERPROFILE",
    "HOME",
    "APPDATA",
    "LOCALAPPDATA",
    "PROGRAMDATA",
    "PROGRAMFILES",
    "PROGRAMFILES(X86)",
    "COMMONPROGRAMFILES",
    "NUMBER_OF_PROCESSORS",
    "PROCESSOR_ARCHITECTURE",
    "OS",
    "USERNAME",
    "USERDOMAIN",
    "LOGONSERVER",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TERM",
    "TZ",
];

type PendingMap = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, Value>>>>>;

#[derive(Default)]
struct AcpStreamStats {
    text: String,
    tool_uses: usize,
    recent_tools: Vec<String>,
    last_activity: Option<String>,
    usage: TokenUsage,
}

struct AcpProcess {
    child: Child,
    stdin: Arc<tokio::sync::Mutex<ChildStdin>>,
    pending: PendingMap,
    next_id: AtomicU64,
    stats: Arc<Mutex<AcpStreamStats>>,
    reader: tokio::task::JoinHandle<()>,
    stderr: tokio::task::JoinHandle<()>,
}

fn resolve_command(command: &str, cwd: &Path) -> Result<PathBuf, String> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return Err("ACP command is empty".to_string());
    }
    let path = Path::new(trimmed);
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else if path.components().count() > 1 {
        cwd.join(path)
    } else if let Some(found) = find_on_path(trimmed) {
        found
    } else {
        return Err(format!("ACP command not found on PATH: {trimmed}"));
    };
    #[cfg(windows)]
    if candidate
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("bat") || ext.eq_ignore_ascii_case("cmd"))
    {
        return Err("batch launchers cannot be used as ACP agents".to_string());
    }
    if !candidate.is_file() {
        return Err(format!(
            "ACP command does not exist: {}",
            candidate.display()
        ));
    }
    Ok(candidate)
}

fn find_on_path(command: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let direct = dir.join(command);
        if direct.is_file() {
            return Some(direct);
        }
        #[cfg(windows)]
        {
            if Path::new(command).extension().is_none() {
                let exe = dir.join(format!("{command}.exe"));
                if exe.is_file() {
                    return Some(exe);
                }
            }
        }
    }
    None
}

impl AcpProcess {
    fn spawn(
        config: &AcpSettings,
        workspace: &Path,
        cwd: &Path,
        session_id: SessionId,
        sandbox: &dyn SandboxProvider,
        sandbox_mode: SandboxMode,
    ) -> Result<Self, String> {
        let resolved = resolve_command(&config.command, cwd)?;
        let mut argv = vec![resolved.to_string_lossy().to_string()];
        argv.extend(config.args.iter().cloned());
        let launch_argv = if sandbox_mode == SandboxMode::DangerFullAccess {
            argv
        } else {
            let policy =
                SandboxExecutionPolicy::new(sandbox_mode, workspace).with_session(Some(session_id));
            sandbox
                .confine_stdio(&argv, &policy)
                .map_err(|error| format!("ACP sandbox is unavailable: {error}"))?
                .argv
        };
        let mut command = tokio::process::Command::new(&launch_argv[0]);
        command
            .args(&launch_argv[1..])
            .current_dir(cwd)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .env_clear();
        for (name, value) in std::env::vars_os() {
            let key = name.to_string_lossy();
            if SAFE_ENV_ALLOWLIST
                .iter()
                .any(|allowed| allowed.eq_ignore_ascii_case(&key))
            {
                command.env(&name, value);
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
        let stats = Arc::new(Mutex::new(AcpStreamStats::default()));
        let permission = config.permission;
        let reader_stdin = stdin.clone();
        let reader_pending = pending.clone();
        let reader_stats = stats.clone();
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
                                                Some("allow_once")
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
                        let update_kind = update
                            .and_then(|update| update.get("sessionUpdate"))
                            .and_then(Value::as_str);
                        match update_kind {
                            Some("agent_message_chunk") => {
                                if let Some(text) = update
                                    .and_then(|update| update.pointer("/content/text"))
                                    .and_then(Value::as_str)
                                {
                                    let mut collected = reader_stats
                                        .lock()
                                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                                    collected.text.push_str(text);
                                }
                            }
                            Some("tool_call") => {
                                let tool = update
                                    .and_then(|update| {
                                        update
                                            .get("title")
                                            .or_else(|| update.get("name"))
                                            .and_then(Value::as_str)
                                    })
                                    .unwrap_or("tool");
                                let mut collected = reader_stats
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                                collected.tool_uses = collected.tool_uses.saturating_add(1);
                                collected.last_activity = Some(format!("tool {tool}"));
                                collected.recent_tools.push(tool.to_string());
                                if collected.recent_tools.len() > MAX_RECENT_TOOLS {
                                    let overflow = collected.recent_tools.len() - MAX_RECENT_TOOLS;
                                    collected.recent_tools.drain(..overflow);
                                }
                            }
                            Some("usage_update") => {
                                if let Some(usage) = update.and_then(parse_acp_usage) {
                                    let mut collected = reader_stats
                                        .lock()
                                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                                    collected.usage = usage;
                                }
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            let pending = std::mem::take(
                &mut *reader_pending
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()),
            );
            for (_, sender) in pending {
                let _ = sender.send(Err(json!({"message": "ACP process exited"})));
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
            stats,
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

fn parse_acp_usage(value: &Value) -> Option<TokenUsage> {
    let usage = value.get("usage").unwrap_or(value);
    let input = usage
        .get("inputTokens")
        .or_else(|| usage.get("input_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output = usage
        .get("outputTokens")
        .or_else(|| usage.get("output_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_read = usage
        .get("cacheReadTokens")
        .or_else(|| usage.get("cache_read_input_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_write = usage
        .get("cacheWriteTokens")
        .or_else(|| usage.get("cache_creation_input_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    (input > 0 || output > 0 || cache_read > 0 || cache_write > 0).then_some(TokenUsage {
        input_tokens: input,
        output_tokens: output,
        cache_read_input_tokens: cache_read,
        cache_creation_input_tokens: cache_write,
        reasoning_tokens: 0,
    })
}

async fn send_line(stdin: &Arc<tokio::sync::Mutex<ChildStdin>>, value: &Value) {
    let Ok(mut line) = serde_json::to_vec(value) else {
        return;
    };
    line.push(b'\n');
    let _ = stdin.lock().await.write_all(&line).await;
}

#[derive(Clone)]
struct AcpSessionRecord {
    acp_session_id: String,
    cwd: PathBuf,
    name: String,
}

struct AcpTaskRecord {
    name: String,
    run_seq: u64,
    prompt: String,
    status: SubagentTaskStatus,
    output: String,
    usage: TokenUsage,
    tool_uses: usize,
    recent_tools: Vec<String>,
    last_activity: Option<String>,
    started: Instant,
    duration: Option<Duration>,
}

struct AcpActiveSlot {
    active: Arc<AtomicUsize>,
    armed: bool,
}

impl AcpActiveSlot {
    fn acquire(active: &Arc<AtomicUsize>, max_active: usize) -> Result<Self, SubagentError> {
        let previous = active.fetch_add(1, Ordering::SeqCst);
        if previous >= max_active {
            active.fetch_sub(1, Ordering::SeqCst);
            return Err(SubagentError::Capacity);
        }
        Ok(Self {
            active: active.clone(),
            armed: true,
        })
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for AcpActiveSlot {
    fn drop(&mut self) {
        if self.armed {
            self.active.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

struct AcpTaskGuard {
    active: Arc<AtomicUsize>,
    tasks: Arc<Mutex<HashMap<SessionId, CancellationToken>>>,
    id: SessionId,
}

impl Drop for AcpTaskGuard {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::SeqCst);
        self.tasks
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.id);
    }
}

fn prune_acp_records(
    records: &mut HashMap<SessionId, AcpTaskRecord>,
    sessions: &mut HashMap<SessionId, AcpSessionRecord>,
) {
    if records.len() <= MAX_RECORDS {
        return;
    }
    let mut finished = records
        .iter()
        .filter(|(_, record)| record.status != SubagentTaskStatus::Running)
        .map(|(id, record)| (*id, record.started))
        .collect::<Vec<_>>();
    finished.sort_by_key(|(_, started)| *started);
    let remove_count = records.len().saturating_sub(MAX_RECORDS);
    for (id, _) in finished.into_iter().take(remove_count) {
        records.remove(&id);
        sessions.remove(&id);
    }
}

/// Registry provider named `acp`.
pub struct AcpSubagentProvider {
    config: AcpSettings,
    parent: SessionHeader,
    inbox: Arc<Mutex<Inbox>>,
    sandbox: Arc<dyn SandboxProvider>,
    sandbox_mode: SandboxMode,
    max_active: usize,
    active: Arc<AtomicUsize>,
    closed: Arc<AtomicBool>,
    sessions: Arc<Mutex<HashMap<SessionId, AcpSessionRecord>>>,
    tasks: Arc<Mutex<HashMap<SessionId, CancellationToken>>>,
    records: Arc<Mutex<HashMap<SessionId, AcpTaskRecord>>>,
    handles: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
}

impl AcpSubagentProvider {
    #[must_use]
    pub fn new(config: AcpSettings, parent: SessionHeader, inbox: Arc<Mutex<Inbox>>) -> Self {
        Self {
            config,
            parent,
            inbox,
            sandbox: aox_sandbox::default_provider(),
            sandbox_mode: SandboxMode::WorkspaceWrite,
            max_active: 8,
            active: Arc::new(AtomicUsize::new(0)),
            closed: Arc::new(AtomicBool::new(false)),
            sessions: Arc::new(Mutex::new(HashMap::new())),
            tasks: Arc::new(Mutex::new(HashMap::new())),
            records: Arc::new(Mutex::new(HashMap::new())),
            handles: Arc::new(Mutex::new(Vec::new())),
        }
    }

    #[must_use]
    pub fn with_sandbox(mut self, sandbox: Arc<dyn SandboxProvider>, mode: SandboxMode) -> Self {
        self.sandbox = sandbox;
        self.sandbox_mode = mode;
        self
    }

    #[must_use]
    pub fn with_max_active(mut self, max_active: usize) -> Self {
        self.max_active = max_active.clamp(1, 32);
        self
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
        mut slot: AcpActiveSlot,
    ) -> SubagentRun {
        let (sender, receiver) = oneshot::channel();
        let run_cancel = cancel.clone();
        let run_seq = {
            self.tasks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(child_id, cancel.clone());
            let mut records = self
                .records
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let next_seq = records
                .get(&child_id)
                .map_or(1, |existing| existing.run_seq.saturating_add(1));
            records.insert(
                child_id,
                AcpTaskRecord {
                    name: name.clone(),
                    run_seq: next_seq,
                    prompt: truncate(&prompt, 2_000),
                    status: SubagentTaskStatus::Running,
                    output: String::new(),
                    usage: TokenUsage::default(),
                    tool_uses: 0,
                    recent_tools: Vec::new(),
                    last_activity: None,
                    started: Instant::now(),
                    duration: None,
                },
            );
            next_seq
        };
        self.sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(child_id, record.clone());
        let inbox = self.inbox.clone();
        let records = self.records.clone();
        let sessions = self.sessions.clone();
        let guard = AcpTaskGuard {
            active: self.active.clone(),
            tasks: self.tasks.clone(),
            id: child_id,
        };
        slot.disarm();
        let stats = process.stats.clone();
        let record_name = name.clone();
        let acp_session = record.acp_session_id.clone();
        let task_cancel = cancel;
        let handle = tokio::spawn(async move {
            let _guard = guard;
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
            let collected = stats
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let output = collected.text.clone();
            let tool_uses = collected.tool_uses;
            let recent_tools = collected.recent_tools.clone();
            let last_activity = collected.last_activity.clone();
            let mut usage = collected.usage;
            drop(collected);
            let stop_reason = match response {
                None => SubagentStopReason::Aborted,
                Some(Err(error)) => SubagentStopReason::Error {
                    code: ErrorCode::SubagentFailed,
                    message: truncate(&error, 1_000),
                },
                Some(Ok(value)) => {
                    if let Some(parsed) = parse_acp_usage(&value) {
                        usage = parsed;
                    }
                    map_stop_reason(
                        value
                            .get("stopReason")
                            .and_then(Value::as_str)
                            .unwrap_or("error"),
                    )
                }
            };
            let result = SubagentResult {
                child_id,
                name: record_name,
                output,
                structured: None,
                usage,
                tool_uses,
                stop_reason,
                duration: started.elapsed(),
                run_seq,
            };
            {
                let mut records_guard = records
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let mut sessions_guard = sessions
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if let Some(record) = records_guard.get_mut(&child_id) {
                    record.status = status_for(&result.stop_reason);
                    record.output = truncate(&result.output, 8_000);
                    record.usage = result.usage;
                    record.tool_uses = result.tool_uses;
                    record.recent_tools = recent_tools;
                    record.last_activity = last_activity;
                    record.duration = Some(result.duration);
                }
                prune_acp_records(&mut records_guard, &mut sessions_guard);
            }
            if delivery == Delivery::Parent {
                inbox
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .submit_notice(notification(&result));
            }
            let _ = sender.send(result);
        });
        let mut handles = self
            .handles
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        handles.retain(|existing| !existing.is_finished());
        handles.push(handle);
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
            isolation: false,
        }
    }

    fn start<'a>(&'a self, request: SubagentStartRequest) -> SubagentFuture<'a> {
        Box::pin(async move {
            if self.closed.load(Ordering::Acquire) {
                return Err(SubagentError::Cancelled);
            }
            self.capabilities().check(&request)?;
            if request.prompt.trim().is_empty() || request.prompt.chars().count() > MAX_PROMPT_CHARS
            {
                return Err(SubagentError::Invalid(format!(
                    "prompt must be 1-{MAX_PROMPT_CHARS} characters"
                )));
            }
            let slot = AcpActiveSlot::acquire(&self.active, self.max_active)?;
            let cwd = match &request.cwd {
                Some(cwd) if cwd.is_absolute() => cwd.clone(),
                Some(cwd) => Path::new(&self.parent.cwd).join(cwd),
                None => PathBuf::from(&self.parent.cwd),
            };
            let name = request
                .name
                .unwrap_or_else(|| format!("acp-{}", &uuid_like()[..8]));
            let child_id = SessionId::new();
            let process = AcpProcess::spawn(
                &self.config,
                Path::new(&self.parent.cwd),
                &cwd,
                child_id,
                self.sandbox.as_ref(),
                self.sandbox_mode,
            )
            .map_err(SubagentError::Agent)?;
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
                slot,
            ))
        })
    }

    fn continue_session<'a>(&'a self, request: SubagentContinueRequest) -> SubagentFuture<'a> {
        Box::pin(async move {
            if self.closed.load(Ordering::Acquire) {
                return Err(SubagentError::Cancelled);
            }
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
            let slot = AcpActiveSlot::acquire(&self.active, self.max_active)?;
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
            let process = AcpProcess::spawn(
                &self.config,
                Path::new(&self.parent.cwd),
                &record.cwd,
                request.child_id,
                self.sandbox.as_ref(),
                self.sandbox_mode,
            )
            .map_err(SubagentError::Agent)?;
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
                slot,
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
                run_seq: record.run_seq,
                prompt: record.prompt.clone(),
                status: record.status,
                output: record.output.clone(),
                usage: record.usage,
                tool_uses: record.tool_uses,
                duration_ms: record
                    .duration
                    .unwrap_or_else(|| record.started.elapsed())
                    .as_millis(),
                last_activity: record.last_activity.clone(),
                recent_tools: record.recent_tools.clone(),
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

    fn shutdown_provider(
        &self,
        timeout: Duration,
    ) -> Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            self.closed.store(true, Ordering::Release);
            let tokens: Vec<CancellationToken> = self
                .tasks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .values()
                .cloned()
                .collect();
            for token in tokens {
                token.cancel();
            }
            let handles = std::mem::take(
                &mut *self
                    .handles
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()),
            );
            let deadline = tokio::time::Instant::now() + timeout;
            for handle in handles {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    handle.abort();
                } else if tokio::time::timeout(remaining, handle).await.is_err() {
                    break;
                }
            }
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
    let summary = truncate(result.output.trim(), 4_000);
    let body = if summary.is_empty() {
        format!(
            "Subagent \"{}\" {}.",
            result.name,
            result.stop_reason.label()
        )
    } else {
        format!(
            "Subagent \"{}\" {}.\n\n{}",
            result.name,
            result.stop_reason.label(),
            summary
        )
    };
    let mut message = Message::new(
        MessageRole::User,
        MessageSource::Plugin {
            name: aox_subagent::NOTIFICATION_SOURCE.to_string(),
        },
        vec![ContentBlock::text(body)],
    );
    message.id = MessageId::from_seed(format!(
        "subagent-notice:{}:{}",
        result.child_id, result.run_seq
    ));
    message.is_error = !result.stop_reason.is_completed();
    message
}
