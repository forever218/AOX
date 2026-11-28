use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aox_tools::{Tool, ToolCapabilities, ToolContext, ToolError, ToolSpec};
use aox_types::{ErrorCode, ToolResult, ToolSchema};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};

use crate::protocol::uri_to_path;
use crate::{LspAnswer, LspOperation, LspProvider, LspQuery, MAX_HOVER_CHARS, MAX_LSP_RESULTS};

pub struct LspTool {
    provider: Arc<dyn LspProvider>,
}

impl LspTool {
    #[must_use]
    pub fn new(provider: Arc<dyn LspProvider>) -> Self {
        Self { provider }
    }
}

impl Tool for LspTool {
    fn spec(&self) -> ToolSpec {
        let mut description = String::from(
            "Navigate code through a configured language server. Read-only: go to definition, find references, go to implementation, or hover.",
        );
        let servers = self.provider.servers();
        if !servers.is_empty() {
            description.push_str(" Servers: ");
            description.push_str(&servers.join(", "));
            description.push('.');
        }
        ToolSpec::new(
            ToolSchema::new(
                "lsp",
                description,
                json!({
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "operation": {
                            "type": "string",
                            "enum": ["goToDefinition", "findReferences", "goToImplementation", "hover"]
                        },
                        "file_path": {
                            "type": "string",
                            "description": "Path to an existing source file."
                        },
                        "line": {
                            "type": "integer",
                            "minimum": 1,
                            "description": "1-based line number."
                        },
                        "character": {
                            "type": "integer",
                            "minimum": 1,
                            "description": "1-based character offset on the line."
                        }
                    },
                    "required": ["operation", "file_path", "line", "character"]
                }),
            ),
            true,
        )
        .with_capabilities(ToolCapabilities {
            read_only: true,
            concurrency_safe: true,
            destructive: false,
            open_world: false,
        })
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let operation = input
                .get("operation")
                .and_then(Value::as_str)
                .and_then(LspOperation::parse)
                .ok_or_else(|| {
                    ToolError::new(
                        "operation must be goToDefinition, findReferences, goToImplementation, or hover",
                    )
                    .with_code(ErrorCode::InvalidArguments)
                })?;
            let raw_path = input
                .get("file_path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|path| !path.is_empty())
                .ok_or_else(|| {
                    ToolError::new("file_path is required").with_code(ErrorCode::InvalidArguments)
                })?;
            let line = positive_integer(&input, "line")?;
            let character = positive_integer(&input, "character")?;
            let file = if Path::new(raw_path).is_absolute() {
                PathBuf::from(raw_path)
            } else {
                context.cwd.join(raw_path)
            };
            let query = LspQuery {
                operation,
                file,
                line,
                character,
            };
            let provider = self.provider.clone();
            let joined = tokio::task::spawn_blocking(move || provider.query(query)).await;
            let result = match joined {
                Ok(result) => result,
                Err(error) => {
                    return Err(ToolError::new(format!("LSP worker failed: {error}"))
                        .with_code(ErrorCode::ToolError));
                }
            };
            match result {
                Ok(answer) => {
                    let mut result = ToolResult::text(context.call_id, answer.text, false);
                    result.meta = Some(json!({
                        "lsp": {
                            "operation": operation.as_str(),
                            "result_count": answer.result_count,
                            "file_count": answer.file_count
                        }
                    }));
                    Ok(result)
                }
                Err(error) => Ok(ToolResult::error(
                    context.call_id,
                    error.error_code(),
                    error.to_string(),
                )),
            }
        })
    }
}

fn positive_integer(input: &Value, field: &str) -> Result<u32, ToolError> {
    let value = input
        .get(field)
        .and_then(Value::as_u64)
        .filter(|value| *value >= 1)
        .ok_or_else(|| {
            ToolError::new(format!("{field} must be a positive integer"))
                .with_code(ErrorCode::InvalidArguments)
        })?;
    u32::try_from(value).map_err(|_| {
        ToolError::new(format!("{field} is too large")).with_code(ErrorCode::InvalidArguments)
    })
}

pub(crate) fn format_answer(
    operation: LspOperation,
    result: &Value,
    workspace: &Path,
) -> LspAnswer {
    if operation == LspOperation::Hover {
        return format_hover(result);
    }
    let mut locations = Vec::new();
    let mut files = BTreeSet::new();
    match result {
        Value::Array(items) => {
            for item in items {
                push_location(item, workspace, &mut locations, &mut files);
            }
        }
        Value::Object(_) => push_location(result, workspace, &mut locations, &mut files),
        _ => {}
    }
    locations.dedup();
    let result_count = locations.len();
    let file_count = files.len();
    if locations.is_empty() {
        let message = match operation {
            LspOperation::GoToDefinition => "No definition found.",
            LspOperation::FindReferences => "No references found.",
            LspOperation::GoToImplementation => "No implementation found.",
            LspOperation::Hover => unreachable!(),
        };
        return LspAnswer {
            text: message.to_string(),
            result_count: 0,
            file_count: 0,
        };
    }
    LspAnswer {
        text: locations.join("\n"),
        result_count,
        file_count,
    }
}

fn push_location(
    value: &Value,
    workspace: &Path,
    locations: &mut Vec<String>,
    files: &mut BTreeSet<String>,
) {
    if locations.len() >= MAX_LSP_RESULTS {
        return;
    }
    let (uri, line, character) = if let Some(uri) = value.get("targetUri").and_then(Value::as_str) {
        let Some(range) = value
            .get("targetSelectionRange")
            .or_else(|| value.get("targetRange"))
        else {
            return;
        };
        (uri, start_line(range), start_character(range))
    } else {
        let Some(uri) = value.get("uri").and_then(Value::as_str) else {
            return;
        };
        let Some(range) = value.get("range") else {
            return;
        };
        (uri, start_line(range), start_character(range))
    };
    let (Some(line), Some(character)) = (line, character) else {
        return;
    };
    let (shown, file) = display_path(uri, workspace);
    let entry = format!("{shown}:{}:{}", line + 1, character + 1);
    if !locations.contains(&entry) {
        locations.push(entry);
        files.insert(file);
    }
}

fn start_line(range: &Value) -> Option<u64> {
    range
        .get("start")
        .and_then(|start| start.get("line"))
        .and_then(Value::as_u64)
}

fn start_character(range: &Value) -> Option<u64> {
    range
        .get("start")
        .and_then(|start| start.get("character"))
        .and_then(Value::as_u64)
}

fn display_path(uri: &str, workspace: &Path) -> (String, String) {
    let Some(path) = uri_to_path(uri) else {
        return (uri.to_string(), uri.to_string());
    };
    let relative = path
        .strip_prefix(workspace)
        .map_or_else(|_| path.clone(), Path::to_path_buf);
    let shown = relative.to_string_lossy().replace('\\', "/");
    (shown.clone(), shown)
}

fn format_hover(result: &Value) -> LspAnswer {
    let text = result
        .get("contents")
        .and_then(hover_contents)
        .map(|text| truncate_utf8(text.trim(), MAX_HOVER_CHARS))
        .filter(|text| !text.is_empty());
    match text {
        Some(text) => LspAnswer {
            text,
            result_count: 1,
            file_count: 0,
        },
        None => LspAnswer {
            text: "No hover information.".to_string(),
            result_count: 0,
            file_count: 0,
        },
    }
}

fn hover_contents(contents: &Value) -> Option<String> {
    match contents {
        Value::String(text) => Some(text.clone()),
        Value::Array(items) => {
            let parts = items.iter().filter_map(marked_string).collect::<Vec<_>>();
            (!parts.is_empty()).then(|| parts.join("\n"))
        }
        Value::Object(_) => marked_string(contents),
        _ => None,
    }
}

fn marked_string(value: &Value) -> Option<String> {
    if let Some(text) = value.as_str() {
        return Some(text.to_string());
    }
    let object = value.as_object()?;
    let text = object.get("value")?.as_str()?;
    if let Some(language) = object.get("language").and_then(Value::as_str) {
        Some(format!("```{language}\n{text}\n```"))
    } else {
        Some(text.to_string())
    }
}

fn truncate_utf8(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let cut = text
        .char_indices()
        .nth(limit)
        .map_or(text.len(), |(index, _)| index);
    format!("{}\n[truncated]", &text[..cut])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locations_are_relative_deduplicated_and_one_based() {
        let workspace = Path::new("C:/work");
        let result = json!([
            {
                "uri": "file:///C:/work/src/a.rs",
                "range": {"start": {"line": 4, "character": 2}, "end": {"line": 4, "character": 5}}
            },
            {
                "targetUri": "file:///C:/work/src/a.rs",
                "targetSelectionRange": {"start": {"line": 4, "character": 2}, "end": {"line": 4, "character": 5}}
            },
            {
                "uri": "file:///C:/work/src/b.rs",
                "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}
            }
        ]);
        let answer = format_answer(LspOperation::FindReferences, &result, workspace);
        assert_eq!(answer.result_count, 2);
        assert_eq!(answer.file_count, 2);
        assert!(answer.text.contains("src/a.rs:5:3"));
        assert!(answer.text.contains("src/b.rs:1:1"));
    }

    #[test]
    fn hover_supports_markup_and_marked_strings() {
        let markup = json!({"contents": {"kind": "markdown", "value": "**bold**"}});
        assert_eq!(
            format_answer(LspOperation::Hover, &markup, Path::new("C:/work")).text,
            "**bold**"
        );
        let marked = json!({"contents": [{"language": "rust", "value": "fn x() {}"}]});
        assert!(
            format_answer(LspOperation::Hover, &marked, Path::new("C:/work"))
                .text
                .contains("```rust")
        );
        let empty = json!({"contents": ""});
        assert_eq!(
            format_answer(LspOperation::Hover, &empty, Path::new("C:/work")).text,
            "No hover information."
        );
    }

    #[test]
    fn empty_location_results_are_explained() {
        let answer = format_answer(
            LspOperation::GoToDefinition,
            &Value::Null,
            Path::new("C:/work"),
        );
        assert_eq!(answer.text, "No definition found.");
        assert_eq!(answer.result_count, 0);
    }
}
