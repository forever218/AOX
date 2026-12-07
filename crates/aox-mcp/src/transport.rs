use std::collections::VecDeque;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use aox_sandbox::{SandboxMode, SandboxPolicy, SandboxProvider};
use futures_util::future::BoxFuture;
use serde_json::Value;
use thiserror::Error;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::task::JoinHandle;

use crate::config::ServerConfig;
use crate::http::HttpTransport;
use crate::protocol::{parse_incoming, Incoming, ProtocolError};
use crate::ws::WsTransport;

pub(crate) const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_STDERR_LINES: usize = 200;
const MAX_STDERR_LINE_BYTES: usize = 64 * 1024;
const MAX_STDERR_BYTES: usize = 64 * 1024;

const SAFE_ENV: &[&str] = &[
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
];

#[derive(Debug, Error)]
pub enum TransportError {
    #[error("failed to start MCP server: {0}")]
    Spawn(String),
    #[error("MCP server I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("MCP server closed the connection")]
    Closed,
    #[error("MCP message exceeds the size limit")]
    TooLarge,
    #[error("invalid MCP message: {0}")]
    Protocol(#[from] ProtocolError),
    #[error("MCP sandbox is unavailable: {0}")]
    SandboxUnavailable(String),
    #[error("MCP authentication failed: {0}")]
    Auth(String),
    #[error("MCP HTTP error {status}: {message}")]
    Http { status: u16, message: String },
    #[error("MCP session expired")]
    SessionExpired,
    #[error("MCP network error: {0}")]
    Network(String),
}

/// Dynamic bearer tokens for the HTTP transport. `refresh` runs after a 401
/// and may rotate the token or report that explicit authorization is needed.
pub(crate) trait TokenSource: Send + Sync {
    fn token(&self) -> BoxFuture<'_, Result<Option<String>, String>>;
    fn refresh(&self, challenge: &str) -> BoxFuture<'_, Result<Option<String>, String>>;
    /// False when no grant exists, so connecting can report needs-auth without
    /// sending an unauthenticated request.
    fn has_grant(&self) -> bool {
        true
    }
}

impl TransportError {
    #[must_use]
    pub(crate) fn is_retryable(&self) -> bool {
        matches!(
            self,
            Self::Network(_)
                | Self::Http {
                    status: 502..=504,
                    ..
                }
        )
    }
}

pub(crate) enum Transport {
    Stdio(Box<StdioTransport>),
    Http(Box<HttpTransport>),
    Ws(Box<WsTransport>),
}

impl Transport {
    pub(crate) async fn send(&mut self, value: &Value) -> Result<(), TransportError> {
        match self {
            Self::Stdio(transport) => transport.send(value).await,
            Self::Http(transport) => transport.send(value).await,
            Self::Ws(transport) => transport.send(value).await,
        }
    }

    pub(crate) async fn recv(&mut self) -> Result<Incoming, TransportError> {
        match self {
            Self::Stdio(transport) => transport.recv().await,
            Self::Http(transport) => transport.recv().await,
            Self::Ws(transport) => transport.recv().await,
        }
    }

    pub(crate) fn sandboxed(&self) -> bool {
        match self {
            Self::Stdio(transport) => transport.sandboxed(),
            Self::Http(transport) => transport.sandboxed(),
            Self::Ws(transport) => transport.sandboxed(),
        }
    }

    pub(crate) fn stderr_tail(&self) -> String {
        match self {
            Self::Stdio(transport) => transport.stderr_tail(),
            Self::Http(transport) => transport.stderr_tail(),
            Self::Ws(transport) => transport.stderr_tail(),
        }
    }

    pub(crate) async fn close(&mut self) {
        match self {
            Self::Stdio(transport) => transport.close().await,
            Self::Http(transport) => transport.close().await,
            Self::Ws(transport) => transport.close().await,
        }
    }
}

pub(crate) struct StdioTransport {
    child: Child,
    pid: Option<u32>,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    stderr: Arc<Mutex<VecDeque<String>>>,
    stderr_task: JoinHandle<()>,
    sandboxed: bool,
    redactions: Vec<String>,
    send_timeout: std::time::Duration,
}

impl StdioTransport {
    pub(crate) async fn spawn(
        config: &ServerConfig,
        workspace: &Path,
        sandbox: &Arc<dyn SandboxProvider>,
    ) -> Result<Self, TransportError> {
        let cwd = match &config.cwd {
            Some(cwd) if cwd.is_absolute() => cwd.clone(),
            Some(cwd) => workspace.join(cwd),
            None => workspace.to_path_buf(),
        };
        let invocation = resolve_invocation(config)?;
        let sandboxed = config.sandbox.is_some();
        let mut command = if let Some(mode) = config.sandbox {
            sandboxed_command(config, workspace, &cwd, &invocation, mode, sandbox)?
        } else {
            build_command(config, &invocation)
        };
        command
            .current_dir(&cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut redactions = apply_environment(&mut command, config)?;
        #[cfg(windows)]
        {
            command.creation_flags(0x0800_0000);
        }
        let mut child = command
            .spawn()
            .map_err(|error| TransportError::Spawn(format!("{}: {error}", config.command)))?;
        let pid = child.id();
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| TransportError::Spawn("stdin pipe unavailable".to_string()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| TransportError::Spawn("stdout pipe unavailable".to_string()))?;
        let stderr = child.stderr.take().map(BufReader::new);
        let stderr_lines = Arc::new(Mutex::new(VecDeque::new()));
        let stderr_task = match stderr {
            Some(stderr) => {
                let lines = stderr_lines.clone();
                tokio::spawn(read_stderr(stderr, lines))
            }
            None => tokio::spawn(async {}),
        };
        redactions.retain(|value| value.len() >= 8);
        redactions.sort_by_key(|value| std::cmp::Reverse(value.len()));
        redactions.dedup();
        Ok(Self {
            child,
            pid,
            stdin,
            stdout: BufReader::new(stdout),
            stderr: stderr_lines,
            stderr_task,
            sandboxed,
            redactions,
            send_timeout: config.tool_timeout.min(std::time::Duration::from_secs(30)),
        })
    }

    pub(crate) fn sandboxed(&self) -> bool {
        self.sandboxed
    }

    pub(crate) async fn send(&mut self, value: &Value) -> Result<(), TransportError> {
        let mut bytes = serde_json::to_vec(value).map_err(ProtocolError::Json)?;
        bytes.push(b'\n');
        tokio::time::timeout(self.send_timeout, async {
            self.stdin.write_all(&bytes).await?;
            self.stdin.flush().await
        })
        .await
        .map_err(|_| {
            TransportError::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "MCP stdio send timed out",
            ))
        })??;
        Ok(())
    }

    pub(crate) async fn recv(&mut self) -> Result<Incoming, TransportError> {
        loop {
            let line = read_line_limited(&mut self.stdout, MAX_MESSAGE_BYTES).await;
            let Some(mut buffer) = (match line {
                Ok(line) => line,
                Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
                    return Err(TransportError::TooLarge);
                }
                Err(error) => return Err(TransportError::Io(error)),
            }) else {
                return Err(TransportError::Closed);
            };
            if buffer.last() == Some(&b'\n') {
                buffer.pop();
            }
            if buffer.last() == Some(&b'\r') {
                buffer.pop();
            }
            if buffer.is_empty() {
                continue;
            }
            let text = std::str::from_utf8(&buffer)
                .map_err(|error| ProtocolError::Invalid(error.to_string()))?;
            return parse_incoming(text).map_err(TransportError::from);
        }
    }

    pub(crate) fn stderr_tail(&self) -> String {
        let mut text = self
            .stderr
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .cloned()
            .collect::<Vec<_>>()
            .join("\n");
        for value in &self.redactions {
            text = text.replace(value, "[redacted]");
        }
        text
    }

    pub(crate) async fn close(&mut self) {
        self.kill_tree_if_running();
        let _ = self.child.start_kill();
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), self.child.wait()).await;
        self.stderr_task.abort();
    }

    fn kill_tree_if_running(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            kill_tree(self.pid);
        }
    }
}

impl Drop for StdioTransport {
    fn drop(&mut self) {
        self.kill_tree_if_running();
        let _ = self.child.start_kill();
    }
}

#[cfg(windows)]
fn kill_tree(pid: Option<u32>) {
    use std::os::windows::process::CommandExt;
    let Some(pid) = pid else {
        return;
    };
    let Some(root) = std::env::var_os("SystemRoot") else {
        return;
    };
    let taskkill = Path::new(&root).join("System32").join("taskkill.exe");
    let mut command = std::process::Command::new(taskkill);
    command
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000);
    let _ = command.status();
}

#[cfg(not(windows))]
fn kill_tree(_pid: Option<u32>) {}

async fn read_stderr(
    mut stderr: BufReader<tokio::process::ChildStderr>,
    lines: Arc<Mutex<VecDeque<String>>>,
) {
    loop {
        let line = match read_line_limited(&mut stderr, MAX_STDERR_LINE_BYTES).await {
            Ok(Some(line)) => line,
            Ok(None) | Err(_) => break,
        };
        let line = String::from_utf8_lossy(&line).trim_end().to_string();
        if line.is_empty() {
            continue;
        }
        let mut lines = lines
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        lines.push_back(line);
        let mut total = lines.iter().map(|line| line.len() + 1).sum::<usize>();
        while (lines.len() > MAX_STDERR_LINES || total > MAX_STDERR_BYTES) && lines.len() > 1 {
            if let Some(removed) = lines.pop_front() {
                total = total.saturating_sub(removed.len() + 1);
            }
        }
    }
}

fn apply_environment(
    command: &mut Command,
    config: &ServerConfig,
) -> Result<Vec<String>, TransportError> {
    command.env_clear();
    for (key, value) in std::env::vars_os() {
        if is_safe_env(&key.to_string_lossy()) {
            command.env(key, value);
        }
    }
    let mut expanded_values = Vec::with_capacity(config.env.len());
    for (key, value) in &config.env {
        let value = crate::credentials::expand_templates(value).map_err(TransportError::Auth)?;
        expanded_values.push(value.clone());
        command.env(key, value);
    }
    command
        .env("NO_COLOR", "1")
        .env("TERM", "dumb")
        .env("NoDefaultCurrentDirectoryInExePath", "1");
    Ok(expanded_values)
}

fn is_safe_env(name: &str) -> bool {
    SAFE_ENV.iter().any(|safe| safe.eq_ignore_ascii_case(name))
}

fn resolve_invocation(config: &ServerConfig) -> Result<ResolvedProgram, TransportError> {
    #[cfg(windows)]
    {
        resolve_windows_program(&config.command)
    }
    #[cfg(not(windows))]
    {
        Ok(ResolvedProgram {
            program: PathBuf::from(&config.command),
            batch: false,
        })
    }
}

fn build_command(config: &ServerConfig, resolved: &ResolvedProgram) -> Command {
    #[cfg(windows)]
    {
        if resolved.batch {
            let shell = std::env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into());
            let mut command = Command::new(shell);
            command.args(["/D", "/S", "/C"]);
            command.raw_arg(format!(
                "\"{}\"",
                windows_command_line(&resolved.program, &config.args)
            ));
            return command;
        }
    }
    let mut command = Command::new(&resolved.program);
    command.args(&config.args);
    command
}

fn sandboxed_command(
    config: &ServerConfig,
    workspace: &Path,
    cwd: &Path,
    resolved: &ResolvedProgram,
    mode: SandboxMode,
    sandbox: &Arc<dyn SandboxProvider>,
) -> Result<Command, TransportError> {
    if mode == SandboxMode::DangerFullAccess {
        return Err(TransportError::SandboxUnavailable(
            "danger-full-access is not allowed for MCP".to_string(),
        ));
    }
    let workspace = workspace.canonicalize().map_err(|error| {
        TransportError::SandboxUnavailable(format!("workspace is not resolvable: {error}"))
    })?;
    let cwd = cwd.canonicalize().map_err(|error| {
        TransportError::SandboxUnavailable(format!("working directory is not resolvable: {error}"))
    })?;
    if !cwd.starts_with(&workspace) {
        return Err(TransportError::SandboxUnavailable(
            "MCP working directory is outside the workspace".to_string(),
        ));
    }
    if resolved.batch {
        return Err(TransportError::SandboxUnavailable(
            "batch launchers cannot be sandboxed".to_string(),
        ));
    }
    if !resolved.program.is_absolute()
        || !resolved
            .program
            .extension()
            .and_then(OsStr::to_str)
            .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
    {
        return Err(TransportError::SandboxUnavailable(
            "sandboxed MCP requires an absolute native .exe".to_string(),
        ));
    }
    let mut argv = vec![resolved.program.to_string_lossy().to_string()];
    argv.extend(config.args.iter().cloned());
    let policy = SandboxPolicy::new(mode, &workspace).with_session(config.session);
    let confined = sandbox
        .confine_stdio(&argv, &policy)
        .map_err(|error| TransportError::SandboxUnavailable(error.to_string()))?;
    let mut command = Command::new(&confined.argv[0]);
    command.args(&confined.argv[1..]);
    Ok(command)
}

async fn read_line_limited<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    limit: usize,
) -> std::io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok((!line.is_empty()).then_some(line));
        }
        if let Some(position) = available.iter().position(|byte| *byte == b'\n') {
            if line.len() + position > limit {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "MCP line exceeds the size limit",
                ));
            }
            line.extend_from_slice(&available[..position]);
            reader.consume(position + 1);
            return Ok(Some(line));
        }
        if line.len() + available.len() > limit {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "MCP line exceeds the size limit",
            ));
        }
        line.extend_from_slice(available);
        let consumed = available.len();
        reader.consume(consumed);
    }
}

#[derive(Clone, Debug)]
struct ResolvedProgram {
    program: PathBuf,
    batch: bool,
}

#[cfg(windows)]
fn resolve_windows_program(command: &str) -> Result<ResolvedProgram, TransportError> {
    let path = Path::new(command);
    if command.contains('/') || command.contains('\\') {
        return resolve_path(path).ok_or_else(|| {
            TransportError::Spawn(format!("MCP command not found: {}", path.display()))
        });
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    for directory in std::env::split_paths(&path) {
        if let Some(resolved) = resolve_path(&directory.join(command)) {
            return Ok(resolved);
        }
    }
    Err(TransportError::Spawn(format!(
        "MCP command not found on PATH: {command}"
    )))
}

#[cfg(windows)]
fn resolve_path(path: &Path) -> Option<ResolvedProgram> {
    let extensions = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
    let mut candidates = Vec::new();
    if path.extension().is_some() {
        candidates.push(path.to_path_buf());
    } else {
        for extension in extensions.split(';') {
            if extension.is_empty() {
                continue;
            }
            candidates
                .push(path.with_extension(extension.trim_start_matches('.').to_ascii_lowercase()));
            candidates.push(path.with_extension(extension.trim_start_matches('.')));
        }
        candidates.push(path.to_path_buf());
    }
    for candidate in candidates {
        if !candidate.is_file() {
            continue;
        }
        let batch = candidate
            .extension()
            .and_then(OsStr::to_str)
            .is_some_and(|extension| {
                extension.eq_ignore_ascii_case("cmd") || extension.eq_ignore_ascii_case("bat")
            });
        return Some(ResolvedProgram {
            program: candidate,
            batch,
        });
    }
    None
}

#[cfg(windows)]
fn windows_command_line(program: &Path, args: &[String]) -> String {
    let mut line = quote_cmd(&program.to_string_lossy());
    for arg in args {
        line.push(' ');
        line.push_str(&quote_cmd(arg));
    }
    line
}

#[cfg(windows)]
fn quote_cmd(value: &str) -> String {
    let mut output = String::from("\"");
    for character in value.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '%' => output.push_str("%%"),
            _ => output.push(character),
        }
    }
    output.push('"');
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use aox_sandbox::{
        ConfinedArgv, Enforcement, NetworkPolicy, ReadPolicy, SandboxDimension, SandboxError,
        SandboxExecutionPolicy,
    };
    use aox_types::SessionId;

    #[derive(Default)]
    struct RecordingSandbox {
        policy: Mutex<Option<SandboxExecutionPolicy>>,
    }

    impl SandboxProvider for RecordingSandbox {
        fn name(&self) -> &str {
            "recording"
        }

        fn confine(
            &self,
            _argv: &[String],
            _policy: &SandboxExecutionPolicy,
        ) -> Result<ConfinedArgv, SandboxError> {
            Err(SandboxError::Unavailable)
        }

        fn confine_stdio(
            &self,
            argv: &[String],
            policy: &SandboxExecutionPolicy,
        ) -> Result<ConfinedArgv, SandboxError> {
            *self.policy.lock().unwrap() = Some(policy.clone());
            Ok(ConfinedArgv {
                argv: argv.to_vec(),
                enforcement: Enforcement::Partial,
                unenforced: vec![
                    SandboxDimension::Read,
                    SandboxDimension::Network,
                    SandboxDimension::Ipc,
                ],
                denial_signatures: Vec::new(),
                runner_failure_rules: Vec::new(),
            })
        }
    }

    #[test]
    fn the_stdio_policy_carries_the_session_and_workspace() {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().canonicalize().unwrap();
        let program = workspace.join("server.exe");
        std::fs::write(&program, b"stub").unwrap();
        let session = SessionId::new();
        let config = ServerConfig::new("s", program.to_string_lossy().to_string())
            .with_sandbox(SandboxMode::WorkspaceWrite)
            .with_session(Some(session));
        let sandbox = Arc::new(RecordingSandbox::default());
        let resolved = ResolvedProgram {
            program: program.clone(),
            batch: false,
        };
        let _ = sandboxed_command(
            &config,
            &workspace,
            &workspace,
            &resolved,
            SandboxMode::WorkspaceWrite,
            &(sandbox.clone() as Arc<dyn SandboxProvider>),
        )
        .unwrap();
        let policy = sandbox.policy.lock().unwrap().clone().expect("policy");
        assert_eq!(policy.session, Some(session));
        assert_eq!(policy.mode, SandboxMode::WorkspaceWrite);
        assert_eq!(policy.workspace, workspace);
        assert_eq!(policy.read, ReadPolicy::Unrestricted);
        assert_eq!(policy.network, NetworkPolicy::Unconfined);
        assert!(policy.additional_roots.is_empty());
    }

    #[test]
    fn apply_environment_collects_expanded_credentials_for_redaction() {
        let var = format!("AOX_MCP_REDACT_TEST_{}", std::process::id());
        std::env::set_var(&var, "super-secret-expanded-value");
        let mut env = std::collections::BTreeMap::new();
        env.insert(
            "API_KEY".to_string(),
            format!("prefix-${{credential:{var}}}"),
        );
        let config = ServerConfig::new("s", "echo").with_env(env);
        let mut command = Command::new("echo");
        let expanded = apply_environment(&mut command, &config).unwrap();
        std::env::remove_var(&var);
        assert!(expanded
            .iter()
            .any(|v| v == "prefix-super-secret-expanded-value"));
    }
}
