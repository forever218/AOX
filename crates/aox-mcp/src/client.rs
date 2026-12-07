use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use aox_sandbox::SandboxProvider;
use aox_types::ErrorCode;
use serde_json::{json, Value};
use thiserror::Error;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::config::ServerConfig;
use crate::http::HttpTransport;
use crate::protocol::{
    error_response, notification, request, CallToolResult, Incoming, InitializeResult,
    ListToolsPage, PromptsPage, ResourcesPage, RpcError, ToolDef, PROTOCOL_VERSION,
};
use crate::transport::{StdioTransport, TokenSource, Transport, TransportError};
use crate::ws::WsTransport;
use futures_util::future::BoxFuture;

const MAX_TOOL_PAGES: usize = 100;
const MAX_TOOLS: usize = 1_000;
const MAX_RESOURCE_PAGES: usize = 100;
const MAX_RESOURCES: usize = 1_000;
const MAX_PROMPT_PAGES: usize = 100;
const MAX_PROMPTS: usize = 1_000;
const MAX_CONCURRENT_SERVER_REQUESTS: usize = 16;
const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

#[derive(Clone, Debug)]
pub struct McpClient {
    inner: Arc<ClientInner>,
}

#[derive(Debug)]
struct ClientInner {
    server: String,
    tx: mpsc::Sender<Command>,
    next_id: AtomicU64,
    shutdown: CancellationToken,
    task: Mutex<Option<JoinHandle<()>>>,
    list_changed: broadcast::Sender<()>,
    resource_updated: broadcast::Sender<String>,
}

impl Drop for ClientInner {
    fn drop(&mut self) {
        self.shutdown.cancel();
        if let Ok(mut guard) = self.task.lock() {
            if let Some(task) = guard.take() {
                task.abort();
            }
        }
    }
}

#[derive(Debug)]
enum Command {
    Request {
        id: u64,
        value: Value,
        reply: oneshot::Sender<Result<Value, RpcError>>,
    },
    Notify(Value),
    Send(Value),
    Forget(u64),
}

/// Shared, late-bound elicitation handler for every MCP connection.
pub(crate) type ElicitationSlot = Arc<RwLock<Option<Arc<dyn ElicitationHandler>>>>;

/// Host callback for `sampling/createMessage`.
pub trait SamplingHandler: Send + Sync {
    fn sample<'a>(
        &'a self,
        server: &'a str,
        params: Value,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, Result<Value, String>>;
}

pub(crate) type SamplingSlot = Arc<RwLock<Option<Arc<dyn SamplingHandler>>>>;
pub(crate) type RootsSlot = Arc<RwLock<Vec<Value>>>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ElicitationAction {
    Accept,
    Decline,
    Cancel,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ElicitationResult {
    pub action: Option<ElicitationAction>,
    pub content: Option<Value>,
}

impl ElicitationResult {
    #[must_use]
    pub fn accept(content: Value) -> Self {
        Self {
            action: Some(ElicitationAction::Accept),
            content: Some(content),
        }
    }

    #[must_use]
    pub fn decline() -> Self {
        Self {
            action: Some(ElicitationAction::Decline),
            content: None,
        }
    }

    #[must_use]
    pub fn cancel() -> Self {
        Self {
            action: Some(ElicitationAction::Cancel),
            content: None,
        }
    }

    fn response(&self, id: &Value) -> Value {
        let action = match self.action.unwrap_or(ElicitationAction::Cancel) {
            ElicitationAction::Accept => "accept",
            ElicitationAction::Decline => "decline",
            ElicitationAction::Cancel => "cancel",
        };
        let mut result = serde_json::json!({"action": action});
        if action == "accept" {
            result["content"] = self
                .content
                .clone()
                .unwrap_or_else(|| serde_json::json!({}));
        }
        serde_json::json!({"jsonrpc": "2.0", "id": id, "result": result})
    }
}

/// Host callback for `elicitation/create`. The handler must return a result;
/// a missing handler is answered as a cancellation.
pub trait ElicitationHandler: Send + Sync {
    fn elicit<'a>(
        &'a self,
        server: &'a str,
        params: Value,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, ElicitationResult>;
}

#[derive(Clone, Debug, Default)]
pub struct McpCallResult {
    pub content: Vec<Value>,
    pub is_error: bool,
}

#[derive(Clone, Debug)]
pub struct ResourceInfo {
    pub server: String,
    pub uri: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub mime_type: Option<String>,
}

#[derive(Clone, Debug)]
pub struct PromptInfo {
    pub server: String,
    pub name: String,
    pub description: Option<String>,
    pub arguments: Vec<PromptArgumentInfo>,
}

#[derive(Clone, Debug)]
pub struct PromptArgumentInfo {
    pub name: String,
    pub description: Option<String>,
    pub required: bool,
}

#[derive(Clone, Debug)]
pub struct ResourceTemplateInfo {
    pub server: String,
    pub uri_template: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub mime_type: Option<String>,
}

#[derive(Debug, Error)]
pub enum McpError {
    #[error("MCP server {server} returned error {code}: {message}")]
    Rpc {
        server: String,
        code: i64,
        message: String,
    },
    #[error("MCP server {server} request timed out")]
    Timeout { server: String },
    #[error("MCP server {server} request was cancelled")]
    Cancelled { server: String },
    #[error("MCP server {server} disconnected: {message}")]
    Closed { server: String, message: String },
    #[error("invalid MCP response from {server}: {message}")]
    Protocol { server: String, message: String },
    #[error("MCP server {server} failed: {message}")]
    Startup { server: String, message: String },
    #[error("MCP server {server} rejected the call: {message}")]
    Tool { server: String, message: String },
    #[error("MCP sandbox for {server} is unavailable: {message}")]
    SandboxUnavailable { server: String, message: String },
    #[error("MCP sandbox for {server} failed: {message}")]
    SandboxFailed { server: String, message: String },
    #[error("MCP server {server} rejected authentication: {message}")]
    Auth { server: String, message: String },
}

impl McpError {
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Rpc { .. } => ErrorCode::McpRpcError,
            Self::Timeout { .. } => ErrorCode::McpTimeout,
            Self::Cancelled { .. } => ErrorCode::Aborted,
            Self::Closed { .. } => ErrorCode::McpClosed,
            Self::Protocol { .. } => ErrorCode::McpProtocol,
            Self::Startup { .. } => ErrorCode::McpStartup,
            Self::Tool { .. } => ErrorCode::McpToolError,
            Self::SandboxUnavailable { .. } => ErrorCode::McpSandboxUnavailable,
            Self::SandboxFailed { .. } => ErrorCode::McpSandboxFailure,
            Self::Auth { .. } => ErrorCode::McpAuth,
        }
    }
}

impl McpClient {
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn connect(
        config: &ServerConfig,
        workspace: &Path,
        shutdown: CancellationToken,
        sandbox: &Arc<dyn SandboxProvider>,
        auth: Option<Arc<dyn TokenSource>>,
        elicitation: ElicitationSlot,
        sampling: SamplingSlot,
        roots: RootsSlot,
    ) -> Result<(Self, InitializeResult, Vec<ToolDef>), McpError> {
        let transport = if let Some(url) = config.url.as_deref() {
            if url.starts_with("ws://") || url.starts_with("wss://") {
                Transport::Ws(Box::new(
                    WsTransport::connect(config)
                        .await
                        .map_err(|error| startup_error(&config.name, error))?,
                ))
            } else {
                Transport::Http(Box::new(
                    HttpTransport::new(config, auth)
                        .map_err(|error| startup_error(&config.name, error))?,
                ))
            }
        } else {
            Transport::Stdio(Box::new(
                StdioTransport::spawn(config, workspace, sandbox)
                    .await
                    .map_err(|error| startup_error(&config.name, error))?,
            ))
        };
        let sandboxed = transport.sandboxed();
        let (tx, rx) = mpsc::channel(64);
        let (list_changed, _) = broadcast::channel(16);
        let (resource_updated, _) = broadcast::channel(16);
        let shutdown_task = shutdown.clone();
        let server = config.name.clone();
        let task = tokio::spawn(run_connection(
            transport,
            rx,
            shutdown_task,
            sandboxed,
            list_changed.clone(),
            resource_updated.clone(),
            server.clone(),
            tx.clone(),
            elicitation.clone(),
            sampling,
            roots,
        ));
        let inner = Arc::new(ClientInner {
            server: server.clone(),
            tx,
            next_id: AtomicU64::new(1),
            shutdown: shutdown.clone(),
            task: Mutex::new(Some(task)),
            list_changed,
            resource_updated,
        });
        let client = Self { inner };
        let handshake: Result<(InitializeResult, Vec<ToolDef>), McpError> = async {
            let startup_deadline = tokio::time::Instant::now() + config.startup_timeout;
            let init_value = client
                .request(
                    "initialize",
                    Some(json!({
                        "protocolVersion": PROTOCOL_VERSION,
                        "capabilities": {
                            "elicitation": {},
                            "sampling": {},
                            "roots": {"listChanged": true}
                        },
                        "clientInfo": {
                            "name": "aox",
                            "version": env!("CARGO_PKG_VERSION")
                        }
                    })),
                    config.startup_timeout,
                    shutdown.clone(),
                )
                .await?;
            let init: InitializeResult =
                serde_json::from_value(init_value).map_err(|error| McpError::Protocol {
                    server: server.clone(),
                    message: error.to_string(),
                })?;
            if !SUPPORTED_PROTOCOL_VERSIONS.contains(&init.protocol_version.as_str()) {
                return Err(McpError::Protocol {
                    server: server.clone(),
                    message: format!(
                        "unsupported MCP protocolVersion {:?}; expected one of {}",
                        init.protocol_version,
                        SUPPORTED_PROTOCOL_VERSIONS.join(", ")
                    ),
                });
            }
            client
                .notify(notification("notifications/initialized", None))
                .await?;
            let tools = if supports_tools(&init) {
                let remaining =
                    startup_deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    return Err(McpError::Timeout {
                        server: server.clone(),
                    });
                }
                client.list_tools(remaining, shutdown.clone()).await?
            } else {
                Vec::new()
            };
            Ok((init, tools))
        }
        .await;
        match handshake {
            Ok((init, tools)) => Ok((client, init, tools)),
            Err(error) => {
                client.close().await;
                Err(error)
            }
        }
    }

    #[must_use]
    pub fn server_name(&self) -> &str {
        &self.inner.server
    }

    /// Fires when the server reports `notifications/tools/list_changed`.
    #[must_use]
    pub fn subscribe_list_changed(&self) -> broadcast::Receiver<()> {
        self.inner.list_changed.subscribe()
    }

    /// Fires with the resource URI when the server reports
    /// `notifications/resources/updated`.
    #[must_use]
    pub fn subscribe_resource_updated(&self) -> broadcast::Receiver<String> {
        self.inner.resource_updated.subscribe()
    }

    pub async fn request(
        &self,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> Result<Value, McpError> {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        let (reply, response) = oneshot::channel();
        tokio::time::timeout(
            Duration::from_secs(5),
            self.inner.tx.send(Command::Request {
                id,
                value: request(id, method, params),
                reply,
            }),
        )
        .await
        .map_err(|_| McpError::Timeout {
            server: self.inner.server.clone(),
        })?
        .map_err(|_| McpError::Closed {
            server: self.inner.server.clone(),
            message: "connection task is not running".to_string(),
        })?;
        tokio::select! {
            result = response => match result {
                Ok(Ok(value)) => Ok(value),
                Ok(Err(error)) => Err(self.map_rpc_error(error)),
                Err(_) => Err(McpError::Closed {
                    server: self.inner.server.clone(),
                    message: "connection closed before the response arrived".to_string(),
                }),
            },
            _ = tokio::time::sleep(timeout) => {
                let _ = self.notify(notification(
                    "notifications/cancelled",
                    Some(json!({"requestId": id, "reason": "timed out"})),
                )).await;
                let _ = tokio::time::timeout(
                    Duration::from_secs(2),
                    self.inner.tx.send(Command::Forget(id)),
                )
                .await;
                Err(McpError::Timeout { server: self.inner.server.clone() })
            }
            _ = cancel.cancelled() => {
                let _ = self.notify(notification(
                    "notifications/cancelled",
                    Some(json!({"requestId": id, "reason": "cancelled by AOX"})),
                )).await;
                let _ = tokio::time::timeout(
                    Duration::from_secs(2),
                    self.inner.tx.send(Command::Forget(id)),
                )
                .await;
                Err(McpError::Cancelled { server: self.inner.server.clone() })
            }
        }
    }

    pub(crate) async fn notify_roots_list_changed(&self) -> Result<(), McpError> {
        self.notify(notification("notifications/roots/list_changed", None))
            .await
    }

    async fn notify(&self, value: Value) -> Result<(), McpError> {
        tokio::time::timeout(
            Duration::from_secs(2),
            self.inner.tx.send(Command::Notify(value)),
        )
        .await
        .map_err(|_| McpError::Timeout {
            server: self.inner.server.clone(),
        })?
        .map_err(|_| McpError::Closed {
            server: self.inner.server.clone(),
            message: "connection task is not running".to_string(),
        })
    }

    pub async fn list_tools(
        &self,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> Result<Vec<ToolDef>, McpError> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        let mut pages = 0;
        loop {
            pages += 1;
            if pages > MAX_TOOL_PAGES {
                return Err(McpError::Protocol {
                    server: self.inner.server.clone(),
                    message: "tools/list exceeded the page limit".to_string(),
                });
            }
            let params = cursor.as_ref().map(|cursor| json!({"cursor": cursor}));
            let value = self
                .request("tools/list", params, timeout, cancel.clone())
                .await?;
            let page: ListToolsPage =
                serde_json::from_value(value).map_err(|error| McpError::Protocol {
                    server: self.inner.server.clone(),
                    message: error.to_string(),
                })?;
            tools.extend(page.tools);
            if tools.len() > MAX_TOOLS {
                return Err(McpError::Protocol {
                    server: self.inner.server.clone(),
                    message: "tools/list exceeded the tool limit".to_string(),
                });
            }
            match page.next_cursor {
                Some(next) if Some(&next) != cursor.as_ref() => cursor = Some(next),
                _ => break,
            }
        }
        Ok(tools)
    }

    pub async fn call_tool(
        &self,
        name: &str,
        arguments: Value,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> Result<McpCallResult, McpError> {
        let value = self
            .request(
                "tools/call",
                Some(json!({"name": name, "arguments": arguments})),
                timeout,
                cancel,
            )
            .await?;
        let result: CallToolResult =
            serde_json::from_value(value).map_err(|error| McpError::Protocol {
                server: self.inner.server.clone(),
                message: error.to_string(),
            })?;
        Ok(McpCallResult {
            content: result.content,
            is_error: result.is_error,
        })
    }

    pub async fn list_resources(
        &self,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> Result<Vec<ResourceInfo>, McpError> {
        let mut resources = Vec::new();
        let mut cursor: Option<String> = None;
        let mut pages = 0;
        loop {
            pages += 1;
            if pages > MAX_RESOURCE_PAGES {
                return Err(McpError::Protocol {
                    server: self.inner.server.clone(),
                    message: "resources/list exceeded the page limit".to_string(),
                });
            }
            let params = cursor.as_ref().map(|cursor| json!({"cursor": cursor}));
            let value = self
                .request("resources/list", params, timeout, cancel.clone())
                .await?;
            let page: ResourcesPage =
                serde_json::from_value(value).map_err(|error| McpError::Protocol {
                    server: self.inner.server.clone(),
                    message: error.to_string(),
                })?;
            for resource in page.resources {
                if let Some(info) = resource_info(&self.inner.server, &resource) {
                    resources.push(info);
                }
            }
            if resources.len() > MAX_RESOURCES {
                return Err(McpError::Protocol {
                    server: self.inner.server.clone(),
                    message: "resources/list exceeded the resource limit".to_string(),
                });
            }
            match page.next_cursor {
                Some(next) if Some(&next) != cursor.as_ref() => cursor = Some(next),
                _ => break,
            }
        }
        Ok(resources)
    }

    pub async fn list_resource_templates(
        &self,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> Result<Vec<ResourceTemplateInfo>, McpError> {
        let value = self
            .request("resources/templates/list", None, timeout, cancel)
            .await?;
        let templates = value
            .get("resourceTemplates")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(templates
            .into_iter()
            .filter_map(|template| resource_template_info(&self.inner.server, &template))
            .take(MAX_RESOURCES)
            .collect())
    }

    pub async fn subscribe_resource(
        &self,
        uri: &str,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> Result<(), McpError> {
        self.request(
            "resources/subscribe",
            Some(json!({"uri": uri})),
            timeout,
            cancel,
        )
        .await?;
        Ok(())
    }

    pub async fn unsubscribe_resource(
        &self,
        uri: &str,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> Result<(), McpError> {
        self.request(
            "resources/unsubscribe",
            Some(json!({"uri": uri})),
            timeout,
            cancel,
        )
        .await?;
        Ok(())
    }

    pub async fn read_resource(
        &self,
        uri: &str,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> Result<Vec<Value>, McpError> {
        let value = self
            .request("resources/read", Some(json!({"uri": uri})), timeout, cancel)
            .await?;
        value
            .get("contents")
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| McpError::Protocol {
                server: self.inner.server.clone(),
                message: "resources/read has no contents array".to_string(),
            })
    }

    pub async fn list_prompts(
        &self,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> Result<Vec<PromptInfo>, McpError> {
        let mut prompts = Vec::new();
        let mut cursor: Option<String> = None;
        let mut pages = 0;
        loop {
            pages += 1;
            if pages > MAX_PROMPT_PAGES {
                return Err(McpError::Protocol {
                    server: self.inner.server.clone(),
                    message: "prompts/list exceeded the page limit".to_string(),
                });
            }
            let params = cursor.as_ref().map(|cursor| json!({"cursor": cursor}));
            let value = self
                .request("prompts/list", params, timeout, cancel.clone())
                .await?;
            let page: PromptsPage =
                serde_json::from_value(value).map_err(|error| McpError::Protocol {
                    server: self.inner.server.clone(),
                    message: error.to_string(),
                })?;
            for prompt in page.prompts {
                if let Some(info) = prompt_info(&self.inner.server, &prompt) {
                    prompts.push(info);
                }
            }
            if prompts.len() > MAX_PROMPTS {
                return Err(McpError::Protocol {
                    server: self.inner.server.clone(),
                    message: "prompts/list exceeded the prompt limit".to_string(),
                });
            }
            match page.next_cursor {
                Some(next) if Some(&next) != cursor.as_ref() => cursor = Some(next),
                _ => break,
            }
        }
        Ok(prompts)
    }

    pub async fn get_prompt(
        &self,
        name: &str,
        arguments: Value,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> Result<Value, McpError> {
        self.request(
            "prompts/get",
            Some(json!({"name": name, "arguments": arguments})),
            timeout,
            cancel,
        )
        .await
    }

    fn map_rpc_error(&self, error: RpcError) -> McpError {
        if error.code == -32001 {
            return McpError::Protocol {
                server: self.inner.server.clone(),
                message: error.message,
            };
        }
        if error.code == SANDBOX_FAILURE_CODE {
            return McpError::SandboxFailed {
                server: self.inner.server.clone(),
                message: error.message,
            };
        }
        if error.code == AUTH_ERROR_CODE {
            return McpError::Auth {
                server: self.inner.server.clone(),
                message: error.message,
            };
        }
        if error.code == -32002 {
            return McpError::Closed {
                server: self.inner.server.clone(),
                message: error.message,
            };
        }
        McpError::Rpc {
            server: self.inner.server.clone(),
            code: error.code,
            message: error.message,
        }
    }

    pub(crate) async fn close(&self) {
        self.inner.shutdown.cancel();
        let task = self
            .inner
            .task
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(task) = task {
            let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_connection(
    mut transport: Transport,
    mut commands: mpsc::Receiver<Command>,
    shutdown: CancellationToken,
    sandboxed: bool,
    list_changed: broadcast::Sender<()>,
    resource_updated: broadcast::Sender<String>,
    server: String,
    command_tx: mpsc::Sender<Command>,
    elicitation: ElicitationSlot,
    sampling: SamplingSlot,
    roots: RootsSlot,
) {
    let mut pending: HashMap<u64, oneshot::Sender<Result<Value, RpcError>>> = HashMap::new();
    let server_request_sem = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_SERVER_REQUESTS));
    loop {
        tokio::select! {
            _ = shutdown.cancelled() => {
                transport.close().await;
                break;
            }
            command = commands.recv() => {
                let Some(command) = command else {
                    transport.close().await;
                    break;
                };
                match command {
                    Command::Request { id, value, reply } => {
                        pending.insert(id, reply);
                        if let Err(error) = transport.send(&value).await {
                            if let Some(reply) = pending.remove(&id) {
                                let _ = reply.send(Err(RpcError::new(
                                    connection_error_code(&error),
                                    error.to_string(),
                                )));
                            }
                        }
                    }
                    Command::Notify(value) | Command::Send(value) => {
                        let _ = transport.send(&value).await;
                    }
                    Command::Forget(id) => {
                        pending.remove(&id);
                    }
                }
            }
            incoming = transport.recv() => {
                match incoming {
                    Ok(Incoming::Response { id, result }) => {
                        if let Some(reply) = pending.remove(&id) {
                            let _ = reply.send(result);
                        }
                    }
                    Ok(Incoming::ServerRequest { id, method, params }) => {
                        let handler = elicitation
                            .read()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .clone();
                        if method == "elicitation/create" {
                            if let Some(handler) = handler {
                                match server_request_sem.clone().try_acquire_owned() {
                                    Ok(permit) => {
                                        let sender = command_tx.clone();
                                        let server = server.clone();
                                        let cancel = shutdown.clone();
                                        tokio::spawn(async move {
                                            let _permit = permit;
                                            let result =
                                                handler.elicit(&server, params, cancel).await;
                                            let _ = sender
                                                .send(Command::Send(result.response(&id)))
                                                .await;
                                        });
                                        continue;
                                    }
                                    Err(_) => {
                                        let response = error_response(
                                            &id,
                                            -32000,
                                            "too many concurrent server requests",
                                        );
                                        if transport.send(&response).await.is_err() {
                                            break;
                                        }
                                        continue;
                                    }
                                }
                            }
                            let response = serde_json::json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {"action": "cancel"}
                            });
                            if transport.send(&response).await.is_err() {
                                break;
                            }
                        } else if method == "sampling/createMessage" {
                            let handler = sampling
                                .read()
                                .unwrap_or_else(|poisoned| poisoned.into_inner())
                                .clone();
                            if let Some(handler) = handler {
                                match server_request_sem.clone().try_acquire_owned() {
                                    Ok(permit) => {
                                        let sender = command_tx.clone();
                                        let server = server.clone();
                                        let cancel = shutdown.clone();
                                        tokio::spawn(async move {
                                            let _permit = permit;
                                            let response = match handler
                                                .sample(&server, params, cancel)
                                                .await
                                            {
                                                Ok(result) => serde_json::json!({
                                                    "jsonrpc": "2.0",
                                                    "id": id,
                                                    "result": result
                                                }),
                                                Err(message) => {
                                                    error_response(&id, -32603, &message)
                                                }
                                            };
                                            let _ = sender.send(Command::Send(response)).await;
                                        });
                                        continue;
                                    }
                                    Err(_) => {
                                        let response = error_response(
                                            &id,
                                            -32000,
                                            "too many concurrent server requests",
                                        );
                                        if transport.send(&response).await.is_err() {
                                            break;
                                        }
                                        continue;
                                    }
                                }
                            }
                            let response = error_response(
                                &id,
                                -32601,
                                "sampling is not available",
                            );
                            if transport.send(&response).await.is_err() {
                                break;
                            }
                        } else if method == "roots/list" {
                            let list = roots
                                .read()
                                .unwrap_or_else(|poisoned| poisoned.into_inner())
                                .clone();
                            let response = serde_json::json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {"roots": list}
                            });
                            if transport.send(&response).await.is_err() {
                                break;
                            }
                        } else {
                            let response = error_response(
                                &id,
                                -32601,
                                &format!("unsupported server request: {method}"),
                            );
                            if transport.send(&response).await.is_err() {
                                break;
                            }
                        }
                    }
                    Ok(Incoming::Notification { method, params }) => {
                        if method == "notifications/tools/list_changed" {
                            let _ = list_changed.send(());
                        } else if method == "notifications/resources/updated" {
                            if let Some(uri) = params
                                .get("uri")
                                .and_then(Value::as_str)
                            {
                                let _ = resource_updated.send(uri.to_string());
                            }
                        }
                    }
                    Err(error) => {
                        let stderr = transport.stderr_tail();
                        let message = if stderr.is_empty() {
                            error.to_string()
                        } else {
                            format!("{error}; stderr: {stderr}")
                        };
                        let code = if sandboxed && stderr.contains("aox-sandbox-win:")
                        {
                            SANDBOX_FAILURE_CODE
                        } else {
                            connection_error_code(&error)
                        };
                        for (_, reply) in pending.drain() {
                            let _ = reply.send(Err(RpcError::new(code, message.clone())));
                        }
                        break;
                    }
                }
            }
        }
    }
    for (_, reply) in pending.drain() {
        let _ = reply.send(Err(RpcError::new(-32002, "MCP connection closed")));
    }
}

fn startup_error(server: &str, error: TransportError) -> McpError {
    match error {
        TransportError::SandboxUnavailable(message) => McpError::SandboxUnavailable {
            server: server.to_string(),
            message,
        },
        TransportError::Auth(message) => McpError::Auth {
            server: server.to_string(),
            message,
        },
        other => McpError::Startup {
            server: server.to_string(),
            message: other.to_string(),
        },
    }
}

fn supports_tools(init: &InitializeResult) -> bool {
    init.capabilities
        .get("tools")
        .is_some_and(|value| !value.is_null())
}

/// Implementation-defined JSON-RPC code for a sandbox-helper failure. The
/// helper's own stderr marker is classified here, at the transport boundary.
const SANDBOX_FAILURE_CODE: i64 = -32003;
const AUTH_ERROR_CODE: i64 = -32004;

fn connection_error_code(error: &TransportError) -> i64 {
    match error {
        TransportError::Protocol(_) | TransportError::TooLarge => -32001,
        TransportError::Auth(_) => AUTH_ERROR_CODE,
        _ => -32002,
    }
}

fn resource_info(server: &str, value: &Value) -> Option<ResourceInfo> {
    Some(ResourceInfo {
        server: server.to_string(),
        uri: value.get("uri")?.as_str()?.to_string(),
        name: value
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string),
        description: value
            .get("description")
            .and_then(Value::as_str)
            .map(str::to_string),
        mime_type: value
            .get("mimeType")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

fn prompt_info(server: &str, value: &Value) -> Option<PromptInfo> {
    let arguments = value
        .get("arguments")
        .and_then(Value::as_array)
        .map(|arguments| {
            arguments
                .iter()
                .filter_map(|argument| {
                    Some(PromptArgumentInfo {
                        name: argument.get("name")?.as_str()?.to_string(),
                        description: argument
                            .get("description")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                        required: argument
                            .get("required")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                    })
                })
                .take(64)
                .collect()
        })
        .unwrap_or_default();
    Some(PromptInfo {
        server: server.to_string(),
        name: value.get("name")?.as_str()?.to_string(),
        description: value
            .get("description")
            .and_then(Value::as_str)
            .map(str::to_string),
        arguments,
    })
}

fn resource_template_info(server: &str, value: &Value) -> Option<ResourceTemplateInfo> {
    Some(ResourceTemplateInfo {
        server: server.to_string(),
        uri_template: value.get("uriTemplate")?.as_str()?.to_string(),
        name: value
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string),
        description: value
            .get("description")
            .and_then(Value::as_str)
            .map(str::to_string),
        mime_type: value
            .get("mimeType")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}
