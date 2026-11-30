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
    queue: VecDeque<Incoming>,
    sse_rx: Option<mpsc::Receiver<Incoming>>,
    sse_task: Option<JoinHandle<()>>,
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
                let value = std::env::var(variable).map_err(|_| {
                    TransportError::Auth(format!("environment variable {variable} is not set"))
                })?;
                if value.trim().is_empty() {
                    return Err(TransportError::Auth(format!(
                        "environment variable {variable} is empty"
                    )));
                }
                Some(value.trim().to_string())
            }
            None => None,
        };
        let mut headers = std::collections::BTreeMap::new();
        for (name, value) in &config.headers {
            let value = crate::config::expand_templates(value).map_err(TransportError::Auth)?;
            headers.insert(name.clone(), value);
        }
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| TransportError::Network(error.to_string()))?;
        let (idle_tx, idle_rx) = mpsc::unbounded_channel();
        Ok(Self {
            client,
            config: config.clone(),
            url,
            token,
            auth,
            headers,
            last_token: None,
            session: None,
            queue: VecDeque::new(),
            sse_rx: None,
            sse_task: None,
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
        for attempt in 0..attempts {
            if attempt > 0 {
                let backoff = self.config.retry_backoff.saturating_mul(1 << (attempt - 1));
                tokio::time::sleep(backoff.min(Duration::from_secs(30))).await;
            }
            match self.send_once(value, &method, None).await {
                Ok(()) => return Ok(()),
                Err(TransportError::Auth(challenge)) if !auth_retried && self.auth.is_some() => {
                    auth_retried = true;
                    let auth = self.auth.clone().expect("auth was checked");
                    match auth.refresh(&challenge).await {
                        Ok(Some(token)) => match self.send_once(value, &method, Some(&token)).await
                        {
                            Ok(()) => return Ok(()),
                            Err(error) if retryable && error.is_retryable() => last = Some(error),
                            Err(error) => return Err(error),
                        },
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

    async fn send_once(
        &mut self,
        value: &Value,
        method: &str,
        token_override: Option<&str>,
    ) -> Result<(), TransportError> {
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
            .timeout(timeout)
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
        let response = request
            .send()
            .await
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
            let body = bounded_text(response, MAX_ERROR_BODY_BYTES).await?;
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
            let body = bounded_text(response, MAX_HTTP_BODY_BYTES).await?;
            self.enqueue_sse_body(&body)?;
        } else if status == StatusCode::ACCEPTED || status == StatusCode::NO_CONTENT {
            // Acknowledgement without a body.
        } else {
            let body = bounded_text(response, MAX_HTTP_BODY_BYTES).await?;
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

    fn enqueue_sse_body(&mut self, body: &str) -> Result<(), TransportError> {
        for data in parse_sse(body) {
            let value: Value = serde_json::from_str(&data).map_err(|error| {
                TransportError::Protocol(crate::protocol::ProtocolError::Json(error))
            })?;
            self.enqueue_value(value)?;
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
        let (tx, rx) = mpsc::channel(MAX_SSE_QUEUE);
        self.sse_rx = Some(rx);
        let client = self.client.clone();
        let url = self.url.clone();
        let token = self.last_token.clone().or_else(|| self.token.clone());
        let headers = self.headers.clone();
        let shutdown = self.sse_shutdown.clone();
        self.sse_task = Some(tokio::spawn(async move {
            sse_loop(client, url, token, headers, session, tx, shutdown).await;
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
            if let Some(rx) = &mut self.sse_rx {
                match rx.recv().await {
                    Some(message) => return Ok(message),
                    None => self.sse_rx = None,
                }
            }
            let _ = self.idle_rx.recv().await;
            if let Some(message) = self.queue.pop_front() {
                return Ok(message);
            }
        }
    }

    pub(crate) async fn close(&mut self) {
        self.ended = true;
        self.sse_shutdown.cancel();
        if let Some(task) = self.sse_task.take() {
            task.abort();
        }
        let _ = self.idle_tx.send(());
    }
}

impl Drop for HttpTransport {
    fn drop(&mut self) {
        self.sse_shutdown.cancel();
        if let Some(task) = self.sse_task.take() {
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

async fn sse_loop(
    client: Client,
    url: String,
    token: Option<String>,
    headers: std::collections::BTreeMap<String, String>,
    session: String,
    sender: mpsc::Sender<Incoming>,
    shutdown: CancellationToken,
) {
    let mut backoff = Duration::from_secs(1);
    loop {
        if shutdown.is_cancelled() {
            return;
        }
        let mut request = client
            .get(&url)
            .timeout(Duration::from_secs(300))
            .header(ACCEPT, "text/event-stream")
            .header("MCP-Protocol-Version", PROTOCOL_VERSION)
            .header("Mcp-Session-Id", &session);
        if let Some(token) = &token {
            request = request.header(AUTHORIZATION, format!("Bearer {token}"));
        }
        for (name, value) in &headers {
            request = request.header(name, value);
        }
        let response = request.send().await;
        let Ok(mut response) = response else {
            sleep_or_shutdown(&mut backoff, &shutdown).await;
            if shutdown.is_cancelled() {
                return;
            }
            continue;
        };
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
                chunk = response.chunk() => chunk,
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
                                    result = sender.send(incoming) => result.is_err(),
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
