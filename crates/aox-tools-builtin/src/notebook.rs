//! Jupyter notebook read and cell-edit tools. The notebook stays a JSON file;
//! edits replace one cell source and preserve every other field.

use std::path::Path;

use aox_tools::{FileSnapshot, Tool, ToolCapabilities, ToolContext, ToolError, ToolSpec};
use aox_types::{ErrorCode, ToolResult, ToolSchema};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};

const MAX_NOTEBOOK_BYTES: u64 = 16 * 1024 * 1024;
const MAX_RENDERED_CHARS: usize = 32_000;
const MAX_SOURCE_CHARS: usize = 8_000;

pub struct NotebookReadTool;

impl Tool for NotebookReadTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec::new(
            ToolSchema::new(
                "read_notebook",
                "Read a Jupyter notebook: cell types, sources, and bounded text outputs.",
                json!({
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "file_path": {"type": "string"}
                    },
                    "required": ["file_path"]
                }),
            ),
            false,
        )
        .with_capabilities(ToolCapabilities {
            read_only: true,
            concurrency_safe: true,
            destructive: false,
            open_world: false,
        })
        .with_search_hint("read_notebook: inspect notebook cells and outputs")
    }

    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        true
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let path = crate::resolve_file(&context, crate::required_str(&input, "file_path")?)?;
            let notebook = read_notebook(&path)?;
            let text = render_notebook(&path, &notebook);
            Ok(crate::text_result(&context, text, false))
        })
    }
}

pub struct NotebookEditTool;

impl Tool for NotebookEditTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec::new(
            ToolSchema::new(
                "edit_notebook",
                "Replace one Jupyter notebook cell's source, preserving all other fields.",
                json!({
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "file_path": {"type": "string"},
                        "cell_index": {"type": "integer", "minimum": 0},
                        "source": {"type": "string"},
                        "cell_type": {"type": "string", "enum": ["code", "markdown", "raw"]}
                    },
                    "required": ["file_path", "cell_index", "source"]
                }),
            ),
            false,
        )
        .with_capabilities(ToolCapabilities {
            read_only: false,
            concurrency_safe: false,
            destructive: false,
            open_world: false,
        })
        .with_search_hint("edit_notebook: change one notebook cell")
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let path = crate::resolve_file(&context, crate::required_str(&input, "file_path")?)?;
            let source = crate::required_str(&input, "source")?;
            let cell_index = input
                .get("cell_index")
                .and_then(Value::as_u64)
                .ok_or_else(|| ToolError::new("missing integer field 'cell_index'"))?
                as usize;
            let cell_type = input.get("cell_type").and_then(Value::as_str);
            let before = std::fs::read(&path)
                .map_err(|error| ToolError::new(format!("{}: {error}", path.display())))?;
            let digest = aox_tools::digest_bytes(&before);
            crate::check_write(&context, &path, Some(&digest))?;
            if let Some(history) = &context.file_history {
                history.record(context.turn, &path, FileSnapshot::Bytes(&before));
            }
            let mut notebook = read_notebook(&path)?;
            let cells = notebook
                .get_mut("cells")
                .and_then(Value::as_array_mut)
                .ok_or_else(|| ToolError::new("notebook has no cells array"))?;
            let cell_count = cells.len();
            let cell = cells.get_mut(cell_index).ok_or_else(|| {
                ToolError::new(format!(
                    "cell index {cell_index} is out of range ({cell_count} cells)"
                ))
                .with_code(ErrorCode::InvalidArguments)
            })?;
            let Some(object) = cell.as_object_mut() else {
                return Err(ToolError::new("notebook cell is not an object"));
            };
            object.insert("source".to_string(), Value::String(source.to_string()));
            if let Some(cell_type) = cell_type {
                object.insert(
                    "cell_type".to_string(),
                    Value::String(cell_type.to_string()),
                );
            }
            let bytes = serde_json::to_vec_pretty(&notebook)
                .map_err(|error| ToolError::new(format!("notebook serialization: {error}")))?;
            crate::atomic_write(&path, &bytes)?;
            if let Some(history) = &context.file_history {
                history.record_after(context.turn, &path, Some(&bytes));
            }
            crate::mark_written(
                &context,
                &path,
                aox_tools::digest_bytes(&bytes),
                bytes.len() as u64,
            );
            Ok(crate::text_result(
                &context,
                format!(
                    "Updated cell {cell_index} in {} ({} bytes)",
                    path.display(),
                    bytes.len()
                ),
                false,
            ))
        })
    }
}

fn read_notebook(path: &Path) -> Result<Value, ToolError> {
    let metadata = std::fs::metadata(path)
        .map_err(|error| ToolError::new(format!("{}: {error}", path.display())))?;
    if metadata.len() > MAX_NOTEBOOK_BYTES {
        return Err(ToolError::new(format!(
            "{} exceeds the notebook size limit",
            path.display()
        )));
    }
    let bytes = std::fs::read(path)
        .map_err(|error| ToolError::new(format!("{}: {error}", path.display())))?;
    let value: Value = serde_json::from_slice(&bytes).map_err(|error| {
        ToolError::new(format!("{} is not a notebook: {error}", path.display()))
    })?;
    if !value.get("cells").is_some_and(Value::is_array) {
        return Err(ToolError::new(format!(
            "{} has no cells array",
            path.display()
        )));
    }
    Ok(value)
}

fn render_notebook(path: &Path, notebook: &Value) -> String {
    let cells = notebook
        .get("cells")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let mut output = format!("Notebook: {} ({} cells)\n", path.display(), cells.len());
    for (index, cell) in cells.iter().enumerate() {
        let cell_type = cell
            .get("cell_type")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        output.push_str(&format!("\n[{index}] {cell_type}\n"));
        let source = cell_source(cell);
        output.push_str(&source);
        output.push('\n');
        render_outputs(cell, &mut output);
        if output.chars().count() >= MAX_RENDERED_CHARS {
            output = crate::truncate_utf8(&output, MAX_RENDERED_CHARS);
            output.push_str("\n[notebook output truncated]\n");
            break;
        }
    }
    output
}

fn cell_source(cell: &Value) -> String {
    let text = match cell.get("source") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(lines)) => lines.iter().filter_map(Value::as_str).collect::<String>(),
        _ => String::new(),
    };
    text.chars().take(MAX_SOURCE_CHARS).collect()
}

fn render_outputs(cell: &Value, output: &mut String) {
    let Some(outputs) = cell.get("outputs").and_then(Value::as_array) else {
        return;
    };
    if outputs.is_empty() {
        return;
    }
    output.push_str("Outputs:\n");
    for cell_output in outputs {
        let kind = cell_output
            .get("output_type")
            .and_then(Value::as_str)
            .unwrap_or("output");
        match kind {
            "stream" => {
                if let Some(text) = cell_output.get("text").and_then(text_value) {
                    output.push_str("  stream: ");
                    output.push_str(&text);
                    output.push('\n');
                }
            }
            "error" => {
                let name = cell_output
                    .get("ename")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let value = cell_output
                    .get("evalue")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                output.push_str(&format!("  error: {name}: {value}\n"));
            }
            _ => {
                if let Some(text) = cell_output
                    .get("data")
                    .and_then(|data| data.get("text/plain"))
                    .and_then(text_value)
                {
                    output.push_str("  ");
                    output.push_str(&text);
                    output.push('\n');
                }
            }
        }
    }
}

fn text_value(value: &Value) -> Option<String> {
    Some(match value {
        Value::String(text) => text.clone(),
        Value::Array(lines) => lines.iter().filter_map(Value::as_str).collect::<String>(),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    pub(super) fn notebook() -> Value {
        json!({
            "metadata": {},
            "nbformat": 4,
            "nbformat_minor": 5,
            "cells": [
                {
                    "cell_type": "markdown",
                    "metadata": {},
                    "source": ["# Title\n"]
                },
                {
                    "cell_type": "code",
                    "metadata": {},
                    "execution_count": 1,
                    "source": ["print('hi')\n"],
                    "outputs": [
                        {"output_type": "stream", "name": "stdout", "text": ["hi\n"]}
                    ]
                }
            ]
        })
    }

    #[test]
    fn rendering_includes_cells_and_text_outputs() {
        let rendered = render_notebook(Path::new("demo.ipynb"), &notebook());
        assert!(rendered.contains("[0] markdown"));
        assert!(rendered.contains("# Title"));
        assert!(rendered.contains("[1] code"));
        assert!(rendered.contains("stream: hi"));
    }

    #[test]
    fn cell_source_accepts_strings_and_arrays() {
        assert_eq!(
            cell_source(&json!({"source": "plain"})),
            "plain".to_string()
        );
        assert_eq!(
            cell_source(&json!({"source": ["a\n", "b\n"]})),
            "a\nb\n".to_string()
        );
    }
}

#[cfg(test)]
mod tool_tests {
    use super::*;
    use aox_tools::ToolContext;
    use serde_json::json;

    #[tokio::test]
    async fn notebook_read_and_edit_round_trip() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("demo.ipynb");
        std::fs::write(
            &path,
            serde_json::to_vec(&super::tests::notebook()).unwrap(),
        )
        .unwrap();
        let context = ToolContext::new(aox_types::ToolCallId::new("call").unwrap(), temp.path());
        crate::ReadFileTool
            .execute(json!({"file_path": "demo.ipynb"}), context.clone())
            .await
            .unwrap();
        let read = NotebookReadTool
            .execute(json!({"file_path": "demo.ipynb"}), context.clone())
            .await
            .unwrap();
        assert!(read.text_content().contains("print('hi')"));

        NotebookEditTool
            .execute(
                json!({
                    "file_path": "demo.ipynb",
                    "cell_index": 1,
                    "source": "print('changed')\n"
                }),
                context,
            )
            .await
            .unwrap();
        let value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            value["cells"][1]["source"],
            Value::String("print('changed')\n".to_string())
        );
        assert_eq!(value["cells"][1]["execution_count"], json!(1));
    }
}
