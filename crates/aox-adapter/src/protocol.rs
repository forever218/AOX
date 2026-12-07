use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt};
use tokio_util::sync::CancellationToken;

pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const INTERNAL_ERROR: i64 = -32603;
pub const REQUEST_CANCELLED: i64 = -32800;
pub const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;
const MAX_INFLIGHT_REQUESTS: usize = 4_096;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RpcErrorData {
    pub code: String,
    pub message_key: String,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<RpcErrorData>,
}

impl RpcError {
    #[must_use]
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    /// Protocol-level validation; the wire keeps the numeric code and raw text.
    #[must_use]
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(INVALID_PARAMS, message)
    }

    /// Protocol-level internal failure; the wire keeps the numeric code and raw text.
    #[must_use]
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(INTERNAL_ERROR, message)
    }

    /// Rejects request parameters with the application's input taxonomy.
    #[must_use]
    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self::notice_invalid(&aox_api::Notice::new(
            aox_api::ErrorCode::InvalidInput,
            message,
        ))
    }

    /// Reports an adapter-side failure with the application's internal code.
    #[must_use]
    pub fn internal_error(message: impl Into<String>) -> Self {
        Self::notice_internal(&aox_api::Notice::new(
            aox_api::ErrorCode::CoreInternal,
            message,
        ))
    }

    /// Reports a cancelled in-flight request with standard JSON-RPC code and notice data.
    #[must_use]
    pub fn cancelled(message: impl Into<String>) -> Self {
        Self::notice(
            REQUEST_CANCELLED,
            &aox_api::Notice::new(aox_api::ErrorCode::Aborted, message),
        )
    }

    /// Classifies one application failure once at the adapter boundary; the
    /// message stays human-readable while `data` lets clients route on the code.
    #[must_use]
    pub fn notice(code: i64, notice: &aox_api::Notice) -> Self {
        Self {
            code,
            message: notice.text(),
            data: Some(RpcErrorData {
                code: notice.code().as_str().to_string(),
                message_key: notice.message_key().as_str().to_string(),
                detail: notice.detail().map(ToOwned::to_owned),
            }),
        }
    }

    #[must_use]
    pub fn notice_internal(notice: &aox_api::Notice) -> Self {
        Self::notice(INTERNAL_ERROR, notice)
    }

    #[must_use]
    pub fn notice_invalid(notice: &aox_api::Notice) -> Self {
        Self::notice(INVALID_PARAMS, notice)
    }

    /// Client-actionable core/session conditions are invalid parameters; the
    /// rest are adapter-internal failures. Both carry the structured data.
    #[must_use]
    pub fn core_failure(error: &aox_api::CoreError) -> Self {
        let notice = error.notice();
        match notice.code() {
            aox_api::ErrorCode::CoreConfig
            | aox_api::ErrorCode::InvalidInput
            | aox_api::ErrorCode::SessionNotFound
            | aox_api::ErrorCode::SessionFormatUnsupported
            | aox_api::ErrorCode::SessionMigrationRequired
            | aox_api::ErrorCode::SessionLocked
            | aox_api::ErrorCode::SessionReadOnly
            | aox_api::ErrorCode::SessionAlreadyExists => Self::notice_invalid(&notice),
            _ => Self::notice_internal(&notice),
        }
    }
}

#[derive(Clone, Debug)]
pub enum Incoming {
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
    Response {
        id: Value,
        result: Result<Value, RpcError>,
    },
}

pub fn parse_line(line: &str) -> Result<Incoming, RpcError> {
    let value: Value =
        serde_json::from_str(line).map_err(|error| RpcError::invalid(error.to_string()))?;
    let object = value
        .as_object()
        .ok_or_else(|| RpcError::invalid("JSON-RPC message must be an object"))?;
    if let Some(method) = object.get("method").and_then(Value::as_str) {
        let params = object.get("params").cloned().unwrap_or(Value::Null);
        if let Some(id) = object.get("id") {
            return Ok(Incoming::Request {
                id: id.clone(),
                method: method.to_string(),
                params,
            });
        }
        return Ok(Incoming::Notification {
            method: method.to_string(),
            params,
        });
    }
    let id = object
        .get("id")
        .cloned()
        .ok_or_else(|| RpcError::invalid("response is missing id"))?;
    if let Some(error) = object.get("error") {
        let code = error
            .get("code")
            .and_then(Value::as_i64)
            .unwrap_or(INTERNAL_ERROR);
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("JSON-RPC error")
            .to_string();
        let data = error.get("data").and_then(|value| {
            let code = value.get("code")?.as_str()?.to_string();
            let message_key = value.get("messageKey")?.as_str()?.to_string();
            let detail = value
                .get("detail")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            Some(RpcErrorData {
                code,
                message_key,
                detail,
            })
        });
        return Ok(Incoming::Response {
            id,
            result: Err(RpcError {
                code,
                message,
                data,
            }),
        });
    }
    Ok(Incoming::Response {
        id,
        result: Ok(object.get("result").cloned().unwrap_or(Value::Null)),
    })
}

#[must_use]
pub fn result(id: &Value, value: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": value})
}

#[must_use]
pub fn error(id: &Value, error: &RpcError) -> Value {
    let mut payload = json!({"code": error.code, "message": error.message});
    if let Some(data) = &error.data {
        let mut value = json!({
            "code": data.code,
            "messageKey": data.message_key,
        });
        if let Some(detail) = &data.detail {
            value["detail"] = Value::String(detail.clone());
        }
        payload["data"] = value;
    }
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": payload
    })
}

#[must_use]
pub fn request(id: u64, method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
}

#[must_use]
pub fn notification(method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "method": method, "params": params})
}

/// Reads a single newline-delimited JSON-RPC frame bounded by `limit` bytes
/// before buffering completes, preventing OOM on unterminated oversized frames.
pub async fn read_limited<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    out: &mut Vec<u8>,
    limit: usize,
) -> std::io::Result<usize> {
    loop {
        let (take, newline) = {
            let buf = reader.fill_buf().await?;
            if buf.is_empty() {
                return Ok(out.len());
            }
            let newline = buf.iter().position(|byte| *byte == b'\n');
            let take = newline.map_or(buf.len(), |index| index + 1);
            if out.len().saturating_add(take) > limit {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "inbound frame exceeds the size limit",
                ));
            }
            out.extend_from_slice(&buf[..take]);
            (take, newline.is_some())
        };
        reader.consume(take);
        if newline {
            return Ok(out.len());
        }
    }
}

/// Tracks in-flight JSON-RPC request cancellation tokens keyed by request ID.
#[derive(Clone, Default)]
pub struct InflightRequests {
    entries: Arc<Mutex<HashMap<String, CancellationToken>>>,
}

pub struct RequestGuard {
    entries: Arc<Mutex<HashMap<String, CancellationToken>>>,
    key: Option<String>,
}

impl Drop for RequestGuard {
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            self.entries
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(&key);
        }
    }
}

impl InflightRequests {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn key(id: &Value) -> String {
        id.to_string()
    }

    pub fn register(&self, id: &Value) -> Option<(CancellationToken, RequestGuard)> {
        let key = Self::key(id);
        let token = CancellationToken::new();
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if entries.len() >= MAX_INFLIGHT_REQUESTS && !entries.contains_key(&key) {
            return None;
        }
        entries.insert(key.clone(), token.clone());
        Some((
            token,
            RequestGuard {
                entries: self.entries.clone(),
                key: Some(key),
            },
        ))
    }

    pub fn cancel(&self, id: &Value) -> bool {
        let key = Self::key(id);
        let token = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&key)
            .cloned();
        if let Some(token) = token {
            token.cancel();
            true
        } else {
            false
        }
    }

    pub fn cancel_all(&self) {
        let tokens = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .values()
            .cloned()
            .collect::<Vec<_>>();
        for token in tokens {
            token.cancel();
        }
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Resolves a workspace-relative or absolute path against the canonicalized
/// `workspace` root before any filesystem read, returning the canonicalized
/// path or an `InvalidInput` error if it escapes the workspace.
pub fn resolve_workspace_path(
    workspace: &Path,
    raw: &str,
    outside_message: &str,
) -> Result<PathBuf, RpcError> {
    let canonical_workspace = canonicalize_with_ancestor(workspace);
    let raw_path = Path::new(raw);
    let candidate = if raw_path.is_absolute() {
        raw_path.to_path_buf()
    } else {
        canonical_workspace.join(raw_path)
    };
    let canonical_candidate = canonicalize_with_ancestor(&candidate);
    if !canonical_candidate.starts_with(&canonical_workspace) {
        return Err(RpcError::invalid_input(outside_message));
    }
    Ok(canonical_candidate)
}

fn canonicalize_with_ancestor(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    let normalized = normalize_lexical(path);
    let mut current = normalized.as_path();
    let mut tail = Vec::new();
    while let Some(name) = current.file_name() {
        tail.push(name.to_os_string());
        let Some(parent) = current.parent() else {
            break;
        };
        if let Ok(mut canonical_parent) = std::fs::canonicalize(parent) {
            for part in tail.into_iter().rev() {
                canonical_parent.push(part);
            }
            return canonical_parent;
        }
        current = parent;
    }
    normalized
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !matches!(
                    out.components().next_back(),
                    None | Some(Component::RootDir | Component::Prefix(_))
                ) {
                    out.pop();
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notice_errors_carry_structured_redacted_data() {
        let notice = aox_api::Notice::new(aox_api::ErrorCode::ConfigError, "api_key=hunter2");
        let rpc = RpcError::notice_internal(&notice);
        let frame = error(&serde_json::json!(1), &rpc);
        let text = frame.to_string();
        assert!(!text.contains("hunter2"));
        assert_eq!(frame["error"]["data"]["code"], "CONFIG_ERROR");
        assert_eq!(frame["error"]["data"]["messageKey"], "error-config");
    }

    #[test]
    fn request_validation_carries_the_input_taxonomy() {
        let rpc = RpcError::invalid_input("sessionId is required");
        let frame = error(&serde_json::json!(1), &rpc);
        assert_eq!(frame["error"]["code"], INVALID_PARAMS);
        assert_eq!(frame["error"]["data"]["code"], "INVALID_INPUT");
        assert_eq!(frame["error"]["data"]["messageKey"], "error-invalid-input");
        assert_eq!(frame["error"]["data"]["detail"], "sessionId is required");
    }

    #[test]
    fn core_failures_split_client_and_internal_codes() {
        let config = RpcError::core_failure(&aox_api::CoreError::Config("bad".to_string()));
        assert_eq!(config.code, INVALID_PARAMS);
        assert_eq!(config.data.unwrap().code, "CORE_CONFIG");
        let closed = RpcError::core_failure(&aox_api::CoreError::Closed);
        assert_eq!(closed.code, INTERNAL_ERROR);
    }

    #[test]
    fn protocol_errors_keep_the_raw_wire_shape() {
        let rpc = RpcError::invalid("malformed JSON");
        let frame = error(&serde_json::json!(1), &rpc);
        assert!(frame["error"].get("data").is_none());
        assert_eq!(frame["error"]["message"], "malformed JSON");
    }

    #[tokio::test]
    async fn read_limited_enforces_frame_bound() {
        let mut ok_reader = tokio::io::BufReader::new(&b"{\"jsonrpc\":\"2.0\"}\n"[..]);
        let mut out = Vec::new();
        let read = read_limited(&mut ok_reader, &mut out, 1024).await.unwrap();
        assert!(read > 0);

        let mut big_reader = tokio::io::BufReader::new(&b"0123456789abcdef\n"[..]);
        out.clear();
        let err = read_limited(&mut big_reader, &mut out, 8)
            .await
            .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn inflight_requests_cancel_and_clean_up_on_drop() {
        let inflight = InflightRequests::new();
        let id = json!(42);
        let (token, guard) = inflight.register(&id).unwrap();
        assert_eq!(inflight.len(), 1);
        assert!(!token.is_cancelled());
        assert!(inflight.cancel(&id));
        assert!(token.is_cancelled());
        drop(guard);
        assert!(inflight.is_empty());
        assert!(!inflight.cancel(&id));
    }

    #[test]
    fn resolve_workspace_path_rejects_traversal_and_resolves_relative() {
        let temp = tempfile::TempDir::new().unwrap();
        let workspace = temp.path().join("ws");
        let outside = temp.path().join("outside");
        std::fs::create_dir_all(workspace.join("sub")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let file = workspace.join("sub/hello.txt");
        std::fs::write(&file, "hi").unwrap();
        let outside_file = outside.join("secret.txt");
        std::fs::write(&outside_file, "secret").unwrap();

        let resolved = resolve_workspace_path(&workspace, "sub/hello.txt", "outside").unwrap();
        assert_eq!(resolved, file.canonicalize().unwrap());

        assert!(resolve_workspace_path(&workspace, "../outside/secret.txt", "outside").is_err());
        assert!(resolve_workspace_path(&workspace, "../outside/missing.txt", "outside").is_err());
        assert!(
            resolve_workspace_path(&workspace, outside_file.to_str().unwrap(), "outside").is_err()
        );
    }
}
