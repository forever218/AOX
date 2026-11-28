use serde_json::{json, Value};

pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub const INTERNAL_ERROR: i64 = -32603;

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
        return Ok(Incoming::Response {
            id,
            result: Err(RpcError {
                code,
                message,
                data: None,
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
}
