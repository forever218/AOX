use std::collections::HashMap;
use std::io::BufReader;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::protocol::{path_to_uri, position_for, read_message, write_message};
use crate::{timeout_for, LspAnswer, LspError, LspQuery, LspServerConfig, MAX_LSP_FILE_BYTES};

pub(crate) struct StdioServer {
    child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    messages: Receiver<Value>,
    reader: Option<JoinHandle<()>>,
    next_id: u64,
    timeout: Duration,
    workspace_uri: String,
    extensions: std::collections::BTreeMap<String, String>,
    opened: HashMap<String, OpenDocument>,
    failure: Option<String>,
}

struct OpenDocument {
    version: u64,
    text: String,
}

impl StdioServer {
    pub(crate) fn start(config: &LspServerConfig, workspace: &Path) -> Result<Self, LspError> {
        let root = config
            .root
            .clone()
            .unwrap_or_else(|| workspace.to_path_buf());
        let mut command = Command::new(&config.command);
        command
            .args(&config.args)
            .envs(&config.env)
            .current_dir(&root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn().map_err(|error| {
            LspError::Server(format!("failed to start {}: {error}", config.name))
        })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| LspError::Server("LSP stdin was not captured".to_string()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| LspError::Server("LSP stdout was not captured".to_string()))?;
        let stdin = Arc::new(Mutex::new(stdin));
        let (sender, messages) = mpsc::channel();
        let reader_stdin = stdin.clone();
        let reader = std::thread::Builder::new()
            .name(format!("aox-lsp-{}", config.name))
            .spawn(move || read_loop(stdout, sender, reader_stdin))
            .map_err(|error| LspError::Server(format!("LSP reader thread: {error}")))?;
        let mut server = Self {
            child,
            stdin,
            messages,
            reader: Some(reader),
            next_id: 2,
            timeout: timeout_for(config),
            workspace_uri: path_to_uri(&root),
            extensions: config.extensions.clone(),
            opened: HashMap::new(),
            failure: None,
        };
        let workspace_uri = server.workspace_uri.clone();
        let initialized = server.request(
            "initialize",
            json!({
                "processId": null,
                "clientInfo": {"name": "aox", "version": env!("CARGO_PKG_VERSION")},
                "rootUri": workspace_uri.clone(),
                "workspaceFolders": [{
                    "uri": workspace_uri,
                    "name": "workspace"
                }],
                "capabilities": {
                    "textDocument": {
                        "definition": {"linkSupport": true},
                        "references": {},
                        "implementation": {},
                        "hover": {"contentFormat": ["markdown", "plaintext"]},
                        "synchronization": {"didSave": false, "dynamicRegistration": false}
                    },
                    "workspace": {
                        "workspaceFolders": true,
                        "configuration": false
                    }
                }
            }),
        )?;
        let _ = initialized;
        server.notify("initialized", json!({}))?;
        Ok(server)
    }

    pub(crate) fn query(
        &mut self,
        query: &LspQuery,
        workspace: &Path,
    ) -> Result<LspAnswer, LspError> {
        let metadata = std::fs::metadata(&query.file)
            .map_err(|_| LspError::MissingFile(query.file.to_string_lossy().to_string()))?;
        if !metadata.is_file() {
            return Err(LspError::MissingFile(
                query.file.to_string_lossy().to_string(),
            ));
        }
        if metadata.len() > MAX_LSP_FILE_BYTES {
            return Err(LspError::FileTooLarge);
        }
        let text = std::fs::read_to_string(&query.file)
            .map_err(|error| LspError::Io(error.to_string()))?;
        let position = position_for(&text, query.line, query.character).ok_or_else(|| {
            LspError::InvalidPosition(format!("line {} character {}", query.line, query.character))
        })?;
        let uri = path_to_uri(&query.file);
        let language = language_for_from(&self.extensions, &query.file);
        self.ensure_open(&uri, &language, text)?;
        let mut params = json!({
            "textDocument": {"uri": uri},
            "position": {"line": position.0, "character": position.1}
        });
        if query.operation == crate::LspOperation::FindReferences {
            params["context"] = json!({"includeDeclaration": true});
        }
        let result = self.request(query.operation.method(), params)?;
        Ok(crate::tool::format_answer(
            query.operation,
            &result,
            workspace,
        ))
    }

    pub(crate) fn failure(&self) -> Option<String> {
        self.failure.clone()
    }

    fn ensure_open(&mut self, uri: &str, language: &str, text: String) -> Result<(), LspError> {
        if let Some(document) = self.opened.get_mut(uri) {
            if document.text != text {
                document.version += 1;
                let version = document.version;
                document.text = text.clone();
                self.notify(
                    "textDocument/didChange",
                    json!({
                        "textDocument": {"uri": uri, "version": version},
                        "contentChanges": [{"text": text}]
                    }),
                )?;
            }
            return Ok(());
        }
        self.notify(
            "textDocument/didOpen",
            json!({
                "textDocument": {
                    "uri": uri,
                    "languageId": language,
                    "version": 1,
                    "text": text
                }
            }),
        )?;
        self.opened
            .insert(uri.to_string(), OpenDocument { version: 1, text });
        Ok(())
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value, LspError> {
        let timeout = self.timeout;
        self.request_with_timeout(method, params, timeout)
    }

    fn request_with_timeout(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, LspError> {
        if let Some(reason) = &self.failure {
            return Err(LspError::Server(reason.clone()));
        }
        let id = self.next_id;
        self.next_id += 1;
        self.write(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        }))?;
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                let reason = format!("{method} timed out");
                self.failure = Some(reason.clone());
                return Err(LspError::Timeout(method.to_string()));
            }
            match self.messages.recv_timeout(remaining) {
                Ok(response) => {
                    if response.get("id").and_then(Value::as_u64) != Some(id) {
                        continue;
                    }
                    if let Some(error) = response.get("error") {
                        let code = error.get("code").and_then(Value::as_i64).unwrap_or(0);
                        let message = error
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown LSP error");
                        return Err(LspError::Rpc(format!("{message} ({code})")));
                    }
                    return Ok(response.get("result").cloned().unwrap_or(Value::Null));
                }
                Err(RecvTimeoutError::Timeout) => {
                    let reason = format!("{method} timed out");
                    self.failure = Some(reason.clone());
                    return Err(LspError::Timeout(method.to_string()));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    let reason = "language server exited".to_string();
                    self.failure = Some(reason.clone());
                    return Err(LspError::Server(reason));
                }
            }
        }
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<(), LspError> {
        self.write(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params
        }))
    }

    fn write(&self, message: &Value) -> Result<(), LspError> {
        let mut stdin = self
            .stdin
            .lock()
            .map_err(|_| LspError::Io("LSP stdin lock poisoned".to_string()))?;
        write_message(&mut *stdin, message).map_err(|error| {
            LspError::Io(
                self.failure
                    .clone()
                    .unwrap_or_else(|| format!("failed to write to LSP server: {error}")),
            )
        })?;
        Ok(())
    }
}

impl Drop for StdioServer {
    fn drop(&mut self) {
        if self.failure.is_none() {
            let _ = self.request_with_timeout("shutdown", Value::Null, Duration::from_millis(500));
        }
        let _ = self.notify("exit", Value::Null);
        let _ = self.child.kill();
        let _ = self.child.wait();
        drop(self.reader.take());
    }
}

fn language_for_from(
    extensions: &std::collections::BTreeMap<String, String>,
    file: &Path,
) -> String {
    let extension = file
        .extension()
        .map(|extension| format!(".{}", extension.to_string_lossy().to_ascii_lowercase()))
        .unwrap_or_default();
    extensions
        .get(&extension)
        .cloned()
        .unwrap_or_else(|| "plaintext".to_string())
}

fn read_loop(stdout: ChildStdout, sender: Sender<Value>, stdin: Arc<Mutex<ChildStdin>>) {
    let mut reader = BufReader::new(stdout);
    while let Ok(Some(message)) = read_message(&mut reader) {
        if handle_server_request(&message, &stdin) {
            continue;
        }
        if message.get("id").is_some()
            && message.get("method").is_none()
            && sender.send(message).is_err()
        {
            break;
        }
    }
}

/// Answers server-initiated requests so a server cannot hang waiting for a
/// client that declared no matching capability.
fn handle_server_request(message: &Value, stdin: &Mutex<ChildStdin>) -> bool {
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        return false;
    };
    let Some(id) = message.get("id") else {
        return false;
    };
    let result = match method {
        "workspace/configuration" => {
            let count = message
                .get("params")
                .and_then(|params| params.get("items"))
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            Value::Array(vec![Value::Null; count])
        }
        "workspace/workspaceFolders" => json!([]),
        _ => Value::Null,
    };
    let response = json!({"jsonrpc": "2.0", "id": id, "result": result});
    if let Ok(mut writer) = stdin.lock() {
        let _ = write_message(&mut *writer, &response);
    }
    true
}
