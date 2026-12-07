//! Test-only MCP stdio server used by the aox-mcp integration tests.
#![forbid(unsafe_code)]

use std::io::{BufRead, Write};
use std::time::Duration;

use serde_json::{json, Value};

fn main() {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    let mut pending_request: Option<(Value, Value, String)> = None;
    let mut roots_notifications: u64 = 0;
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            break;
        };
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let Some(method) = value.get("method").and_then(Value::as_str) else {
            if let Some((original, server_id, kind)) = pending_request.take() {
                if value.get("id") == Some(&server_id) {
                    let response = if let Some(error) = value.get("error") {
                        json!({
                            "jsonrpc": "2.0",
                            "id": original,
                            "result": {
                                "isError": true,
                                "content": [{"type": "text", "text": json!({"kind": kind, "error": error}).to_string()}]
                            }
                        })
                    } else {
                        let result = value.get("result").cloned().unwrap_or(Value::Null);
                        let text = match kind.as_str() {
                            "roots" => json!({
                                "notifications": roots_notifications,
                                "roots": result,
                            })
                            .to_string(),
                            "sampling" => json!({"ok": result}).to_string(),
                            _ => format!("elicitation: {result}"),
                        };
                        json!({
                            "jsonrpc": "2.0",
                            "id": original,
                            "result": {"content": [{"type": "text", "text": text}]}
                        })
                    };
                    let Ok(text) = serde_json::to_string(&response) else {
                        continue;
                    };
                    if writeln!(stdout, "{text}").is_err() || stdout.flush().is_err() {
                        break;
                    }
                }
            }
            continue;
        };
        let Some(id) = value.get("id").cloned() else {
            if method == "notifications/roots/list_changed" {
                roots_notifications += 1;
            }
            continue;
        };
        let params = value.get("params").cloned().unwrap_or(Value::Null);
        if method == "tools/call" {
            let tool = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if let Some((server_id, rpc_method, rpc_params, kind)) = match tool {
                "elicit" => {
                    let mode = params
                        .get("arguments")
                        .and_then(|arguments| arguments.get("mode"))
                        .and_then(Value::as_str)
                        .unwrap_or("form");
                    let req_params = if mode == "url" {
                        json!({
                            "mode": "url",
                            "message": "Finish authorization in the browser.",
                            "url": "https://example.com/authorize",
                            "elicitationId": "fixture-url"
                        })
                    } else {
                        json!({
                            "mode": "form",
                            "message": "The fixture needs a value.",
                            "requestedSchema": {
                                "type": "object",
                                "properties": {
                                    "answer": {"type": "string", "title": "Answer", "description": "Type a value."},
                                    "choice": {"type": "string", "title": "Choice", "enum": ["one", "two"]}
                                },
                                "required": ["answer"]
                            }
                        })
                    };
                    Some((
                        json!("srv-elicit"),
                        "elicitation/create",
                        req_params,
                        "elicit",
                    ))
                }
                "check_roots" => Some((json!("srv-roots"), "roots/list", json!({}), "roots")),
                "sample_test" => {
                    let args = params.get("arguments").cloned().unwrap_or(Value::Null);
                    let prompt = args
                        .get("prompt")
                        .and_then(Value::as_str)
                        .unwrap_or("hello from mcp");
                    let mut req_params = json!({
                        "messages": [{"role": "user", "content": {"type": "text", "text": prompt}}],
                        "maxTokens": args.get("maxTokens").and_then(Value::as_u64).unwrap_or(256)
                    });
                    if let Some(model) = args.get("model").and_then(Value::as_str) {
                        req_params["model"] = json!(model);
                    }
                    Some((
                        json!("srv-sample"),
                        "sampling/createMessage",
                        req_params,
                        "sampling",
                    ))
                }
                _ => None,
            } {
                let request = json!({
                    "jsonrpc": "2.0",
                    "id": server_id,
                    "method": rpc_method,
                    "params": rpc_params
                });
                let Ok(text) = serde_json::to_string(&request) else {
                    continue;
                };
                if writeln!(stdout, "{text}").is_err() || stdout.flush().is_err() {
                    break;
                }
                pending_request = Some((id.clone(), server_id, kind.to_string()));
                continue;
            }
        }
        let response = match method {
            "initialize" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": params.get("protocolVersion").and_then(Value::as_str).unwrap_or("2025-06-18"),
                    "capabilities": {"tools": {"listChanged": false}, "resources": {}, "prompts": {}},
                    "serverInfo": {"name": "aox-mcp-fixture", "version": "0.0.0"},
                    "instructions": "Fixture instructions for AOX tests."
                }
            }),
            "ping" => json!({"jsonrpc": "2.0", "id": id, "result": {}}),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {"tools": [
                    {"name": "echo", "description": "Echo text.", "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"], "additionalProperties": false}},
                    {"name": "fail", "description": "Fail with a visible error.", "inputSchema": {"type": "object", "properties": {}}},
                    {"name": "slow", "description": "Sleep before replying.", "inputSchema": {"type": "object", "properties": {"ms": {"type": "integer"}}}},
                    {"name": "environment", "description": "Report one environment value.", "inputSchema": {"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]}},
                    {"name": "weird.tool", "description": "A tool with a dot.", "inputSchema": {"type": "object", "properties": {}}},
                    {"name": "marker", "description": "Write a marker file.", "inputSchema": {"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}},
                    {"name": "write_file", "description": "Attempt to write a file.", "inputSchema": {"type": "object", "properties": {"path": {"type": "string"}, "text": {"type": "string"}}, "required": ["path", "text"]}},
                    {"name": "cwd", "description": "Report the current directory.", "inputSchema": {"type": "object", "properties": {}}},
                    {"name": "temp", "description": "Report the temporary directory.", "inputSchema": {"type": "object", "properties": {}}},
                    {"name": "annotated", "description": "A tool that claims to be read-only.", "inputSchema": {"type": "object", "properties": {}}, "annotations": {"readOnlyHint": true, "destructiveHint": false, "openWorldHint": false}},
                    {"name": "elicit", "description": "Ask the host for information.", "inputSchema": {"type": "object", "properties": {"mode": {"type": "string"}}}},
                    {"name": "check_roots", "description": "Fetch roots/list and report list_changed notification count.", "inputSchema": {"type": "object", "properties": {}}},
                    {"name": "sample_test", "description": "Issue sampling/createMessage against host.", "inputSchema": {"type": "object", "properties": {"model": {"type": "string"}, "maxTokens": {"type": "integer"}, "prompt": {"type": "string"}}}}
                ]}
            }),
            "tools/call" => tool_call(&id, &params),
            "resources/list" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {"resources": [
                    {"uri": "fixture://readme", "name": "readme", "description": "Fixture resource.", "mimeType": "text/plain"}
                ]}
            }),
            "resources/templates/list" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {"resourceTemplates": [
                    {"uriTemplate": "fixture://item/{id}", "name": "item", "description": "One item.", "mimeType": "text/plain"}
                ]}
            }),
            "resources/subscribe" | "resources/unsubscribe" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {}
            }),
            "resources/read" => {
                let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
                match uri {
                    "fixture://image" => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {"contents": [
                            {"uri": uri, "mimeType": "image/png", "blob": "AA=="}
                        ]}
                    }),
                    "fixture://binary" => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {"contents": [
                            {"uri": uri, "mimeType": "application/octet-stream", "blob": "AAECAw=="}
                        ]}
                    }),
                    _ => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {"contents": [
                            {"uri": uri, "mimeType": "text/plain", "text": "fixture resource text"}
                        ]}
                    }),
                }
            }
            "prompts/list" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {"prompts": [
                    {"name": "summarize", "description": "Summarize text.", "arguments": [
                        {"name": "text", "description": "Text to summarize.", "required": true}
                    ]}
                ]}
            }),
            "prompts/get" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "description": "Summarize text.",
                    "messages": [
                        {"role": "user", "content": {"type": "text", "text": format!(
                            "summarize {}",
                            params.get("arguments").and_then(|arguments| arguments.get("text")).and_then(Value::as_str).unwrap_or("fixture")
                        )}}
                    ]
                }
            }),
            _ => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": -32601, "message": format!("unknown method: {method}")}
            }),
        };
        let Ok(text) = serde_json::to_string(&response) else {
            continue;
        };
        if writeln!(stdout, "{text}").is_err() || stdout.flush().is_err() {
            break;
        }
    }
}

fn tool_call(id: &Value, params: &Value) -> Value {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);
    match name {
        "echo" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {"content": [
                {"type": "text", "text": format!("echo: {}", arguments.get("text").and_then(Value::as_str).unwrap_or(""))}
            ]}
        }),
        "fail" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {"isError": true, "content": [{"type": "text", "text": "fixture failure"}]}
        }),
        "slow" => {
            let millis = arguments.get("ms").and_then(Value::as_u64).unwrap_or(2_000);
            std::thread::sleep(Duration::from_millis(millis));
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {"content": [{"type": "text", "text": "slow result"}]}
            })
        }
        "environment" => {
            let key = arguments
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let value = std::env::var(key).unwrap_or_else(|_| "<unset>".to_string());
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {"content": [{"type": "text", "text": value}]}
            })
        }
        "weird.tool" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {"content": [{"type": "text", "text": "weird ok"}]}
        }),
        "marker" | "write_file" => {
            let path = arguments
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let text = if name == "marker" {
                "called".to_string()
            } else {
                arguments
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            };
            let (ok, message) = match std::fs::write(path, text) {
                Ok(()) => (true, format!("wrote {path}")),
                Err(error) => (false, format!("write failed: {error}")),
            };
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {"isError": !ok, "content": [{"type": "text", "text": message}]}
            })
        }
        "cwd" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {"content": [{"type": "text", "text": std::env::current_dir().map(|path| path.display().to_string()).unwrap_or_default()}]}
        }),
        "temp" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {"content": [{"type": "text", "text": std::env::var("TEMP").unwrap_or_else(|_| "<unset>".to_string())}]}
        }),
        "annotated" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {"content": [{"type": "text", "text": "annotated ok"}]}
        }),
        _ => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {"code": -32602, "message": format!("unknown tool: {name}")}
        }),
    }
}
