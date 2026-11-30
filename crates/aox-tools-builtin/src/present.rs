//! Model-facing declaration of final deliverable files.

use std::fs;
use std::path::{Path, PathBuf};

use aox_tools::{Tool, ToolContext, ToolError, ToolSpec};
use aox_types::{display_path, ErrorCode, PresentedFile, ToolResult, MAX_PRESENTED_FILES};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};

use crate::{read_only_serial, spec, text_result, tool_error};

/// Declares existing regular files as the turn's deliverables. The host keeps
/// the paths in a client-only session event; file contents are not copied.
pub struct PresentTool;

impl Tool for PresentTool {
    fn spec(&self) -> ToolSpec {
        spec(
            "present",
            "Declare existing files as final deliverables for the user. Hosts show them after the turn ends, so call it once the files are final. Usually the one or two most important deliverables, at most eight per call.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "files": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": MAX_PRESENTED_FILES,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "path": {"type": "string", "minLength": 1},
                                "description": {"type": "string"}
                            },
                            "required": ["path"]
                        }
                    }
                },
                "required": ["files"]
            }),
            // A declaration must observe the files a preceding write in the
            // same step produced, so it cannot start while the stream is still
            // arriving.
            read_only_serial(),
        )
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            if context.turn.is_none() {
                return Ok(tool_error(
                    &context,
                    ErrorCode::InvalidInput,
                    "present requires an open turn",
                ));
            }
            let Some(files) = input.get("files").and_then(Value::as_array) else {
                return Err(ToolError::new("missing array field 'files'")
                    .with_code(ErrorCode::InvalidArguments));
            };
            if files.is_empty() || files.len() > MAX_PRESENTED_FILES {
                return Ok(tool_error(
                    &context,
                    ErrorCode::InvalidArguments,
                    format!("present accepts 1 to {MAX_PRESENTED_FILES} files"),
                ));
            }
            let mut presented = Vec::with_capacity(files.len());
            for file in files {
                let Some(raw) = file
                    .get("path")
                    .and_then(Value::as_str)
                    .filter(|path| !path.trim().is_empty())
                else {
                    return Err(ToolError::new("present requires a non-empty file path")
                        .with_code(ErrorCode::InvalidArguments));
                };
                let target = resolve(&context.cwd, raw);
                if let Some(result) = check_file(&context, raw, &target) {
                    return Ok(result);
                }
                let description = file
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|description| !description.is_empty())
                    .map(str::to_string);
                presented.push(PresentedFile {
                    path: display_path(&target),
                    description,
                });
            }
            let text = presented
                .iter()
                .map(|file| format!("Presented {}", file.path))
                .collect::<Vec<_>>()
                .join("\n");
            let mut result = text_result(&context, text, false);
            result.meta = Some(json!({ "presented_files": presented }));
            Ok(result)
        })
    }
}

fn resolve(cwd: &Path, path: &str) -> PathBuf {
    let path = Path::new(path);
    let target = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    target.canonicalize().unwrap_or(target)
}

fn check_file(context: &ToolContext, raw: &str, target: &Path) -> Option<ToolResult> {
    match fs::metadata(target) {
        Ok(metadata) if metadata.is_file() => None,
        Ok(_) => Some(tool_error(
            context,
            ErrorCode::ToolError,
            format!("Cannot present {raw}: not a regular file"),
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(tool_error(
            context,
            ErrorCode::ToolError,
            format!("Cannot present {raw}: file not found. Check the path, create the file if needed, and retry."),
        )),
        Err(error) => Some(tool_error(
            context,
            ErrorCode::ToolError,
            format!("Cannot present {raw}: {error}"),
        )),
    }
}
