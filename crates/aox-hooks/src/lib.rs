//! Declarative lifecycle hooks.
//!
//! Hooks are trusted user configuration. A hook may deny or ask; it can never
//! override a policy deny or an existing approval requirement. Failed,
//! malformed, or timed-out hooks are advisory warnings, not decisions.
//!
//! Three executors share one JSON protocol: a shell command, an HTTP POST, and
//! an injected prompt evaluator. A command hook that emits `{"async":true}`
//! early keeps running; its later output is queued for bounded injection
//! instead of deciding the current call.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aox_types::{is_private_address, normalized_host};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const MAX_STDOUT_BYTES: u64 = 64 * 1024;
const MAX_STDERR_BYTES: u64 = 8 * 1024;
const MAX_ADDITIONAL_CONTEXT_BYTES: usize = 4 * 1024;
const MAX_REPORT_CONTEXT_BYTES: usize = 8 * 1024;
const MAX_UPDATED_INPUT_BYTES: usize = 64 * 1024;
const MAX_WATCH_PATHS: usize = 64;
const MAX_ASYNC_RESULTS: usize = 16;
const MAX_ASYNC_RESULT_BYTES: usize = 4 * 1024;
pub const DEFAULT_TIMEOUT_MS: u64 = 10_000;
pub const MAX_TIMEOUT_MS: u64 = 60_000;
pub const DEFAULT_ASYNC_TIMEOUT_MS: u64 = 15_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    PreToolUse,
    PostToolUse,
    PostToolUseFailure,
    UserPromptSubmit,
    SessionStart,
    SessionEnd,
    Stop,
    SubagentStop,
    PreCompact,
    PostCompact,
    PermissionRequest,
    Notification,
    CwdChanged,
    FileChanged,
    Elicitation,
}

/// An HTTP hook target. Header values may reference environment variables
/// named in `allowed_env_vars`; other references resolve to an empty string,
/// and CR/LF/NUL bytes are stripped before the header is sent.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HttpHook {
    pub url: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_env_vars: Vec<String>,
    /// Permit loopback, private, link-local, and unspecified addresses. Off by
    /// default so a managed hook cannot be pointed at an internal metadata
    /// service.
    #[serde(default)]
    pub allow_private: bool,
}

/// A prompt hook evaluated by the host model. `$ARGUMENTS` is replaced with
/// the JSON hook input; the runner must return `{"ok": true}` or
/// `{"ok": false, "reason": "..."}`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PromptHook {
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HookConfig {
    pub event: HookEvent,
    /// Stable identity used by profile capability lists. Plugin hooks receive
    /// a host-assigned `plugin:<id>/<path>#<index>` id and cannot override it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Tool name, a `prefix*` pattern, or `*`; unset matches every tool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matcher: Option<String>,
    /// PowerShell command on Windows (`sh -c` elsewhere). Exactly one of
    /// `command`, `http`, and `prompt` must be set.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http: Option<HttpHook>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<PromptHook>,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
}

impl HookConfig {
    fn matches(&self, event: HookEvent, tool_name: Option<&str>) -> bool {
        self.event == event && matcher_matches(self.matcher.as_deref(), tool_name)
    }
}

fn default_timeout_ms() -> u64 {
    DEFAULT_TIMEOUT_MS
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HookDecisionKind {
    Allow,
    Ask,
    Deny,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct HookRun {
    pub hook: usize,
    pub decision: Option<HookDecisionKind>,
    pub reason: Option<String>,
    pub warning: Option<String>,
    pub elapsed_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct HookReport {
    /// Strongest deny/ask decision; an allow is recorded but has no effect on
    /// tool policy. `has_allow` reports whether any hook explicitly allowed.
    pub decision: Option<HookDecisionKind>,
    pub reason: Option<String>,
    /// Programmatic result a hook returned under `output` (or `elicitation`).
    /// Only servicing code that understands the event consumes it.
    pub output: Option<Value>,
    /// Context a hook asked the model to see, bounded per hook and per report.
    pub additional_context: Vec<String>,
    /// Replacement tool input from a PreToolUse hook; the agent re-validates it.
    pub updated_input: Option<Value>,
    /// Absolute paths whose changes should fire FileChanged hooks.
    pub watch_paths: Vec<PathBuf>,
    /// A Stop hook can forbid closing the turn while work remains; the budget
    /// continuation must then leave the turn open.
    pub prevent_continuation: bool,
    pub stop_reason: Option<String>,
    pub runs: Vec<HookRun>,
}

impl HookReport {
    #[must_use]
    pub fn is_deny(&self) -> bool {
        self.decision == Some(HookDecisionKind::Deny)
    }

    #[must_use]
    pub fn ask_reason(&self) -> Option<&str> {
        (self.decision == Some(HookDecisionKind::Ask))
            .then_some(self.reason.as_deref())
            .flatten()
    }

    #[must_use]
    pub fn has_allow(&self) -> bool {
        self.runs
            .iter()
            .any(|run| run.decision == Some(HookDecisionKind::Allow))
    }
}

/// A delivered response from an async command hook.
#[derive(Clone, Debug, PartialEq)]
pub struct AsyncHookResult {
    pub hook: usize,
    pub decision: Option<HookDecisionKind>,
    pub reason: Option<String>,
    pub additional_context: Option<String>,
    pub warning: Option<String>,
}

/// Runs a prompt hook through the host model. Implementations are synchronous
/// because the registry executes inside a blocking task.
pub trait PromptHookRunner: Send + Sync + std::fmt::Debug {
    /// Returns the hook's JSON response, normally `{"ok": bool, "reason": ...}`.
    /// `model` is the hook's optional override.
    fn run(&self, model: Option<&str>, condition: &str, payload: &Value) -> Result<Value, String>;
}

/// Managed constraints applied to HTTP hooks at execution time.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HookPolicy {
    #[serde(default = "default_true")]
    pub allow_http: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_http_urls: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_http_env_vars: Vec<String>,
    #[serde(default)]
    pub allow_private_urls: bool,
    #[serde(default)]
    pub allow_plaintext_http: bool,
}

fn default_true() -> bool {
    true
}

impl Default for HookPolicy {
    fn default() -> Self {
        Self {
            allow_http: true,
            allowed_http_urls: Vec::new(),
            allowed_http_env_vars: Vec::new(),
            allow_private_urls: false,
            allow_plaintext_http: false,
        }
    }
}

#[derive(Clone, Default)]
pub struct HookRegistry {
    hooks: Vec<HookConfig>,
    async_results: Arc<Mutex<VecDeque<AsyncHookResult>>>,
    prompt_runner: Option<Arc<dyn PromptHookRunner>>,
    policy: HookPolicy,
}

impl HookRegistry {
    #[must_use]
    pub fn new(hooks: Vec<HookConfig>) -> Self {
        Self {
            hooks,
            async_results: Arc::new(Mutex::new(VecDeque::new())),
            prompt_runner: None,
            policy: HookPolicy::default(),
        }
    }

    #[must_use]
    pub fn with_policy(mut self, policy: HookPolicy) -> Self {
        self.policy = policy;
        self
    }

    #[must_use]
    pub fn with_prompt_runner(mut self, runner: Arc<dyn PromptHookRunner>) -> Self {
        self.prompt_runner = Some(runner);
        self
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.hooks.is_empty()
    }

    #[must_use]
    pub fn hooks(&self) -> &[HookConfig] {
        &self.hooks
    }

    /// Runs matching hooks in order and merges their decisions. Deny wins over
    /// ask; an allow never becomes the report decision.
    pub fn run(&self, event: HookEvent, tool_name: Option<&str>, payload: &Value) -> HookReport {
        let mut report = HookReport::default();
        let mut deny_reason = None;
        let mut ask_reason = None;
        let mut used_context = 0usize;
        for (index, hook) in self.hooks.iter().enumerate() {
            if !hook.matches(event, tool_name) {
                continue;
            }
            let started = Instant::now();
            let outcome = self.execute(index, hook, event, payload);
            let elapsed_ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
            match outcome {
                Ok(None) => {}
                Ok(Some(result)) => {
                    report.runs.push(HookRun {
                        hook: index,
                        decision: result.decision,
                        reason: result.reason.clone(),
                        warning: None,
                        elapsed_ms,
                    });
                    if result.output.is_some() {
                        report.output = result.output;
                    }
                    if result.prevent_continuation {
                        report.prevent_continuation = true;
                    }
                    if result.stop_reason.is_some() {
                        report.stop_reason = result.stop_reason;
                    }
                    if let Some(context) = result.additional_context {
                        if used_context.saturating_add(context.len()) <= MAX_REPORT_CONTEXT_BYTES {
                            used_context = used_context.saturating_add(context.len());
                            report.additional_context.push(context);
                        }
                    }
                    if let Some(patch) = result.updated_input {
                        merge_updated_input(&mut report.updated_input, patch);
                    }
                    for path in result.watch_paths {
                        if report.watch_paths.len() < MAX_WATCH_PATHS
                            && !report.watch_paths.contains(&path)
                        {
                            report.watch_paths.push(path);
                        }
                    }
                    match result.decision {
                        Some(HookDecisionKind::Deny) => {
                            deny_reason = result.reason.or(deny_reason);
                        }
                        Some(HookDecisionKind::Ask) => {
                            ask_reason = result.reason.or(ask_reason);
                        }
                        Some(HookDecisionKind::Allow) | None => {}
                    }
                }
                Err(warning) => report.runs.push(HookRun {
                    hook: index,
                    decision: None,
                    reason: None,
                    warning: Some(warning),
                    elapsed_ms,
                }),
            }
        }
        if deny_reason.is_some()
            || report
                .runs
                .iter()
                .any(|run| run.decision == Some(HookDecisionKind::Deny))
        {
            report.decision = Some(HookDecisionKind::Deny);
            report.reason = deny_reason;
        } else if ask_reason.is_some()
            || report
                .runs
                .iter()
                .any(|run| run.decision == Some(HookDecisionKind::Ask))
        {
            report.decision = Some(HookDecisionKind::Ask);
            report.reason = ask_reason;
        }
        report
    }

    /// Returns the number of completed async hook results currently queued.
    #[must_use]
    pub fn async_len(&self) -> usize {
        self.async_results
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }

    /// Takes the queued async responses, leaving the queue empty. Results that
    /// arrive later remain available for the next drain.
    #[must_use]
    pub fn drain_async(&self) -> Vec<AsyncHookResult> {
        let mut queue = self
            .async_results
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        queue.drain(..).collect()
    }

    fn execute(
        &self,
        index: usize,
        hook: &HookConfig,
        event: HookEvent,
        payload: &Value,
    ) -> Result<Option<HookOutcome>, String> {
        match executor(hook)? {
            Executor::Command(command) => {
                self.execute_command(index, command, hook.timeout_ms, event, payload)
            }
            Executor::Http(http) => {
                execute_http(hook.timeout_ms, http, &self.policy, event, index, payload).map(Some)
            }
            Executor::Prompt(prompt) => {
                execute_prompt(prompt, self.prompt_runner.as_deref(), payload).map(Some)
            }
        }
    }

    fn execute_command(
        &self,
        index: usize,
        command: &str,
        timeout_ms: u64,
        event: HookEvent,
        payload: &Value,
    ) -> Result<Option<HookOutcome>, String> {
        let timeout = Duration::from_millis(timeout_ms.clamp(1, MAX_TIMEOUT_MS));
        let deadline = Instant::now() + timeout;
        let mut child = spawn(command)?;
        let stdin_writer = spawn_input_writer(&mut child, event, index, payload);
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| format!("hook {index} has no stdout pipe"))?;
        let stderr = child.stderr.take();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut total = 0usize;
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => {
                        total = total.saturating_add(read);
                        let _ = sender.send(Some(line));
                        if total as u64 >= MAX_STDOUT_BYTES {
                            break;
                        }
                    }
                }
            }
            let _ = sender.send(None);
        });
        let stderr_reader = std::thread::spawn(move || read_bounded(stderr, MAX_STDERR_BYTES));

        let first = match receive(&receiver, deadline) {
            Ok(line) => line,
            Err(message) => {
                kill_child_tree(&mut child);
                let _ = stdin_writer.join();
                return Err(message);
            }
        };
        if let Some(line) = first.as_deref() {
            if let Some(value) = parse_json_line(line) {
                if value.get("async").and_then(Value::as_bool) == Some(true) {
                    let async_timeout = value
                        .get("asyncTimeout")
                        .and_then(Value::as_u64)
                        .unwrap_or(DEFAULT_ASYNC_TIMEOUT_MS)
                        .clamp(1, MAX_TIMEOUT_MS);
                    self.spawn_async(
                        index,
                        child,
                        receiver,
                        stderr_reader,
                        stdin_writer,
                        async_timeout,
                    );
                    return Ok(None);
                }
            }
        }
        let mut stdout = first.unwrap_or_default();
        loop {
            match receive(&receiver, deadline) {
                Ok(Some(line)) => {
                    stdout.push_str(&line);
                    if stdout.len() as u64 >= MAX_STDOUT_BYTES {
                        break;
                    }
                }
                Ok(None) => break,
                Err(message) => {
                    kill_child_tree(&mut child);
                    let _ = stdin_writer.join();
                    return Err(message);
                }
            }
        }
        let status = match wait_child(&mut child, deadline) {
            Ok(status) => status,
            Err(message) => {
                let _ = stdin_writer.join();
                return Err(message);
            }
        };
        let _ = stdin_writer.join();
        let stderr = stderr_reader.join().unwrap_or_default();
        parse_output(index, &stdout, &stderr, status.code()).map(Some)
    }

    fn spawn_async(
        &self,
        index: usize,
        mut child: Child,
        receiver: Receiver<Option<String>>,
        stderr_reader: std::thread::JoinHandle<String>,
        stdin_writer: std::thread::JoinHandle<()>,
        async_timeout_ms: u64,
    ) {
        let queue = self.async_results.clone();
        std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_millis(async_timeout_ms);
            let mut stdout = String::new();
            let mut warning = None;
            loop {
                match receive(&receiver, deadline) {
                    Ok(Some(line)) => {
                        if stdout.len().saturating_add(line.len()) > MAX_ASYNC_RESULT_BYTES {
                            kill_child_tree(&mut child);
                            warning =
                                Some("async hook output exceeded the byte budget".to_string());
                            break;
                        }
                        stdout.push_str(&line);
                    }
                    Ok(None) => break,
                    Err(message) => {
                        kill_child_tree(&mut child);
                        warning = Some(message);
                        break;
                    }
                }
            }
            let status = if warning.is_some() {
                None
            } else {
                match wait_child(&mut child, deadline) {
                    Ok(status) => Some(status),
                    Err(message) => {
                        warning = Some(message);
                        None
                    }
                }
            };
            let _ = stdin_writer.join();
            let stderr = stderr_reader.join().unwrap_or_default();
            let result = if let Some(warning) = warning {
                AsyncHookResult {
                    hook: index,
                    decision: None,
                    reason: None,
                    additional_context: None,
                    warning: Some(warning),
                }
            } else {
                match parse_output(index, &stdout, &stderr, status.and_then(|s| s.code())) {
                    Ok(outcome) => AsyncHookResult {
                        hook: index,
                        decision: outcome.decision,
                        reason: outcome.reason,
                        additional_context: outcome
                            .additional_context
                            .map(|context| truncate(&context, MAX_ASYNC_RESULT_BYTES)),
                        warning: None,
                    },
                    Err(message) => AsyncHookResult {
                        hook: index,
                        decision: None,
                        reason: None,
                        additional_context: None,
                        warning: Some(message),
                    },
                }
            };
            let mut queue = queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            while queue.len() >= MAX_ASYNC_RESULTS {
                queue.pop_front();
            }
            queue.push_back(result);
        });
    }
}

#[derive(Default)]
struct HookOutcome {
    decision: Option<HookDecisionKind>,
    reason: Option<String>,
    output: Option<Value>,
    additional_context: Option<String>,
    updated_input: Option<Value>,
    watch_paths: Vec<PathBuf>,
    prevent_continuation: bool,
    stop_reason: Option<String>,
}

enum Executor<'a> {
    Command(&'a str),
    Http(&'a HttpHook),
    Prompt(&'a PromptHook),
}

fn executor(hook: &HookConfig) -> Result<Executor<'_>, String> {
    match (
        hook.command.trim().is_empty(),
        hook.http.as_ref(),
        hook.prompt.as_ref(),
    ) {
        (false, None, None) => Ok(Executor::Command(&hook.command)),
        (true, Some(http), None) => Ok(Executor::Http(http)),
        (true, None, Some(prompt)) => Ok(Executor::Prompt(prompt)),
        _ => Err("hook must configure exactly one of command, http, or prompt".to_string()),
    }
}

fn spawn(command: &str) -> Result<Child, String> {
    let mut cmd = shell_command(command);
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd.spawn()
        .map_err(|error| format!("hook failed to start: {error}"))
}

fn spawn_input_writer(
    child: &mut Child,
    event: HookEvent,
    index: usize,
    payload: &Value,
) -> std::thread::JoinHandle<()> {
    let mut stdin_payload = serde_json::to_vec(&serde_json::json!({
        "event": event,
        "hook": index,
        "payload": payload,
    }))
    .unwrap_or_default();
    stdin_payload.push(b'\n');
    let stdin = child.stdin.take();
    std::thread::spawn(move || {
        if let Some(mut stdin) = stdin {
            let _ = stdin.write_all(&stdin_payload);
            let _ = stdin.flush();
        }
    })
}

fn kill_child_tree(child: &mut Child) {
    let pid = child.id();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        if let Some(root) = std::env::var_os("SystemRoot") {
            let taskkill = PathBuf::from(root).join("System32").join("taskkill.exe");
            let _ = Command::new(taskkill)
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(0x0800_0000)
                .status();
        }
    }
    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .args(["-KILL", &format!("-{pid}")])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn merge_updated_input(target: &mut Option<Value>, patch: Value) {
    match (target, patch) {
        (Some(Value::Object(existing)), Value::Object(next)) => {
            let mut merged = existing.clone();
            for (key, value) in next {
                merged.insert(key, value);
            }
            if serde_json::to_vec(&merged).is_ok_and(|bytes| bytes.len() <= MAX_UPDATED_INPUT_BYTES)
            {
                *existing = merged;
            }
        }
        (slot, patch) => {
            *slot = Some(patch);
        }
    }
}

fn receive(
    receiver: &Receiver<Option<String>>,
    deadline: Instant,
) -> Result<Option<String>, String> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err("hook timed out".to_string());
    }
    match receiver.recv_timeout(remaining) {
        Ok(line) => Ok(line),
        Err(RecvTimeoutError::Timeout) => Err("hook timed out".to_string()),
        Err(RecvTimeoutError::Disconnected) => Ok(None),
    }
}

fn wait_child(child: &mut Child, deadline: Instant) -> Result<std::process::ExitStatus, String> {
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if Instant::now() >= deadline => {
                kill_child_tree(child);
                return Err("hook timed out".to_string());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
            Err(error) => {
                kill_child_tree(child);
                return Err(format!("hook wait failed: {error}"));
            }
        }
    }
}

fn read_bounded(reader: Option<std::process::ChildStderr>, limit: u64) -> String {
    let Some(reader) = reader else {
        return String::new();
    };
    let mut bytes = Vec::new();
    let _ = reader.take(limit).read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).trim().to_string()
}

fn parse_json_line(line: &str) -> Option<Value> {
    serde_json::from_str(line.trim()).ok()
}

fn parse_output(
    index: usize,
    stdout: &str,
    stderr: &str,
    exit_code: Option<i32>,
) -> Result<HookOutcome, String> {
    let stdout = stdout.trim();
    if !stdout.is_empty() {
        if let Ok(value) = serde_json::from_str::<Value>(stdout) {
            return Ok(parse_response(&value));
        }
    }
    if exit_code == Some(2) {
        return Ok(HookOutcome {
            decision: Some(HookDecisionKind::Deny),
            reason: (!stderr.is_empty()).then(|| stderr.to_string()),
            ..HookOutcome::default()
        });
    }
    if exit_code != Some(0) {
        return Err(format!(
            "hook {index} exited with {}: {}",
            exit_code.map_or_else(|| "signal".to_string(), |code| code.to_string()),
            if stderr.is_empty() {
                "no stderr"
            } else {
                stderr
            }
        ));
    }
    Ok(HookOutcome::default())
}

fn parse_decision_kind(value: &str) -> Option<HookDecisionKind> {
    match value {
        "allow" | "approve" => Some(HookDecisionKind::Allow),
        "ask" => Some(HookDecisionKind::Ask),
        "deny" | "block" => Some(HookDecisionKind::Deny),
        _ => None,
    }
}

fn parse_response(value: &Value) -> HookOutcome {
    let specific = value.get("hookSpecificOutput");
    let raw_decision = value.get("decision");
    let decision_obj = raw_decision.and_then(Value::as_object);
    let decision = specific
        .and_then(|s| s.get("permissionDecision"))
        .and_then(Value::as_str)
        .and_then(parse_decision_kind)
        .or_else(|| {
            value
                .get("permissionDecision")
                .and_then(Value::as_str)
                .and_then(parse_decision_kind)
        })
        .or_else(|| {
            decision_obj
                .and_then(|obj| obj.get("behavior").or_else(|| obj.get("decision")))
                .and_then(Value::as_str)
                .and_then(parse_decision_kind)
        })
        .or_else(|| {
            raw_decision
                .or_else(|| specific.and_then(|specific| specific.get("decision")))
                .and_then(Value::as_str)
                .and_then(parse_decision_kind)
        });
    let reason = specific
        .and_then(|s| s.get("permissionDecisionReason"))
        .and_then(Value::as_str)
        .or_else(|| {
            value
                .get("permissionDecisionReason")
                .and_then(Value::as_str)
        })
        .or_else(|| {
            decision_obj
                .and_then(|obj| obj.get("message").or_else(|| obj.get("reason")))
                .and_then(Value::as_str)
        })
        .or_else(|| {
            value
                .get("reason")
                .or_else(|| specific.and_then(|specific| specific.get("reason")))
                .and_then(Value::as_str)
        })
        .map(|reason| truncate(reason, MAX_ADDITIONAL_CONTEXT_BYTES));
    let output = value
        .get("output")
        .or_else(|| value.get("elicitation"))
        .cloned();
    let additional_context = value
        .get("additionalContext")
        .or_else(|| specific.and_then(|specific| specific.get("additionalContext")))
        .and_then(Value::as_str)
        .filter(|context| !context.trim().is_empty())
        .map(|context| truncate(context, MAX_ADDITIONAL_CONTEXT_BYTES));
    let updated_input = decision_obj
        .and_then(|obj| obj.get("updatedInput"))
        .or_else(|| value.get("updatedInput"))
        .or_else(|| specific.and_then(|specific| specific.get("updatedInput")))
        .filter(|input| input.is_object())
        .filter(|input| {
            serde_json::to_vec(input).is_ok_and(|bytes| bytes.len() <= MAX_UPDATED_INPUT_BYTES)
        })
        .cloned();
    let watch_paths = value
        .get("watchPaths")
        .or_else(|| specific.and_then(|specific| specific.get("watchPaths")))
        .and_then(Value::as_array)
        .map(|paths| {
            paths
                .iter()
                .filter_map(Value::as_str)
                .filter(|path| PathBuf::from(path).is_absolute())
                .take(MAX_WATCH_PATHS)
                .map(PathBuf::from)
                .collect()
        })
        .unwrap_or_default();
    let prevent_continuation = value
        .get("preventContinuation")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || value.get("continue").and_then(Value::as_bool) == Some(false);
    let stop_reason = value
        .get("stopReason")
        .and_then(Value::as_str)
        .map(|reason| truncate(reason, MAX_ADDITIONAL_CONTEXT_BYTES));
    HookOutcome {
        decision,
        reason,
        output,
        additional_context,
        updated_input,
        watch_paths,
        prevent_continuation,
        stop_reason,
    }
}

fn validate_http_hook_url(value: &str, allow_private: bool) -> Result<(), String> {
    let url =
        reqwest::Url::parse(value).map_err(|_| "HTTP hook url is not a valid URL".to_string())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("HTTP hook url must start with http:// or https://".to_string());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("HTTP hook url must not contain credentials".to_string());
    }
    if allow_private {
        return Ok(());
    }
    let host = url
        .host_str()
        .map(normalized_host)
        .ok_or_else(|| "HTTP hook url has no host".to_string())?;
    let lower = host.to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") {
        return Err("HTTP hook url targets a private address".to_string());
    }
    if let Ok(address) = host.parse::<IpAddr>() {
        if is_private_address(address) {
            return Err("HTTP hook url targets a private address".to_string());
        }
    }
    Ok(())
}

/// Resolve the hook host once and return the addresses to pin, so the socket
/// connects to the same address that was checked. Loopback is blocked unless
/// `allow_private` is set, matching the documented stricter AOX policy.
fn validate_http_hook_resolution(url: &reqwest::Url) -> Result<Option<Vec<SocketAddr>>, String> {
    let host = url
        .host_str()
        .map(normalized_host)
        .ok_or_else(|| "HTTP hook url has no host".to_string())?;
    let port = url
        .port_or_known_default()
        .ok_or_else(|| "HTTP hook url has no known port".to_string())?;
    if let Ok(address) = host.parse::<IpAddr>() {
        if is_private_address(address) {
            return Err("HTTP hook url targets a private address".to_string());
        }
        return Ok(None);
    }
    let addresses = (host, port)
        .to_socket_addrs()
        .map_err(|error| format!("HTTP hook host lookup failed: {error}"))?
        .collect::<Vec<_>>();
    if addresses.is_empty() {
        return Err("HTTP hook host did not resolve".to_string());
    }
    if let Some(blocked) = addresses
        .iter()
        .find(|address| is_private_address(address.ip()))
    {
        return Err(format!(
            "HTTP hook blocked: {host} resolves to {} (private/link-local address)",
            blocked.ip()
        ));
    }
    Ok(Some(addresses))
}

fn is_loopback_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") {
        return true;
    }
    host.parse::<IpAddr>().is_ok_and(|address| match address {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
    })
}

fn host_matches_suffix(host: &str, suffix: &str) -> bool {
    let host = normalized_host(host).to_ascii_lowercase();
    let suffix = normalized_host(suffix).to_ascii_lowercase();
    if suffix.is_empty() {
        return false;
    }
    host == suffix || host.ends_with(&format!(".{suffix}"))
}

fn split_host_and_port(pattern: &str) -> Option<(&str, Option<u16>)> {
    if let Some(rest) = pattern.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        if after.is_empty() {
            return Some((host, None));
        }
        let port = after.strip_prefix(':')?.parse::<u16>().ok()?;
        return Some((host, Some(port)));
    }
    if pattern.matches(':').count() == 1 {
        let (host, port_str) = pattern.split_once(':')?;
        if !host.is_empty() && !port_str.is_empty() {
            let port = port_str.parse::<u16>().ok()?;
            return Some((host, Some(port)));
        }
    }
    Some((pattern, None))
}

fn url_pattern_matches(parsed: &reqwest::Url, url_host: &str, pattern: &str) -> bool {
    let Some((scheme, rest)) = pattern.split_once("://") else {
        return false;
    };
    if !parsed.scheme().eq_ignore_ascii_case(scheme) {
        return false;
    }
    let wildcard_host = rest.starts_with("*.");
    let (rewritten_rest, suffix_for_wildcard) =
        if let Some(after_star_dot) = rest.strip_prefix("*.") {
            let host_end = after_star_dot
                .find(['/', ':', '?', '#'])
                .unwrap_or(after_star_dot.len());
            let suffix = &after_star_dot[..host_end];
            if suffix.is_empty() {
                return false;
            }
            (
                format!("aox-wildcard.{after_star_dot}"),
                Some(suffix.to_string()),
            )
        } else {
            (rest.to_string(), None)
        };
    let (candidate_str, has_wildcard) = if let Some(stripped) = rewritten_rest.strip_suffix('*') {
        (format!("{scheme}://{stripped}"), true)
    } else {
        (format!("{scheme}://{rewritten_rest}"), false)
    };
    let Ok(pat_url) = reqwest::Url::parse(&candidate_str) else {
        return false;
    };
    if !pat_url.username().is_empty() || pat_url.password().is_some() {
        return false;
    }
    if parsed.port_or_known_default() != pat_url.port_or_known_default() {
        return false;
    }
    let Some(pat_host) = pat_url.host_str().map(normalized_host) else {
        return false;
    };
    let host_ok = if wildcard_host {
        suffix_for_wildcard
            .as_deref()
            .is_some_and(|suffix| host_matches_suffix(url_host, suffix))
    } else {
        url_host.eq_ignore_ascii_case(pat_host)
    };
    if !host_ok {
        return false;
    }
    if let Some(pat_query) = pat_url.query() {
        if parsed.query() != Some(pat_query) {
            return false;
        }
    }
    let url_path = parsed.path();
    let pat_path = pat_url.path();
    if has_wildcard {
        if pat_path == "/" {
            return true;
        }
        let prefix = pat_path.trim_end_matches('/');
        url_path == prefix || url_path.starts_with(&format!("{prefix}/"))
    } else {
        url_path == pat_path
    }
}

fn url_matches_allowlist(url: &str, patterns: &[String]) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    let Some(host) = parsed.host_str().map(normalized_host) else {
        return false;
    };
    patterns.iter().any(|pattern| {
        let pattern = pattern.trim();
        if pattern.is_empty() {
            return false;
        }
        if pattern.contains("://") {
            return url_pattern_matches(&parsed, host, pattern);
        }
        if pattern.contains(['/', '?', '#', '@']) {
            return false;
        }
        let Some((pat_host, pat_port)) = split_host_and_port(pattern) else {
            return false;
        };
        if let Some(port) = pat_port {
            if parsed.port_or_known_default() != Some(port) {
                return false;
            }
        }
        if let Some(suffix) = pat_host.strip_prefix("*.") {
            host_matches_suffix(host, suffix)
        } else {
            host.eq_ignore_ascii_case(normalized_host(pat_host))
        }
    })
}

fn execute_http(
    timeout_ms: u64,
    hook: &HttpHook,
    policy: &HookPolicy,
    event: HookEvent,
    index: usize,
    payload: &Value,
) -> Result<HookOutcome, String> {
    if !policy.allow_http {
        return Err("HTTP hooks are disabled by managed policy".to_string());
    }
    if !policy.allowed_http_urls.is_empty()
        && !url_matches_allowlist(&hook.url, &policy.allowed_http_urls)
    {
        return Err(format!(
            "HTTP hook url {} is not allowed by managed policy",
            hook.url
        ));
    }
    let allow_private = hook.allow_private && policy.allow_private_urls;
    validate_http_hook_url(&hook.url, allow_private)?;
    let url = reqwest::Url::parse(&hook.url)
        .map_err(|_| "HTTP hook url is not a valid URL".to_string())?;
    let host = url
        .host_str()
        .map(normalized_host)
        .ok_or_else(|| "HTTP hook url has no host".to_string())?;
    if url.scheme() == "http" && !is_loopback_host(host) && !policy.allow_plaintext_http {
        return Err("HTTP hooks require HTTPS for non-loopback targets".to_string());
    }
    let resolution = if allow_private {
        None
    } else {
        validate_http_hook_resolution(&url)?
    };
    let mut builder = reqwest::blocking::Client::builder()
        .timeout(Duration::from_millis(timeout_ms.clamp(1, MAX_TIMEOUT_MS)))
        .redirect(reqwest::redirect::Policy::none());
    if let Some(addresses) = &resolution {
        let host = url
            .host_str()
            .ok_or_else(|| "HTTP hook url has no host".to_string())?;
        builder = builder.resolve_to_addrs(host, addresses);
    }
    let client = builder
        .build()
        .map_err(|error| format!("HTTP hook client failed: {error}"))?;
    let body = serde_json::to_vec(&serde_json::json!({
        "event": event,
        "hook": index,
        "payload": payload,
    }))
    .map_err(|error| format!("HTTP hook body failed: {error}"))?;
    let effective_env = if policy.allowed_http_env_vars.is_empty() {
        hook.allowed_env_vars.clone()
    } else {
        hook.allowed_env_vars
            .iter()
            .filter(|name| policy.allowed_http_env_vars.contains(name))
            .cloned()
            .collect()
    };
    let mut request = client
        .post(&hook.url)
        .header("content-type", "application/json");
    for (name, value) in &hook.headers {
        let value = interpolate_env(value, &effective_env);
        request = request.header(name.as_str(), value);
    }
    let response = request
        .body(body)
        .send()
        .map_err(|error| format!("HTTP hook request failed: {error}"))?;
    if !response.status().is_success() {
        return Err(format!("HTTP hook returned {}", response.status()));
    }
    let mut text = String::new();
    response
        .take(MAX_STDOUT_BYTES)
        .read_to_string(&mut text)
        .map_err(|error| format!("HTTP hook response failed: {error}"))?;
    let value: Value = serde_json::from_str(text.trim())
        .map_err(|error| format!("HTTP hook response is not JSON: {error}"))?;
    Ok(parse_response(&value))
}

fn interpolate_env(value: &str, allowed: &[String]) -> String {
    let mut output = String::with_capacity(value.len());
    let mut index = 0;
    while index < value.len() {
        let Some(offset) = value[index..].find('$') else {
            output.push_str(&value[index..]);
            break;
        };
        output.push_str(&value[index..index + offset]);
        let start = index + offset;
        let (name, consumed) = read_env_name(&value[start..]);
        match name {
            Some(name) if allowed.iter().any(|allowed| allowed == &name) => {
                output.push_str(&std::env::var(&name).unwrap_or_default());
                index = start + consumed;
            }
            Some(_) => {
                index = start + consumed;
            }
            None => {
                output.push('$');
                index = start + 1;
            }
        }
    }
    output.replace(['\r', '\n', '\0'], "")
}

fn read_env_name(value: &str) -> (Option<String>, usize) {
    if let Some(rest) = value.strip_prefix("${") {
        let Some(end) = rest.find('}') else {
            return (None, 1);
        };
        return (Some(rest[..end].to_string()), end + 3);
    }
    let name = value[1..]
        .chars()
        .take_while(|character| character.is_ascii_alphanumeric() || *character == '_')
        .collect::<String>();
    if name.is_empty() {
        (None, 1)
    } else {
        (Some(name.clone()), name.len() + 1)
    }
}

fn execute_prompt(
    hook: &PromptHook,
    runner: Option<&dyn PromptHookRunner>,
    payload: &Value,
) -> Result<HookOutcome, String> {
    let Some(runner) = runner else {
        return Err("prompt hook requires a model runner".to_string());
    };
    let arguments = serde_json::to_string(payload).unwrap_or_default();
    let condition = if hook.prompt.contains("$ARGUMENTS") {
        hook.prompt.replace("$ARGUMENTS", &arguments)
    } else {
        format!("{}\n\nHook input:\n{arguments}", hook.prompt)
    };
    let response = runner.run(hook.model.as_deref(), &condition, payload)?;
    let mut outcome = parse_response(&response);
    if outcome.decision.is_none() {
        match response.get("ok").and_then(Value::as_bool) {
            Some(true) => outcome.decision = Some(HookDecisionKind::Allow),
            Some(false) => {
                outcome.decision = Some(HookDecisionKind::Deny);
                outcome.reason = response
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| Some("prompt hook condition was not met".to_string()));
            }
            None => return Err("prompt hook response must contain a boolean ok".to_string()),
        }
    }
    Ok(outcome)
}

fn matcher_matches(matcher: Option<&str>, tool_name: Option<&str>) -> bool {
    let Some(matcher) = matcher.map(str::trim).filter(|matcher| !matcher.is_empty()) else {
        return true;
    };
    if matcher == "*" {
        return true;
    }
    let Some(tool_name) = tool_name else {
        return false;
    };
    match matcher.strip_suffix('*') {
        Some(prefix) => tool_name.starts_with(prefix),
        None => matcher == tool_name,
    }
}

fn truncate(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let mut end = 0;
    for (index, character) in text.char_indices() {
        if index + character.len_utf8() > limit {
            break;
        }
        end = index + character.len_utf8();
    }
    format!("{}\n[truncated]", &text[..end])
}

#[cfg(windows)]
fn shell_command(command: &str) -> Command {
    let mut shell = Command::new("powershell");
    shell.args(["-NoProfile", "-NonInteractive", "-Command", command]);
    shell
}

#[cfg(not(windows))]
fn shell_command(command: &str) -> Command {
    let mut shell = Command::new("sh");
    shell.args(["-c", command]);
    shell
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn json_command(json: &str) -> String {
        if cfg!(windows) {
            format!("Write-Output '{json}'")
        } else {
            format!("printf '%s\n' '{json}'")
        }
    }

    fn hook(command: &str, matcher: Option<&str>, timeout_ms: u64) -> HookConfig {
        HookConfig {
            event: HookEvent::PreToolUse,
            id: None,
            matcher: matcher.map(ToOwned::to_owned),
            command: command.to_string(),
            http: None,
            prompt: None,
            timeout_ms,
        }
    }

    fn sleep_command() -> &'static str {
        if cfg!(windows) {
            "Start-Sleep -Seconds 5"
        } else {
            "sleep 5"
        }
    }

    #[test]
    fn a_hook_output_resolves_an_elicitation() {
        let registry = HookRegistry::new(vec![HookConfig {
            event: HookEvent::Elicitation,
            id: None,
            matcher: Some("fixture".to_string()),
            command: json_command(
                r#"{"decision":"allow","output":{"action":"accept","content":{"answer":"yes"}}}"#,
            ),
            http: None,
            prompt: None,
            timeout_ms: 30_000,
        }]);
        let report = registry.run(
            HookEvent::Elicitation,
            Some("fixture"),
            &json!({"message": "need a value"}),
        );
        assert_eq!(report.runs[0].decision, Some(HookDecisionKind::Allow));
        assert_eq!(
            report.output,
            Some(json!({"action": "accept", "content": {"answer": "yes"}}))
        );
    }

    #[test]
    fn deny_and_ask_decisions_are_reported() {
        let deny = json_command(r#"{"decision":"deny","reason":"blocked"}"#);
        let ask = json_command(r#"{"decision":"ask","reason":"check"}"#);
        let registry = HookRegistry::new(vec![hook(&deny, None, 30_000), hook(&ask, None, 30_000)]);
        let report = registry.run(HookEvent::PreToolUse, Some("shell"), &json!({}));
        assert_eq!(report.decision, Some(HookDecisionKind::Deny));
        assert_eq!(report.reason.as_deref(), Some("blocked"));
        assert!(!report.has_allow());
    }

    #[test]
    fn matchers_limit_which_hooks_run() {
        let deny = json_command(r#"{"decision":"deny"}"#);
        let registry = HookRegistry::new(vec![hook(&deny, Some("mcp__*"), 30_000)]);
        let report = registry.run(HookEvent::PreToolUse, Some("shell"), &json!({}));
        assert!(report.runs.is_empty());
        let report = registry.run(
            HookEvent::PreToolUse,
            Some("mcp__github__issue"),
            &json!({}),
        );
        assert_eq!(report.decision, Some(HookDecisionKind::Deny));
    }

    #[test]
    fn a_timeout_is_an_advisory_warning() {
        let registry = HookRegistry::new(vec![hook(sleep_command(), None, 100)]);
        let report = registry.run(HookEvent::PreToolUse, Some("shell"), &json!({}));
        assert_eq!(report.decision, None);
        assert_eq!(report.runs.len(), 1);
        assert!(report.runs[0]
            .warning
            .as_deref()
            .unwrap()
            .contains("timed out"));
    }

    #[test]
    fn exit_two_denies_and_exit_one_is_advisory() {
        let deny = HookRegistry::new(vec![hook("exit 2", None, 30_000)]);
        assert!(deny
            .run(HookEvent::PreToolUse, Some("shell"), &json!({}))
            .is_deny());
        let advisory = HookRegistry::new(vec![hook("exit 1", None, 30_000)]);
        let report = advisory.run(HookEvent::PreToolUse, Some("shell"), &json!({}));
        assert_eq!(report.decision, None);
        assert!(report.runs[0].warning.is_some());
    }

    #[test]
    fn context_input_and_watch_paths_are_parsed_from_both_spellings() {
        let watched = std::env::temp_dir().join("aox-watch-target.txt");
        let response = json!({
            "decision": "allow",
            "additionalContext": "keep the invariant",
            "updatedInput": {"path": "b.txt"},
            "watchPaths": [watched.to_string_lossy()],
        });
        let registry = HookRegistry::new(vec![hook(
            &json_command(&response.to_string()),
            None,
            30_000,
        )]);
        let report = registry.run(HookEvent::PreToolUse, Some("read_file"), &json!({}));
        assert!(report.has_allow());
        assert_eq!(report.additional_context, ["keep the invariant"]);
        assert_eq!(report.updated_input, Some(json!({"path": "b.txt"})));
        assert_eq!(report.watch_paths, [watched]);

        let response = json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "additionalContext": "specific",
                "updatedInput": {"path": "c.txt"},
            }
        });
        let registry = HookRegistry::new(vec![hook(
            &json_command(&response.to_string()),
            None,
            30_000,
        )]);
        let report = registry.run(HookEvent::PreToolUse, Some("read_file"), &json!({}));
        assert_eq!(report.additional_context, ["specific"]);
        assert_eq!(report.updated_input, Some(json!({"path": "c.txt"})));
    }

    #[test]
    fn prompt_hooks_map_ok_to_allow_and_not_ok_to_deny() {
        #[derive(Debug)]
        struct FakeRunner {
            response: Value,
            seen: Mutex<Option<String>>,
        }
        impl PromptHookRunner for FakeRunner {
            fn run(
                &self,
                _model: Option<&str>,
                condition: &str,
                _payload: &Value,
            ) -> Result<Value, String> {
                *self
                    .seen
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(condition.to_string());
                Ok(self.response.clone())
            }
        }
        let runner = Arc::new(FakeRunner {
            response: json!({"ok": false, "reason": "not today"}),
            seen: Mutex::new(None),
        });
        let registry = HookRegistry::new(vec![HookConfig {
            event: HookEvent::UserPromptSubmit,
            id: None,
            matcher: None,
            command: String::new(),
            http: None,
            prompt: Some(PromptHook {
                prompt: "Only allow $ARGUMENTS".to_string(),
                model: None,
            }),
            timeout_ms: 10_000,
        }])
        .with_prompt_runner(runner.clone());
        let report = registry.run(
            HookEvent::UserPromptSubmit,
            None,
            &json!({"prompt": "deploy"}),
        );
        assert!(report.is_deny());
        assert_eq!(report.reason.as_deref(), Some("not today"));
        assert!(runner
            .seen
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_deref()
            .is_some_and(|condition| condition.contains("deploy")));
    }

    #[test]
    fn http_hook_urls_reject_private_targets_unless_allowed() {
        for url in [
            "http://127.0.0.1/hook",
            "http://127.0.0.1./hook",
            "http://169.254.169.254/latest",
            "http://[::1]/hook",
            "http://[::ffff:127.0.0.1]/hook",
            "http://100.100.100.200/hook",
            "http://localhost/hook",
            "http://user:x@example.com/hook",
            "file:///etc/passwd",
        ] {
            assert!(
                validate_http_hook_url(url, false).is_err(),
                "{url} must be rejected"
            );
        }
        assert!(validate_http_hook_url("https://example.com/hook", false).is_ok());
        assert!(validate_http_hook_url("http://127.0.0.1/hook", true).is_ok());
    }

    #[test]
    fn http_hook_resolution_rejects_private_literals() {
        let url = reqwest::Url::parse("http://127.0.0.1/hook").unwrap();
        assert!(validate_http_hook_resolution(&url).is_err());
        let url = reqwest::Url::parse("http://[::ffff:169.254.169.254]/hook").unwrap();
        assert!(validate_http_hook_resolution(&url).is_err());
    }

    #[test]
    fn an_http_hook_posts_and_parses_the_response() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buffer = [0u8; 1024];
            loop {
                let read = stream.read(&mut buffer).unwrap_or(0);
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..read]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            let body = r#"{"decision":"allow","additionalContext":"from http"}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes());
        });
        let registry = HookRegistry::new(vec![HookConfig {
            event: HookEvent::SessionStart,
            id: None,
            matcher: None,
            command: String::new(),
            http: Some(HttpHook {
                url: format!("http://{address}/hook"),
                headers: BTreeMap::new(),
                allowed_env_vars: Vec::new(),
                allow_private: true,
            }),
            prompt: None,
            timeout_ms: 5_000,
        }])
        .with_policy(HookPolicy {
            allow_private_urls: true,
            ..HookPolicy::default()
        });
        let report = registry.run(HookEvent::SessionStart, None, &json!({"cwd": "."}));
        server.join().unwrap();
        assert!(report.has_allow());
        assert_eq!(report.additional_context, ["from http"]);
    }

    #[test]
    fn environment_interpolation_only_uses_allowed_variables() {
        let allowed = vec!["PATH".to_string()];
        let output = interpolate_env("a=${PATH};b=$NOT_ALLOWED;c=$NOPE", &allowed);
        assert!(output.starts_with("a="));
        assert!(output.contains(";b=;c="));
        assert!(!output.contains("NOT_ALLOWED"));
        assert!(!interpolate_env("x=${PATH}\r\ny", &allowed).contains('\r'));
    }

    #[test]
    fn an_async_hook_queues_its_late_output() {
        let command = if cfg!(windows) {
            "Write-Output '{\"async\":true}'; Start-Sleep -Milliseconds 150; Write-Output '{\"additionalContext\":\"late context\"}'"
        } else {
            "printf '%s\n' '{\"async\":true}'; sleep 0.15; printf '%s\n' '{\"additionalContext\":\"late context\"}'"
        };
        let registry = HookRegistry::new(vec![hook(command, None, 30_000)]);
        let report = registry.run(HookEvent::PreToolUse, Some("shell"), &json!({}));
        assert_eq!(report.decision, None);
        assert!(report.runs.is_empty());
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut drained = Vec::new();
        while Instant::now() < deadline {
            drained = registry.drain_async();
            if !drained.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(drained.len(), 1);
        assert_eq!(
            drained[0].additional_context.as_deref(),
            Some("late context")
        );
    }

    #[test]
    fn large_stdin_to_non_reading_hook_times_out_without_deadlocking() {
        let huge_payload = json!({ "blob": "x".repeat(256 * 1024) });
        let registry = HookRegistry::new(vec![hook(sleep_command(), None, 120)]);
        let started = Instant::now();
        let report = registry.run(HookEvent::PreToolUse, Some("shell"), &huge_payload);
        assert!(started.elapsed() < Duration::from_secs(4));
        assert!(report.runs[0]
            .warning
            .as_deref()
            .unwrap()
            .contains("timed out"));
    }

    #[test]
    fn sequential_updated_input_patches_merge_instead_of_overwriting() {
        let first = json_command(r#"{"updatedInput":{"a":1,"b":2}}"#);
        let second = json_command(r#"{"updatedInput":{"b":3,"c":4}}"#);
        let registry = HookRegistry::new(vec![
            hook(&first, None, 30_000),
            hook(&second, None, 30_000),
        ]);
        let report = registry.run(HookEvent::PreToolUse, Some("shell"), &json!({}));
        assert_eq!(report.updated_input, Some(json!({"a": 1, "b": 3, "c": 4})));
    }

    #[test]
    fn a_hook_with_no_executor_is_a_warning() {
        let registry = HookRegistry::new(vec![HookConfig {
            event: HookEvent::Stop,
            id: None,
            matcher: None,
            command: String::new(),
            http: None,
            prompt: None,
            timeout_ms: 1_000,
        }]);
        let report = registry.run(HookEvent::Stop, None, &json!({}));
        assert_eq!(report.decision, None);
        assert!(report.runs[0]
            .warning
            .as_deref()
            .unwrap()
            .contains("exactly one"));
    }
}

#[cfg(test)]
mod hook_id_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hook_id_is_optional_and_survives_round_trip() {
        let value = serde_json::json!({
            "event": "pre_tool_use",
            "command": "true",
            "timeout_ms": 1000
        });
        let hook: HookConfig = serde_json::from_value(value).unwrap();
        assert!(hook.id.is_none());
        let text = serde_json::to_string(&hook).unwrap();
        assert!(!text.contains("\"id\""));

        let value = serde_json::json!({
            "event": "pre_tool_use",
            "id": "plugin:demo/hooks.json#0",
            "command": "true",
            "timeout_ms": 1000
        });
        let hook: HookConfig = serde_json::from_value(value).unwrap();
        assert_eq!(hook.id.as_deref(), Some("plugin:demo/hooks.json#0"));
    }

    #[test]
    fn managed_hook_policy_filters_http_urls_and_env_vars() {
        let disallowed = HookRegistry::new(vec![HookConfig {
            event: HookEvent::SessionStart,
            id: None,
            matcher: None,
            command: String::new(),
            http: Some(HttpHook {
                url: "https://unapproved.example.com/hook".to_string(),
                headers: BTreeMap::new(),
                allowed_env_vars: Vec::new(),
                allow_private: false,
            }),
            prompt: None,
            timeout_ms: 1_000,
        }])
        .with_policy(HookPolicy {
            allow_http: true,
            allowed_http_urls: vec!["https://corp.example.com/*".to_string()],
            allowed_http_env_vars: vec!["SAFE_TOKEN".to_string()],
            allow_private_urls: false,
            allow_plaintext_http: false,
        });
        let report = disallowed.run(HookEvent::SessionStart, None, &json!({}));
        assert_eq!(report.runs.len(), 1);
        assert!(report.runs[0]
            .warning
            .as_deref()
            .unwrap()
            .contains("managed policy"));

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::env::set_var("AOX_HOOK_ALLOWED", "secret-ok");
        std::env::set_var("AOX_HOOK_BLOCKED", "secret-no");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buf = [0u8; 1024];
            while let Ok(read) = stream.read(&mut buf) {
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..read]);
                if request.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let body = r#"{"decision":"allow"}"#;
            let reply = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(reply.as_bytes());
            String::from_utf8_lossy(&request).into_owned()
        });
        let mut headers = BTreeMap::new();
        headers.insert("x-allowed".to_string(), "$AOX_HOOK_ALLOWED".to_string());
        headers.insert("x-blocked".to_string(), "$AOX_HOOK_BLOCKED".to_string());
        let allowed = HookRegistry::new(vec![HookConfig {
            event: HookEvent::SessionStart,
            id: None,
            matcher: None,
            command: String::new(),
            http: Some(HttpHook {
                url: format!("http://{address}/hook"),
                headers,
                allowed_env_vars: vec![
                    "AOX_HOOK_ALLOWED".to_string(),
                    "AOX_HOOK_BLOCKED".to_string(),
                ],
                allow_private: true,
            }),
            prompt: None,
            timeout_ms: 5_000,
        }])
        .with_policy(HookPolicy {
            allow_http: true,
            allowed_http_urls: vec![address.ip().to_string()],
            allowed_http_env_vars: vec!["AOX_HOOK_ALLOWED".to_string()],
            allow_private_urls: true,
            allow_plaintext_http: false,
        });
        let report = allowed.run(HookEvent::SessionStart, None, &json!({}));
        let raw_req = server.join().unwrap().to_ascii_lowercase();
        assert!(report.has_allow());
        assert!(raw_req.contains("x-allowed: secret-ok"));
        assert!(!raw_req.contains("secret-no"));
    }

    #[test]
    fn allowlist_enforces_scheme_host_port_and_path_boundaries() {
        let patterns = vec![
            "https://corp.example.com/hooks/*".to_string(),
            "https://*.trusted.example.com:8443/v1/*".to_string(),
            "api.internal.example".to_string(),
        ];
        assert!(url_matches_allowlist(
            "https://corp.example.com/hooks/pre",
            &patterns
        ));
        assert!(!url_matches_allowlist(
            "https://corp.example.com.attacker.com/hooks/pre",
            &patterns
        ));
        assert!(!url_matches_allowlist(
            "http://corp.example.com/hooks/pre",
            &patterns
        ));
        assert!(!url_matches_allowlist(
            "https://corp.example.com/hooks_evil",
            &patterns
        ));
        assert!(url_matches_allowlist(
            "https://sub.trusted.example.com:8443/v1/check",
            &patterns
        ));
        assert!(!url_matches_allowlist(
            "https://sub.trusted.example.com:9443/v1/check",
            &patterns
        ));
        assert!(!url_matches_allowlist(
            "https://api.internal.example.attacker.com/hook",
            &patterns
        ));
        assert!(url_matches_allowlist(
            "https://api.internal.example/hook",
            &patterns
        ));
    }

    #[test]
    fn hook_policy_gates_allow_private_and_plaintext_http() {
        let private_hook = HookConfig {
            event: HookEvent::SessionStart,
            id: None,
            matcher: None,
            command: String::new(),
            http: Some(HttpHook {
                url: "http://127.0.0.1:9/hook".to_string(),
                headers: BTreeMap::new(),
                allowed_env_vars: Vec::new(),
                allow_private: true,
            }),
            prompt: None,
            timeout_ms: 1_000,
        };
        let report =
            HookRegistry::new(vec![private_hook]).run(HookEvent::SessionStart, None, &json!({}));
        assert!(report.runs[0]
            .warning
            .as_deref()
            .unwrap()
            .contains("private address"));

        let plaintext_hook = HookConfig {
            event: HookEvent::SessionStart,
            id: None,
            matcher: None,
            command: String::new(),
            http: Some(HttpHook {
                url: "http://198.51.100.10/hook".to_string(),
                headers: BTreeMap::new(),
                allowed_env_vars: Vec::new(),
                allow_private: false,
            }),
            prompt: None,
            timeout_ms: 1_000,
        };
        let report =
            HookRegistry::new(vec![plaintext_hook]).run(HookEvent::SessionStart, None, &json!({}));
        assert!(report.runs[0].warning.as_deref().unwrap().contains("HTTPS"));
    }

    #[test]
    fn parse_response_supports_claude_code_permission_decision_and_object_decision() {
        let cc_hook = parse_response(&json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "deny",
                "permissionDecisionReason": "blocked by policy",
                "updatedInput": { "command": "echo safe" }
            }
        }));
        assert_eq!(cc_hook.decision, Some(HookDecisionKind::Deny));
        assert_eq!(cc_hook.reason.as_deref(), Some("blocked by policy"));
        assert_eq!(
            cc_hook.updated_input,
            Some(json!({ "command": "echo safe" }))
        );

        let obj_hook = parse_response(&json!({
            "decision": {
                "behavior": "allow",
                "message": "pre-approved",
                "updatedInput": { "file_path": "src/lib.rs" }
            }
        }));
        assert_eq!(obj_hook.decision, Some(HookDecisionKind::Allow));
        assert_eq!(obj_hook.reason.as_deref(), Some("pre-approved"));
        assert_eq!(
            obj_hook.updated_input,
            Some(json!({ "file_path": "src/lib.rs" }))
        );
    }
}
