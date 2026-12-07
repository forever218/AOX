use std::collections::{HashMap, VecDeque};
use std::io::{BufReader, Read};
use std::path::Path;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::{json, Value};

use crate::protocol::{path_to_uri, position_for, read_message, write_message};
use crate::{
    timeout_for, LspAnswer, LspError, LspOperation, LspQuery, LspServerConfig, MAX_LSP_FILE_BYTES,
    MAX_OPEN_DOCUMENTS, MAX_STDERR_BYTES,
};

pub(crate) struct StdioServer {
    child: Mutex<Child>,
    stdin: Arc<Mutex<ChildStdin>>,
    pending: Arc<Mutex<HashMap<u64, Sender<Value>>>>,
    reader: Mutex<Option<JoinHandle<()>>>,
    stderr_reader: Mutex<Option<JoinHandle<()>>>,
    stderr_ring: Arc<Mutex<VecDeque<u8>>>,
    next_id: AtomicU64,
    timeout: Duration,
    workspace_uri: String,
    extensions: std::collections::BTreeMap<String, String>,
    opened: Mutex<OpenDocuments>,
    failure: Arc<Mutex<Option<String>>>,
}

#[derive(Default)]
struct OpenDocuments {
    entries: HashMap<String, OpenDocument>,
    lru: VecDeque<String>,
}

impl OpenDocuments {
    fn touch(&mut self, uri: &str) {
        if let Some(pos) = self.lru.iter().position(|existing| existing == uri) {
            self.lru.remove(pos);
        }
        self.lru.push_back(uri.to_string());
    }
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
        command.env_clear();
        for (key, value) in std::env::vars_os() {
            if let Some(name) = key.to_str() {
                if is_safe_lsp_env(name) {
                    command.env(key, value);
                }
            }
        }
        command
            .args(&config.args)
            .envs(&config.env)
            .current_dir(&root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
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
        let stderr = child.stderr.take();
        let stdin = Arc::new(Mutex::new(stdin));
        let pending: Arc<Mutex<HashMap<u64, Sender<Value>>>> = Arc::new(Mutex::new(HashMap::new()));
        let failure: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let stderr_ring: Arc<Mutex<VecDeque<u8>>> =
            Arc::new(Mutex::new(VecDeque::with_capacity(1024)));

        let reader_stdin = stdin.clone();
        let reader_pending = pending.clone();
        let reader_failure = failure.clone();
        let reader = std::thread::Builder::new()
            .name(format!("aox-lsp-{}", config.name))
            .spawn(move || read_loop(stdout, reader_pending, reader_stdin, reader_failure))
            .map_err(|error| LspError::Server(format!("LSP reader thread: {error}")))?;

        let stderr_reader = stderr.and_then(|stream| {
            let ring = stderr_ring.clone();
            std::thread::Builder::new()
                .name(format!("aox-lsp-stderr-{}", config.name))
                .spawn(move || stderr_loop(stream, ring))
                .ok()
        });

        let server = Self {
            child: Mutex::new(child),
            stdin,
            pending,
            reader: Mutex::new(Some(reader)),
            stderr_reader: Mutex::new(stderr_reader),
            stderr_ring,
            next_id: AtomicU64::new(2),
            timeout: timeout_for(config),
            workspace_uri: path_to_uri(&root),
            extensions: config.extensions.clone(),
            opened: Mutex::new(OpenDocuments::default()),
            failure,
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
                        "implementation": {"linkSupport": true},
                        "hover": {"contentFormat": ["markdown", "plaintext"]},
                        "documentSymbol": {"hierarchicalDocumentSymbolSupport": true},
                        "callHierarchy": {},
                        "synchronization": {"didSave": false, "dynamicRegistration": false}
                    },
                    "workspace": {
                        "workspaceFolders": true,
                        "configuration": false,
                        "symbol": {}
                    }
                }
            }),
        )?;
        let _ = initialized;
        server.notify("initialized", json!({}))?;
        Ok(server)
    }

    pub(crate) fn query(&self, query: &LspQuery, workspace: &Path) -> Result<LspAnswer, LspError> {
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
        let position = if query.operation.requires_position() {
            Some(
                position_for(&text, query.line, query.character).ok_or_else(|| {
                    LspError::InvalidPosition(format!(
                        "line {} character {}",
                        query.line, query.character
                    ))
                })?,
            )
        } else {
            None
        };
        let uri = path_to_uri(&query.file);
        let language = language_for_from(&self.extensions, &query.file);
        self.ensure_open(&uri, &language, text)?;

        let result = match query.operation {
            LspOperation::DocumentSymbol => self.request(
                query.operation.method(),
                json!({"textDocument": {"uri": uri}}),
            )?,
            LspOperation::WorkspaceSymbol => {
                self.request(query.operation.method(), json!({"query": ""}))?
            }
            LspOperation::IncomingCalls | LspOperation::OutgoingCalls => {
                let pos = position.expect("call hierarchy requires position");
                let prepared = self.request(
                    query.operation.method(),
                    json!({
                        "textDocument": {"uri": uri},
                        "position": {"line": pos.0, "character": pos.1}
                    }),
                )?;
                let item = prepared.as_array().and_then(|items| items.first()).cloned();
                match item {
                    Some(item) => {
                        let call_method = if query.operation == LspOperation::IncomingCalls {
                            "callHierarchy/incomingCalls"
                        } else {
                            "callHierarchy/outgoingCalls"
                        };
                        self.request(call_method, json!({"item": item}))?
                    }
                    None => Value::Array(Vec::new()),
                }
            }
            _ => {
                let pos = position.expect("positional operation requires position");
                let mut params = json!({
                    "textDocument": {"uri": uri},
                    "position": {"line": pos.0, "character": pos.1}
                });
                if query.operation == LspOperation::FindReferences {
                    params["context"] = json!({"includeDeclaration": true});
                }
                self.request(query.operation.method(), params)?
            }
        };

        Ok(crate::tool::format_answer(
            query.operation,
            &result,
            workspace,
        ))
    }

    pub(crate) fn failure(&self) -> Option<String> {
        self.failure.lock().ok().and_then(|guard| guard.clone())
    }

    pub(crate) fn stderr_tail(&self) -> String {
        self.stderr_ring
            .lock()
            .map(|guard| {
                let bytes = guard.iter().copied().collect::<Vec<_>>();
                String::from_utf8_lossy(&bytes).into_owned()
            })
            .unwrap_or_default()
    }

    fn ensure_open(&self, uri: &str, language: &str, text: String) -> Result<(), LspError> {
        let mut notifications = Vec::new();
        {
            let mut opened = self
                .opened
                .lock()
                .map_err(|_| LspError::Server("LSP document cache lock poisoned".to_string()))?;
            if let Some(document) = opened.entries.get_mut(uri) {
                if document.text != text {
                    document.version += 1;
                    let version = document.version;
                    document.text = text.clone();
                    notifications.push((
                        "textDocument/didChange",
                        json!({
                            "textDocument": {"uri": uri, "version": version},
                            "contentChanges": [{"text": text}]
                        }),
                    ));
                }
                opened.touch(uri);
            } else {
                while opened.entries.len() >= MAX_OPEN_DOCUMENTS {
                    let Some(evicted) = opened.lru.pop_front() else {
                        break;
                    };
                    if opened.entries.remove(&evicted).is_some() {
                        notifications.push((
                            "textDocument/didClose",
                            json!({"textDocument": {"uri": evicted}}),
                        ));
                    }
                }
                notifications.push((
                    "textDocument/didOpen",
                    json!({
                        "textDocument": {
                            "uri": uri,
                            "languageId": language,
                            "version": 1,
                            "text": text.clone()
                        }
                    }),
                ));
                opened
                    .entries
                    .insert(uri.to_string(), OpenDocument { version: 1, text });
                opened.touch(uri);
            }
        }
        for (method, params) in notifications {
            self.notify(method, params)?;
        }
        Ok(())
    }

    fn request(&self, method: &str, params: Value) -> Result<Value, LspError> {
        self.request_with_timeout(method, params, self.timeout)
    }

    fn request_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, LspError> {
        if let Some(reason) = self.failure() {
            return Err(LspError::Server(reason));
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = mpsc::channel();
        {
            let mut pending = self
                .pending
                .lock()
                .map_err(|_| LspError::Server("LSP pending lock poisoned".to_string()))?;
            pending.insert(id, sender);
        }
        if let Err(error) = self.write(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        })) {
            if let Ok(mut pending) = self.pending.lock() {
                pending.remove(&id);
            }
            self.set_failure(error.to_string());
            return Err(error);
        }
        match receiver.recv_timeout(timeout) {
            Ok(response) => {
                if let Some(error) = response.get("error") {
                    let code = error.get("code").and_then(Value::as_i64).unwrap_or(0);
                    let message = error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown LSP error");
                    return Err(LspError::Rpc(format!("{message} ({code})")));
                }
                Ok(response.get("result").cloned().unwrap_or(Value::Null))
            }
            Err(RecvTimeoutError::Timeout) => {
                if let Ok(mut pending) = self.pending.lock() {
                    pending.remove(&id);
                }
                let _ = self.notify("$/cancelRequest", json!({"id": id}));
                Err(LspError::Timeout(method.to_string()))
            }
            Err(RecvTimeoutError::Disconnected) => {
                if let Ok(mut pending) = self.pending.lock() {
                    pending.remove(&id);
                }
                let tail = self.stderr_tail();
                let reason = if tail.trim().is_empty() {
                    "language server exited".to_string()
                } else {
                    format!("language server exited: {}", tail.trim())
                };
                self.set_failure(reason.clone());
                Err(LspError::Server(reason))
            }
        }
    }

    fn set_failure(&self, reason: String) {
        if let Ok(mut guard) = self.failure.lock() {
            if guard.is_none() {
                *guard = Some(reason);
            }
        }
    }

    fn notify(&self, method: &str, params: Value) -> Result<(), LspError> {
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
                self.failure()
                    .unwrap_or_else(|| format!("failed to write to LSP server: {error}")),
            )
        })?;
        Ok(())
    }
}

impl Drop for StdioServer {
    fn drop(&mut self) {
        if self.failure().is_none() {
            let _ = self.request_with_timeout("shutdown", Value::Null, Duration::from_millis(500));
        }
        let _ = self.notify("exit", Value::Null);
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Ok(mut reader) = self.reader.lock() {
            drop(reader.take());
        }
        if let Ok(mut stderr_reader) = self.stderr_reader.lock() {
            drop(stderr_reader.take());
        }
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

fn read_loop(
    stdout: ChildStdout,
    pending: Arc<Mutex<HashMap<u64, Sender<Value>>>>,
    stdin: Arc<Mutex<ChildStdin>>,
    failure: Arc<Mutex<Option<String>>>,
) {
    let mut reader = BufReader::new(stdout);
    while let Ok(Some(message)) = read_message(&mut reader) {
        if handle_server_request(&message, &stdin) {
            continue;
        }
        if message.get("method").is_none() {
            if let Some(id) = message.get("id").and_then(Value::as_u64) {
                let sender = pending.lock().ok().and_then(|mut map| map.remove(&id));
                if let Some(sender) = sender {
                    let _ = sender.send(message);
                }
            }
        }
    }
    if let Ok(mut guard) = failure.lock() {
        if guard.is_none() {
            *guard = Some("language server exited".to_string());
        }
    }
    if let Ok(mut map) = pending.lock() {
        map.clear();
    }
}

fn stderr_loop(mut stderr: ChildStderr, ring: Arc<Mutex<VecDeque<u8>>>) {
    let mut buffer = [0u8; 4096];
    loop {
        let Ok(read) = stderr.read(&mut buffer) else {
            break;
        };
        if read == 0 {
            break;
        }
        let Ok(mut guard) = ring.lock() else {
            break;
        };
        for &byte in &buffer[..read] {
            if guard.len() >= MAX_STDERR_BYTES {
                guard.pop_front();
            }
            guard.push_back(byte);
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

fn is_safe_lsp_env(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    !upper.contains("KEY")
        && !upper.contains("SECRET")
        && !upper.contains("TOKEN")
        && !upper.contains("PASS")
        && !upper.contains("AUTH")
        && !upper.contains("CREDENTIAL")
        && !upper.contains("COOKIE")
        && !upper.contains("PRIVATE")
}
