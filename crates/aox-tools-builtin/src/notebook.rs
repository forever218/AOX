//! Jupyter notebook read and cell-edit tools. The notebook stays a JSON file;
//! edits replace one cell source and preserve every other field.

use std::collections::BTreeSet;
use std::path::Path;

use aox_tools::{
    AttachmentSink, FileSnapshot, Tool, ToolCapabilities, ToolContext, ToolError, ToolSpec,
};
use aox_types::{ContentBlock, ErrorCode, ToolResult, ToolSchema};
use base64::Engine as _;
use futures_util::future::BoxFuture;
use serde_json::{json, Value};

const MAX_NOTEBOOK_BYTES: u64 = 16 * 1024 * 1024;
const MAX_RENDERED_CHARS: usize = 32_000;
const MAX_SOURCE_CHARS: usize = 8_000;
const MAX_NOTEBOOK_IMAGES: usize = 8;

pub struct NotebookReadTool;

impl Tool for NotebookReadTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec::new(
            ToolSchema::new(
                "read_notebook",
                "Read a Jupyter notebook: cell types, sources, and bounded text or image outputs.",
                json!({
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "file_path": {"type": "string"},
                        "cell_id": {"type": "string"}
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
            let raw_path = crate::required_str(&input, "file_path")?.to_string();
            let cell_id = input
                .get("cell_id")
                .and_then(Value::as_str)
                .map(str::to_string);
            let ctx_clone = context.clone();
            let (path, bytes, notebook) = tokio::task::spawn_blocking(move || {
                let path = crate::resolve_file(&ctx_clone, &raw_path)?;
                let (bytes, notebook) = read_notebook(&path)?;
                Ok::<_, ToolError>((path, bytes, notebook))
            })
            .await
            .map_err(|error| ToolError::new(format!("notebook read failed: {error}")))??;
            crate::record_read(
                &context,
                &path,
                aox_tools::digest_bytes(&bytes),
                bytes.len() as u64,
            );
            let sink = context.attachment_sink.clone();
            let path_clone = path.clone();
            let (text, images) = tokio::task::spawn_blocking(move || {
                render_notebook_with_images(
                    &path_clone,
                    &notebook,
                    cell_id.as_deref(),
                    sink.as_deref(),
                )
            })
            .await
            .map_err(|error| ToolError::new(format!("notebook render failed: {error}")))??;
            let mut result = crate::text_result(&context, text, false);
            result.content.extend(images);
            Ok(result)
        })
    }
}

pub struct NotebookEditTool;

impl Tool for NotebookEditTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec::new(
            ToolSchema::new(
                "edit_notebook",
                "Replace, insert, or delete one Jupyter notebook cell, preserving all other fields.",
                json!({
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "file_path": {"type": "string"},
                        "cell_index": {"type": "integer", "minimum": 0},
                        "cell_id": {"type": "string"},
                        "source": {"type": "string"},
                        "cell_type": {"type": "string", "enum": ["code", "markdown", "raw"]},
                        "edit_mode": {"type": "string", "enum": ["replace", "insert", "delete"]}
                    },
                    "required": ["file_path"]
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
        .with_search_hint("edit_notebook: change, insert, or delete one notebook cell")
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let raw_path = crate::required_str(&input, "file_path")?.to_string();
            let edit_mode = input
                .get("edit_mode")
                .and_then(Value::as_str)
                .unwrap_or("replace")
                .to_string();
            if !matches!(edit_mode.as_str(), "replace" | "insert" | "delete") {
                return Err(
                    ToolError::new("edit_mode must be 'replace', 'insert', or 'delete'")
                        .with_code(ErrorCode::InvalidArguments),
                );
            }
            let cell_type = input
                .get("cell_type")
                .and_then(Value::as_str)
                .map(str::to_string);
            if edit_mode == "insert" && cell_type.is_none() {
                return Err(
                    ToolError::new("cell_type is required when edit_mode is 'insert'")
                        .with_code(ErrorCode::InvalidArguments),
                );
            }
            let source = if edit_mode == "delete" {
                None
            } else {
                Some(crate::required_str(&input, "source")?.to_string())
            };
            let cell_index = input
                .get("cell_index")
                .and_then(Value::as_u64)
                .map(|value| value as usize);
            let cell_id = input
                .get("cell_id")
                .and_then(Value::as_str)
                .map(str::to_string);

            let ctx_clone = context.clone();
            let (path, summary, bytes) = tokio::task::spawn_blocking(move || {
                let path = crate::resolve_file(&ctx_clone, &raw_path)?;
                let (before, mut notebook) = read_notebook(&path)?;
                let digest = aox_tools::digest_bytes(&before);
                crate::check_write(&ctx_clone, &path, Some(&digest))?;
                if let Some(history) = &ctx_clone.file_history {
                    history.record(ctx_clone.turn, &path, FileSnapshot::Bytes(&before));
                }
                let add_cell_id = supports_cell_ids(&notebook);
                let cells = notebook
                    .get_mut("cells")
                    .and_then(Value::as_array_mut)
                    .ok_or_else(|| ToolError::new("notebook has no cells array"))?;

                let summary = match edit_mode.as_str() {
                    "replace" => {
                        let index = resolve_cell_index(cells, cell_index, cell_id.as_deref())?;
                        let Some(object) = cells[index].as_object_mut() else {
                            return Err(ToolError::new("notebook cell is not an object"));
                        };
                        object.insert(
                            "source".to_string(),
                            Value::String(source.expect("checked")),
                        );
                        if let Some(cell_type) = cell_type {
                            object.insert("cell_type".to_string(), Value::String(cell_type));
                        }
                        format!("Updated cell {index}")
                    }
                    "insert" => {
                        let insert_at = if cell_index.is_some() || cell_id.is_some() {
                            resolve_cell_index(cells, cell_index, cell_id.as_deref())? + 1
                        } else {
                            0
                        };
                        let kind = cell_type.expect("checked");
                        let mut cell = serde_json::Map::new();
                        cell.insert("cell_type".to_string(), Value::String(kind.clone()));
                        if add_cell_id {
                            let new_id = next_unique_cell_id(cells);
                            cell.insert("id".to_string(), Value::String(new_id));
                        }
                        cell.insert("metadata".to_string(), json!({}));
                        cell.insert(
                            "source".to_string(),
                            Value::String(source.expect("checked")),
                        );
                        if kind == "code" {
                            cell.insert("execution_count".to_string(), Value::Null);
                            cell.insert("outputs".to_string(), json!([]));
                        }
                        cells.insert(insert_at, Value::Object(cell));
                        format!("Inserted {kind} cell at {insert_at}")
                    }
                    "delete" => {
                        let index = resolve_cell_index(cells, cell_index, cell_id.as_deref())?;
                        cells.remove(index);
                        format!("Deleted cell {index}")
                    }
                    _ => unreachable!("validated above"),
                };

                let bytes = serde_json::to_vec_pretty(&notebook)
                    .map_err(|error| ToolError::new(format!("notebook serialization: {error}")))?;
                crate::atomic_write(&path, &bytes)?;
                if let Some(history) = &ctx_clone.file_history {
                    history.record_after(ctx_clone.turn, &path, Some(&bytes));
                }
                Ok::<_, ToolError>((path, summary, bytes))
            })
            .await
            .map_err(|error| ToolError::new(format!("notebook edit failed: {error}")))??;
            crate::mark_written(
                &context,
                &path,
                aox_tools::digest_bytes(&bytes),
                bytes.len() as u64,
            );
            Ok(crate::text_result(
                &context,
                format!("{summary} in {} ({} bytes)", path.display(), bytes.len()),
                false,
            ))
        })
    }
}

fn read_notebook(path: &Path) -> Result<(Vec<u8>, Value), ToolError> {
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
    Ok((bytes, value))
}

fn supports_cell_ids(notebook: &Value) -> bool {
    let major = notebook
        .get("nbformat")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let minor = notebook
        .get("nbformat_minor")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    major > 4 || (major == 4 && minor >= 5)
}

fn resolve_cell_index(
    cells: &[Value],
    cell_index: Option<usize>,
    cell_id: Option<&str>,
) -> Result<usize, ToolError> {
    if let Some(id) = cell_id {
        if let Some(position) = cells
            .iter()
            .position(|cell| cell.get("id").and_then(Value::as_str) == Some(id))
        {
            return Ok(position);
        }
        if let Some(index) = parse_cell_id(id) {
            if index < cells.len() {
                return Ok(index);
            }
        }
        return Err(ToolError::new(format!("cell '{id}' not found in notebook"))
            .with_code(ErrorCode::InvalidArguments));
    }
    let Some(index) = cell_index else {
        return Err(ToolError::new("missing 'cell_index' or 'cell_id' field")
            .with_code(ErrorCode::InvalidArguments));
    };
    if index >= cells.len() {
        return Err(ToolError::new(format!(
            "cell index {index} is out of range ({} cells)",
            cells.len()
        ))
        .with_code(ErrorCode::InvalidArguments));
    }
    Ok(index)
}

fn next_unique_cell_id(cells: &[Value]) -> String {
    let existing: BTreeSet<&str> = cells
        .iter()
        .filter_map(|cell| cell.get("id").and_then(Value::as_str))
        .collect();
    let mut candidate = cells.len();
    loop {
        let id = format!("cell-{candidate}");
        if !existing.contains(id.as_str()) {
            return id;
        }
        candidate += 1;
    }
}

fn parse_cell_id(cell_id: &str) -> Option<usize> {
    cell_id.strip_prefix("cell-")?.parse::<usize>().ok()
}

#[cfg_attr(not(test), allow(dead_code))]
fn render_notebook(path: &Path, notebook: &Value) -> String {
    render_notebook_with_images(path, notebook, None, None)
        .map(|(text, _)| text)
        .unwrap_or_default()
}

fn render_notebook_with_images(
    path: &Path,
    notebook: &Value,
    cell_id: Option<&str>,
    attachment_sink: Option<&dyn AttachmentSink>,
) -> Result<(String, Vec<ContentBlock>), ToolError> {
    let cells = notebook
        .get("cells")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let language = notebook
        .pointer("/metadata/language_info/name")
        .and_then(Value::as_str)
        .unwrap_or("python");
    let selected: Vec<(usize, &Value)> = if let Some(id) = cell_id {
        let index = resolve_cell_index(cells, None, Some(id))?;
        vec![(index, &cells[index])]
    } else {
        cells.iter().enumerate().collect()
    };
    let mut output = format!(
        "Notebook: {} ({} cells, {language})\n",
        path.display(),
        cells.len()
    );
    let mut images = Vec::new();
    let mut truncated = false;
    for (index, cell) in selected {
        let cell_type = cell
            .get("cell_type")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let id = cell
            .get("id")
            .and_then(Value::as_str)
            .map_or_else(|| format!("cell-{index}"), ToString::to_string);
        output.push_str(&format!("\n[{index}] {cell_type} (id={id})\n"));
        let source = cell_source(cell);
        output.push_str(&source);
        output.push('\n');
        render_outputs(cell, &mut output, &mut images, attachment_sink);
        if !truncated && output.chars().count() >= MAX_RENDERED_CHARS {
            truncated = true;
        }
    }
    if truncated {
        let mut full_attachment = None;
        if let Some(sink) = attachment_sink {
            if let Ok(file_ref) = sink.save_file(output.as_bytes(), "notebook-output.txt") {
                full_attachment = Some(file_ref);
            }
        }
        output = crate::truncate_utf8(&output, MAX_RENDERED_CHARS);
        output.push_str("\n[notebook output truncated]\n");
        if let Some(file_ref) = full_attachment {
            images.push(ContentBlock::FileRef {
                attachment: file_ref,
            });
        }
    }
    Ok((output, images))
}

fn cell_source(cell: &Value) -> String {
    let text = match cell.get("source") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(lines)) => lines.iter().filter_map(Value::as_str).collect::<String>(),
        _ => String::new(),
    };
    text.chars().take(MAX_SOURCE_CHARS).collect()
}

fn render_outputs(
    cell: &Value,
    output: &mut String,
    images: &mut Vec<ContentBlock>,
    attachment_sink: Option<&dyn AttachmentSink>,
) {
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
                if let Some(data) = cell_output.get("data") {
                    if let Some(text) = data.get("text/plain").and_then(text_value) {
                        output.push_str("  ");
                        output.push_str(&text);
                        output.push('\n');
                    }
                    if images.len() < MAX_NOTEBOOK_IMAGES {
                        for (mime, value) in [
                            ("image/png", data.get("image/png")),
                            ("image/jpeg", data.get("image/jpeg")),
                        ] {
                            if let Some(encoded) = value.and_then(Value::as_str) {
                                let clean: String =
                                    encoded.chars().filter(|ch| !ch.is_whitespace()).collect();
                                if !clean.is_empty() {
                                    if let Some(sink) = attachment_sink {
                                        if let Ok(raw) =
                                            base64::engine::general_purpose::STANDARD.decode(&clean)
                                        {
                                            if let Ok(attachment) =
                                                sink.save_image(&raw, Some(mime), None)
                                            {
                                                images.push(ContentBlock::ImageRef { attachment });
                                                break;
                                            }
                                        }
                                    }
                                    images.push(ContentBlock::Image {
                                        source: clean,
                                        media_type: mime.to_string(),
                                    });
                                    break;
                                }
                            }
                        }
                    }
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
                context.clone(),
            )
            .await
            .unwrap();
        let value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            value["cells"][1]["source"],
            Value::String("print('changed')\n".to_string())
        );
        assert_eq!(value["cells"][1]["execution_count"], json!(1));

        NotebookEditTool
            .execute(
                json!({
                    "file_path": "demo.ipynb",
                    "cell_id": "cell-0",
                    "edit_mode": "insert",
                    "cell_type": "code",
                    "source": "x = 1\n"
                }),
                context.clone(),
            )
            .await
            .unwrap();
        let value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(value["cells"].as_array().unwrap().len(), 3);
        assert_eq!(value["cells"][1]["source"], json!("x = 1\n"));

        NotebookEditTool
            .execute(
                json!({
                    "file_path": "demo.ipynb",
                    "cell_index": 1,
                    "edit_mode": "delete"
                }),
                context,
            )
            .await
            .unwrap();
        let value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(value["cells"].as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn notebook_read_extracts_image_outputs() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("plot.ipynb");
        let nb = json!({
            "metadata": {"language_info": {"name": "python"}},
            "nbformat": 4,
            "nbformat_minor": 5,
            "cells": [{
                "id": "plot-cell",
                "cell_type": "code",
                "metadata": {},
                "execution_count": 1,
                "source": "plot()",
                "outputs": [{
                    "output_type": "display_data",
                    "data": {
                        "text/plain": "<Figure>",
                        "image/png": "iVBORw0KGgo="
                    }
                }]
            }]
        });
        std::fs::write(&path, serde_json::to_vec(&nb).unwrap()).unwrap();
        let context = ToolContext::new(aox_types::ToolCallId::new("call").unwrap(), temp.path());
        let read = NotebookReadTool
            .execute(
                json!({"file_path": "plot.ipynb", "cell_id": "plot-cell"}),
                context,
            )
            .await
            .unwrap();
        assert!(read.text_content().contains("(id=plot-cell)"));
        assert!(read.content.iter().any(|block| matches!(
            block,
            ContentBlock::Image { media_type, .. } if media_type == "image/png"
        )));
    }

    #[tokio::test]
    async fn notebook_insert_after_delete_uses_unique_cell_id() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("ids.ipynb");
        let nb = json!({
            "metadata": {},
            "nbformat": 4,
            "nbformat_minor": 5,
            "cells": [
                {"id": "cell-0", "cell_type": "markdown", "metadata": {}, "source": "a"},
                {"id": "cell-1", "cell_type": "markdown", "metadata": {}, "source": "b"},
                {"id": "cell-2", "cell_type": "markdown", "metadata": {}, "source": "c"}
            ]
        });
        std::fs::write(&path, serde_json::to_vec(&nb).unwrap()).unwrap();
        let context = ToolContext::new(aox_types::ToolCallId::new("call").unwrap(), temp.path());
        NotebookReadTool
            .execute(json!({"file_path": "ids.ipynb"}), context.clone())
            .await
            .unwrap();
        NotebookEditTool
            .execute(
                json!({"file_path": "ids.ipynb", "cell_index": 0, "edit_mode": "delete"}),
                context.clone(),
            )
            .await
            .unwrap();
        NotebookEditTool
            .execute(
                json!({
                    "file_path": "ids.ipynb",
                    "edit_mode": "insert",
                    "cell_type": "code",
                    "source": "x = 1"
                }),
                context,
            )
            .await
            .unwrap();
        let value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let ids: Vec<String> = value["cells"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|cell| cell.get("id").and_then(Value::as_str).map(str::to_string))
            .collect();
        let unique: BTreeSet<&str> = ids.iter().map(String::as_str).collect();
        assert_eq!(ids.len(), 3);
        assert_eq!(unique.len(), 3, "cell IDs collided: {ids:?}");
    }

    #[derive(Debug)]
    struct MockSink;

    impl aox_tools::AttachmentSink for MockSink {
        fn save_image(
            &self,
            data: &[u8],
            media_type: Option<&str>,
            name: Option<&str>,
        ) -> Result<aox_types::ImageAttachmentRef, aox_types::AttachmentError> {
            Ok(aox_types::ImageAttachmentRef {
                attachment_id: aox_types::AttachmentId::from_digest_hex(&"a".repeat(64)),
                media_type: media_type.unwrap_or("image/png").to_string(),
                bytes: data.len() as u64,
                width: 1,
                height: 1,
                name: name.map(str::to_string),
                original_dimensions: None,
            })
        }

        fn save_file(
            &self,
            data: &[u8],
            name: &str,
        ) -> Result<aox_types::FileAttachmentRef, aox_types::AttachmentError> {
            Ok(aox_types::FileAttachmentRef {
                attachment_id: aox_types::AttachmentId::from_digest_hex(&"b".repeat(64)),
                name: name.to_string(),
                bytes: data.len() as u64,
            })
        }
    }

    #[tokio::test]
    async fn notebook_read_routes_images_through_attachment_sink() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("plot.ipynb");
        let nb = json!({
            "metadata": {},
            "nbformat": 4,
            "nbformat_minor": 5,
            "cells": [{
                "id": "plot-cell",
                "cell_type": "code",
                "metadata": {},
                "execution_count": 1,
                "source": "plot()",
                "outputs": [{
                    "output_type": "display_data",
                    "data": {"image/png": "iVBORw0KGgo="}
                }]
            }]
        });
        std::fs::write(&path, serde_json::to_vec(&nb).unwrap()).unwrap();
        let context = ToolContext::new(aox_types::ToolCallId::new("call").unwrap(), temp.path())
            .with_attachment_sink(std::sync::Arc::new(MockSink));
        let read = NotebookReadTool
            .execute(json!({"file_path": "plot.ipynb"}), context)
            .await
            .unwrap();
        assert!(read
            .content
            .iter()
            .any(|block| matches!(block, ContentBlock::ImageRef { .. })));
    }
}
