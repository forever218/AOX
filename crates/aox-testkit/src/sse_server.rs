use std::collections::{BTreeMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedHttpRequest {
    pub method: String,
    pub path: String,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

impl RecordedHttpRequest {
    #[must_use]
    pub fn body_json(&self) -> Option<Value> {
        serde_json::from_slice(&self.body).ok()
    }

    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }
}

#[derive(Clone, Debug)]
pub struct SseFrameSpec {
    bytes: Vec<u8>,
    delay: Option<Duration>,
}

impl SseFrameSpec {
    #[must_use]
    pub fn data(payload: impl AsRef<str>) -> Self {
        Self {
            bytes: format!("data: {}\n\n", payload.as_ref()).into_bytes(),
            delay: None,
        }
    }

    #[must_use]
    pub fn event(event: impl AsRef<str>, payload: impl AsRef<str>) -> Self {
        Self {
            bytes: format!("event: {}\ndata: {}\n\n", event.as_ref(), payload.as_ref())
                .into_bytes(),
            delay: None,
        }
    }

    #[must_use]
    pub fn comment(comment: impl AsRef<str>) -> Self {
        Self {
            bytes: format!(": {}\n\n", comment.as_ref()).into_bytes(),
            delay: None,
        }
    }

    #[must_use]
    pub fn keep_alive() -> Self {
        Self::comment("keep-alive")
    }

    #[must_use]
    pub fn raw(bytes: impl Into<Vec<u8>>) -> Self {
        Self {
            bytes: bytes.into(),
            delay: None,
        }
    }

    #[must_use]
    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = Some(delay);
        self
    }
}

#[derive(Clone, Debug)]
pub enum SseScriptedResponse {
    Stream {
        status: u16,
        headers: Vec<(String, String)>,
        frames: Vec<SseFrameSpec>,
        chunked_unterminated: bool,
    },
    HttpError {
        status: u16,
        headers: Vec<(String, String)>,
        body: String,
    },
    Raw(Vec<u8>),
}

impl SseScriptedResponse {
    #[must_use]
    pub fn ok_sse(frames: Vec<SseFrameSpec>) -> Self {
        Self::Stream {
            status: 200,
            headers: Vec::new(),
            frames,
            chunked_unterminated: false,
        }
    }

    /// Sends any prefix frames as `text/event-stream` and closes the socket
    /// before a terminal `[DONE]` or `message_stop` event.
    #[must_use]
    pub fn premature_eof(prefix_frames: Vec<SseFrameSpec>) -> Self {
        Self::Stream {
            status: 200,
            headers: Vec::new(),
            frames: prefix_frames,
            chunked_unterminated: false,
        }
    }

    /// Sends `Transfer-Encoding: chunked` SSE frames and closes the socket
    /// without writing the terminating `0\r\n\r\n` chunk.
    #[must_use]
    pub fn chunked_eof(prefix_frames: Vec<SseFrameSpec>) -> Self {
        Self::Stream {
            status: 200,
            headers: Vec::new(),
            frames: prefix_frames,
            chunked_unterminated: true,
        }
    }

    /// Sends optional prefix frames, writes a truncated JSON `data:` frame,
    /// and optionally closes the stream immediately.
    #[must_use]
    pub fn truncated_json_frame(
        mut prefix_frames: Vec<SseFrameSpec>,
        truncated_json: impl AsRef<str>,
        close_after: bool,
    ) -> Self {
        prefix_frames.push(SseFrameSpec::data(truncated_json.as_ref()));
        if !close_after {
            prefix_frames.push(SseFrameSpec::data("[DONE]"));
        }
        Self::Stream {
            status: 200,
            headers: Vec::new(),
            frames: prefix_frames,
            chunked_unterminated: false,
        }
    }

    #[must_use]
    pub fn http_error(status: u16, body: impl Into<String>) -> Self {
        Self::HttpError {
            status,
            headers: Vec::new(),
            body: body.into(),
        }
    }

    #[must_use]
    pub fn rate_limited(retry_after: Option<&str>, body: impl Into<String>) -> Self {
        let mut resp = Self::http_error(429, body);
        if let Some(value) = retry_after {
            resp = resp.with_header("retry-after", value);
        }
        resp
    }

    #[must_use]
    pub fn overloaded(body: impl Into<String>) -> Self {
        Self::http_error(529, body)
    }

    #[must_use]
    pub fn raw(bytes: impl Into<Vec<u8>>) -> Self {
        Self::Raw(bytes.into())
    }

    #[must_use]
    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        match &mut self {
            Self::Stream { headers, .. } | Self::HttpError { headers, .. } => {
                headers.push((name.into(), value.into()));
            }
            Self::Raw(_) => {}
        }
        self
    }
}

/// Reusable local TCP HTTP/SSE fault-injection server for stream resilience tests.
pub struct SseFaultServer {
    addr: SocketAddr,
    requests: Arc<Mutex<Vec<RecordedHttpRequest>>>,
    queue: Arc<Mutex<VecDeque<SseScriptedResponse>>>,
    task: JoinHandle<()>,
}

impl SseFaultServer {
    pub async fn start(
        responses: impl IntoIterator<Item = SseScriptedResponse>,
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let requests = Arc::new(Mutex::new(Vec::new()));
        let queue = Arc::new(Mutex::new(responses.into_iter().collect::<VecDeque<_>>()));
        let req_clone = Arc::clone(&requests);
        let queue_clone = Arc::clone(&queue);
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let req_ref = Arc::clone(&req_clone);
                let queue_ref = Arc::clone(&queue_clone);
                tokio::spawn(async move {
                    let _ = handle_connection(stream, req_ref, queue_ref).await;
                });
            }
        });
        Ok(Self {
            addr,
            requests,
            queue,
            task,
        })
    }

    pub fn enqueue(&self, response: SseScriptedResponse) {
        self.queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push_back(response);
    }

    #[must_use]
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    #[must_use]
    pub fn uri(&self) -> String {
        format!("http://{}", self.addr)
    }

    #[must_use]
    pub fn base_url_v1(&self) -> String {
        format!("http://{}/v1", self.addr)
    }

    #[must_use]
    pub fn requests(&self) -> Vec<RecordedHttpRequest> {
        self.requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    #[must_use]
    pub fn request_count(&self) -> usize {
        self.requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }
}

impl Drop for SseFaultServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn handle_connection(
    mut stream: TcpStream,
    requests: Arc<Mutex<Vec<RecordedHttpRequest>>>,
    queue: Arc<Mutex<VecDeque<SseScriptedResponse>>>,
) -> std::io::Result<()> {
    let request = read_http_request(&mut stream).await?;
    requests
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(request);

    let next = queue
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .pop_front()
        .unwrap_or_else(|| SseScriptedResponse::http_error(500, "no scripted response left"));

    match next {
        SseScriptedResponse::Raw(bytes) => {
            stream.write_all(&bytes).await?;
            stream.flush().await?;
        }
        SseScriptedResponse::HttpError {
            status,
            headers,
            body,
        } => {
            let reason = status_reason(status);
            let mut head = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                body.len()
            );
            for (name, value) in headers {
                head.push_str(&format!("{name}: {value}\r\n"));
            }
            head.push_str("\r\n");
            stream.write_all(head.as_bytes()).await?;
            stream.write_all(body.as_bytes()).await?;
            stream.flush().await?;
        }
        SseScriptedResponse::Stream {
            status,
            headers,
            frames,
            chunked_unterminated,
        } => {
            let reason = status_reason(status);
            let mut head = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n"
            );
            if chunked_unterminated {
                head.push_str("Transfer-Encoding: chunked\r\n");
            }
            for (name, value) in headers {
                head.push_str(&format!("{name}: {value}\r\n"));
            }
            head.push_str("\r\n");
            stream.write_all(head.as_bytes()).await?;
            stream.flush().await?;

            for frame in frames {
                if let Some(delay) = frame.delay {
                    tokio::time::sleep(delay).await;
                }
                if frame.bytes.is_empty() {
                    continue;
                }
                if chunked_unterminated {
                    let chunk_head = format!("{:x}\r\n", frame.bytes.len());
                    stream.write_all(chunk_head.as_bytes()).await?;
                    stream.write_all(&frame.bytes).await?;
                    stream.write_all(b"\r\n").await?;
                } else {
                    stream.write_all(&frame.bytes).await?;
                }
                stream.flush().await?;
            }
        }
    }
    let _ = stream.shutdown().await;
    Ok(())
}

async fn read_http_request(stream: &mut TcpStream) -> std::io::Result<RecordedHttpRequest> {
    let mut buffer = Vec::new();
    let mut temp = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = find_header_end(&buffer) {
            break pos;
        }
        let read = stream.read(&mut temp).await?;
        if read == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "connection closed before HTTP headers",
            ));
        }
        buffer.extend_from_slice(&temp[..read]);
    };

    let head_text = String::from_utf8_lossy(&buffer[..header_end]);
    let mut lines = head_text.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("").to_string();

    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }

    let content_length = headers
        .get("content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    let body_start = header_end + 4;
    let mut body = buffer[body_start..].to_vec();
    while body.len() < content_length {
        let read = stream.read(&mut temp).await?;
        if read == 0 {
            break;
        }
        body.extend_from_slice(&temp[..read]);
    }
    body.truncate(content_length);

    Ok(RecordedHttpRequest {
        method,
        path,
        headers,
        body,
    })
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|window| window == b"\r\n\r\n")
}

fn status_reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        529 => "Site is overloaded",
        _ => "Status",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn send_raw_post(addr: SocketAddr, path: &str, body: &str) -> String {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let req = format!(
            "POST {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(req.as_bytes()).await.unwrap();
        stream.flush().await.unwrap();
        let mut out = Vec::new();
        stream.read_to_end(&mut out).await.unwrap();
        String::from_utf8_lossy(&out).into_owned()
    }

    #[tokio::test]
    async fn sse_fault_server_injects_429_529_eof_truncated_json_and_keepalive() {
        let server = SseFaultServer::start([
            SseScriptedResponse::rate_limited(Some("2"), r#"{"error":"rate_limit"}"#),
            SseScriptedResponse::overloaded(r#"{"error":"overloaded"}"#),
            SseScriptedResponse::premature_eof(vec![
                SseFrameSpec::keep_alive(),
                SseFrameSpec::data(r#"{"choices":[{"delta":{"content":"hi"}}]}"#),
            ]),
            SseScriptedResponse::truncated_json_frame(
                vec![SseFrameSpec::comment("keep-alive")],
                r#"{"choices":[{"delta":{"content":"cut"#,
                true,
            ),
            SseScriptedResponse::chunked_eof(vec![SseFrameSpec::event(
                "content_block_delta",
                r#"{"delta":{"text":"partial"}}"#,
            )]),
            SseScriptedResponse::ok_sse(vec![
                SseFrameSpec::keep_alive().with_delay(Duration::from_millis(5)),
                SseFrameSpec::data(
                    r#"{"choices":[{"delta":{"content":"ok"},"finish_reason":"stop"}]}"#,
                ),
                SseFrameSpec::data("[DONE]"),
            ]),
        ])
        .await
        .unwrap();

        let r1 = send_raw_post(server.addr(), "/v1/chat/completions", r#"{"step":1}"#).await;
        assert!(r1.starts_with("HTTP/1.1 429 Too Many Requests"));
        assert!(r1.contains("retry-after: 2\r\n"));
        assert!(r1.contains("rate_limit"));

        let r2 = send_raw_post(server.addr(), "/v1/chat/completions", r#"{"step":2}"#).await;
        assert!(r2.starts_with("HTTP/1.1 529 Site is overloaded"));
        assert!(r2.contains("overloaded"));

        let r3 = send_raw_post(server.addr(), "/v1/chat/completions", r#"{"step":3}"#).await;
        assert!(r3.starts_with("HTTP/1.1 200 OK"));
        assert!(r3.contains(": keep-alive\n\n"));
        assert!(!r3.contains("[DONE]"));

        let r4 = send_raw_post(server.addr(), "/v1/chat/completions", r#"{"step":4}"#).await;
        assert!(r4.contains(r#"data: {"choices":[{"delta":{"content":"cut"#));
        assert!(!r4.contains("[DONE]"));

        let r5 = send_raw_post(server.addr(), "/v1/messages", r#"{"step":5}"#).await;
        assert!(r5.contains("Transfer-Encoding: chunked\r\n"));
        assert!(r5.contains("event: content_block_delta\n"));
        assert!(!r5.contains("\r\n0\r\n\r\n"));

        let r6 = send_raw_post(server.addr(), "/v1/chat/completions", r#"{"step":6}"#).await;
        assert!(r6.contains(": keep-alive\n\n"));
        assert!(r6.contains("data: [DONE]\n\n"));

        let recorded = server.requests();
        assert_eq!(recorded.len(), 6);
        assert_eq!(recorded[0].method, "POST");
        assert_eq!(recorded[0].path, "/v1/chat/completions");
        assert_eq!(
            recorded[0].body_json(),
            Some(serde_json::json!({"step": 1}))
        );
        assert_eq!(recorded[4].path, "/v1/messages");
    }
}
