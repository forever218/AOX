//! Built-in filesystem, search, shell, and todo tools.
#![forbid(unsafe_code)]

mod goal;
mod job;
#[cfg(test)]
mod job_tests;
mod notebook;
mod pdf;
mod present;
#[cfg(test)]
mod present_tests;
mod schedule;
#[cfg(test)]
mod schedule_tests;
mod web;

pub use goal::{CreateGoalTool, GetGoalTool, UpdateGoalTool};
pub use job::{JobKillTool, JobListTool, JobOutputTool};
pub use notebook::{NotebookEditTool, NotebookReadTool};
pub use pdf::PdfReadTool;
pub use present::PresentTool;
pub use schedule::{ScheduleCreateTool, ScheduleEditTool, ScheduleListTool};
pub use web::{WebConfig, WebCredentialProvider, WebFetchTool, WebSearchTool};

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use aox_sandbox::{
    ConfinedArgv, SandboxError, SandboxMode, SandboxOutcome, SandboxPolicy, SandboxProvider,
};
use aox_tools::{
    digest_bytes, digest_file, FileSnapshot, FileStateError, JobRequest, Tool, ToolCapabilities,
    ToolContext, ToolError, ToolRegistry, ToolScopeContext, ToolSpec,
};
use aox_types::{
    plan_review_question, redact_secrets, ContentBlock, ErrorCode, PermissionMode, QuestionIntent,
    QuestionOutcome, TodoCounts, TodoItem, TodoStatus, ToolResult, ToolSchema, UserQuestionRequest,
    EXIT_PLAN_MODE_TOOL, PLAN_APPROVE_LABEL, PLAN_REVIEW_QUESTION_ID,
};
use base64::Engine as _;
use futures_util::future::BoxFuture;
use globset::GlobBuilder;
use ignore::WalkBuilder;
use serde_json::{json, Value};

const MAX_READ_BYTES: u64 = 256 * 1024;
const MAX_EDIT_BYTES: u64 = 16 * 1024 * 1024;
const MAX_IMAGE_READ_BYTES: u64 = 16 * 1024 * 1024;
const MAX_READ_LINES: usize = 2_000;
const MAX_READ_LINE_CHARS: usize = 2_000;
const MAX_READ_OUTPUT_BYTES: usize = 50 * 1024;
const MAX_GLOB_RESULTS: usize = 100;
const MAX_GREP_MATCHES: usize = 100;
const MAX_GREP_BYTES: u64 = 2 * 1024 * 1024;
const GREP_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_FOREGROUND_SPILL_READ_BYTES: usize = 2 * 1024 * 1024;

pub(crate) fn spec(
    name: &str,
    description: &str,
    parameters: Value,
    capabilities: ToolCapabilities,
) -> ToolSpec {
    ToolSpec::new(
        ToolSchema::new(name, description, parameters),
        capabilities.concurrency_safe,
    )
    .with_capabilities(capabilities)
    .with_search_hint(format!("{name}: {description}"))
}

fn read_only() -> ToolCapabilities {
    ToolCapabilities {
        read_only: true,
        concurrency_safe: true,
        destructive: false,
        open_world: false,
    }
}

/// A read-only tool that must observe earlier calls in the same step.
fn read_only_serial() -> ToolCapabilities {
    ToolCapabilities {
        read_only: true,
        concurrency_safe: false,
        destructive: false,
        open_world: false,
    }
}

fn mutating() -> ToolCapabilities {
    ToolCapabilities {
        read_only: false,
        concurrency_safe: false,
        destructive: true,
        open_world: false,
    }
}

fn resolve(context: &ToolContext, path: &str) -> PathBuf {
    let path = Path::new(path);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        context.cwd.join(path)
    }
}

fn resolve_final_symlink(path: &Path) -> Result<PathBuf, ToolError> {
    let mut current = path.to_path_buf();
    for _ in 0..32 {
        let metadata = match fs::symlink_metadata(&current) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(current),
            Err(error) => return Err(ToolError::new(format!("{}: {error}", current.display()))),
        };
        if !metadata.file_type().is_symlink() {
            return Ok(current);
        }
        let target = fs::read_link(&current)
            .map_err(|error| ToolError::new(format!("{}: {error}", current.display())))?;
        current = if target.is_absolute() {
            target
        } else {
            current
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join(target)
        };
    }
    Err(
        ToolError::new(format!("{} is a symlink loop", path.display()))
            .with_code(ErrorCode::FileSymlinkLoop),
    )
}

fn resolve_file(context: &ToolContext, path: &str) -> Result<PathBuf, ToolError> {
    resolve_final_symlink(&resolve(context, path))
}

pub(crate) fn text_result(
    context: &ToolContext,
    text: impl Into<String>,
    is_error: bool,
) -> ToolResult {
    ToolResult::text(context.call_id.clone(), text, is_error)
}

pub(crate) fn tool_error(
    context: &ToolContext,
    code: ErrorCode,
    message: impl Into<String>,
) -> ToolResult {
    ToolResult::error(context.call_id.clone(), code, message)
}

fn required_str<'a>(input: &'a Value, field: &str) -> Result<&'a str, ToolError> {
    input
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::new(format!("missing string field '{field}'")))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LineEndings {
    Lf,
    Crlf,
}

#[derive(Clone, Debug)]
struct TextFile {
    text: String,
    line_endings: LineEndings,
    bom: bool,
}

fn truncate_read_line(line: &str) -> String {
    if line.chars().count() <= MAX_READ_LINE_CHARS {
        return line.to_string();
    }
    let mut truncated = line.chars().take(MAX_READ_LINE_CHARS).collect::<String>();
    truncated.push_str("... (line truncated to 2000 chars)");
    truncated
}

fn truncate_utf8(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let mut end = 0usize;
    for (index, character) in text.char_indices() {
        if index + character.len_utf8() > limit {
            break;
        }
        end = index + character.len_utf8();
    }
    text[..end].to_string()
}

fn reject_binary(bytes: &[u8], path: &Path) -> Result<(), ToolError> {
    if bytes.starts_with(&[0xff, 0xfe]) {
        return Err(ToolError::new(format!(
            "{} is UTF-16LE; only UTF-8 text is supported",
            path.display()
        ))
        .with_code(ErrorCode::FileNotUtf8));
    }
    if bytes[..bytes.len().min(8 * 1024)].contains(&0) {
        return Err(ToolError::new(format!(
            "{} contains binary NUL bytes; only UTF-8 text is supported",
            path.display()
        ))
        .with_code(ErrorCode::FileNotUtf8));
    }
    Ok(())
}

fn parse_text_bytes(bytes: &[u8], path: &Path) -> Result<TextFile, ToolError> {
    reject_binary(bytes, path)?;
    let bom = bytes.starts_with(&[0xef, 0xbb, 0xbf]);
    let body = if bom { &bytes[3..] } else { bytes };
    let text = String::from_utf8(body.to_vec()).map_err(|_| {
        ToolError::new(format!("{} is binary or not UTF-8", path.display()))
            .with_code(ErrorCode::FileNotUtf8)
    })?;
    let line_endings = detect_line_endings(&text);
    Ok(TextFile {
        text: normalize_line_endings(&text),
        line_endings,
        bom,
    })
}

fn detect_line_endings(text: &str) -> LineEndings {
    let sample = &text.as_bytes()[..text.len().min(8 * 1024)];
    let crlf = sample.windows(2).filter(|pair| pair == b"\r\n").count();
    let lf = sample
        .iter()
        .filter(|byte| **byte == b'\n')
        .count()
        .saturating_sub(crlf);
    if crlf > lf {
        LineEndings::Crlf
    } else {
        LineEndings::Lf
    }
}

fn normalize_line_endings(text: &str) -> String {
    text.replace("\r\n", "\n")
}

fn restore_line_endings(text: &str, endings: LineEndings) -> String {
    match endings {
        LineEndings::Lf => text.to_string(),
        LineEndings::Crlf => normalize_line_endings(text).replace('\n', "\r\n"),
    }
}

fn with_bom(text: String, bom: bool) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(text.len() + 3);
    if bom {
        bytes.extend_from_slice(&[0xef, 0xbb, 0xbf]);
    }
    bytes.extend_from_slice(text.as_bytes());
    bytes
}

fn read_line_window(
    path: &Path,
    offset: usize,
    limit: usize,
) -> Result<(String, usize), ToolError> {
    let file = fs::File::open(path)
        .map_err(|error| ToolError::new(format!("{}: {error}", path.display())))?;
    let reader = std::io::BufReader::new(file);
    let mut selected = String::new();
    let mut line = String::new();
    let mut total = 0usize;
    let mut reader = reader;
    loop {
        line.clear();
        let read = std::io::BufRead::read_line(&mut reader, &mut line).map_err(|error| {
            ToolError::new(format!(
                "{} is binary or not UTF-8: {error}",
                path.display()
            ))
            .with_code(ErrorCode::FileNotUtf8)
        })?;
        if read == 0 {
            break;
        }
        reject_binary(line.as_bytes(), path)?;
        total += 1;
        if total >= offset && total < offset.saturating_add(limit) {
            selected.push_str(&line);
        }
    }
    let mut selected = normalize_line_endings(&selected);
    if offset == 1 {
        if let Some(without_bom) = selected.strip_prefix('\u{feff}') {
            selected = without_bom.to_string();
        }
    }
    Ok((selected, total))
}

fn unique_suffix() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos())
}

fn atomic_write(path: &Path, content: &[u8]) -> Result<(), ToolError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|error| ToolError::new(format!("{}: {error}", parent.display())))?;
    let file_name = path
        .file_name()
        .ok_or_else(|| ToolError::new("path has no file name"))?
        .to_string_lossy();
    let temp = parent.join(format!(
        ".{file_name}.aox-tmp-{}-{}",
        std::process::id(),
        unique_suffix()
    ));
    let result = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temp)?;
        file.write_all(content)?;
        file.sync_all()?;
        drop(file);
        if let Ok(metadata) = fs::metadata(path) {
            let _ = fs::set_permissions(&temp, metadata.permissions());
        }
        fs::rename(&temp, path)
    })();
    if let Err(error) = result {
        if let Ok(metadata) = fs::metadata(&temp) {
            let mut permissions = metadata.permissions();
            if permissions.readonly() {
                // Clearing FILE_ATTRIBUTE_READONLY is required before deleting
                // a temp file that inherited a read-only destination's mode.
                #[allow(clippy::permissions_set_readonly_false)]
                permissions.set_readonly(false);
                let _ = fs::set_permissions(&temp, permissions);
            }
        }
        let _ = fs::remove_file(&temp);
        return Err(ToolError::new(format!("{}: {error}", path.display()))
            .with_code(ErrorCode::FileWriteFailed));
    }
    Ok(())
}

fn record_read(context: &ToolContext, path: &Path, digest: String, bytes: u64) {
    if let Ok(mut state) = context.file_state.lock() {
        state.record_read(path, digest, bytes);
    }
}

#[allow(clippy::too_many_arguments)]
fn record_read_coverage(
    context: &ToolContext,
    path: &Path,
    digest: String,
    bytes: u64,
    offset: usize,
    limit: usize,
    covered: Option<(usize, usize)>,
    total_lines: usize,
    full_read: bool,
) {
    if let Ok(mut state) = context.file_state.lock() {
        state.record_read_coverage(
            path,
            digest,
            bytes,
            offset,
            limit,
            covered,
            total_lines,
            full_read,
        );
    }
}

fn is_unchanged_read(
    context: &ToolContext,
    path: &Path,
    digest: &str,
    offset: usize,
    limit: usize,
) -> bool {
    context
        .file_state
        .lock()
        .is_ok_and(|state| state.is_unchanged_read(path, digest, offset, limit))
}

fn check_write(
    context: &ToolContext,
    path: &Path,
    current_digest: Option<&str>,
) -> Result<(), ToolError> {
    let state = context.file_state.lock().map_err(|_| {
        ToolError::new("file state is poisoned").with_code(ErrorCode::FileStatePoisoned)
    })?;
    state
        .check_write(path, current_digest)
        .map_err(|error| ToolError::new(error.to_string()).with_code(file_state_code(error)))
}

fn check_edit(
    context: &ToolContext,
    path: &Path,
    current_digest: Option<&str>,
) -> Result<(), ToolError> {
    let state = context.file_state.lock().map_err(|_| {
        ToolError::new("file state is poisoned").with_code(ErrorCode::FileStatePoisoned)
    })?;
    state
        .check_edit(path, current_digest)
        .map_err(|error| ToolError::new(error.to_string()).with_code(file_state_code(error)))
}

fn mark_written(context: &ToolContext, path: &Path, digest: String, bytes: u64) {
    if let Ok(mut state) = context.file_state.lock() {
        state.mark_written(path, digest, bytes);
    }
}

fn file_state_code(error: FileStateError) -> ErrorCode {
    match error {
        FileStateError::NotRead | FileStateError::PartialRead => ErrorCode::FileNotRead,
        FileStateError::Stale => ErrorCode::FileStale,
    }
}

fn detect_image_media_type(path: &Path, header: &[u8]) -> Option<&'static str> {
    if header.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if header.starts_with(b"\xff\xd8\xff") {
        return Some("image/jpeg");
    }
    if header.len() >= 12 && &header[0..4] == b"RIFF" && &header[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if header.starts_with(b"GIF87a") || header.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("png") => Some("image/png"),
        Some("jpg" | "jpeg") => Some("image/jpeg"),
        Some("webp") => Some("image/webp"),
        Some("gif") => Some("image/gif"),
        _ => None,
    }
}

#[derive(Debug, Default)]
pub struct ReadFileTool;

impl Tool for ReadFileTool {
    fn spec(&self) -> ToolSpec {
        spec(
            "read_file",
            "Read a UTF-8 text file with line numbers, or an image file (PNG, JPEG, WebP, GIF).",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "file_path": {"type": "string"},
                    "offset": {"type": "integer", "minimum": 1},
                    "limit": {"type": "integer", "minimum": 1, "maximum": MAX_READ_LINES}
                },
                "required": ["file_path"]
            }),
            read_only(),
        )
        .with_output_schema(json!({"type": "object", "properties": {"text": {"type": "string"}}}))
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let raw_path = required_str(&input, "file_path")?.to_string();
            let offset = input
                .get("offset")
                .and_then(Value::as_u64)
                .unwrap_or(1)
                .max(1) as usize;
            let limit = input
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(MAX_READ_LINES as u64)
                .clamp(1, MAX_READ_LINES as u64) as usize;
            let bounded = input.get("limit").is_some();
            let ctx = context.clone();
            tokio::task::spawn_blocking(move || {
                read_file_blocking(&ctx, &raw_path, offset, limit, bounded)
            })
            .await
            .map_err(|error| ToolError::new(format!("read_file worker failed: {error}")))?
        })
    }
}

fn read_file_blocking(
    context: &ToolContext,
    raw_path: &str,
    offset: usize,
    limit: usize,
    bounded: bool,
) -> Result<ToolResult, ToolError> {
    let path = resolve_file(context, raw_path)?;
    let metadata = fs::metadata(&path)
        .map_err(|error| ToolError::new(format!("{}: {error}", path.display())))?;
    if !metadata.is_file() {
        return Err(ToolError::new(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    let mut header = [0u8; 16];
    let header_len = {
        use std::io::Read as _;
        let mut file = fs::File::open(&path)
            .map_err(|error| ToolError::new(format!("{}: {error}", path.display())))?;
        file.read(&mut header)
            .map_err(|error| ToolError::new(format!("{}: {error}", path.display())))?
    };
    if let Some(media_type) = detect_image_media_type(&path, &header[..header_len]) {
        if metadata.len() > MAX_IMAGE_READ_BYTES {
            return Err(ToolError::new(format!(
                "{} is {} bytes; the image read limit is {} bytes",
                path.display(),
                metadata.len(),
                MAX_IMAGE_READ_BYTES
            ))
            .with_code(ErrorCode::FileTooLarge));
        }
        let bytes = fs::read(&path)
            .map_err(|error| ToolError::new(format!("{}: {error}", path.display())))?;
        let digest = digest_bytes(&bytes);
        let len = bytes.len() as u64;
        if is_unchanged_read(context, &path, &digest, 1, 1) {
            let mut result = text_result(
                context,
                "<system-reminder>File is unchanged since it was last read in this session.</system-reminder>",
                false,
            );
            result.meta = Some(json!({"unchanged": true}));
            return Ok(result);
        }
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_string);
        let (summary, block) = if let Some(sink) = &context.attachment_sink {
            let attachment = sink
                .save_image(&bytes, Some(media_type), file_name.as_deref())
                .map_err(|error| ToolError::new(error.message).with_code(error.code))?;
            let size_detail = if attachment.bytes == len {
                format!("{len} bytes")
            } else {
                format!("{len} bytes on disk; normalized {} bytes", attachment.bytes)
            };
            let summary = format!(
                "Read image {} ({}, {}x{}, {size_detail})",
                path.display(),
                attachment.media_type,
                attachment.width,
                attachment.height,
            );
            (summary, ContentBlock::ImageRef { attachment })
        } else {
            let source = base64::engine::general_purpose::STANDARD.encode(&bytes);
            let summary = format!("Read image {} ({media_type}, {len} bytes)", path.display());
            (
                summary,
                ContentBlock::Image {
                    source,
                    media_type: media_type.to_string(),
                },
            )
        };
        record_read_coverage(context, &path, digest, len, 1, 1, None, 0, true);
        let mut result = text_result(context, summary, false);
        result.content.push(block);
        return Ok(result);
    }

    if metadata.len() == 0 {
        let (digest, bytes) = digest_file(&path)
            .map_err(|error| ToolError::new(format!("{}: {error}", path.display())))?;
        if is_unchanged_read(context, &path, &digest, offset, limit) {
            let mut result = text_result(
                context,
                "<system-reminder>File is unchanged since it was last read in this session.</system-reminder>",
                false,
            );
            result.meta = Some(json!({"unchanged": true}));
            return Ok(result);
        }
        record_read_coverage(context, &path, digest, bytes, offset, limit, None, 0, true);
        return Ok(text_result(
            context,
            "<system-reminder>Warning: the file exists but the contents are empty.</system-reminder>",
            false,
        ));
    }

    let selected_only = metadata.len() > MAX_READ_BYTES;
    let (text, total_lines, digest, bytes) = if selected_only {
        if !bounded {
            return Err(ToolError::new(format!(
                "{} is {} bytes; the read limit is {} bytes. Provide limit (and optionally offset) to read a line window.",
                path.display(),
                metadata.len(),
                MAX_READ_BYTES
            ))
            .with_code(ErrorCode::FileTooLarge));
        }
        let (text, total) = read_line_window(&path, offset, limit)?;
        let (digest, bytes) = digest_file(&path)
            .map_err(|error| ToolError::new(format!("{}: {error}", path.display())))?;
        (text, total, digest, bytes)
    } else {
        let raw_bytes = fs::read(&path)
            .map_err(|error| ToolError::new(format!("{}: {error}", path.display())))?;
        let digest = digest_bytes(&raw_bytes);
        let len = raw_bytes.len() as u64;
        let file = parse_text_bytes(&raw_bytes, &path)?;
        let total = if file.text.is_empty() {
            0
        } else {
            file.text.lines().count()
        };
        (file.text, total, digest, len)
    };
    if offset > total_lines {
        return Ok(text_result(
            context,
            format!(
                "<system-reminder>Warning: the file has {total_lines} lines; offset {offset} is past the end.</system-reminder>"
            ),
            false,
        ));
    }
    if is_unchanged_read(context, &path, &digest, offset, limit) {
        let mut result = text_result(
            context,
            "<system-reminder>File is unchanged since it was last read in this session.</system-reminder>",
            false,
        );
        result.meta = Some(json!({"unchanged": true}));
        return Ok(result);
    }
    let lines = text.lines().collect::<Vec<_>>();
    let line_start = if selected_only { 0 } else { offset - 1 };
    let end = if selected_only {
        lines.len()
    } else {
        (offset - 1 + limit).min(lines.len())
    };
    let mut output = String::new();
    let mut emitted_lines = 0usize;
    let mut output_truncated = false;
    if line_start < end {
        for (index, line) in lines[line_start..end].iter().enumerate() {
            let line_number = offset + index;
            let formatted = format!("{line_number:>6}→{}\n", truncate_read_line(line));
            if !output.is_empty()
                && output.len().saturating_add(formatted.len()) > MAX_READ_OUTPUT_BYTES
            {
                output_truncated = true;
                break;
            }
            if output.is_empty() && formatted.len() > MAX_READ_OUTPUT_BYTES {
                output.push_str(&truncate_utf8(&formatted, MAX_READ_OUTPUT_BYTES));
                emitted_lines += 1;
                output_truncated = true;
                break;
            }
            output.push_str(&formatted);
            emitted_lines += 1;
        }
    }
    let last = if emitted_lines > 0 {
        offset.saturating_add(emitted_lines).saturating_sub(1)
    } else {
        offset.saturating_sub(1)
    };
    if last < total_lines {
        if output_truncated {
            output.push_str(&format!(
                "\n\n(Output capped; showing lines {offset}-{last} of {total_lines}. Use offset={} to continue.)",
                last.saturating_add(1)
            ));
        } else {
            output.push_str(&format!(
                "\n\n(Showing lines {offset}-{last} of {total_lines}. Use offset={} to continue.)",
                last.saturating_add(1)
            ));
        }
    } else if total_lines > 0 {
        output.push_str(&format!("\n\n(End of file - total {total_lines} lines)"));
    }
    let covered = (emitted_lines > 0 && last >= offset).then_some((offset, last));
    let full_read = !output_truncated && offset == 1 && last >= total_lines;
    record_read_coverage(
        context,
        &path,
        digest,
        bytes,
        offset,
        limit,
        covered,
        total_lines,
        full_read,
    );
    Ok(text_result(context, output, false))
}

#[derive(Debug, Default)]
pub struct WriteFileTool;

impl Tool for WriteFileTool {
    fn spec(&self) -> ToolSpec {
        spec(
            "write_file",
            "Write a UTF-8 text file. Content is written literally without escape-sequence decoding (pass actual newline characters, not literal '\\n' or '\\r\\n').",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "file_path": {"type": "string"},
                    "content": {
                        "type": "string",
                        "description": "Exact UTF-8 text to write; written literally without unescaping \\n or \\r\\n."
                    }
                },
                "required": ["file_path", "content"]
            }),
            mutating(),
        )
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let raw_path = required_str(&input, "file_path")?.to_string();
            let content = required_str(&input, "content")?.to_string();
            let ctx = context.clone();
            tokio::task::spawn_blocking(move || write_file_blocking(&ctx, &raw_path, &content))
                .await
                .map_err(|error| ToolError::new(format!("write_file worker failed: {error}")))?
        })
    }
}

fn write_file_blocking(
    context: &ToolContext,
    raw_path: &str,
    content: &str,
) -> Result<ToolResult, ToolError> {
    let path = resolve_file(context, raw_path)?;
    let current = path.exists();
    let current_digest = if current {
        Some(
            digest_file(&path)
                .map_err(|error| ToolError::new(format!("{}: {error}", path.display())))?
                .0,
        )
    } else {
        None
    };
    check_write(context, &path, current_digest.as_deref())?;
    if let Some(history) = &context.file_history {
        if current {
            match fs::read(&path) {
                Ok(bytes) => {
                    history.record(context.turn, &path, FileSnapshot::Bytes(&bytes));
                }
                Err(_) => history.record(context.turn, &path, FileSnapshot::Unavailable),
            }
        } else {
            history.record(context.turn, &path, FileSnapshot::Absent);
        }
    }
    let bytes = content.as_bytes().to_vec();
    atomic_write(&path, &bytes)?;
    if let Some(history) = &context.file_history {
        history.record_after(context.turn, &path, Some(&bytes));
    }
    let digest = digest_bytes(&bytes);
    mark_written(context, &path, digest, bytes.len() as u64);
    let action = if current { "Updated" } else { "Created" };
    Ok(text_result(
        context,
        format!("{action} {} ({} bytes)", path.display(), bytes.len()),
        false,
    ))
}

const MEMORY_DIR: &str = ".aox/memory";
const MEMORY_INDEX: &str = "MEMORY.md";
const MAX_MEMORY_NAME_CHARS: usize = 64;
const MAX_MEMORY_DESCRIPTION_CHARS: usize = 200;
const MAX_MEMORY_CONTENT_CHARS: usize = 8_000;
const MAX_MEMORY_INDEX_LINES: usize = 200;
const MAX_MEMORY_FILES: usize = 200;

#[derive(Debug, Default)]
pub struct MemoryWriteTool;

impl Tool for MemoryWriteTool {
    fn spec(&self) -> ToolSpec {
        spec(
            "memory_write",
            "Save a durable project memory under .aox/memory and update its index. Use this when the user asks you to remember something or a lasting preference, decision, or project fact emerges. Never store credentials or secrets.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "name": {"type": "string", "description": "Lowercase file stem, e.g. reply_language or auth_decisions"},
                    "description": {"type": "string", "description": "One line under 200 characters for the memory index"},
                    "type": {"type": "string", "enum": ["user", "feedback", "project", "reference"]},
                    "content": {"type": "string", "description": "The durable fact. Do not include credentials."}
                },
                "required": ["name", "description", "type", "content"]
            }),
            ToolCapabilities {
                read_only: false,
                concurrency_safe: false,
                destructive: false,
                open_world: false,
            },
        )
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            save_memory(
                &context,
                required_str(&input, "name")?,
                required_str(&input, "description")?,
                required_str(&input, "type")?,
                required_str(&input, "content")?,
            )
        })
    }
}

pub struct MemoryRecallTool;

impl Tool for MemoryRecallTool {
    fn spec(&self) -> ToolSpec {
        spec(
            "memory_recall",
            "Search durable managed, user, and project memory for facts relevant to a query. Returns the matched memory text with its level.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "query": {"type": "string", "minLength": 1}
                },
                "required": ["query"]
            }),
            read_only(),
        )
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let query = required_str(&input, "query")?;
            let workspace = if context.workspace.as_os_str().is_empty() {
                context.cwd.clone()
            } else {
                context.workspace.clone()
            };
            let matches = aox_memory::MemoryStore::new(&workspace).recall(query);
            if matches.is_empty() {
                return Ok(text_result(&context, "No matching memories.", false));
            }
            let text = matches
                .iter()
                .map(|matched| {
                    let description = matched.header.description.as_deref().unwrap_or_default();
                    format!(
                        "- [{}] {}: {}\n{}",
                        matched.header.level.label(),
                        matched.header.name,
                        description,
                        matched.content.trim()
                    )
                })
                .collect::<Vec<_>>()
                .join("\n\n");
            Ok(text_result(&context, text, false))
        })
    }
}

#[derive(Debug, Default)]
pub struct MemoryDeleteTool;

impl Tool for MemoryDeleteTool {
    fn spec(&self) -> ToolSpec {
        spec(
            "memory_delete",
            "Delete an obsolete or temporary project memory under .aox/memory and remove its entry from MEMORY.md.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "name": {"type": "string", "description": "Lowercase file stem (without .md), e.g. host_tool_test_marker"}
                },
                "required": ["name"]
            }),
            ToolCapabilities {
                read_only: false,
                concurrency_safe: false,
                destructive: false,
                open_world: false,
            },
        )
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move { delete_memory(&context, required_str(&input, "name")?) })
    }
}

fn normalize_memory_name(name: &str) -> Result<String, ToolError> {
    let name = name.trim().trim_end_matches(".md").to_ascii_lowercase();
    if name.is_empty()
        || name.chars().count() > MAX_MEMORY_NAME_CHARS
        || name == "memory"
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        return Err(ToolError::new(
            "memory name must be a lowercase file stem using letters, digits, '_' or '-'",
        )
        .with_code(ErrorCode::InvalidArguments));
    }
    Ok(name)
}

fn delete_memory(context: &ToolContext, name: &str) -> Result<ToolResult, ToolError> {
    let name = normalize_memory_name(name)?;
    let workspace = if context.workspace.as_os_str().is_empty() {
        context.cwd.clone()
    } else {
        context.workspace.clone()
    };
    let dir = workspace.join(MEMORY_DIR);
    if !dir.is_dir() {
        return Err(
            ToolError::new(format!("memory {MEMORY_DIR}/{name}.md not found"))
                .with_code(ErrorCode::ToolError),
        );
    }
    let canonical_workspace = workspace
        .canonicalize()
        .map_err(|error| ToolError::new(format!("{}: {error}", workspace.display())))?;
    let canonical_dir = dir
        .canonicalize()
        .map_err(|error| ToolError::new(format!("{}: {error}", dir.display())))?;
    if !canonical_dir.starts_with(&canonical_workspace) {
        return Err(ToolError::new("memory directory escapes the workspace")
            .with_code(ErrorCode::ToolError));
    }

    let file_name = format!("{name}.md");
    let target = dir.join(&file_name);
    let removed_file = if target.is_file() {
        fs::remove_file(&target)
            .map_err(|error| ToolError::new(format!("{}: {error}", target.display())))?;
        true
    } else {
        false
    };

    let index_path = dir.join(MEMORY_INDEX);
    let mut removed_index = false;
    if index_path.is_file() {
        let existing = fs::read_to_string(&index_path)
            .map_err(|error| ToolError::new(format!("{}: {error}", index_path.display())))?;
        let marker = format!("]({file_name})");
        let kept = existing
            .lines()
            .filter(|line| {
                let matched = line.contains(&marker);
                if matched {
                    removed_index = true;
                }
                !matched
            })
            .collect::<Vec<_>>();
        if removed_index {
            let updated = if kept.is_empty() {
                String::new()
            } else {
                format!("{}\n", kept.join("\n"))
            };
            atomic_write(&index_path, updated.as_bytes())?;
        }
    }

    if !removed_file && !removed_index {
        return Err(
            ToolError::new(format!("memory {MEMORY_DIR}/{file_name} not found"))
                .with_code(ErrorCode::ToolError),
        );
    }

    Ok(text_result(
        context,
        format!("Deleted memory {MEMORY_DIR}/{file_name} and updated {MEMORY_DIR}/{MEMORY_INDEX}."),
        false,
    ))
}

fn save_memory(
    context: &ToolContext,
    name: &str,
    description: &str,
    kind: &str,
    content: &str,
) -> Result<ToolResult, ToolError> {
    let name = normalize_memory_name(name)?;
    let description = description.trim();
    if description.is_empty()
        || description.chars().count() > MAX_MEMORY_DESCRIPTION_CHARS
        || description.contains('\n')
    {
        return Err(ToolError::new(format!(
            "memory description must be one line of at most {MAX_MEMORY_DESCRIPTION_CHARS} characters"
        ))
        .with_code(ErrorCode::InvalidArguments));
    }
    let kind = kind.trim().to_ascii_lowercase();
    if !matches!(kind.as_str(), "user" | "feedback" | "project" | "reference") {
        return Err(
            ToolError::new("memory type must be user, feedback, project, or reference")
                .with_code(ErrorCode::InvalidArguments),
        );
    }
    let content = content.trim();
    if content.is_empty() || content.chars().count() > MAX_MEMORY_CONTENT_CHARS {
        return Err(ToolError::new(format!(
            "memory content must be between 1 and {MAX_MEMORY_CONTENT_CHARS} characters"
        ))
        .with_code(ErrorCode::InvalidArguments));
    }
    if redact_secrets(content) != content || redact_secrets(description) != description {
        return Err(ToolError::new(
            "memory content contains a secret; store it outside project memory",
        )
        .with_code(ErrorCode::ToolError));
    }

    let workspace = if context.workspace.as_os_str().is_empty() {
        context.cwd.clone()
    } else {
        context.workspace.clone()
    };
    let dir = workspace.join(MEMORY_DIR);
    fs::create_dir_all(&dir)
        .map_err(|error| ToolError::new(format!("{}: {error}", dir.display())))?;
    let canonical_workspace = workspace
        .canonicalize()
        .map_err(|error| ToolError::new(format!("{}: {error}", workspace.display())))?;
    let canonical_dir = dir
        .canonicalize()
        .map_err(|error| ToolError::new(format!("{}: {error}", dir.display())))?;
    if !canonical_dir.starts_with(&canonical_workspace) {
        return Err(ToolError::new("memory directory escapes the workspace")
            .with_code(ErrorCode::ToolError));
    }

    let file_name = format!("{name}.md");
    let target = dir.join(&file_name);
    let existing = memory_files(&dir);
    let duplicate = existing.iter().find(|path| {
        path.file_name()
            .is_some_and(|file| file != file_name.as_str())
            && fs::read_to_string(path).is_ok_and(|text| memory_body(&text).trim() == content)
    });
    if !target.exists() && duplicate.is_some() {
        let existing_name = duplicate
            .and_then(|path| path.file_name())
            .map(|file| file.to_string_lossy().to_string())
            .unwrap_or_default();
        update_index(&dir, &existing_name, description)?;
        return Ok(text_result(
            context,
            format!(
                "Memory unchanged: the same content is already stored in {MEMORY_DIR}/{existing_name} and is indexed. Reuse that file name to update it."
            ),
            false,
        ));
    }
    if !target.exists() && existing.len() >= MAX_MEMORY_FILES {
        return Err(ToolError::new(format!(
            "memory directory is full ({MAX_MEMORY_FILES} files); consolidate existing memories"
        ))
        .with_code(ErrorCode::ToolError));
    }

    let body = format!(
        "---\nname: {file_name}\ndescription: {description}\ntype: {kind}\n---\n\n{content}\n"
    );
    let index_path = dir.join(MEMORY_INDEX);
    let index_text = memory_index_text(&dir, &file_name, description)?;
    atomic_write(&target, body.as_bytes())?;
    atomic_write(&index_path, index_text.as_bytes())?;
    let action = if existing.iter().any(|path| path == &target) {
        "Updated"
    } else {
        "Saved"
    };
    Ok(text_result(
        context,
        format!(
            "{action} memory {MEMORY_DIR}/{file_name} and updated {MEMORY_DIR}/{MEMORY_INDEX}."
        ),
        false,
    ))
}

fn update_index(dir: &Path, file_name: &str, description: &str) -> Result<(), ToolError> {
    let text = memory_index_text(dir, file_name, description)?;
    atomic_write(&dir.join(MEMORY_INDEX), text.as_bytes())
}

fn memory_index_text(dir: &Path, file_name: &str, description: &str) -> Result<String, ToolError> {
    let existing = fs::read_to_string(dir.join(MEMORY_INDEX)).unwrap_or_default();
    let marker = format!("]({file_name})");
    let mut lines = existing
        .lines()
        .filter(|line| !line.contains(&marker))
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    let entry = format!(
        "- [{}]({file_name}) — {description}",
        file_name.trim_end_matches(".md")
    );
    if !lines.iter().any(|line| line == &entry) {
        lines.push(entry);
    }
    if lines.len() > MAX_MEMORY_INDEX_LINES {
        return Err(ToolError::new(format!(
            "memory index is full ({MAX_MEMORY_INDEX_LINES} entries); consolidate existing memories"
        ))
        .with_code(ErrorCode::ToolError));
    }
    Ok(format!("{}\n", lines.join("\n")))
}

fn memory_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
                && path.file_name().is_some_and(|file| file != MEMORY_INDEX)
        })
        .collect::<Vec<_>>();
    files.sort();
    files.truncate(MAX_MEMORY_FILES);
    files
}

fn memory_body(text: &str) -> &str {
    let Some(rest) = text.strip_prefix("---\n") else {
        return text;
    };
    let Some(end) = rest.find("\n---") else {
        return text;
    };
    rest[end + 4..].trim_start_matches('\n')
}

#[derive(Debug, Default)]
pub struct EditFileTool;

impl Tool for EditFileTool {
    fn spec(&self) -> ToolSpec {
        spec(
            "edit_file",
            "Replace a unique string in a UTF-8 text file. Strings are matched and written literally without escape-sequence decoding (pass actual newline characters).",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "file_path": {"type": "string"},
                    "old_string": {
                        "type": "string",
                        "description": "Exact text to replace; matched literally without unescaping \\n or \\r\\n."
                    },
                    "new_string": {
                        "type": "string",
                        "description": "Replacement text; written literally without unescaping \\n or \\r\\n."
                    },
                    "replace_all": {"type": "boolean"}
                },
                "required": ["file_path", "old_string", "new_string"]
            }),
            mutating(),
        )
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let raw_path = required_str(&input, "file_path")?.to_string();
            let old = normalize_line_endings(required_str(&input, "old_string")?);
            let new = normalize_line_endings(required_str(&input, "new_string")?);
            let replace_all = input
                .get("replace_all")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if old.is_empty() {
                return Err(ToolError::new("old_string must not be empty")
                    .with_code(ErrorCode::InvalidEdit));
            }
            if old == new {
                return Err(ToolError::new("old_string and new_string are identical")
                    .with_code(ErrorCode::InvalidEdit));
            }
            let ctx = context.clone();
            tokio::task::spawn_blocking(move || {
                edit_file_blocking(&ctx, &raw_path, &old, &new, replace_all)
            })
            .await
            .map_err(|error| ToolError::new(format!("edit_file worker failed: {error}")))?
        })
    }
}

fn edit_file_blocking(
    context: &ToolContext,
    raw_path: &str,
    old: &str,
    new: &str,
    replace_all: bool,
) -> Result<ToolResult, ToolError> {
    let path = resolve_file(context, raw_path)?;
    if path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ipynb"))
    {
        return Err(ToolError::new(
            "edit_file cannot edit .ipynb notebooks; use edit_notebook instead",
        )
        .with_code(ErrorCode::InvalidEdit));
    }
    let metadata = fs::metadata(&path)
        .map_err(|error| ToolError::new(format!("{}: {error}", path.display())))?;
    if !metadata.is_file() {
        return Err(ToolError::new(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    if metadata.len() > MAX_EDIT_BYTES {
        return Err(ToolError::new(format!(
            "{} is {} bytes; the edit size limit is {} bytes",
            path.display(),
            metadata.len(),
            MAX_EDIT_BYTES
        ))
        .with_code(ErrorCode::FileTooLarge));
    }
    let before_bytes =
        fs::read(&path).map_err(|error| ToolError::new(format!("{}: {error}", path.display())))?;
    let current_digest = digest_bytes(&before_bytes);
    check_edit(context, &path, Some(current_digest.as_str()))?;
    let current = parse_text_bytes(&before_bytes, &path)?;
    let matches = current.text.matches(old).count();
    if matches == 0 {
        return Err(ToolError::new(format!(
            "String to replace not found in {}.\nString: {old}",
            path.display()
        ))
        .with_code(ErrorCode::StringNotFound));
    }
    if matches > 1 && !replace_all {
        return Err(ToolError::new(format!(
            "Found {matches} matches in {}; provide more context or set replace_all=true.",
            path.display()
        ))
        .with_code(ErrorCode::AmbiguousEdit));
    }
    let updated = if replace_all {
        current.text.replace(old, new)
    } else {
        current.text.replacen(old, new, 1)
    };
    let restored = restore_line_endings(&updated, current.line_endings);
    let bytes = with_bom(restored, current.bom);
    if let Some(history) = &context.file_history {
        history.record(context.turn, &path, FileSnapshot::Bytes(&before_bytes));
    }
    atomic_write(&path, &bytes)?;
    if let Some(history) = &context.file_history {
        history.record_after(context.turn, &path, Some(&bytes));
    }
    mark_written(context, &path, digest_bytes(&bytes), bytes.len() as u64);
    Ok(text_result(
        context,
        format!(
            "Edited {} ({matches} {})",
            path.display(),
            if matches == 1 {
                "occurrence"
            } else {
                "occurrences"
            }
        ),
        false,
    ))
}

#[derive(Debug, Default)]
pub struct DeleteFileTool;

impl Tool for DeleteFileTool {
    fn spec(&self) -> ToolSpec {
        spec(
            "delete_file",
            "Delete a file, symlink, or empty directory. Set recursive=true to remove a non-empty directory. Does not follow symlinks; protected control paths (.git, .aox) and workspace roots cannot be deleted.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "file_path": {"type": "string"},
                    "recursive": {
                        "type": "boolean",
                        "description": "Set true to recursively remove a non-empty directory. Never follows symlinks or junctions."
                    }
                },
                "required": ["file_path"]
            }),
            mutating(),
        )
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let raw_path = required_str(&input, "file_path")?.to_string();
            let recursive = input
                .get("recursive")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let ctx = context.clone();
            tokio::task::spawn_blocking(move || delete_file_blocking(&ctx, &raw_path, recursive))
                .await
                .map_err(|error| ToolError::new(format!("delete_file worker failed: {error}")))?
        })
    }
}

fn lexically_normalize_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push(component.as_os_str());
                }
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    false
}

fn canonical_or_lexical(path: &Path) -> PathBuf {
    path.canonicalize()
        .unwrap_or_else(|_| lexically_normalize_path(path))
}

fn delete_file_blocking(
    context: &ToolContext,
    raw_path: &str,
    recursive: bool,
) -> Result<ToolResult, ToolError> {
    let path = lexically_normalize_path(&resolve(context, raw_path));
    let metadata = fs::symlink_metadata(&path).map_err(|error| {
        ToolError::new(format!("{}: {error}", path.display())).with_code(ErrorCode::ToolError)
    })?;
    let is_reparse = is_reparse_point(&metadata);

    if !is_reparse {
        let target_id = canonical_or_lexical(&path);
        let is_root = std::iter::once(&context.workspace)
            .chain(context.additional_roots.iter())
            .any(|root| canonical_or_lexical(root) == target_id);
        if is_root {
            return Err(ToolError::new(format!(
                "refusing to delete workspace root {}",
                path.display()
            ))
            .with_code(ErrorCode::ToolDenied));
        }
    }

    if is_reparse {
        // Never follow symlinks or Windows junctions into their targets; unlink only the link itself.
        let removed = if metadata.is_dir() {
            fs::remove_dir(&path).or_else(|_| fs::remove_file(&path))
        } else {
            fs::remove_file(&path).or_else(|_| fs::remove_dir(&path))
        };
        removed.map_err(|error| {
            ToolError::new(format!("failed to unlink {}: {error}", path.display()))
                .with_code(ErrorCode::FileWriteFailed)
        })?;
        return Ok(text_result(
            context,
            format!("Deleted symlink {}", path.display()),
            false,
        ));
    }

    if metadata.is_file() {
        if let Some(history) = &context.file_history {
            match fs::read(&path) {
                Ok(bytes) => {
                    history.record(context.turn, &path, FileSnapshot::Bytes(&bytes));
                }
                Err(_) => history.record(context.turn, &path, FileSnapshot::Unavailable),
            }
        }
        fs::remove_file(&path).map_err(|error| {
            ToolError::new(format!("failed to delete {}: {error}", path.display()))
                .with_code(ErrorCode::FileWriteFailed)
        })?;
        if let Some(history) = &context.file_history {
            history.record_after(context.turn, &path, None);
        }
        return Ok(text_result(
            context,
            format!("Deleted file {}", path.display()),
            false,
        ));
    }

    if metadata.is_dir() {
        if recursive {
            fs::remove_dir_all(&path).map_err(|error| {
                ToolError::new(format!(
                    "failed to recursively delete directory {}: {error}",
                    path.display()
                ))
                .with_code(ErrorCode::FileWriteFailed)
            })?;
        } else {
            fs::remove_dir(&path).map_err(|error| {
                ToolError::new(format!(
                    "failed to delete directory {}: {error} (pass recursive=true to remove non-empty directories)",
                    path.display()
                ))
                .with_code(ErrorCode::FileWriteFailed)
            })?;
        }
        return Ok(text_result(
            context,
            format!("Deleted directory {}", path.display()),
            false,
        ));
    }

    fs::remove_file(&path).map_err(|error| {
        ToolError::new(format!("failed to delete {}: {error}", path.display()))
            .with_code(ErrorCode::FileWriteFailed)
    })?;
    Ok(text_result(
        context,
        format!("Deleted {}", path.display()),
        false,
    ))
}

#[derive(Debug, Default)]
pub struct ListDirTool;

impl Tool for ListDirTool {
    fn spec(&self) -> ToolSpec {
        spec(
            "list_dir",
            "List a directory tree up to two levels deep.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {"path": {"type": "string"}},
                "required": ["path"]
            }),
            read_only(),
        )
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let path = resolve(
                &context,
                input.get("path").and_then(Value::as_str).unwrap_or("."),
            );
            let ctx = context.clone();
            tokio::task::spawn_blocking(move || {
                let mut rows = vec![format!("d\t{}", path.display())];
                collect_dir(&path, 1, &mut rows)?;
                rows.sort();
                Ok(text_result(&ctx, rows.join("\n"), false))
            })
            .await
            .map_err(|error| ToolError::new(format!("list_dir worker failed: {error}")))?
        })
    }
}

fn collect_dir(path: &Path, depth: usize, rows: &mut Vec<String>) -> Result<(), ToolError> {
    for entry in fs::read_dir(path)
        .map_err(|error| ToolError::new(format!("{}: {error}", path.display())))?
    {
        let entry = entry.map_err(|error| ToolError::new(error.to_string()))?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.')
            || matches!(name.as_str(), "node_modules" | "__pycache__" | "target")
        {
            continue;
        }
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|error| ToolError::new(error.to_string()))?;
        rows.push(format!(
            "{}\t{}",
            if file_type.is_dir() { "d" } else { "f" },
            path.display()
        ));
        if file_type.is_dir() && depth < 2 {
            collect_dir(&path, depth + 1, rows)?;
        }
    }
    Ok(())
}

#[derive(Debug, Default)]
pub struct GlobTool;

impl Tool for GlobTool {
    fn spec(&self) -> ToolSpec {
        spec(
            "glob",
            "Find files matching a glob pattern (relative or absolute, e.g. '**/*.rs' or 'E:\\dir\\*.md'). Returns paths relative to the workspace when inside it, or display paths otherwise.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "pattern": {"type": "string"},
                    "path": {"type": "string"}
                },
                "required": ["pattern"]
            }),
            read_only(),
        )
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let raw_pattern = required_str(&input, "pattern")?;
            let (root, pattern, from_abs) = split_glob_pattern(
                raw_pattern,
                input.get("path").and_then(Value::as_str),
                &context,
            )?;
            let has_separator = pattern.contains('/');
            let glob = GlobBuilder::new(&pattern)
                .literal_separator(true)
                .build()
                .map_err(|error| {
                    ToolError::new(format!("invalid glob: {error}"))
                        .with_code(ErrorCode::InvalidArguments)
                })?
                .compile_matcher();
            let ctx = context.clone();
            tokio::task::spawn_blocking(move || {
                if from_abs && !root.exists() {
                    return Ok(text_result(&ctx, "No files found", false));
                }
                let root = root
                    .canonicalize()
                    .map_err(|error| ToolError::new(format!("{}: {error}", root.display())))?;
                let mut found = Vec::new();
                let mut walker = WalkBuilder::new(&root);
                walker.hidden(false).follow_links(false);
                let root_gitignore = root.join(".gitignore");
                if root_gitignore.is_file() {
                    let _ = walker.add_ignore(&root_gitignore);
                }
                for entry in walker.build().flatten() {
                    let path = entry.path();
                    if !entry.file_type().is_some_and(|kind| kind.is_file()) {
                        continue;
                    }
                    if is_vcs_path(path) {
                        continue;
                    }
                    let relative = path.strip_prefix(&root).unwrap_or(path);
                    let matched = if has_separator {
                        let normalized = relative.to_string_lossy().replace('\\', "/");
                        glob.is_match(normalized.as_str())
                    } else {
                        glob.is_match(Path::new(
                            relative.file_name().unwrap_or(relative.as_os_str()),
                        ))
                    };
                    if !matched {
                        continue;
                    }
                    found.push((path.to_path_buf(), modified(path)));
                }
                let total = found.len();
                found
                    .sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
                found.truncate(MAX_GLOB_RESULTS);
                if found.is_empty() {
                    return Ok(text_result(&ctx, "No files found", false));
                }
                let mut output = found
                    .iter()
                    .map(|(path, _)| display_path(&ctx, path))
                    .collect::<Vec<_>>()
                    .join("\n");
                if total > found.len() {
                    output.push_str(&format!("\n\n[showing {} of {total} files]", found.len()));
                }
                Ok(text_result(&ctx, output, false))
            })
            .await
            .map_err(|error| ToolError::new(format!("glob worker failed: {error}")))?
        })
    }
}

#[derive(Debug, Default)]
pub struct GrepTool;

impl Tool for GrepTool {
    fn spec(&self) -> ToolSpec {
        spec(
            "grep",
            "Search text files with a regular expression.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "pattern": {"type": "string"},
                    "path": {"type": "string"},
                    "include": {"type": "string"},
                    "output_mode": {
                        "type": "string",
                        "enum": ["content", "files_with_matches", "count"]
                    },
                    "head_limit": {"type": "integer", "minimum": 1, "maximum": 1000},
                    "offset": {"type": "integer", "minimum": 0},
                    "case_insensitive": {"type": "boolean"}
                },
                "required": ["pattern"]
            }),
            read_only(),
        )
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let pattern = required_str(&input, "pattern")?.to_string();
            let case_insensitive = input
                .get("case_insensitive")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let regex = regex::RegexBuilder::new(&pattern)
                .case_insensitive(case_insensitive)
                .build()
                .map_err(|error| {
                    ToolError::new(format!("invalid regex: {error}"))
                        .with_code(ErrorCode::InvalidArguments)
                })?;
            let root = resolve(
                &context,
                input.get("path").and_then(Value::as_str).unwrap_or("."),
            );
            let include = input
                .get("include")
                .and_then(Value::as_str)
                .map(|pattern| {
                    GlobBuilder::new(pattern)
                        .literal_separator(true)
                        .build()
                        .map_err(|error| {
                            ToolError::new(format!("invalid include glob: {error}"))
                                .with_code(ErrorCode::InvalidArguments)
                        })
                        .map(|glob| glob.compile_matcher())
                })
                .transpose()?;
            let output_mode = input
                .get("output_mode")
                .and_then(Value::as_str)
                .unwrap_or("content")
                .to_string();
            let head_limit = input
                .get("head_limit")
                .and_then(Value::as_u64)
                .map_or(MAX_GREP_MATCHES, |limit| (limit as usize).clamp(1, 1_000));
            let offset = input
                .get("offset")
                .and_then(Value::as_u64)
                .map_or(0, |offset| offset as usize);
            let ctx = context.clone();
            tokio::task::spawn_blocking(move || {
                let root = root
                    .canonicalize()
                    .map_err(|error| ToolError::new(format!("{}: {error}", root.display())))?;
                let deadline = std::time::Instant::now() + GREP_TIMEOUT;
                let mut entries_out = Vec::new();
                let mut seen = 0usize;
                let mut truncated = false;
                let mut skipped_large = 0usize;
                let mut timed_out = false;
                let mut cancelled = false;
                let mut walker = WalkBuilder::new(&root);
                walker.follow_links(false).hidden(true);
                'walk: for entry in walker.build().flatten() {
                    if ctx.cancel.is_cancelled() {
                        cancelled = true;
                        break;
                    }
                    if std::time::Instant::now() >= deadline {
                        timed_out = true;
                        break;
                    }
                    let path = entry.path();
                    if !entry.file_type().is_some_and(|kind| kind.is_file()) || is_vcs_path(path) {
                        continue;
                    }
                    let relative = path.strip_prefix(&root).unwrap_or(path);
                    if let Some(include) = &include {
                        if !include.is_match(relative)
                            && !relative
                                .file_name()
                                .is_some_and(|name| include.is_match(name))
                        {
                            continue;
                        }
                    }
                    let Ok(metadata) = entry.metadata() else {
                        continue;
                    };
                    if metadata.len() > MAX_GREP_BYTES {
                        skipped_large += 1;
                        continue;
                    }
                    let Ok(text) = fs::read_to_string(path) else {
                        continue;
                    };
                    let shown_path = display_path(&ctx, path);
                    match output_mode.as_str() {
                        "files_with_matches" => {
                            let mut matched = false;
                            for (index, line) in text.lines().enumerate() {
                                if index % 256 == 0 {
                                    if ctx.cancel.is_cancelled() {
                                        cancelled = true;
                                        break 'walk;
                                    }
                                    if std::time::Instant::now() >= deadline {
                                        timed_out = true;
                                        break 'walk;
                                    }
                                }
                                if regex.is_match(line) {
                                    matched = true;
                                    break;
                                }
                            }
                            if matched {
                                if seen >= offset {
                                    if entries_out.len() >= head_limit {
                                        truncated = true;
                                        break 'walk;
                                    }
                                    entries_out.push(shown_path);
                                }
                                seen += 1;
                            }
                        }
                        "count" => {
                            let mut count = 0usize;
                            for (index, line) in text.lines().enumerate() {
                                if index % 256 == 0 {
                                    if ctx.cancel.is_cancelled() {
                                        cancelled = true;
                                        break 'walk;
                                    }
                                    if std::time::Instant::now() >= deadline {
                                        timed_out = true;
                                        break 'walk;
                                    }
                                }
                                if regex.is_match(line) {
                                    count += 1;
                                }
                            }
                            if count > 0 {
                                if seen >= offset {
                                    if entries_out.len() >= head_limit {
                                        truncated = true;
                                        break 'walk;
                                    }
                                    entries_out.push(format!("{shown_path}:{count}"));
                                }
                                seen += 1;
                            }
                        }
                        _ => {
                            for (index, line) in text.lines().enumerate() {
                                if index % 256 == 0 {
                                    if ctx.cancel.is_cancelled() {
                                        cancelled = true;
                                        break 'walk;
                                    }
                                    if std::time::Instant::now() >= deadline {
                                        timed_out = true;
                                        break 'walk;
                                    }
                                }
                                if regex.is_match(line) {
                                    if seen >= offset {
                                        if entries_out.len() >= head_limit {
                                            truncated = true;
                                            break 'walk;
                                        }
                                        entries_out.push(format!(
                                            "{shown_path}:{}:{}",
                                            index + 1,
                                            truncate_line(line)
                                        ));
                                    }
                                    seen += 1;
                                }
                            }
                        }
                    }
                }
                if cancelled {
                    return Ok(tool_error(&ctx, ErrorCode::Aborted, "grep cancelled"));
                }
                if timed_out {
                    let msg = if entries_out.is_empty() {
                        format!("grep timed out after {}ms", GREP_TIMEOUT.as_millis())
                    } else {
                        format!(
                            "grep timed out after {}ms (partial results):\n{}",
                            GREP_TIMEOUT.as_millis(),
                            entries_out.join("\n")
                        )
                    };
                    return Ok(tool_error(&ctx, ErrorCode::Timeout, msg));
                }
                if entries_out.is_empty() {
                    let mut msg = "No matches found".to_string();
                    if skipped_large > 0 {
                        msg.push_str(&format!(" [skipped {skipped_large} files > 2 MiB]"));
                    }
                    return Ok(text_result(&ctx, msg, false));
                }
                let mut output = entries_out.join("\n");
                if truncated {
                    output.push_str(&format!("\n\n[showing {} matches]", entries_out.len()));
                }
                if skipped_large > 0 {
                    output.push_str(&format!("\n[skipped {skipped_large} files > 2 MiB]"));
                }
                Ok(text_result(&ctx, output, false))
            })
            .await
            .map_err(|error| ToolError::new(format!("grep worker failed: {error}")))?
        })
    }
}

#[derive(Debug, Default)]
pub struct TodoWriteTool;

impl Tool for TodoWriteTool {
    fn spec(&self) -> ToolSpec {
        spec(
            "todo_write",
            "Replace the current todo list.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "todos": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "content": {"type": "string"},
                                "status": {"type": "string", "enum": ["pending", "in_progress", "completed"]}
                            },
                            "required": ["content", "status"]
                        }
                    }
                },
                "required": ["todos"]
            }),
            ToolCapabilities {
                read_only: false,
                concurrency_safe: false,
                destructive: false,
                open_world: false,
            },
        )
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let raw = input
                .get("todos")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    ToolError::new("todos must be an array").with_code(ErrorCode::InvalidArguments)
                })?;
            let mut todos = Vec::with_capacity(raw.len());
            let mut seen = std::collections::BTreeSet::new();
            let mut in_progress = 0usize;
            for (index, item) in raw.iter().enumerate() {
                let content = item
                    .get("content")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|content| !content.is_empty())
                    .ok_or_else(|| {
                        ToolError::new(format!("todos[{index}].content must be non-empty"))
                            .with_code(ErrorCode::InvalidArguments)
                    })?;
                if !seen.insert(content.to_string()) {
                    return Err(ToolError::new(format!("duplicate todo: {content}"))
                        .with_code(ErrorCode::InvalidArguments));
                }
                let status = match item.get("status").and_then(Value::as_str) {
                    Some("pending") => TodoStatus::Pending,
                    Some("in_progress") => {
                        in_progress += 1;
                        TodoStatus::InProgress
                    }
                    Some("completed") => TodoStatus::Completed,
                    _ => {
                        return Err(ToolError::new(format!(
                            "todos[{index}].status must be pending, in_progress, or completed"
                        ))
                        .with_code(ErrorCode::InvalidArguments));
                    }
                };
                todos.push(TodoItem {
                    content: content.to_string(),
                    status,
                });
            }
            if in_progress > 1 {
                return Err(ToolError::new("at most one todo may be in_progress")
                    .with_code(ErrorCode::InvalidArguments));
            }
            let counts = TodoCounts {
                pending: todos
                    .iter()
                    .filter(|todo| todo.status == TodoStatus::Pending)
                    .count(),
                in_progress: todos
                    .iter()
                    .filter(|todo| todo.status == TodoStatus::InProgress)
                    .count(),
                completed: todos
                    .iter()
                    .filter(|todo| todo.status == TodoStatus::Completed)
                    .count(),
            };
            let mut result = text_result(
                &context,
                format!(
                    "Updated todo list: {} pending, {} in progress, {} completed.",
                    counts.pending, counts.in_progress, counts.completed
                ),
                false,
            );
            result.meta = Some(json!({"todos": todos}));
            Ok(result)
        })
    }
}

pub struct ShellTool {
    sandbox: Arc<dyn SandboxProvider>,
}

impl ShellTool {
    #[must_use]
    pub fn new(sandbox: Arc<dyn SandboxProvider>) -> Self {
        Self { sandbox }
    }
}

impl Tool for ShellTool {
    fn spec(&self) -> ToolSpec {
        spec(
            "shell",
            shell_description(),
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "command": {"type": "string"},
                    "timeout_ms": {"type": "integer", "minimum": 1, "maximum": 600000},
                    "run_in_background": {"type": "boolean"},
                    "dangerously_disable_sandbox": {
                        "type": "boolean",
                        "description": "Set true ONLY when a command genuinely cannot run inside the OS sandbox. Always requires explicit user approval."
                    }
                },
                "required": ["command"]
            }),
            mutating(),
        )
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let command = required_str(&input, "command")?;
            let background = input
                .get("run_in_background")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let disable_sandbox = input
                .get("dangerously_disable_sandbox")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let effective_mode = if disable_sandbox {
                SandboxMode::DangerFullAccess
            } else {
                context.sandbox_mode
            };
            let timeout = Duration::from_millis(
                input
                    .get("timeout_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(120_000)
                    .clamp(1, 600_000),
            );
            let policy = SandboxPolicy::new(effective_mode, &context.workspace)
                .with_roots(context.additional_roots.clone())
                .with_session(context.session_id)
                .with_read(context.sandbox_read)
                .with_network(context.sandbox_network);
            let argv = if cfg!(windows) {
                let shell_exe = resolve_windows_shell();
                let wrapped = wrap_windows_command(command);
                let encoded = encode_powershell_command(&wrapped);
                let (flag, payload) = if encoded.len() <= 28_000 {
                    ("-EncodedCommand", encoded)
                } else {
                    ("-Command", wrapped)
                };
                vec![
                    shell_exe,
                    "-NoLogo".to_string(),
                    "-NoProfile".to_string(),
                    "-NonInteractive".to_string(),
                    "-ExecutionPolicy".to_string(),
                    "Bypass".to_string(),
                    flag.to_string(),
                    payload,
                ]
            } else {
                vec!["sh".to_string(), "-c".to_string(), command.to_string()]
            };
            let confined = match self.sandbox.confine(&argv, &policy) {
                Ok(confined) => confined,
                Err(error) => {
                    let mut message = error.to_string();
                    if cfg!(windows) && matches!(&error, SandboxError::Unavailable) {
                        message.push_str(
                            "; build aox-sandbox-win.exe outside the workspace (or point \
                             AOX_SANDBOX_WIN at an install outside it) and retry, or set \
                             agent.sandbox_mode = \"danger_full_access\" to run shell commands \
                             without sandboxing",
                        );
                    }
                    return Ok(tool_error(&context, ErrorCode::SandboxUnavailable, message));
                }
            };
            let env = shell_environment_with_mode(&context, effective_mode);
            if background {
                let Some(control) = context.job_control.clone() else {
                    return Ok(tool_error(
                        &context,
                        ErrorCode::JobUnavailable,
                        "no background job service is attached",
                    ));
                };
                let request = JobRequest {
                    kind: "shell".to_string(),
                    label: command.trim().to_string(),
                    argv: confined.argv.clone(),
                    cwd: context.cwd.clone(),
                    env,
                };
                return Ok(match control.start(request) {
                    Ok(view) => {
                        let mut result = text_result(
                            &context,
                            format!("started background job {}\n{}", view.id, view.status_line()),
                            false,
                        );
                        result.meta = Some(json!({
                            "job_id": view.id.to_string(),
                            "kind": view.kind,
                            "label": view.label,
                            "sandbox": self.sandbox.name(),
                            "sandbox_disabled": disable_sandbox,
                            "enforcement": format!("{:?}", confined.enforcement),
                            "unenforced": confined
                                .unenforced
                                .iter()
                                .map(|dimension| dimension.as_str())
                                .collect::<Vec<_>>(),
                            "session": context.session_id.map(|session| session.to_string()),
                        }));
                        result
                    }
                    Err(error) => tool_error(&context, error.code, error.message),
                });
            }
            if let Some(control) = context.job_control.clone() {
                let request = JobRequest {
                    kind: "shell".to_string(),
                    label: command.trim().to_string(),
                    argv: confined.argv.clone(),
                    cwd: context.cwd.clone(),
                    env: env.clone(),
                };
                let view = match control.start_foreground(request) {
                    Ok(view) => Some(view),
                    // Foreground commands share the background-job budget.
                    // Run directly instead of failing once that budget is full.
                    Err(error) if error.code == ErrorCode::JobLimitReached => None,
                    Err(error) => {
                        return Ok(tool_error(&context, error.code, error.message));
                    }
                };
                if let Some(view) = view {
                    let job_id = view.id;
                    let wait_control = control.clone();
                    let waited = tokio::select! {
                        result = tokio::task::spawn_blocking(move || wait_control.wait(job_id, timeout)) => {
                            match result {
                                Ok(Ok(view)) => view,
                                Ok(Err(error)) => {
                                    return Ok(tool_error(&context, error.code, error.message));
                                }
                                Err(error) => {
                                    return Ok(tool_error(
                                        &context,
                                        ErrorCode::JobUnavailable,
                                        format!("job wait failed: {error}"),
                                    ));
                                }
                            }
                        }
                        _ = context.cancel.cancelled() => {
                            let _ = control.kill(job_id, Some("cancelled"));
                            let settle_control = control.clone();
                            let _ = tokio::task::spawn_blocking(move || {
                                settle_control.wait(job_id, Duration::from_millis(500))
                            })
                            .await;
                            let partial = control
                                .read(job_id)
                                .ok()
                                .map(|read| format_job_output(&read).0)
                                .unwrap_or_default();
                            let message = if partial.is_empty() {
                                "command cancelled".to_string()
                            } else {
                                format!("command cancelled\n{partial}")
                            };
                            return Ok(shell_error(
                                &context,
                                &confined,
                                ErrorCode::Aborted,
                                message,
                            ));
                        }
                    };
                    if !waited.status.is_terminal() {
                        let _ = control.kill(job_id, Some("timeout"));
                        let settle_control = control.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            settle_control.wait(job_id, Duration::from_millis(500))
                        })
                        .await;
                        let partial = control
                            .read(job_id)
                            .ok()
                            .map(|read| format_job_output(&read).0)
                            .unwrap_or_default();
                        let header = format!("command timed out after {}ms", timeout.as_millis());
                        let message = if partial.is_empty() {
                            header
                        } else {
                            format!("{header}\n{partial}")
                        };
                        return Ok(shell_error(
                            &context,
                            &confined,
                            ErrorCode::Timeout,
                            message,
                        ));
                    }
                    let read = match control.read(job_id) {
                        Ok(read) => read,
                        Err(error) => {
                            return Ok(tool_error(&context, error.code, error.message));
                        }
                    };
                    let (mut text, stdout, stderr) = format_job_output(&read);
                    if waited.status == aox_types::JobStatus::Failed && waited.exit_code.is_none() {
                        if let Some(detail) = waited.detail.as_deref() {
                            let detail = detail.trim();
                            if !detail.is_empty() && !text.contains(detail) {
                                if !text.is_empty() {
                                    text.push('\n');
                                }
                                text.push_str(detail);
                            }
                        }
                    }
                    let outcome = confined.classify_output(waited.exit_code, &stdout, &stderr);
                    let mut result =
                        shell_result(&context, command, waited.exit_code, text, outcome);
                    result.meta = Some(json!({
                        "exit_code": waited.exit_code,
                        "sandbox": self.sandbox.name(),
                        "sandbox_disabled": disable_sandbox,
                        "enforcement": format!("{:?}", confined.enforcement),
                        "unenforced": confined
                            .unenforced
                            .iter()
                            .map(|dimension| dimension.as_str())
                            .collect::<Vec<_>>(),
                        "session": context.session_id.map(|session| session.to_string()),
                        "outcome": format!("{outcome:?}"),
                    }));
                    let _ = control.remove(job_id);
                    return Ok(result);
                }
            }
            let mut process = tokio::process::Command::new(&confined.argv[0]);
            process
                .args(&confined.argv[1..])
                .current_dir(&context.cwd)
                .kill_on_drop(true)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
            #[cfg(windows)]
            {
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                process.creation_flags(CREATE_NO_WINDOW);
            }
            apply_environment(&mut process, &env);
            let mut child = process
                .spawn()
                .map_err(|error| ToolError::new(format!("shell failed: {error}")))?;
            let stdout_pipe = child.stdout.take();
            let stderr_pipe = child.stderr.take();
            let stdout_buf = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
            let stderr_buf = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
            let stdout_task = stdout_pipe.map(|pipe| {
                let buf = stdout_buf.clone();
                tokio::spawn(async move { drain_pipe_bounded(pipe, buf).await })
            });
            let stderr_task = stderr_pipe.map(|pipe| {
                let buf = stderr_buf.clone();
                tokio::spawn(async move { drain_pipe_bounded(pipe, buf).await })
            });
            let status = tokio::select! {
                result = child.wait() => {
                    result.map_err(|error| ToolError::new(format!("shell failed: {error}")))?
                }
                _ = tokio::time::sleep(timeout) => {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    if let Some(task) = stdout_task {
                        let _ = tokio::time::timeout(Duration::from_millis(200), task).await;
                    }
                    if let Some(task) = stderr_task {
                        let _ = tokio::time::timeout(Duration::from_millis(200), task).await;
                    }
                    let partial = format_raw_streams(&stdout_buf, &stderr_buf);
                    let header = format!("command timed out after {}ms", timeout.as_millis());
                    let message = if partial.is_empty() {
                        header
                    } else {
                        format!("{header}\n{partial}")
                    };
                    return Ok(shell_error(
                        &context,
                        &confined,
                        ErrorCode::Timeout,
                        message,
                    ));
                }
                _ = context.cancel.cancelled() => {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    if let Some(task) = stdout_task {
                        let _ = tokio::time::timeout(Duration::from_millis(200), task).await;
                    }
                    if let Some(task) = stderr_task {
                        let _ = tokio::time::timeout(Duration::from_millis(200), task).await;
                    }
                    let partial = format_raw_streams(&stdout_buf, &stderr_buf);
                    let message = if partial.is_empty() {
                        "command cancelled".to_string()
                    } else {
                        format!("command cancelled\n{partial}")
                    };
                    return Ok(shell_error(&context, &confined, ErrorCode::Aborted, message));
                }
            };
            if let Some(task) = stdout_task {
                let _ = task.await;
            }
            if let Some(task) = stderr_task {
                let _ = task.await;
            }
            let stdout_bytes = stdout_buf
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            let stderr_bytes = stderr_buf
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            let stdout = String::from_utf8_lossy(&stdout_bytes).into_owned();
            let stderr = String::from_utf8_lossy(&stderr_bytes);
            let mut text = stdout.clone();
            if !stderr.is_empty() {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str("[stderr]\n");
                text.push_str(&stderr);
            }
            let outcome = confined.classify_output(status.code(), &stdout, &stderr);
            let mut result = shell_result(&context, command, status.code(), text, outcome);
            result.meta = Some(json!({
                "exit_code": status.code(),
                "sandbox": self.sandbox.name(),
                "sandbox_disabled": disable_sandbox,
                "enforcement": format!("{:?}", confined.enforcement),
                "unenforced": confined
                    .unenforced
                    .iter()
                    .map(|dimension| dimension.as_str())
                    .collect::<Vec<_>>(),
                "session": context.session_id.map(|session| session.to_string()),
                "outcome": format!("{outcome:?}"),
            }));
            Ok(result)
        })
    }
}

fn shell_description() -> &'static str {
    if cfg!(windows) {
        let exe = resolve_windows_shell();
        if exe.to_ascii_lowercase().ends_with("pwsh.exe") {
            "Run a PowerShell 7+ (pwsh) command with an optional timeout. Prefer dedicated file/search tools (read_file, write_file, edit_file, delete_file, glob, grep, list_dir) over shell commands. Commands must be non-interactive. Set run_in_background=true for long-running processes instead of polling. Use `-Encoding utf8` with Set-Content/Out-File, and `@'...'@` here-strings for multiline arguments such as `git commit -m`. Note: redirected native stderr (`2>&1`) can emit PowerShell ErrorRecord objects; check exit status or capture stderr separately when needed. Under restricted sandbox tokens on Windows, WMI/CIM process queries (e.g. `Get-CimInstance Win32_Process`) may be denied."
        } else {
            "Run a Windows PowerShell 5.1 command with an optional timeout. Prefer dedicated file/search tools (read_file, write_file, edit_file, delete_file, glob, grep, list_dir) over shell commands. Commands must be non-interactive. Set run_in_background=true for long-running processes. IMPORTANT for Windows PowerShell 5.1: `&&` and `||` are NOT valid syntax (use `; if ($?) { ... }` or `$LASTEXITCODE` checks instead); use `-Encoding utf8` with Set-Content/Out-File; use `@'...'@` here-strings for multiline arguments such as `git commit -m`; and avoid `2>&1` on native executables like `cargo` or `git` unless necessary because PS 5.1 wraps native stderr lines into NativeCommandError records. Under restricted sandbox tokens on Windows, WMI/CIM process queries (e.g. `Get-CimInstance Win32_Process`) may be denied."
        }
    } else {
        "Run a shell command (`sh -c`) with an optional timeout. Prefer dedicated file/search tools (read_file, write_file, edit_file, delete_file, glob, grep, list_dir) over shell commands. Commands must be non-interactive. Set run_in_background=true for long-running processes."
    }
}

async fn drain_pipe_bounded<R: tokio::io::AsyncRead + Unpin>(
    mut pipe: R,
    buf: Arc<std::sync::Mutex<Vec<u8>>>,
) {
    use tokio::io::AsyncReadExt as _;
    let mut chunk = [0u8; 8192];
    loop {
        match pipe.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let mut guard = buf.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                if guard.len() < MAX_FOREGROUND_SPILL_READ_BYTES {
                    let take = (MAX_FOREGROUND_SPILL_READ_BYTES - guard.len()).min(n);
                    guard.extend_from_slice(&chunk[..take]);
                }
            }
        }
    }
}

fn format_raw_streams(
    stdout_buf: &Arc<std::sync::Mutex<Vec<u8>>>,
    stderr_buf: &Arc<std::sync::Mutex<Vec<u8>>>,
) -> String {
    let stdout = stdout_buf
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let stderr = stderr_buf
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut text = String::from_utf8_lossy(&stdout).to_string();
    let stderr_str = String::from_utf8_lossy(&stderr);
    if !stderr_str.is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str("[stderr]\n");
        text.push_str(&stderr_str);
    }
    text
}

fn read_spill_bounded(path: &str, max_bytes: usize) -> Option<String> {
    use std::io::Read as _;
    let mut file = fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    let len = meta.len();
    if len == 0 {
        return Some(String::new());
    }
    let mut buf = Vec::with_capacity((len as usize).min(max_bytes));
    let mut limited = (&mut file).take(max_bytes as u64);
    limited.read_to_end(&mut buf).ok()?;
    let mut text = String::from_utf8_lossy(&buf).into_owned();
    if len > max_bytes as u64 {
        text.push_str(&format!(
            "\n... [{} bytes omitted from foreground job buffer]",
            len - max_bytes as u64
        ));
    }
    Some(text)
}

fn format_job_output(read: &aox_types::JobRead) -> (String, String, String) {
    let mut stdout = read
        .chunks
        .iter()
        .filter(|chunk| chunk.channel == aox_types::JobChannel::Stdout)
        .map(|chunk| chunk.text.as_str())
        .collect::<String>();
    let mut stderr = read
        .chunks
        .iter()
        .filter(|chunk| chunk.channel == aox_types::JobChannel::Stderr)
        .map(|chunk| chunk.text.as_str())
        .collect::<String>();
    if read.lossy {
        if let Some(path) = read.job.output.spill_paths.first() {
            if let Some(full_out) = read_spill_bounded(path, MAX_FOREGROUND_SPILL_READ_BYTES) {
                stdout = full_out;
            }
        }
        if let Some(path) = read.job.output.spill_paths.get(1) {
            if let Some(full_err) = read_spill_bounded(path, MAX_FOREGROUND_SPILL_READ_BYTES) {
                stderr = full_err;
            }
        }
    }
    let mut text = stdout.clone();
    if !stderr.is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str("[stderr]\n");
        text.push_str(&stderr);
    }
    (text, stdout, stderr)
}

fn shell_result(
    context: &ToolContext,
    command: &str,
    code: Option<i32>,
    mut text: String,
    outcome: SandboxOutcome,
) -> ToolResult {
    let base = command_base(command);
    let semantic_success = if cfg!(windows) {
        match base.as_str() {
            "grep" | "rg" | "findstr" => code == Some(0) || code == Some(1),
            "robocopy" => code.is_some_and(|c| (0..=7).contains(&c)),
            _ => code == Some(0),
        }
    } else {
        match base.as_str() {
            "grep" | "rg" | "find" | "diff" | "test" | "[" => code == Some(0) || code == Some(1),
            _ => code == Some(0),
        }
    };
    let denied = matches!(
        outcome,
        SandboxOutcome::Denied | SandboxOutcome::RunnerFailure
    );
    let is_error = denied || !semantic_success;
    if matches!(outcome, SandboxOutcome::Denied) {
        let lower_cmd = command.to_ascii_lowercase();
        let lower_text = text.to_ascii_lowercase();
        let is_protected_control = mentions_protected_control_dir(&lower_cmd)
            || mentions_protected_control_dir(&lower_text);
        let is_cim_denial =
            lower_text.contains("0x80041003") || lower_text.contains("wbem_e_access_denied");
        let is_build_eperm = lower_text.contains("eperm")
            || lower_text.contains("operation not permitted")
            || lower_text.contains("failed to load config");
        let mut prefix = if is_protected_control {
            format!(
                "[sandbox denied]\n[sandbox policy: protected control path (.aox, .git/config, .git/hooks) is read-only under {} mode; use dedicated tools such as memory_write or memory_delete instead]\n",
                context.sandbox_mode.as_str()
            )
        } else if is_cim_denial {
            "[sandbox denied]\n[sandbox policy: WMI/CIM system query is unavailable under the restricted sandbox token]\n".to_string()
        } else {
            format!(
                "[sandbox denied]\n[sandbox: file access denied under {} mode]\n",
                context.sandbox_mode.as_str()
            )
        };
        if !is_protected_control && !is_cim_denial && is_build_eperm {
            prefix.push_str(
                "[sandbox hint: build/bundler failed with EPERM (sandbox write permission failure on a temp or output file, not a config syntax error); check workspace integrity labels or retry with dangerously_disable_sandbox=true if trusted]\n",
            );
        } else if cfg!(windows)
            && !is_protected_control
            && !is_cim_denial
            && (text.contains("CommandNotFoundException")
                || lower_text.contains("access is denied")
                || lower_text.contains("access to the path")
                || text.contains("拒绝访问")
                || text.contains("访问被拒绝"))
        {
            prefix.push_str(
                "[sandbox hint: Windows Low-integrity restricted tokens cannot read or modify directories carrying foreign AppContainer (S-1-15-2-*) ACEs or Medium+ labels; check directory ACLs or retry with dangerously_disable_sandbox=true if trusted]\n",
            );
        }
        text = format!("{prefix}{text}");
    } else if matches!(outcome, SandboxOutcome::RunnerFailure) {
        text = format!("[sandbox runner failure]\n{text}");
    }
    if is_error
        && cfg!(windows)
        && (text.contains("is not a valid statement separator")
            || text.contains("不是此版本中的有效语句分隔符"))
    {
        text = format!(
            "[shell hint: Windows PowerShell 5.1 does not support '&&' or '||'; chain commands with ';' and check '$?' or '$LASTEXITCODE' (e.g. 'cmd1; if ($?) {{ cmd2 }}')]\n{text}"
        );
    }
    if is_error {
        if let Some(code) = code {
            if !text.contains(&format!("Exit code {code}")) {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&format!("Exit code {code}"));
            }
        }
    } else if code == Some(1) && matches!(base.as_str(), "grep" | "rg" | "findstr") {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str("No matches found");
    } else if !cfg!(windows) && code == Some(1) && base == "diff" {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str("Files differ");
    }
    let mut result = text_result(context, text, is_error);
    match outcome {
        SandboxOutcome::Denied => {
            result.error = Some(aox_types::ToolErrorInfo::new(
                ErrorCode::SandboxDenied,
                "the sandbox denied the operation",
            ));
        }
        SandboxOutcome::RunnerFailure => {
            result.error = Some(aox_types::ToolErrorInfo::new(
                ErrorCode::SandboxRunnerFailure,
                "the sandbox runner failed to establish confinement",
            ));
        }
        SandboxOutcome::Allowed | SandboxOutcome::Unknown => {}
    }
    result
}

fn candidate_pwsh_paths(
    program_files: Option<&str>,
    path_var: Option<&str>,
    system_root: Option<&str>,
) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    let pf = program_files
        .filter(|value| !value.is_empty())
        .unwrap_or(r"C:\Program Files");
    candidates.push(
        PathBuf::from(pf)
            .join("PowerShell")
            .join("7")
            .join("pwsh.exe"),
    );
    if let Some(paths) = path_var {
        for entry in paths.split(';') {
            let trimmed = entry.trim().trim_matches('"');
            if !trimmed.is_empty() {
                candidates.push(PathBuf::from(trimmed).join("pwsh.exe"));
            }
        }
    }
    let sr = system_root
        .filter(|value| !value.is_empty())
        .unwrap_or(r"C:\Windows");
    candidates.push(
        PathBuf::from(sr)
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe"),
    );
    candidates
}

fn resolve_windows_shell() -> String {
    let program_files = std::env::var("ProgramFiles").ok();
    let path_var = std::env::var("PATH").ok();
    let system_root = std::env::var("SystemRoot").ok();
    for candidate in candidate_pwsh_paths(
        program_files.as_deref(),
        path_var.as_deref(),
        system_root.as_deref(),
    ) {
        if fs::symlink_metadata(&candidate)
            .is_ok_and(|meta| meta.is_file() || meta.file_type().is_symlink())
        {
            return candidate.to_string_lossy().into_owned();
        }
    }
    "powershell.exe".to_string()
}

fn mentions_protected_control_dir(text: &str) -> bool {
    for needle in [
        ".aox",
        ".git/config",
        ".git\\config",
        ".git/hooks",
        ".git\\hooks",
    ] {
        for (idx, _) in text.match_indices(needle) {
            let before_ok = idx == 0
                || matches!(
                    text.as_bytes()[idx - 1],
                    b'/' | b'\\' | b' ' | b'\t' | b'"' | b'\'' | b';'
                );
            let after_idx = idx + needle.len();
            let after_ok = after_idx == text.len()
                || matches!(
                    text.as_bytes()[after_idx],
                    b'/' | b'\\' | b' ' | b'\t' | b'"' | b'\'' | b';' | b'\r' | b'\n'
                );
            if before_ok && after_ok {
                return true;
            }
        }
    }
    false
}

fn encode_powershell_command(script: &str) -> String {
    let utf16_bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    base64::engine::general_purpose::STANDARD.encode(&utf16_bytes)
}

fn wrap_windows_command(command: &str) -> String {
    format!(
        "$ProgressPreference = 'SilentlyContinue'\n\
         if ($PSVersionTable.PSVersion.Major -lt 6) {{\n\
             $PSDefaultParameterValues['Invoke-WebRequest:UseBasicParsing'] = $true\n\
             [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12\n\
         }}\n\
         [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)\n\
         $OutputEncoding = [Console]::OutputEncoding\n\
         $global:LASTEXITCODE = $null\n\
         $Error.Clear()\n\
         $global:__aox_ok = $true\n\
         & {{\n\
         {command}\n\
         $global:__aox_ok = $?\n\
         }} | Out-Default\n\
         if ($null -ne $LASTEXITCODE -and $LASTEXITCODE -ne 0) {{\n\
             exit $LASTEXITCODE\n\
         }} elseif (-not $global:__aox_ok) {{\n\
             if ($LASTEXITCODE -eq 0 -and $Error.Count -gt 0 -and @($Error | Where-Object {{ $_.FullyQualifiedErrorId -notlike 'NativeCommandError*' }}).Count -eq 0) {{\n\
                 exit 0\n\
             }} else {{\n\
                 exit 1\n\
             }}\n\
         }} else {{\n\
             exit 0\n\
         }}"
    )
}

fn command_base(command: &str) -> String {
    let last_segment = split_command_segments(command)
        .into_iter()
        .rfind(|segment| !segment.trim().is_empty())
        .unwrap_or(command);
    let mut tokens = last_segment.split_whitespace();
    let mut token = tokens.next().unwrap_or_default();
    while matches!(token, "&" | ".")
        || (token.contains('=')
            && !token.starts_with('=')
            && !token.starts_with('"')
            && !token.starts_with('\''))
    {
        let Some(next) = tokens.next() else {
            break;
        };
        token = next;
    }
    let trimmed = token.trim_matches(|ch| matches!(ch, '"' | '\'' | '\\'));
    let file_name = trimmed
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(trimmed)
        .to_ascii_lowercase();
    for suffix in [".exe", ".cmd", ".bat", ".ps1"] {
        if let Some(stem) = file_name.strip_suffix(suffix) {
            return stem.to_string();
        }
    }
    file_name
}

fn split_command_segments(command: &str) -> Vec<&str> {
    let bytes = command.as_bytes();
    let mut segments = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'\'' | b'"' => {
                quote = Some(b);
                i += 1;
            }
            b';' | b'\n' | b'\r' => {
                segments.push(&command[start..i]);
                i += 1;
                start = i;
            }
            b'|' => {
                segments.push(&command[start..i]);
                if bytes.get(i + 1) == Some(&b'|') {
                    i += 2;
                } else {
                    i += 1;
                }
                start = i;
            }
            b'&' if bytes.get(i + 1) == Some(&b'&') => {
                segments.push(&command[start..i]);
                i += 2;
                start = i;
            }
            _ => i += 1,
        }
    }
    if start <= command.len() {
        segments.push(&command[start..]);
    }
    segments
}

fn shell_error(
    context: &ToolContext,
    confined: &ConfinedArgv,
    code: ErrorCode,
    message: impl Into<String>,
) -> ToolResult {
    let mut result = tool_error(context, code, message);
    result.meta = Some(json!({
        "sandbox": "configured",
        "enforcement": format!("{:?}", confined.enforcement),
    }));
    result
}

fn is_safe_env(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    if upper.is_empty() || upper.starts_with("AOX_") {
        return false;
    }
    if matches!(
        upper.as_str(),
        "DATABASE_URL"
            | "REDIS_URL"
            | "MONGO_URI"
            | "MONGODB_URI"
            | "AMQP_URL"
            | "DOCKER_AUTH_CONFIG"
            | "SSH_AUTH_SOCK"
            | "SSH_AGENT_PID"
            | "GPG_AGENT_INFO"
            | "GOOGLE_APPLICATION_CREDENTIALS"
    ) {
        return false;
    }
    if upper.starts_with("AWS_") || upper.starts_with("GCP_") || upper.starts_with("AZURE_CLIENT_")
    {
        return false;
    }
    if matches!(upper.as_str(), "KEYMAP" | "KEYBOARD" | "SESSIONNAME") {
        return true;
    }
    for token in [
        "KEY",
        "SECRET",
        "TOKEN",
        "PASSWORD",
        "PASSWD",
        "PASSPHRASE",
        "CREDENTIAL",
        "PRIVATE",
    ] {
        if upper.contains(token) {
            return false;
        }
    }
    for marker in ["_PAT", "_JWT", "_COOKIE", "_AUTH"] {
        if upper.ends_with(marker) || upper.contains(&format!("{marker}_")) {
            return false;
        }
    }
    true
}

fn temp_overlaps_roots(value: &std::ffi::OsStr, workspace: &Path, roots: &[PathBuf]) -> bool {
    let raw = PathBuf::from(value);
    if raw.as_os_str().is_empty() {
        return false;
    }
    let resolved = if raw.is_absolute() {
        raw
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(raw)
    } else {
        raw
    };
    let canonical_temp = resolved.canonicalize().unwrap_or(resolved);
    std::iter::once(workspace)
        .chain(roots.iter().map(PathBuf::as_path))
        .any(|root| {
            let canonical_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
            canonical_temp.starts_with(&canonical_root)
                || canonical_root.starts_with(&canonical_temp)
        })
}

#[cfg_attr(not(test), allow(dead_code))]
fn shell_environment_for(context: &ToolContext) -> Vec<(OsString, OsString)> {
    shell_environment_with_mode(context, context.sandbox_mode)
}

fn shell_environment_with_mode(
    context: &ToolContext,
    sandbox_mode: SandboxMode,
) -> Vec<(OsString, OsString)> {
    let filter_temp = sandbox_mode != SandboxMode::DangerFullAccess;
    let mut environment: Vec<(OsString, OsString)> = std::env::vars_os()
        .filter(|(key, value)| {
            let name = key.to_string_lossy();
            if !is_safe_env(&name) {
                return false;
            }
            if cfg!(windows) && name.eq_ignore_ascii_case("TERM") && value == "dumb" {
                return false;
            }
            if filter_temp
                && (name.eq_ignore_ascii_case("TEMP")
                    || name.eq_ignore_ascii_case("TMP")
                    || name.eq_ignore_ascii_case("TMPDIR"))
                && temp_overlaps_roots(value, &context.workspace, &context.additional_roots)
            {
                return false;
            }
            true
        })
        .collect();
    for (key, value) in [
        ("NO_COLOR", "1"),
        ("PAGER", "cat"),
        ("GIT_PAGER", "cat"),
        ("GIT_EDITOR", "true"),
    ] {
        environment.push((OsString::from(key), OsString::from(value)));
    }
    #[cfg(not(windows))]
    {
        environment.push((OsString::from("TERM"), OsString::from("dumb")));
    }
    environment
}

fn apply_environment(process: &mut tokio::process::Command, environment: &[(OsString, OsString)]) {
    process.env_clear();
    for (key, value) in environment {
        process.env(key, value);
    }
}

fn has_glob_meta(segment: &str) -> bool {
    segment
        .chars()
        .any(|ch| matches!(ch, '*' | '?' | '[' | '{'))
}

fn is_windows_drive_abs(pattern: &str) -> bool {
    let bytes = pattern.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\')
}

fn split_glob_pattern(
    pattern: &str,
    explicit_path: Option<&str>,
    context: &ToolContext,
) -> Result<(PathBuf, String, bool), ToolError> {
    let trimmed = pattern.trim();
    if trimmed.is_empty() {
        return Err(
            ToolError::new("pattern must not be empty").with_code(ErrorCode::InvalidArguments)
        );
    }
    if trimmed.split(['/', '\\']).any(|segment| segment == "..") {
        return Err(ToolError::new("glob pattern must not contain ..")
            .with_code(ErrorCode::InvalidArguments));
    }

    let is_abs = Path::new(trimmed).is_absolute()
        || trimmed.starts_with('/')
        || trimmed.starts_with("\\\\")
        || is_windows_drive_abs(trimmed);
    if !is_abs {
        let root = resolve(context, explicit_path.unwrap_or("."));
        let normalized = trimmed.replace('\\', "/");
        return Ok((root, normalized, false));
    }

    let mut base = PathBuf::new();
    let mut rel_parts: Vec<String> = Vec::new();
    let mut in_glob = false;
    for component in Path::new(trimmed).components() {
        match component {
            Component::Prefix(prefix) => base.push(prefix.as_os_str()),
            Component::RootDir => base.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(ToolError::new("glob pattern must not contain ..")
                    .with_code(ErrorCode::InvalidArguments));
            }
            Component::Normal(part) => {
                let text = part.to_string_lossy();
                if !in_glob && !has_glob_meta(&text) {
                    base.push(part);
                } else {
                    in_glob = true;
                    rel_parts.push(text.into_owned());
                }
            }
        }
    }

    if rel_parts.is_empty() {
        if let Some(last) = base
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
        {
            base.pop();
            rel_parts.push(last);
        } else {
            return Err(ToolError::new("glob pattern has no match segment")
                .with_code(ErrorCode::InvalidArguments));
        }
    }
    if base.as_os_str().is_empty() {
        base = resolve(context, explicit_path.unwrap_or("."));
    }
    Ok((base, rel_parts.join("/"), true))
}

fn is_vcs_path(path: &Path) -> bool {
    path.components().any(|component| {
        let Component::Normal(part) = component else {
            return false;
        };
        matches!(
            part.to_string_lossy().to_ascii_lowercase().as_str(),
            ".git" | ".svn" | ".hg" | ".bzr" | ".jj" | ".sl"
        )
    })
}

fn modified(path: &Path) -> u128 {
    fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |duration| duration.as_millis())
}

fn display_path(context: &ToolContext, path: &Path) -> String {
    path.strip_prefix(&context.cwd)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn truncate_line(line: &str) -> String {
    let mut text = line.chars().take(400).collect::<String>();
    if line.chars().count() > 400 {
        text.push('…');
    }
    text
}

pub fn register_read_only_builtins(registry: &mut ToolRegistry) {
    register_read_only_builtins_with_options(registry, Some(WebConfig::default()), true);
}

pub fn register_read_only_builtins_with_options(
    registry: &mut ToolRegistry,
    web: Option<WebConfig>,
    has_question_gate: bool,
) {
    registry.register(Arc::new(ReadFileTool));
    registry.register(Arc::new(NotebookReadTool));
    registry.register(Arc::new(PdfReadTool));
    registry.register(Arc::new(ListDirTool));
    registry.register(Arc::new(GlobTool));
    registry.register(Arc::new(GrepTool));
    registry.register(Arc::new(TodoWriteTool));
    registry.register(Arc::new(PresentTool));
    if let Some(config) = web {
        registry.register(Arc::new(WebFetchTool::new(config.clone())));
        registry.register(Arc::new(WebSearchTool::new(config)));
    }
    if has_question_gate {
        registry.register(Arc::new(AskUserTool));
        registry.register(Arc::new(ExitPlanModeTool));
    }
}

/// Asks the user one to four structured questions and returns the answer batch
/// as JSON. Without a host answerer the call fails closed instead of inventing
/// an answer.
pub struct AskUserTool;

impl Tool for AskUserTool {
    fn is_interactive(&self) -> bool {
        true
    }

    fn is_active(&self, context: &ToolScopeContext) -> bool {
        context.question_available
    }

    fn spec(&self) -> ToolSpec {
        spec(
            "ask_user",
            "Ask the user one to four structured questions and wait for the answers.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "questions": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 4,
                        "items": {
                            "type": "object",
                            "additionalProperties": false,
                            "properties": {
                                "id": {"type": "string"},
                                "header": {"type": "string", "maxLength": 12},
                                "question": {"type": "string"},
                                "multiSelect": {"type": "boolean"},
                                "options": {
                                    "type": "array",
                                    "minItems": 2,
                                    "maxItems": 4,
                                    "items": {
                                        "type": "object",
                                        "additionalProperties": false,
                                        "properties": {
                                            "label": {"type": "string"},
                                            "description": {"type": "string"}
                                        },
                                        "required": ["label", "description"]
                                    }
                                }
                            },
                            "required": ["id", "header", "question", "options"]
                        }
                    }
                },
                "required": ["questions"]
            }),
            ToolCapabilities {
                read_only: true,
                concurrency_safe: false,
                destructive: false,
                open_world: false,
            },
        )
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let questions = aox_types::parse_user_questions(&input)
                .map_err(|error| ToolError::new(error).with_code(ErrorCode::InvalidArguments))?;
            let Some(gate) = &context.question_gate else {
                return Ok(tool_error(
                    &context,
                    ErrorCode::QuestionUnavailable,
                    "no answerer is available for user questions",
                ));
            };
            let request = UserQuestionRequest {
                call_id: context.call_id.clone(),
                intent: QuestionIntent::Plain,
                detail: None,
                questions,
            };
            match gate.ask(&request, &context.cancel).await {
                QuestionOutcome::Answered(batch) => match batch.validate(&request.questions) {
                    Ok(()) => {
                        let json =
                            serde_json::to_string(&batch).unwrap_or_else(|_| "{}".to_string());
                        Ok(text_result(
                            &context,
                            format!("User answered the questions: {json}"),
                            false,
                        ))
                    }
                    Err(error) => Ok(tool_error(
                        &context,
                        ErrorCode::InvalidInput,
                        format!("invalid answer to user question: {error}"),
                    )),
                },
                QuestionOutcome::Cancelled => Ok(tool_error(
                    &context,
                    ErrorCode::Aborted,
                    "the user cancelled the question",
                )),
                QuestionOutcome::Unavailable => Ok(tool_error(
                    &context,
                    ErrorCode::QuestionUnavailable,
                    "no answerer is available for user questions",
                )),
            }
        })
    }
}

pub struct ExitPlanModeTool;

impl Tool for ExitPlanModeTool {
    fn is_interactive(&self) -> bool {
        true
    }

    fn spec(&self) -> ToolSpec {
        spec(
            EXIT_PLAN_MODE_TOOL,
            "Submit the complete implementation plan for approval. Available only in plan mode. The plan must be Markdown beginning with a level-1 heading ('# '). The user approves it and leaves plan mode, or asks you to keep planning; address the feedback and call this tool again.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "plan": {
                        "type": "string",
                        "description": "The complete plan as Markdown, beginning with '# '."
                    }
                },
                "required": ["plan"]
            }),
            ToolCapabilities {
                read_only: true,
                concurrency_safe: false,
                destructive: false,
                open_world: false,
            },
        )
    }

    fn is_active(&self, context: &ToolScopeContext) -> bool {
        context.permission_mode == PermissionMode::Plan && context.question_available
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            if context.permission_mode != PermissionMode::Plan {
                return Ok(tool_error(
                    &context,
                    ErrorCode::ToolDenied,
                    "exit_plan_mode is available only in plan mode",
                ));
            }
            let plan = aox_types::parse_plan_argument(&input)
                .map_err(|error| ToolError::new(error).with_code(ErrorCode::InvalidArguments))?;
            let Some(gate) = &context.question_gate else {
                return Ok(tool_error(
                    &context,
                    ErrorCode::QuestionUnavailable,
                    "no answerer is available for plan review",
                ));
            };
            let request = UserQuestionRequest {
                call_id: context.call_id.clone(),
                intent: QuestionIntent::PlanReview,
                detail: Some(plan),
                questions: vec![plan_review_question()],
            };
            match gate.ask(&request, &context.cancel).await {
                QuestionOutcome::Answered(batch) => match batch.validate(&request.questions) {
                    Ok(()) => {
                        let answer = batch
                            .answers
                            .iter()
                            .find(|answer| answer.id == PLAN_REVIEW_QUESTION_ID);
                        let approved = answer.is_some_and(|answer| {
                            answer.custom.as_deref().is_none_or(str::is_empty)
                                && answer
                                    .selected
                                    .iter()
                                    .any(|label| label == PLAN_APPROVE_LABEL)
                        });
                        let feedback = answer
                            .and_then(|answer| answer.custom.as_deref())
                            .map(str::trim)
                            .filter(|feedback| !feedback.is_empty());
                        let text = if approved {
                            "The user approved the plan. Plan mode is off; start implementing the plan now."
                                .to_string()
                        } else if let Some(feedback) = feedback {
                            format!(
                                "The user did not approve the plan. Feedback: {feedback}. Keep planning and revise; call exit_plan_mode again when the plan is ready."
                            )
                        } else {
                            "The user did not approve the plan. Keep planning and revise; call exit_plan_mode again when the plan is ready."
                                .to_string()
                        };
                        let mut result = text_result(&context, text, false);
                        result.meta = Some(json!({"plan_approved": approved}));
                        Ok(result)
                    }
                    Err(error) => Ok(tool_error(
                        &context,
                        ErrorCode::InvalidInput,
                        format!("invalid plan review answer: {error}"),
                    )),
                },
                QuestionOutcome::Cancelled => {
                    let mut result = text_result(
                        &context,
                        "The user cancelled the plan review. Plan mode is still on.",
                        false,
                    );
                    result.meta = Some(json!({
                        "plan_approved": false,
                        "plan_review_cancelled": true,
                    }));
                    Ok(result)
                }
                QuestionOutcome::Unavailable => Ok(tool_error(
                    &context,
                    ErrorCode::QuestionUnavailable,
                    "no answerer is available for plan review",
                )),
            }
        })
    }
}

pub fn register_builtins(registry: &mut ToolRegistry, sandbox: Arc<dyn SandboxProvider>) {
    registry.register(Arc::new(ReadFileTool));
    registry.register(Arc::new(NotebookReadTool));
    registry.register(Arc::new(PdfReadTool));
    registry.register(Arc::new(NotebookEditTool));
    registry.register(Arc::new(WriteFileTool));
    registry.register(Arc::new(EditFileTool));
    registry.register(Arc::new(DeleteFileTool));
    registry.register(Arc::new(ListDirTool));
    registry.register(Arc::new(GlobTool));
    registry.register(Arc::new(GrepTool));
    registry.register(Arc::new(TodoWriteTool));
    registry.register(Arc::new(PresentTool));
    registry.register(Arc::new(AskUserTool));
    registry.register(Arc::new(ExitPlanModeTool));
    registry.register(Arc::new(GetGoalTool));
    registry.register(Arc::new(CreateGoalTool));
    registry.register(Arc::new(UpdateGoalTool));
    registry.register(Arc::new(JobOutputTool));
    registry.register(Arc::new(JobListTool));
    registry.register(Arc::new(JobKillTool));
    registry.register(Arc::new(ScheduleCreateTool));
    registry.register(Arc::new(ScheduleListTool));
    registry.register(Arc::new(ScheduleEditTool));
    registry.register(Arc::new(ShellTool::new(sandbox)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_denied_command_is_marked_and_is_an_error() {
        let context = ToolContext::new(aox_types::ToolCallId::new("call").unwrap(), ".");
        let result = shell_result(
            &context,
            "cat denied",
            Some(1),
            "Access is denied".to_string(),
            SandboxOutcome::Denied,
        );
        assert!(result.is_error);
        assert!(result.text_content().starts_with("[sandbox denied]"));
        assert_eq!(
            result.error.as_ref().map(|e| e.code.as_str()),
            Some("SANDBOX_DENIED")
        );

        let protected = shell_result(
            &context,
            r"New-Item -ItemType Directory E:\work\.aox\host-test",
            Some(1),
            r"New-Item : 对路径“E:\work\.aox\host-test”的访问被拒绝。".to_string(),
            SandboxOutcome::Denied,
        );
        assert!(
            protected.text_content().contains(
                "[sandbox policy: protected control path (.aox, .git/config, .git/hooks)"
            ),
            "{}",
            protected.text_content()
        );
        assert!(!protected.text_content().contains("AppContainer"));
        assert!(mentions_protected_control_dir(r".git\config"));
        assert!(mentions_protected_control_dir(r".git\hooks\pre-commit"));
        assert!(!mentions_protected_control_dir(r"git add .git/index"));

        let eperm = shell_result(
            &context,
            "npm run build",
            Some(1),
            "failed to load config from docs/.vitepress/config.mts\nError: EPERM: operation not permitted, open 'docs/.vitepress/config.mts.timestamp-1.mjs'".to_string(),
            SandboxOutcome::Denied,
        );
        assert!(
            eperm.text_content().contains("not a config syntax error"),
            "{}",
            eperm.text_content()
        );

        let cim = shell_result(
            &context,
            "Get-CimInstance Win32_Process",
            Some(1),
            "Get-CimInstance : 拒绝访问 (HRESULT 0x80041003)".to_string(),
            SandboxOutcome::Denied,
        );
        assert!(
            cim.text_content()
                .contains("[sandbox policy: WMI/CIM system query is unavailable"),
            "{}",
            cim.text_content()
        );
    }

    #[test]
    fn a_runner_failure_is_marked_and_is_an_error() {
        let context = ToolContext::new(aox_types::ToolCallId::new("call").unwrap(), ".");
        let result = shell_result(
            &context,
            "cat denied",
            Some(127),
            "runner failed".to_string(),
            SandboxOutcome::RunnerFailure,
        );
        assert!(result.is_error);
        assert!(result
            .text_content()
            .starts_with("[sandbox runner failure]"));
        assert_eq!(
            result.error.as_ref().map(|e| e.code.as_str()),
            Some("SANDBOX_RUNNER_FAILURE")
        );
    }

    #[test]
    fn environment_allowlist_excludes_common_secrets() {
        assert!(is_safe_env("PATH"));
        assert!(is_safe_env("SystemRoot"));
        assert!(is_safe_env("TEMP"));
        for allowed in [
            "ALLUSERSPROFILE",
            "PUBLIC",
            "COMPUTERNAME",
            "CommonProgramFiles(x86)",
            "ProgramW6432",
            "HTTPS_PROXY",
            "NO_PROXY",
            "SSL_CERT_FILE",
            "VIRTUAL_ENV",
            "CONDA_DEFAULT_ENV",
            "JAVA_HOME",
            "GOPATH",
            "DOTNET_ROOT",
            "LANG",
            "LC_ALL",
            "INCLUDE",
            "LIB",
            "VCToolsInstallDir",
        ] {
            assert!(is_safe_env(allowed), "{allowed} should pass");
        }
        for name in [
            "GITHUB_PAT",
            "AWS_SECRET_ACCESS_KEY",
            "DATABASE_URL",
            "DOCKER_AUTH_CONFIG",
            "SSH_AUTH_SOCK",
            "CI_JOB_JWT",
            "AOX_ALLOW_BYPASS",
            "AOX_SANDBOX_WIN",
            "MY_API_KEY",
            "OPENAI_API_KEY_2",
            "ANTHROPIC_API_KEY_BACKUP",
            "SECRET",
            "TOKEN",
            "APP_PASSWORD",
        ] {
            assert!(!is_safe_env(name), "{name} should not pass");
        }
    }

    #[test]
    fn shell_environment_omits_term_dumb_on_windows_and_filters_overlapping_temp() {
        let dir = tempfile::TempDir::new().unwrap();
        let ws = dir.path().join("ws");
        let inside = ws.join("tmp");
        std::fs::create_dir_all(&inside).unwrap();
        assert!(temp_overlaps_roots(inside.as_os_str(), &ws, &[]));
        let outside = dir.path().join("external-tmp");
        std::fs::create_dir_all(&outside).unwrap();
        assert!(!temp_overlaps_roots(outside.as_os_str(), &ws, &[]));

        let context = ToolContext::new(aox_types::ToolCallId::new("call-env").unwrap(), &ws);
        let env = shell_environment_for(&context);
        let has_term_dumb = env.iter().any(|(key, value)| {
            key.to_string_lossy().eq_ignore_ascii_case("TERM") && value == "dumb"
        });
        if cfg!(windows) {
            assert!(
                !has_term_dumb,
                "TERM=dumb must be omitted on Windows PowerShell"
            );
        } else {
            assert!(has_term_dumb);
        }
    }

    #[test]
    fn windows_pwsh_candidates_prefer_pwsh_before_powershell_51() {
        let candidates = candidate_pwsh_paths(
            Some(r"C:\Program Files"),
            Some(r#"C:\Users\me\AppData\Local\Microsoft\WindowsApps;"D:\Tools\pwsh""#),
            Some(r"C:\Windows"),
        );
        assert_eq!(
            candidates[0],
            PathBuf::from(r"C:\Program Files\PowerShell\7\pwsh.exe")
        );
        assert_eq!(
            candidates[1],
            PathBuf::from(r"C:\Users\me\AppData\Local\Microsoft\WindowsApps\pwsh.exe")
        );
        assert_eq!(candidates[2], PathBuf::from(r"D:\Tools\pwsh\pwsh.exe"));
        assert_eq!(
            candidates.last().unwrap(),
            &PathBuf::from(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe")
        );
    }

    #[test]
    fn command_base_strips_redirections_paths_and_extensions() {
        assert_eq!(command_base("grep needle notes.txt 2>&1"), "grep");
        assert_eq!(command_base(r"C:\bin\rg.exe foo bar"), "rg");
        assert_eq!(command_base(r#""/usr/local/bin/diff" a b"#), "diff");
        assert_eq!(command_base("echo ok && FOO=1 grep x y"), "grep");
    }

    #[test]
    fn question_tools_respect_question_available_scope() {
        let active = ToolScopeContext::new(".")
            .with_permission_mode(PermissionMode::Plan)
            .with_question_available(true);
        let disabled = ToolScopeContext::new(".")
            .with_permission_mode(PermissionMode::Plan)
            .with_question_available(false);
        assert!(AskUserTool.is_active(&active));
        assert!(ExitPlanModeTool.is_active(&active));
        assert!(!AskUserTool.is_active(&disabled));
        assert!(!ExitPlanModeTool.is_active(&disabled));
    }

    #[derive(Debug)]
    struct FixedGate(QuestionOutcome);

    impl aox_tools::QuestionGate for FixedGate {
        fn ask<'a>(
            &'a self,
            _request: &'a UserQuestionRequest,
            _cancel: &'a aox_tools::CancellationToken,
        ) -> BoxFuture<'a, QuestionOutcome> {
            let outcome = self.0.clone();
            Box::pin(async move { outcome })
        }
    }

    fn ask_context(outcome: Option<QuestionOutcome>) -> ToolContext {
        let context = ToolContext::new(aox_types::ToolCallId::new("call-q").unwrap(), ".")
            .with_permission_mode(PermissionMode::Plan);
        match outcome {
            Some(outcome) => context.with_question_gate(Arc::new(FixedGate(outcome))),
            None => context,
        }
    }

    fn plan_input(plan: &str) -> Value {
        json!({"plan": plan})
    }

    fn plan_context(outcome: QuestionOutcome) -> ToolContext {
        ask_context(Some(outcome))
    }

    fn plan_answer(selected: Vec<&str>, custom: Option<&str>) -> QuestionOutcome {
        QuestionOutcome::Answered(aox_types::UserAnswerBatch {
            answers: vec![aox_types::UserAnswer {
                id: PLAN_REVIEW_QUESTION_ID.to_string(),
                selected: selected.into_iter().map(str::to_string).collect(),
                custom: custom.map(str::to_string),
            }],
        })
    }

    fn question_input(questions: Value) -> Value {
        json!({"questions": questions})
    }

    fn single_question() -> Value {
        json!({
            "id": "q1",
            "header": "Pick",
            "question": "Which option?",
            "options": [
                {"label": "A", "description": "first"},
                {"label": "B", "description": "second"}
            ]
        })
    }

    #[tokio::test]
    async fn ask_user_round_trips_a_single_choice() {
        let batch = aox_types::UserAnswerBatch {
            answers: vec![aox_types::UserAnswer {
                id: "q1".to_string(),
                selected: vec!["A".to_string()],
                custom: None,
            }],
        };
        let context = ask_context(Some(QuestionOutcome::Answered(batch)));
        let result = AskUserTool
            .execute(question_input(json!([single_question()])), context)
            .await
            .unwrap();
        assert!(!result.is_error);
        assert!(result.text_content().contains(r#""selected":["A"]"#));
    }

    #[tokio::test]
    async fn ask_user_round_trips_multiple_questions_and_multiselect() {
        let batch = aox_types::UserAnswerBatch {
            answers: vec![
                aox_types::UserAnswer {
                    id: "q1".to_string(),
                    selected: vec!["A".to_string(), "B".to_string()],
                    custom: None,
                },
                aox_types::UserAnswer {
                    id: "q2".to_string(),
                    selected: Vec::new(),
                    custom: None,
                },
            ],
        };
        let context = ask_context(Some(QuestionOutcome::Answered(batch)));
        let mut second = single_question();
        second["id"] = json!("q2");
        let input = question_input(json!([
            {
                "id": "q1",
                "header": "Many",
                "question": "Pick any",
                "multiSelect": true,
                "options": [
                    {"label": "A", "description": "first"},
                    {"label": "B", "description": "second"}
                ]
            },
            second
        ]));
        let result = AskUserTool.execute(input, context).await.unwrap();
        assert!(!result.is_error);
        assert!(result.text_content().contains(r#""id":"q1""#));
        assert!(result.text_content().contains(r#""id":"q2""#));
    }

    #[tokio::test]
    async fn ask_user_without_a_gate_is_unavailable() {
        let result = AskUserTool
            .execute(
                question_input(json!([single_question()])),
                ask_context(None),
            )
            .await
            .unwrap();
        assert!(result.is_error);
        assert!(result.text_content().contains("no answerer"));
        assert_eq!(
            result
                .error
                .as_ref()
                .and_then(aox_types::ToolErrorInfo::error_code),
            Some(ErrorCode::QuestionUnavailable)
        );
    }

    #[tokio::test]
    async fn ask_user_cancellation_is_an_error() {
        let result = AskUserTool
            .execute(
                question_input(json!([single_question()])),
                ask_context(Some(QuestionOutcome::Cancelled)),
            )
            .await
            .unwrap();
        assert!(result.is_error);
        assert!(result.text_content().contains("cancelled"));
    }

    #[tokio::test]
    async fn ask_user_rejects_an_invalid_answer_batch() {
        let batch = aox_types::UserAnswerBatch {
            answers: vec![aox_types::UserAnswer {
                id: "q1".to_string(),
                selected: vec!["Z".to_string()],
                custom: None,
            }],
        };
        let result = AskUserTool
            .execute(
                question_input(json!([single_question()])),
                ask_context(Some(QuestionOutcome::Answered(batch))),
            )
            .await
            .unwrap();
        assert!(result.is_error);
        assert!(result.text_content().contains("invalid answer"));
    }

    #[test]
    fn exit_plan_mode_is_active_only_in_plan_mode() {
        let plan = ToolScopeContext::new(".").with_permission_mode(PermissionMode::Plan);
        let auto = ToolScopeContext::new(".");
        assert!(ExitPlanModeTool.is_active(&plan));
        assert!(!ExitPlanModeTool.is_active(&auto));
    }

    #[tokio::test]
    async fn exit_plan_mode_approval_is_marked() {
        let result = ExitPlanModeTool
            .execute(
                plan_input("# Plan\n\nDo the work."),
                plan_context(plan_answer(vec![PLAN_APPROVE_LABEL], None)),
            )
            .await
            .unwrap();
        assert!(!result.is_error);
        assert!(result.text_content().contains("approved"));
        assert_eq!(
            result
                .meta
                .as_ref()
                .and_then(|meta| meta["plan_approved"].as_bool()),
            Some(true)
        );
    }

    #[tokio::test]
    async fn exit_plan_mode_keep_planning_carries_feedback() {
        let result = ExitPlanModeTool
            .execute(
                plan_input("# Plan\n\nDo the work."),
                plan_context(plan_answer(Vec::new(), Some("split the migration"))),
            )
            .await
            .unwrap();
        assert!(!result.is_error);
        assert!(result.text_content().contains("split the migration"));
        assert_eq!(
            result
                .meta
                .as_ref()
                .and_then(|meta| meta["plan_approved"].as_bool()),
            Some(false)
        );
    }

    #[tokio::test]
    async fn exit_plan_mode_cancellation_keeps_plan_mode() {
        let result = ExitPlanModeTool
            .execute(
                plan_input("# Plan"),
                plan_context(QuestionOutcome::Cancelled),
            )
            .await
            .unwrap();
        assert!(!result.is_error);
        assert!(result.text_content().contains("still on"));
        assert_eq!(
            result
                .meta
                .as_ref()
                .and_then(|meta| meta["plan_review_cancelled"].as_bool()),
            Some(true)
        );
    }

    #[tokio::test]
    async fn exit_plan_mode_rejects_a_plan_without_a_heading() {
        let error = ExitPlanModeTool
            .execute(
                plan_input("Do the work."),
                plan_context(plan_answer(vec![PLAN_APPROVE_LABEL], None)),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("level-1"));
    }

    #[tokio::test]
    async fn exit_plan_mode_outside_plan_mode_is_denied() {
        let result = ExitPlanModeTool
            .execute(
                plan_input("# Plan"),
                ask_context(Some(plan_answer(vec![PLAN_APPROVE_LABEL], None)))
                    .with_permission_mode(PermissionMode::Auto),
            )
            .await
            .unwrap();
        assert!(result.is_error);
        assert_eq!(
            result
                .error
                .as_ref()
                .and_then(aox_types::ToolErrorInfo::error_code),
            Some(ErrorCode::ToolDenied)
        );
    }

    #[tokio::test]
    async fn ask_user_rejects_malformed_questions() {
        let mut question = single_question();
        question["options"] = json!([{"label": "only", "description": "one"}]);
        let error = AskUserTool
            .execute(question_input(json!([question])), ask_context(None))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("two to four options"));
    }

    #[tokio::test]
    async fn delete_file_handles_files_dirs_symlinks_roots_and_history() {
        #[derive(Debug, Default)]
        struct RecordingHistory {
            events: std::sync::Mutex<Vec<String>>,
        }

        impl aox_tools::FileHistorySink for RecordingHistory {
            fn record(
                &self,
                _turn: Option<aox_types::TurnId>,
                path: &Path,
                before: FileSnapshot<'_>,
            ) {
                let kind = match before {
                    FileSnapshot::Bytes(b) => format!("before:bytes:{}", b.len()),
                    FileSnapshot::Absent => "before:absent".to_string(),
                    FileSnapshot::Unavailable => "before:unavailable".to_string(),
                };
                self.events
                    .lock()
                    .unwrap()
                    .push(format!("{}:{}", path.display(), kind));
            }

            fn record_after(
                &self,
                _turn: Option<aox_types::TurnId>,
                path: &Path,
                after: Option<&[u8]>,
            ) {
                let kind = match after {
                    Some(b) => format!("after:bytes:{}", b.len()),
                    None => "after:none".to_string(),
                };
                self.events
                    .lock()
                    .unwrap()
                    .push(format!("{}:{}", path.display(), kind));
            }
        }

        let temp = tempfile::TempDir::new().unwrap();
        let workspace = temp.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();

        let target_file = workspace.join("sample.txt");
        std::fs::write(&target_file, b"hello delete").unwrap();

        let history = Arc::new(RecordingHistory::default());
        let mut ctx = ToolContext::new(aox_types::ToolCallId::new("call-del").unwrap(), &workspace);
        ctx.file_history = Some(history.clone());

        let res = DeleteFileTool
            .execute(json!({"file_path": "sample.txt"}), ctx.clone())
            .await
            .unwrap();
        assert!(!res.is_error);
        assert!(!target_file.exists());
        let recorded = history.events.lock().unwrap().clone();
        assert_eq!(recorded.len(), 2, "{recorded:?}");
        assert!(recorded[0].ends_with("before:bytes:12"), "{recorded:?}");
        assert!(recorded[1].ends_with("after:none"), "{recorded:?}");

        let empty_dir = workspace.join("empty-dir");
        std::fs::create_dir(&empty_dir).unwrap();
        let res = DeleteFileTool
            .execute(json!({"file_path": "empty-dir"}), ctx.clone())
            .await
            .unwrap();
        assert!(!res.is_error);
        assert!(!empty_dir.exists());

        let full_dir = workspace.join("full-dir");
        std::fs::create_dir_all(full_dir.join("sub")).unwrap();
        std::fs::write(full_dir.join("sub").join("a.txt"), "keep").unwrap();
        let err = DeleteFileTool
            .execute(json!({"file_path": "full-dir"}), ctx.clone())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("recursive=true"), "{err}");
        assert!(full_dir.exists());

        let res = DeleteFileTool
            .execute(
                json!({"file_path": "full-dir", "recursive": true}),
                ctx.clone(),
            )
            .await
            .unwrap();
        assert!(!res.is_error);
        assert!(!full_dir.exists());

        let root_err = DeleteFileTool
            .execute(json!({"file_path": "."}), ctx.clone())
            .await
            .unwrap_err();
        assert!(
            root_err.to_string().contains("workspace root"),
            "{root_err}"
        );
        assert!(workspace.is_dir());

        #[cfg(unix)]
        {
            let real_dir = workspace.join("real-target");
            std::fs::create_dir(&real_dir).unwrap();
            std::fs::write(real_dir.join("precious.txt"), "stay").unwrap();
            let link_path = workspace.join("sym-dir");
            std::os::unix::fs::symlink(&real_dir, &link_path).unwrap();
            let res = DeleteFileTool
                .execute(
                    json!({"file_path": "sym-dir", "recursive": true}),
                    ctx.clone(),
                )
                .await
                .unwrap();
            assert!(!res.is_error);
            assert!(!link_path.exists());
            assert!(real_dir.join("precious.txt").exists());
        }
    }

    #[tokio::test]
    async fn shell_tool_passes_danger_full_access_when_dangerously_disable_sandbox_is_true() {
        #[derive(Debug, Default)]
        struct CaptureSandbox {
            modes: std::sync::Mutex<Vec<SandboxMode>>,
        }

        impl SandboxProvider for CaptureSandbox {
            fn name(&self) -> &str {
                "capture"
            }

            fn available(&self) -> bool {
                true
            }

            fn confine(
                &self,
                argv: &[String],
                policy: &SandboxPolicy,
            ) -> Result<ConfinedArgv, SandboxError> {
                self.modes.lock().unwrap().push(policy.mode);
                Ok(ConfinedArgv {
                    argv: argv.to_vec(),
                    enforcement: aox_sandbox::Enforcement::Full,
                    unenforced: Vec::new(),
                    denial_signatures: Vec::new(),
                    runner_failure_rules: Vec::new(),
                })
            }
        }

        let sandbox = Arc::new(CaptureSandbox::default());
        let tool = ShellTool::new(sandbox.clone());
        let temp = tempfile::TempDir::new().unwrap();
        let mut ctx =
            ToolContext::new(aox_types::ToolCallId::new("call-esc").unwrap(), temp.path());
        ctx.sandbox_mode = SandboxMode::WorkspaceWrite;

        let res = tool
            .execute(
                json!({
                    "command": "echo ok",
                    "dangerously_disable_sandbox": true
                }),
                ctx,
            )
            .await
            .unwrap();
        assert!(!res.is_error, "{}", res.text_content());
        assert_eq!(
            *sandbox.modes.lock().unwrap(),
            vec![SandboxMode::DangerFullAccess]
        );
        assert_eq!(
            res.meta
                .as_ref()
                .and_then(|m| m["sandbox_disabled"].as_bool()),
            Some(true)
        );
    }

    #[test]
    fn windows_wrapper_sets_use_basic_parsing_and_tls12() {
        let wrapped = wrap_windows_command("Invoke-WebRequest https://example.com");
        assert!(wrapped.contains("UseBasicParsing"));
        assert!(wrapped.contains("Tls12"));
        assert!(wrapped.contains("ProgressPreference = 'SilentlyContinue'"));
    }

    #[test]
    fn ps51_and_and_hint_is_emitted_on_statement_separator_error() {
        let context = ToolContext::new(aox_types::ToolCallId::new("call").unwrap(), ".");
        let result = shell_result(
            &context,
            "echo a && echo b",
            Some(1),
            "The token '&&' is not a valid statement separator in this version.".to_string(),
            SandboxOutcome::Allowed,
        );
        assert!(result.is_error);
        if cfg!(windows) {
            assert!(
                result.text_content().contains("does not support '&&'"),
                "{}",
                result.text_content()
            );
        }
    }
}
