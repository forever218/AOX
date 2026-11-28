//! Test-only native MCP plugin fixture.
#![forbid(unsafe_code)]

use std::io::{BufRead, Write};

use serde_json::{json, Value};

fn main() {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(method) = value.get("method").and_then(Value::as_str) else {
            continue;
        };
        let Some(id) = value.get("id").cloned() else {
            continue;
        };
        let response = match method {
            "initialize" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "2025-06-18",
                    "capabilities": {"tools": {}, "resources": {}},
                    "serverInfo": {"name": "aox-plugin-fixture", "version": "0.0.0"}
                }
            }),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {"tools": [
                    {"name": "echo", "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}}},
                    {"name": "environment", "inputSchema": {"type": "object", "properties": {"name": {"type": "string"}}}}
                ]}
            }),
            "tools/call" => {
                let params = value.get("params").cloned().unwrap_or(Value::Null);
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);
                let text = if name == "environment" {
                    std::env::var(
                        arguments
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default(),
                    )
                    .unwrap_or_else(|_| "<unset>".to_string())
                } else {
                    format!(
                        "echo: {}",
                        arguments.get("text").and_then(Value::as_str).unwrap_or("")
                    )
                };
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {"content": [{"type": "text", "text": text}]}
                })
            }
            "resources/list" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {"resources": []}
            }),
            "prompts/list" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {"prompts": []}
            }),
            _ => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": -32601, "message": "unsupported"}
            }),
        };
        let _ = writeln!(stdout, "{response}");
        let _ = stdout.flush();
    }
}
