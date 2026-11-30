use serde::Deserialize;
use serde_json::{json, Value};
use thiserror::Error;

pub const PROTOCOL_VERSION: &str = "2025-06-18";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    #[serde(default)]
    pub data: Option<Value>,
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
}

#[derive(Clone, Debug)]
pub enum Incoming {
    Response {
        id: u64,
        result: Result<Value, RpcError>,
    },
    ServerRequest {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
}

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("invalid MCP JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid MCP message: {0}")]
    Invalid(String),
}

pub fn parse_incoming(line: &str) -> Result<Incoming, ProtocolError> {
    parse_incoming_bytes(line.as_bytes())
}

pub fn parse_incoming_bytes(line: &[u8]) -> Result<Incoming, ProtocolError> {
    let value: Value = serde_json::from_slice(line)?;
    parse_incoming_value(value)
}

pub fn parse_incoming_value(value: Value) -> Result<Incoming, ProtocolError> {
    if let Some(method) = value.get("method").and_then(Value::as_str) {
        if let Some(id) = value.get("id") {
            return Ok(Incoming::ServerRequest {
                id: id.clone(),
                method: method.to_string(),
                params: value.get("params").cloned().unwrap_or(Value::Null),
            });
        }
        return Ok(Incoming::Notification {
            method: method.to_string(),
            params: value.get("params").cloned().unwrap_or(Value::Null),
        });
    }
    let id = value
        .get("id")
        .and_then(Value::as_u64)
        .ok_or_else(|| ProtocolError::Invalid("response has no numeric id".to_string()))?;
    if let Some(error) = value.get("error") {
        let error = serde_json::from_value(error.clone())?;
        return Ok(Incoming::Response {
            id,
            result: Err(error),
        });
    }
    Ok(Incoming::Response {
        id,
        result: Ok(value.get("result").cloned().unwrap_or(Value::Null)),
    })
}

#[must_use]
pub fn request(id: u64, method: &str, params: Option<Value>) -> Value {
    let mut value = json!({"jsonrpc": "2.0", "id": id, "method": method});
    if let Some(params) = params {
        value["params"] = params;
    }
    value
}

#[must_use]
pub fn notification(method: &str, params: Option<Value>) -> Value {
    let mut value = json!({"jsonrpc": "2.0", "method": method});
    if let Some(params) = params {
        value["params"] = params;
    }
    value
}

#[must_use]
pub fn error_response(id: &Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": code, "message": message}
    })
}

#[derive(Clone, Debug, Deserialize)]
pub struct InitializeResult {
    #[serde(default, rename = "protocolVersion")]
    pub protocol_version: String,
    #[serde(default)]
    pub capabilities: Value,
    #[serde(default)]
    pub instructions: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ToolDef {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default, rename = "inputSchema")]
    pub input_schema: Option<Value>,
    #[serde(default)]
    pub annotations: Option<Value>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ListToolsPage {
    #[serde(default)]
    pub tools: Vec<ToolDef>,
    #[serde(default, rename = "nextCursor")]
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CallToolResult {
    #[serde(default)]
    pub content: Vec<Value>,
    #[serde(default, rename = "isError")]
    pub is_error: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ResourcesPage {
    #[serde(default)]
    pub resources: Vec<Value>,
    #[serde(default, rename = "nextCursor")]
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct PromptsPage {
    #[serde(default)]
    pub prompts: Vec<Value>,
    #[serde(default, rename = "nextCursor")]
    pub next_cursor: Option<String>,
}
