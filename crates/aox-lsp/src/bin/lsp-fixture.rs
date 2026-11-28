//! Test-only stdio LSP server used by the integration tests.

use std::io::{BufRead, BufReader, Write};

use serde_json::{json, Value};

fn main() {
    let stdin = std::io::stdin();
    let mut reader = BufReader::new(stdin.lock());
    let mut stdout = std::io::stdout();
    loop {
        let Some(message) = read_message(&mut reader) else {
            return;
        };
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if method == "exit" {
            return;
        }
        let Some(id) = message.get("id").cloned() else {
            continue;
        };
        let uri = message
            .get("params")
            .and_then(|params| params.get("textDocument"))
            .and_then(|document| document.get("uri"))
            .and_then(Value::as_str)
            .unwrap_or("file:///unknown");
        let result = match method {
            "initialize" => json!({
                "capabilities": {
                    "definitionProvider": true,
                    "referencesProvider": true,
                    "implementationProvider": true,
                    "hoverProvider": true
                }
            }),
            "shutdown" => Value::Null,
            "textDocument/definition" => location(uri, 3, 2),
            "textDocument/references" => {
                json!([location(uri, 1, 1), location(uri, 3, 2)])
            }
            "textDocument/implementation" => json!([location(uri, 5, 0)]),
            "textDocument/hover" => json!({
                "contents": {"kind": "markdown", "value": "Fixture hover."}
            }),
            _ => Value::Null,
        };
        let response = json!({"jsonrpc": "2.0", "id": id, "result": result});
        if write_message(&mut stdout, &response).is_err() {
            return;
        }
    }
}

fn location(uri: &str, line: u64, character: u64) -> Value {
    json!({
        "uri": uri,
        "range": {
            "start": {"line": line, "character": character},
            "end": {"line": line, "character": character + 1}
        }
    })
}

fn read_message(reader: &mut impl BufRead) -> Option<Value> {
    let mut length = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        if let Some((key, value)) = line.split_once(':') {
            if key.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse::<usize>().ok();
            }
        }
    }
    let mut body = vec![0u8; length?];
    reader.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

fn write_message(writer: &mut impl Write, message: &Value) -> std::io::Result<()> {
    let body = serde_json::to_vec(message).map_err(std::io::Error::other)?;
    write!(writer, "Content-Length: {}\r\n\r\n", body.len())?;
    writer.write_all(&body)?;
    writer.flush()
}
