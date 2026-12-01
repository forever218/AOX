//! Minimal Agent Client Protocol agent used by the ACP provider tests.

use std::io::{BufRead, Write};

use serde_json::{json, Value};

struct PendingPermission {
    prompt_id: Value,
    session_id: String,
    text: String,
}

fn main() {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    let mut loaded = false;
    let mut pending: Option<PendingPermission> = None;
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            break;
        };
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let id = value.get("id").cloned();
        let method = value.get("method").and_then(Value::as_str);
        match (id, method) {
            (Some(id), Some("initialize")) => {
                send(
                    &mut stdout,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {"protocolVersion": 1, "agentCapabilities": {}}
                    }),
                );
            }
            (Some(id), Some("session/new")) => {
                send(
                    &mut stdout,
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {"sessionId": format!("fixture-{}", std::process::id())}
                    }),
                );
            }
            (Some(id), Some("session/load")) => {
                loaded = true;
                send(
                    &mut stdout,
                    json!({"jsonrpc": "2.0", "id": id, "result": {}}),
                );
            }
            (Some(id), Some("session/prompt")) => {
                let session_id = value
                    .pointer("/params/sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or("fixture")
                    .to_string();
                let text = value
                    .pointer("/params/prompt/0/text")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if text.contains("permission") {
                    send(
                        &mut stdout,
                        json!({
                            "jsonrpc": "2.0",
                            "id": 900,
                            "method": "session/request_permission",
                            "params": {
                                "sessionId": session_id,
                                "toolCall": {"title": "write"},
                                "options": [
                                    {"optionId": "allow", "name": "Allow once", "kind": "allow_once"},
                                    {"optionId": "reject", "name": "Reject", "kind": "reject_once"}
                                ]
                            }
                        }),
                    );
                    pending = Some(PendingPermission {
                        prompt_id: id,
                        session_id,
                        text,
                    });
                } else {
                    respond(&mut stdout, &session_id, id, &text, loaded, false);
                }
            }
            (Some(id), None) if id.as_u64() == Some(900) => {
                let allowed = value
                    .pointer("/result/outcome/optionId")
                    .and_then(Value::as_str)
                    == Some("allow");
                if let Some(pending) = pending.take() {
                    respond(
                        &mut stdout,
                        &pending.session_id,
                        pending.prompt_id,
                        &pending.text,
                        loaded,
                        allowed,
                    );
                }
            }
            _ => {}
        }
    }
}

fn respond(
    stdout: &mut impl Write,
    session_id: &str,
    prompt_id: Value,
    text: &str,
    loaded: bool,
    permission_allowed: bool,
) {
    if text.contains("fail") {
        send(
            stdout,
            json!({
                "jsonrpc": "2.0",
                "id": prompt_id,
                "error": {"code": -32000, "message": "fixture failure"}
            }),
        );
        return;
    }
    if text.contains("permission") {
        let chunk = if permission_allowed {
            "permission allowed"
        } else {
            "permission denied"
        };
        send_update(stdout, session_id, chunk);
        send(
            stdout,
            json!({"jsonrpc": "2.0", "id": prompt_id, "result": {"stopReason": "end_turn"}}),
        );
        return;
    }
    let cwd = std::env::current_dir()
        .map(|cwd| cwd.display().to_string())
        .unwrap_or_default();
    let prefix = if loaded { "resumed " } else { "" };
    send_update(
        stdout,
        session_id,
        &format!("{prefix}child answer: {text} (cwd={cwd})"),
    );
    let stop_reason = if text.contains("max_tokens") {
        "max_tokens"
    } else {
        "end_turn"
    };
    send(
        stdout,
        json!({
            "jsonrpc": "2.0",
            "id": prompt_id,
            "result": {"stopReason": stop_reason}
        }),
    );
}

fn send_update(stdout: &mut impl Write, session_id: &str, text: &str) {
    send(
        stdout,
        json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": {
                "sessionId": session_id,
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": {"type": "text", "text": text}
                }
            }
        }),
    );
}

fn send(stdout: &mut impl Write, value: Value) {
    let _ = writeln!(stdout, "{value}");
    let _ = stdout.flush();
}
