use std::collections::VecDeque;
use std::time::Duration;

use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE};
use reqwest::{Client, Response, StatusCode};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::config::ServerConfig;
use crate::protocol::{parse_incoming_value, Incoming, PROTOCOL_VERSION};
use crate::transport::{TokenSource, TransportError};

const MAX_HTTP_BODY_BYTES: usize = 16 * 1024 * 1024;
const MAX_SSE_BUFFER_BYTES: usize = 16 * 1024 * 1024;
const MAX_SSE_QUEUE: usize = 256;
const MAX_SESSION_ID_BYTES: usize = 256;
const MAX_ERROR_BODY_BYTES: usize = 8 * 1024;

pub(crate) struct HttpTransport {
    client: Client,
    config: ServerConfig,
    url: String,
    token: Option<String>,
    auth: Option<std::sync::Arc<dyn TokenSource>>,
    headers: std::collections::BTreeMap<String, String>,
    last_token: Option<String>,
    session: Option<String>,
    last_initialize: Option<Value>,
    queue: VecDeque<Incoming>,
    stream_tx: mpsc::Sender<Result<Incoming, TransportError>>,
    stream_rx: mpsc::Receiver<Result<Incoming, TransportError>>,
    post_sse_tasks: Vec<JoinHandle<()>>,
    sse_task: Option<JoinHandle<()>>,
    sse_task_shutdown: Option<CancellationToken>,
    sse_shutdown: CancellationToken,
    idle_rx: mpsc::UnboundedReceiver<()>,
    idle_tx: mpsc::UnboundedSender<()>,
    ended: bool,
}

impl HttpTransport {
    pub(crate) fn new(
        config: &ServerConfig,
        auth: Option<std::sync::Arc<dyn TokenSource>>,
    ) -> Result<Self, TransportError> {
        let url = config.url.clone().ok_or_else(|| TransportError::Http {
            status: 0,
            message: "missing HTTP URL".to_string(),
        })?;
        let token = match &config.auth_token_env {
            Some(variable) => {
                let value =
                    crate::credentials::resolve_variable(variable).map_err(TransportError::Auth)?;
                if value.trim().is_empty() {
                    return Err(TransportError::Auth(format!(
                        "credential {variable} is empty"
                    )));
                }
                Some(value.trim().to_string())
            }
            None => None,
        };
        let mut headers = std::collections::BTreeMap::new();
        for (name, value) in &config.headers {
            let value =
                crate::credentials::expand_templates(value).map_err(TransportError::Auth)?;
            headers.insert(name.clone(), value);
        }
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| TransportError::Network(error.to_string()))?;
        let (idle_tx, idle_rx) = mpsc::unbounded_channel();
        let (stream_tx, stream_rx) = mpsc::channel(MAX_SSE_QUEUE);
        Ok(Self {
            client,
            config: config.clone(),
            url,
            token,
            auth,
            headers,
            last_token: None,
            session: None,
            last_initialize: None,
            queue: VecDeque::new(),
            stream_tx,
            stream_rx,
            post_sse_tasks: Vec::new(),
            sse_task: None,
            sse_task_shutdown: None,
            sse_shutdown: CancellationToken::new(),
            idle_rx,
            idle_tx,
            ended: false,
        })
    }

    pub(crate) fn sandboxed(&self) -> bool {
        false
    }

    pub(crate) fn stderr_tail(&self) -> String {
        String::new()
    }

    pub(crate) async fn send(&mut self, value: &Value) -> Result<(), TransportError> {
        if self.ended {
            return Err(TransportError::Closed);
        }
        let method = value
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let is_request = value.get("id").is_some();
        let retryable = is_request && safe_to_retry(&method);
        let attempts = if retryable {
            self.config.max_retries.saturating_add(1)
        } else {
            1
        };
        let mut last = None;
        let mut auth_retried = false;
        let mut session_retried = false;
        for attempt in 0..attempts {
            if attempt > 0 {
                let backoff = self.config.retry_backoff.saturating_mul(1 << (attempt - 1));
                tokio::time::sleep(backoff.min(Duration::from_secs(30))).await;
            }
            match self.send_once(value, &method, None).await {
                Ok(()) => return Ok(()),
                Err(TransportError::SessionExpired)
                    if !session_retried && method != "initialize" =>
                {
                    session_retried = true;
                    self.reinitialize_session().await?;
                    match self.send_once(value, &method, None).await {
                        Ok(()) => return Ok(()),
                        Err(error) if retryable && error.is_retryable() => last = Some(error),
                        Err(error) => return Err(error),
                    }
                }
                Err(TransportError::Auth(challenge)) if !auth_retried && self.auth.is_some() => {
                    auth_retried = true;
                    let auth = self.auth.clone().expect("auth was checked");
                    match auth.refresh(&challenge).await {
                        Ok(Some(token)) => {
                            match self.send_once(value, &method, Some(&token)).await {
                                Ok(()) => return Ok(()),
                                Err(TransportError::SessionExpired)
                                    if !session_retried && method != "initialize" =>
                                {
                                    session_retried = true;
                                    self.reinitialize_session().await?;
                                    match self.send_once(value, &method, Some(&token)).await {
                                        Ok(()) => return Ok(()),
                                        Err(error) if retryable && error.is_retryable() => {
                                            last = Some(error)
                                        }
                                        Err(error) => return Err(error),
                                    }
                                }
                                Err(error) if retryable && error.is_retryable() => {
                                    last = Some(error)
                                }
                                Err(error) => return Err(error),
                            }
                        }
                        Ok(None) => return Err(TransportError::Auth(challenge)),
                        Err(message) => return Err(TransportError::Auth(message)),
                    }
                }
                Err(error) if retryable && error.is_retryable() => last = Some(error),
                Err(error) => return Err(error),
            }
        }
        Err(last.unwrap_or(TransportError::Closed))
    }

    async fn reinitialize_session(&mut self) -> Result<(), TransportError> {
        self.session = None;
        if let Some(cancel) = self.sse_task_shutdown.take() {
            cancel.cancel();
        }
        if let Some(task) = self.sse_task.take() {
            task.abort();
        }
        let Some(mut init_value) = self.last_initialize.clone() else {
            return Err(TransportError::SessionExpired);
        };
        if let Some(obj) = init_value.as_object_mut() {
            obj.insert("id".to_string(), Value::from(0));
        }
        self.send_once(&init_value, "initialize", None).await?;
        let mut found = false;
        let mut kept = VecDeque::with_capacity(self.queue.len());
        while let Some(item) = self.queue.pop_front() {
            if !found && matches!(&item, Incoming::Response { id: 0, .. }) {
                found = true;
                if let Incoming::Response {
                    result: Err(err), ..
                } = item
                {
                    return Err(TransportError::Http {
                        status: 0,
                        message: err.message,
                    });
                }
            } else {
                kept.push_back(item);
            }
        }
        self.queue = kept;
        if !found {
            let deadline = tokio::time::Instant::now() + self.config.startup_timeout;
            loop {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    return Err(TransportError::Network(
                        "MCP session re-initialization timed out".to_string(),
                    ));
                }
                match tokio::time::timeout(remaining, self.stream_rx.recv()).await {
                    Ok(Some(Ok(Incoming::Response { id: 0, result }))) => {
                        if let Err(err) = result {
                            return Err(TransportError::Http {
                                status: 0,
                                message: err.message,
                            });
                        }
                        break;
                    }
                    Ok(Some(Ok(other))) => self.queue.push_back(other),
                    Ok(Some(Err(error))) => return Err(error),
                    Ok(None) => return Err(TransportError::Closed),
                    Err(_) => {
                        return Err(TransportError::Network(
                            "MCP session re-initialization timed out".to_string(),
                        ))
                    }
                }
            }
        }
        let initialized = serde_json::json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        });
        self.send_once(&initialized, "notifications/initialized", None)
            .await?;
        Ok(())
    }

    async fn send_once(
        &mut self,
        value: &Value,
        method: &str,
        token_override: Option<&str>,
    ) -> Result<(), TransportError> {
        if method == "initialize" && value.get("id").and_then(Value::as_u64) != Some(0) {
            self.last_initialize = Some(value.clone());
        }
        let timeout = if method == "initialize" {
            self.config.startup_timeout
        } else {
            self.config.tool_timeout
        };
        let token = match token_override {
            Some(token) => Some(token.to_string()),
            None => match &self.token {
                Some(token) => Some(token.clone()),
                None => match &self.auth {
                    Some(auth) => match auth.token().await {
                        Ok(token) => token,
                        Err(message) => return Err(TransportError::Auth(message)),
                    },
                    None => None,
                },
            },
        };
        let mut request = self
            .client
            .post(&self.url)
            .header(ACCEPT, "application/json, text/event-stream")
            .header(CONTENT_TYPE, "application/json")
            .header("MCP-Protocol-Version", PROTOCOL_VERSION)
            .body(serde_json::to_vec(value).map_err(|error| {
                TransportError::Protocol(crate::protocol::ProtocolError::Json(error))
            })?);
        if let Some(session) = &self.session {
            request = request.header("Mcp-Session-Id", session);
        }
        if let Some(token) = &token {
            request = request.header(AUTHORIZATION, format!("Bearer {token}"));
        }
        self.last_token = token.clone();
        for (name, value) in &self.headers {
            request = request.header(name, value);
        }
        let response = tokio::time::timeout(timeout, request.send())
            .await
            .map_err(|_| TransportError::Network("request timed out".to_string()))?
            .map_err(|error| TransportError::Network(sanitize_error(&error)))?;
        self.capture_session(&response)?;
        let status = response.status();
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            let challenge = response
                .headers()
                .get("www-authenticate")
                .and_then(|value| value.to_str().ok())
                .map(sanitize_bounded)
                .unwrap_or_default();
            return Err(TransportError::Auth(format!(
                "HTTP {status}{}",
                if challenge.is_empty() {
                    String::new()
                } else {
                    format!(" ({challenge})")
                }
            )));
        }
        if status == StatusCode::NOT_FOUND && self.session.is_some() {
            return Err(TransportError::SessionExpired);
        }
        if !status.is_success() {
            let body = tokio::time::timeout(timeout, bounded_text(response, MAX_ERROR_BODY_BYTES))
                .await
                .map_err(|_| TransportError::Network("request timed out".to_string()))??;
            return Err(TransportError::Http {
                status: status.as_u16(),
                message: sanitize_bounded(&body),
            });
        }
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if content_type.contains("text/event-stream") {
            self.post_sse_tasks.retain(|task| !task.is_finished());
            let tx = self.stream_tx.clone();
            let shutdown = self.sse_shutdown.clone();
            let idle = self.idle_tx.clone();
            let handle = tokio::spawn(async move {
                stream_post_sse(response, timeout, tx, shutdown, idle).await;
            });
            self.post_sse_tasks.push(handle);
        } else if status == StatusCode::ACCEPTED || status == StatusCode::NO_CONTENT {
            // Acknowledgement without a body.
        } else {
            let body = tokio::time::timeout(timeout, bounded_text(response, MAX_HTTP_BODY_BYTES))
                .await
                .map_err(|_| TransportError::Network("request timed out".to_string()))??;
            if !body.trim().is_empty() {
                self.enqueue_json_body(&body)?;
            }
        }
        if method == "initialize" && self.session.is_some() && self.sse_task.is_none() {
            self.spawn_sse();
        }
        Ok(())
    }

    fn capture_session(&mut self, response: &Response) -> Result<(), TransportError> {
        let Some(value) = response.headers().get("mcp-session-id") else {
            return Ok(());
        };
        let value = value.to_str().map_err(|_| {
            TransportError::Protocol(crate::protocol::ProtocolError::Invalid(
                "invalid Mcp-Session-Id header".to_string(),
            ))
        })?;
        if value.is_empty()
            || value.len() > MAX_SESSION_ID_BYTES
            || value.chars().any(char::is_control)
        {
            return Err(TransportError::Protocol(
                crate::protocol::ProtocolError::Invalid(
                    "invalid Mcp-Session-Id header".to_string(),
                ),
            ));
        }
        self.session = Some(value.to_string());
        Ok(())
    }

    fn enqueue_json_body(&mut self, body: &str) -> Result<(), TransportError> {
        let value: Value = serde_json::from_str(body).map_err(|error| {
            TransportError::Protocol(crate::protocol::ProtocolError::Json(error))
        })?;
        match value {
            Value::Array(items) => {
                for item in items {
                    self.enqueue_value(item)?;
                }
            }
            value => self.enqueue_value(value)?,
        }
        Ok(())
    }

    fn enqueue_value(&mut self, value: Value) -> Result<(), TransportError> {
        let incoming = parse_incoming_value(value)?;
        self.queue.push_back(incoming);
        Ok(())
    }

    fn spawn_sse(&mut self) {
        let Some(session) = self.session.clone() else {
            return;
        };
        let client = self.client.clone();
        let url = self.url.clone();
        let static_token = self.token.clone();
        let auth = self.auth.clone();
        let headers = self.headers.clone();
        let tx = self.stream_tx.clone();
        let shutdown = self.sse_shutdown.child_token();
        self.sse_task_shutdown = Some(shutdown.clone());
        self.sse_task = Some(tokio::spawn(async move {
            sse_loop(
                client,
                url,
                static_token,
                auth,
                headers,
                session,
                tx,
                shutdown,
            )
            .await;
        }));
    }

    pub(crate) async fn recv(&mut self) -> Result<Incoming, TransportError> {
        if let Some(message) = self.queue.pop_front() {
            return Ok(message);
        }
        loop {
            if self.ended {
                return Err(TransportError::Closed);
            }
            tokio::select! {
                item = self.stream_rx.recv() => {
                    match item {
                        Some(Ok(message)) => return Ok(message),
                        Some(Err(error)) => return Err(error),
                        None => return Err(TransportError::Closed),
                    }
                }
                _ = self.idle_rx.recv() => {
                    if let Some(message) = self.queue.pop_front() {
                        return Ok(message);
                    }
                }
            }
        }
    }

    pub(crate) async fn close(&mut self) {
        self.ended = true;
        self.sse_shutdown.cancel();
        if let Some(cancel) = self.sse_task_shutdown.take() {
            cancel.cancel();
        }
        if let Some(task) = self.sse_task.take() {
            task.abort();
        }
        for task in self.post_sse_tasks.drain(..) {
            task.abort();
        }
        let _ = self.idle_tx.send(());
    }
}

impl Drop for HttpTransport {
    fn drop(&mut self) {
        self.sse_shutdown.cancel();
        if let Some(cancel) = self.sse_task_shutdown.take() {
            cancel.cancel();
        }
        if let Some(task) = self.sse_task.take() {
            task.abort();
        }
        for task in self.post_sse_tasks.drain(..) {
            task.abort();
        }
    }
}

fn safe_to_retry(method: &str) -> bool {
    matches!(
        method,
        "initialize"
            | "ping"
            | "tools/list"
            | "resources/list"
            | "resources/templates/list"
            | "prompts/list"
    )
}

async fn bounded_text(mut response: Response, limit: usize) -> Result<String, TransportError> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| TransportError::Network(sanitize_error(&error)))?
    {
        if bytes.len().saturating_add(chunk.len()) > limit {
            return Err(TransportError::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn sanitize_error(error: &reqwest::Error) -> String {
    let text = if error.is_connect() {
        "connection failed".to_string()
    } else if error.is_timeout() {
        "request timed out".to_string()
    } else {
        error.to_string()
    };
    sanitize_bounded(&text)
}

fn sanitize_bounded(text: &str) -> String {
    aox_types::redact_secrets(text).chars().take(400).collect()
}

#[cfg(test)]
fn parse_sse(text: &str) -> Vec<String> {
    let mut events = Vec::new();
    let mut data = String::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            if !data.is_empty() {
                events.push(std::mem::take(&mut data));
            }
            continue;
        }
        if let Some(value) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(value.trim_start());
        }
    }
    if !data.is_empty() {
        events.push(data);
    }
    events
}

async fn stream_post_sse(
    mut response: Response,
    chunk_timeout: Duration,
    sender: mpsc::Sender<Result<Incoming, TransportError>>,
    shutdown: CancellationToken,
    idle: mpsc::UnboundedSender<()>,
) {
    let mut parser = SseBuffer::default();
    let mut total_bytes = 0usize;
    let mut yielded_any = false;
    loop {
        if shutdown.is_cancelled() {
            return;
        }
        let chunk = tokio::select! {
            _ = shutdown.cancelled() => return,
            chunk = tokio::time::timeout(chunk_timeout, response.chunk()) => match chunk {
                Ok(result) => result,
                Err(_) => {
                    let _ = sender
                        .send(Err(TransportError::Network("SSE stream timed out".to_string())))
                        .await;
                    let _ = idle.send(());
                    return;
                }
            }
        };
        match chunk {
            Ok(Some(bytes)) => {
                total_bytes = total_bytes.saturating_add(bytes.len());
                if total_bytes > MAX_HTTP_BODY_BYTES {
                    let _ = sender.send(Err(TransportError::TooLarge)).await;
                    let _ = idle.send(());
                    return;
                }
                let text = String::from_utf8_lossy(&bytes);
                let events = match parser.feed(&text) {
                    Ok(events) => events,
                    Err(error) => {
                        let _ = sender.send(Err(error)).await;
                        let _ = idle.send(());
                        return;
                    }
                };
                for data in events {
                    let value: Value = match serde_json::from_str(&data) {
                        Ok(value) => value,
                        Err(error) => {
                            let _ = sender
                                .send(Err(TransportError::Protocol(
                                    crate::protocol::ProtocolError::Json(error),
                                )))
                                .await;
                            let _ = idle.send(());
                            return;
                        }
                    };
                    let incoming = match parse_incoming_value(value) {
                        Ok(incoming) => incoming,
                        Err(error) => {
                            let _ = sender.send(Err(TransportError::Protocol(error))).await;
                            let _ = idle.send(());
                            return;
                        }
                    };
                    if tokio::select! {
                        result = sender.send(Ok(incoming)) => result.is_err(),
                        _ = shutdown.cancelled() => true,
                    } {
                        return;
                    }
                    yielded_any = true;
                    let _ = idle.send(());
                }
            }
            Ok(None) => {
                if !yielded_any {
                    let _ = sender.send(Err(TransportError::Closed)).await;
                    let _ = idle.send(());
                }
                return;
            }
            Err(error) => {
                let _ = sender
                    .send(Err(TransportError::Network(sanitize_error(&error))))
                    .await;
                let _ = idle.send(());
                return;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn sse_loop(
    client: Client,
    url: String,
    static_token: Option<String>,
    auth: Option<std::sync::Arc<dyn TokenSource>>,
    headers: std::collections::BTreeMap<String, String>,
    session: String,
    sender: mpsc::Sender<Result<Incoming, TransportError>>,
    shutdown: CancellationToken,
) {
    let mut backoff = Duration::from_secs(1);
    let mut token_override: Option<String> = None;
    loop {
        if shutdown.is_cancelled() {
            return;
        }
        let token = if let Some(refreshed) = token_override.take() {
            Some(refreshed)
        } else if let Some(token) = &static_token {
            Some(token.clone())
        } else if let Some(auth) = &auth {
            auth.token().await.unwrap_or_default()
        } else {
            None
        };
        let mut request = client
            .get(&url)
            .header(ACCEPT, "text/event-stream")
            .header("MCP-Protocol-Version", PROTOCOL_VERSION)
            .header("Mcp-Session-Id", &session);
        if let Some(token) = &token {
            request = request.header(AUTHORIZATION, format!("Bearer {token}"));
        }
        for (name, value) in &headers {
            request = request.header(name, value);
        }
        let response = tokio::select! {
            _ = shutdown.cancelled() => return,
            res = tokio::time::timeout(Duration::from_secs(30), request.send()) => match res {
                Ok(res) => res,
                Err(_) => {
                    sleep_or_shutdown(&mut backoff, &shutdown).await;
                    continue;
                }
            }
        };
        let Ok(mut response) = response else {
            sleep_or_shutdown(&mut backoff, &shutdown).await;
            if shutdown.is_cancelled() {
                return;
            }
            continue;
        };
        if (response.status() == StatusCode::UNAUTHORIZED
            || response.status() == StatusCode::FORBIDDEN)
            && auth.is_some()
        {
            let challenge = response
                .headers()
                .get("www-authenticate")
                .and_then(|value| value.to_str().ok())
                .map(sanitize_bounded)
                .unwrap_or_default();
            if let Some(auth) = &auth {
                if let Ok(Some(refreshed)) = auth.refresh(&challenge).await {
                    token_override = Some(refreshed);
                    backoff = Duration::from_secs(1);
                    continue;
                }
            }
            sleep_or_shutdown(&mut backoff, &shutdown).await;
            continue;
        }
        if response.status() == StatusCode::METHOD_NOT_ALLOWED
            || response.status() == StatusCode::NOT_FOUND
        {
            return;
        }
        if !response.status().is_success() {
            sleep_or_shutdown(&mut backoff, &shutdown).await;
            continue;
        }
        backoff = Duration::from_secs(1);
        let mut parser = SseBuffer::default();
        loop {
            if shutdown.is_cancelled() {
                return;
            }
            let chunk = tokio::select! {
                chunk = tokio::time::timeout(Duration::from_secs(300), response.chunk()) => match chunk {
                    Ok(chunk) => chunk,
                    Err(_) => break,
                },
                _ = shutdown.cancelled() => return,
            };
            match chunk {
                Ok(Some(bytes)) => {
                    let text = String::from_utf8_lossy(&bytes);
                    let events = match parser.feed(&text) {
                        Ok(events) => events,
                        Err(_) => break,
                    };
                    for data in events {
                        if let Ok(value) = serde_json::from_str::<Value>(&data) {
                            if let Ok(incoming) = parse_incoming_value(value) {
                                if tokio::select! {
                                    result = sender.send(Ok(incoming)) => result.is_err(),
                                    _ = shutdown.cancelled() => true,
                                } {
                                    return;
                                }
                            }
                        }
                    }
                }
                Ok(None) | Err(_) => break,
            }
        }
        sleep_or_shutdown(&mut backoff, &shutdown).await;
    }
}

async fn sleep_or_shutdown(backoff: &mut Duration, shutdown: &CancellationToken) {
    tokio::select! {
        _ = tokio::time::sleep(*backoff) => {
            *backoff = (*backoff * 2).min(Duration::from_secs(30));
        }
        _ = shutdown.cancelled() => {}
    }
}

#[derive(Default)]
struct SseBuffer {
    pending: String,
}

impl SseBuffer {
    fn feed(&mut self, input: &str) -> Result<Vec<String>, TransportError> {
        if self.pending.len().saturating_add(input.len()) > MAX_SSE_BUFFER_BYTES {
            return Err(TransportError::TooLarge);
        }
        self.pending.push_str(input);
        let mut events = Vec::new();
        while let Some((index, separator)) = event_end(&self.pending) {
            let block = self.pending[..index].to_string();
            self.pending.drain(..index + separator);
            let mut data = String::new();
            for line in block.lines() {
                let line = line.trim_end_matches('\r');
                if let Some(value) = line.strip_prefix("data:") {
                    if !data.is_empty() {
                        data.push('\n');
                    }
                    data.push_str(value.trim_start());
                }
            }
            if !data.is_empty() {
                events.push(data);
            }
        }
        Ok(events)
    }
}

fn event_end(pending: &str) -> Option<(usize, usize)> {
    ["\r\n\r\n", "\n\n", "\r\r"]
        .iter()
        .filter_map(|separator| {
            pending
                .find(separator)
                .map(|index| (index, separator.len()))
        })
        .min_by_key(|(index, _)| *index)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse_buffer_accepts_crlf_and_bounds_pending_data() {
        let mut buffer = SseBuffer::default();
        assert_eq!(
            buffer
                .feed(
                    "data: one

data: two

"
                )
                .unwrap(),
            ["one", "two"]
        );
        let oversized = "x".repeat(MAX_SSE_BUFFER_BYTES + 1);
        assert!(buffer.feed(&oversized).is_err());
    }

    #[test]
    fn sse_events_are_split_and_joined() {
        let events = parse_sse("event: message\ndata: {\"a\":1}\n\ndata: x\ndata: y\n\n");
        assert_eq!(events, vec!["{\"a\":1}".to_string(), "x\ny".to_string()]);
    }

    #[test]
    fn streaming_sse_buffer_handles_split_events() {
        let mut parser = SseBuffer::default();
        let input = "data: {\"a\"";
        assert!(parser.feed(input).unwrap().is_empty());
        let input = ":1}\n\ndata: 2\n\n";
        assert_eq!(
            parser.feed(input).unwrap(),
            vec!["{\"a\":1}".to_string(), "2".to_string()]
        );
    }

    #[test]
    fn http_headers_do_not_leak_into_debug() {
        let config = ServerConfig::new("remote", "")
            .with_url("https://example.com/mcp")
            .with_header("X-Api-Key", "secret-value")
            .with_auth_token_env("MCP_TOKEN");
        let text = format!("{config:?}");
        assert!(!text.contains("secret-value"));
        assert!(text.contains("X-Api-Key"));
        assert!(text.contains("MCP_TOKEN"));
    }
}
