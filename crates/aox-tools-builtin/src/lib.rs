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
pub use web::{WebConfig, WebFetchTool, WebSearchTool};

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use aox_sandbox::{ConfinedArgv, SandboxOutcome, SandboxPolicy, SandboxProvider};
use aox_tools::{
    digest_bytes, digest_file, FileSnapshot, FileStateError, JobRequest, Tool, ToolCapabilities,
    ToolContext, ToolError, ToolRegistry, ToolScopeContext, ToolSpec,
};
use aox_types::{
    plan_review_question, redact_secrets, ErrorCode, PermissionMode, QuestionIntent,
    QuestionOutcome, TodoCounts, TodoItem, TodoStatus, ToolResult, ToolSchema, UserQuestionRequest,
    EXIT_PLAN_MODE_TOOL, PLAN_APPROVE_LABEL, PLAN_REVIEW_QUESTION_ID,
};
use futures_util::future::BoxFuture;
use globset::GlobBuilder;
use ignore::WalkBuilder;
use regex::Regex;
use serde_json::{json, Value};

const MAX_READ_BYTES: u64 = 256 * 1024;
const MAX_READ_LINES: usize = 2_000;
const MAX_READ_LINE_CHARS: usize = 2_000;
const MAX_READ_OUTPUT_BYTES: usize = 50 * 1024;
const MAX_GLOB_RESULTS: usize = 100;
const MAX_GREP_MATCHES: usize = 100;
const MAX_GREP_BYTES: u64 = 2 * 1024 * 1024;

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

fn read_text_file(path: &Path) -> Result<TextFile, ToolError> {
    let metadata = fs::metadata(path)
        .map_err(|error| ToolError::new(format!("{}: {error}", path.display())))?;
    if !metadata.is_file() {
        return Err(ToolError::new(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    if metadata.len() > MAX_READ_BYTES {
        return Err(ToolError::new(format!(
            "{} is {} bytes; the read limit is {} bytes. Read a line window instead.",
            path.display(),
            metadata.len(),
            MAX_READ_BYTES
        ))
        .with_code(ErrorCode::FileTooLarge));
    }
    let bytes =
        fs::read(path).map_err(|error| ToolError::new(format!("{}: {error}", path.display())))?;
    reject_binary(&bytes, path)?;
    let bom = bytes.starts_with(&[0xef, 0xbb, 0xbf]);
    let body = if bom { &bytes[3..] } else { &bytes[..] };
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

fn mark_written(context: &ToolContext, path: &Path, digest: String, bytes: u64) {
    if let Ok(mut state) = context.file_state.lock() {
        state.mark_written(path, digest, bytes);
    }
}

fn file_state_code(error: FileStateError) -> ErrorCode {
    match error {
        FileStateError::NotRead => ErrorCode::FileNotRead,
        FileStateError::Stale => ErrorCode::FileStale,
    }
}

#[derive(Debug, Default)]
pub struct ReadFileTool;

impl Tool for ReadFileTool {
    fn spec(&self) -> ToolSpec {
        spec(
            "read_file",
            "Read a UTF-8 text file with line numbers.",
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
            let path = resolve_file(&context, required_str(&input, "file_path")?)?;
            let metadata = fs::metadata(&path)
                .map_err(|error| ToolError::new(format!("{}: {error}", path.display())))?;
            if !metadata.is_file() {
                return Err(ToolError::new(format!(
                    "{} is not a regular file",
                    path.display()
                )));
            }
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
            let selected_only = metadata.len() > MAX_READ_BYTES;
            let (text, total_lines) = if selected_only {
                if !bounded {
                    return Err(ToolError::new(format!(
                        "{} is {} bytes; the read limit is {} bytes. Provide limit (and optionally offset) to read a line window.",
                        path.display(),
                        metadata.len(),
                        MAX_READ_BYTES
                    ))
                    .with_code(ErrorCode::FileTooLarge));
                }
                read_line_window(&path, offset, limit)?
            } else {
                let file = read_text_file(&path)?;
                let total = if file.text.is_empty() {
                    0
                } else {
                    file.text.lines().count()
                };
                (file.text, total)
            };
            if metadata.len() == 0 {
                let (digest, bytes) = digest_file(&path)
                    .map_err(|error| ToolError::new(format!("{}: {error}", path.display())))?;
                record_read(&context, &path, digest, bytes);
                return Ok(text_result(
                    &context,
                    "<system-reminder>Warning: the file exists but the contents are empty.</system-reminder>",
                    false,
                ));
            }
            if offset > total_lines {
                return Ok(text_result(
                    &context,
                    format!(
                        "<system-reminder>Warning: the file has {total_lines} lines; offset {offset} is past the end.</system-reminder>"
                    ),
                    false,
                ));
            }
            let (digest, bytes) = digest_file(&path)
                .map_err(|error| ToolError::new(format!("{}: {error}", path.display())))?;
            record_read(&context, &path, digest, bytes);
            let lines = text.lines().collect::<Vec<_>>();
            let line_start = if selected_only { 0 } else { offset - 1 };
            let end = if selected_only {
                lines.len()
            } else {
                (offset - 1 + limit).min(lines.len())
            };
            let mut output = String::new();
            if line_start < end {
                for (index, line) in lines[line_start..end].iter().enumerate() {
                    let line_number = offset + index;
                    output.push_str(&format!("{line_number:>6}→{}\n", truncate_read_line(line)));
                }
            }
            let last = offset
                .saturating_add(end.saturating_sub(line_start))
                .saturating_sub(1);
            if end < total_lines {
                output.push_str(&format!(
                    "\n\n(Showing lines {offset}-{last} of {total_lines}. Use offset={} to continue.)",
                    last.saturating_add(1)
                ));
            } else if total_lines > 0 {
                output.push_str(&format!("\n\n(End of file - total {total_lines} lines)"));
            }
            if output.len() > MAX_READ_OUTPUT_BYTES {
                output = truncate_utf8(&output, MAX_READ_OUTPUT_BYTES);
                output.push_str("\n\n(Output capped. Use offset to continue.)");
            }
            Ok(text_result(&context, output, false))
        })
    }
}

#[derive(Debug, Default)]
pub struct WriteFileTool;

impl Tool for WriteFileTool {
    fn spec(&self) -> ToolSpec {
        spec(
            "write_file",
            "Write a UTF-8 text file.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "file_path": {"type": "string"},
                    "content": {"type": "string"}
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
            let path = resolve_file(&context, required_str(&input, "file_path")?)?;
            let content = required_str(&input, "content")?;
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
            check_write(&context, &path, current_digest.as_deref())?;
            if let Some(history) = &context.file_history {
                if current {
                    match std::fs::read(&path) {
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
            mark_written(&context, &path, digest, bytes.len() as u64);
            let action = if current { "Updated" } else { "Created" };
            Ok(text_result(
                &context,
                format!("{action} {} ({} bytes)", path.display(), bytes.len()),
                false,
            ))
        })
    }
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

fn save_memory(
    context: &ToolContext,
    name: &str,
    description: &str,
    kind: &str,
    content: &str,
) -> Result<ToolResult, ToolError> {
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
            "Replace a unique string in a UTF-8 text file.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "file_path": {"type": "string"},
                    "old_string": {"type": "string"},
                    "new_string": {"type": "string"},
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
            let path = resolve_file(&context, required_str(&input, "file_path")?)?;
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
            let current_digest = digest_file(&path)
                .map_err(|error| ToolError::new(format!("{}: {error}", path.display())))?
                .0;
            check_write(&context, &path, Some(current_digest.as_str()))?;
            let current = read_text_file(&path)?;
            let matches = current.text.matches(&old).count();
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
                current.text.replace(&old, &new)
            } else {
                current.text.replacen(&old, &new, 1)
            };
            let restored = restore_line_endings(&updated, current.line_endings);
            let bytes = with_bom(restored, current.bom);
            if let Some(history) = &context.file_history {
                match std::fs::read(&path) {
                    Ok(before) => {
                        history.record(context.turn, &path, FileSnapshot::Bytes(&before));
                    }
                    Err(_) => history.record(context.turn, &path, FileSnapshot::Unavailable),
                }
            }
            atomic_write(&path, &bytes)?;
            if let Some(history) = &context.file_history {
                history.record_after(context.turn, &path, Some(&bytes));
            }
            mark_written(&context, &path, digest_bytes(&bytes), bytes.len() as u64);
            Ok(text_result(
                &context,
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
        })
    }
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
            let mut rows = vec![format!("d\t{}", path.display())];
            collect_dir(&path, 1, &mut rows)?;
            rows.sort();
            Ok(text_result(&context, rows.join("\n"), false))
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
            "Find files matching a glob pattern.",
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
            let pattern = required_str(&input, "pattern")?;
            validate_pattern(pattern)?;
            let root = resolve(
                &context,
                input.get("path").and_then(Value::as_str).unwrap_or("."),
            );
            let root = root
                .canonicalize()
                .map_err(|error| ToolError::new(format!("{}: {error}", root.display())))?;
            let has_separator = pattern.contains('/');
            let glob = GlobBuilder::new(pattern)
                .literal_separator(true)
                .build()
                .map_err(|error| {
                    ToolError::new(format!("invalid glob: {error}"))
                        .with_code(ErrorCode::InvalidArguments)
                })?
                .compile_matcher();
            let mut found = Vec::new();
            let mut total = 0usize;
            let mut walker = WalkBuilder::new(&root);
            walker
                .hidden(false)
                .git_ignore(false)
                .git_global(false)
                .git_exclude(false)
                .ignore(false)
                .follow_links(false);
            for entry in walker.build().flatten() {
                let path = entry.path();
                if !entry.file_type().is_some_and(|kind| kind.is_file()) {
                    continue;
                }
                if is_vcs_path(path) {
                    continue;
                }
                let relative = path.strip_prefix(&root).unwrap_or(path);
                let candidate = if has_separator {
                    relative
                } else {
                    Path::new(relative.file_name().unwrap_or(relative.as_os_str()))
                };
                if !glob.is_match(candidate) {
                    continue;
                }
                total += 1;
                if found.len() < MAX_GLOB_RESULTS {
                    found.push((path.to_path_buf(), modified(path)));
                }
            }
            found.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(&right.0)));
            if found.is_empty() {
                return Ok(text_result(&context, "No files found", false));
            }
            let mut output = found
                .iter()
                .map(|(path, _)| display_path(&context, path))
                .collect::<Vec<_>>()
                .join("\n");
            if total > found.len() {
                output.push_str(&format!("\n\n[showing {} of {total} files]", found.len()));
            }
            Ok(text_result(&context, output, false))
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
                    "include": {"type": "string"}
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
            let pattern = required_str(&input, "pattern")?;
            let regex = Regex::new(pattern).map_err(|error| {
                ToolError::new(format!("invalid regex: {error}"))
                    .with_code(ErrorCode::InvalidArguments)
            })?;
            let root = resolve(
                &context,
                input.get("path").and_then(Value::as_str).unwrap_or("."),
            );
            let root = root
                .canonicalize()
                .map_err(|error| ToolError::new(format!("{}: {error}", root.display())))?;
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
            let mut matches = Vec::new();
            let mut walker = WalkBuilder::new(&root);
            walker.follow_links(false).hidden(true);
            for entry in walker.build().flatten() {
                if matches.len() >= MAX_GREP_MATCHES {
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
                    continue;
                }
                let Ok(text) = fs::read_to_string(path) else {
                    continue;
                };
                for (index, line) in text.lines().enumerate() {
                    if regex.is_match(line) {
                        matches.push(format!(
                            "{}:{}:{}",
                            display_path(&context, path),
                            index + 1,
                            truncate_line(line)
                        ));
                        if matches.len() >= MAX_GREP_MATCHES {
                            break;
                        }
                    }
                }
            }
            if matches.is_empty() {
                return Ok(text_result(&context, "No matches found", false));
            }
            let mut output = matches.join("\n");
            if matches.len() >= MAX_GREP_MATCHES {
                output.push_str("\n\n[showing 100 matches]");
            }
            Ok(text_result(&context, output, false))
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
            "Run a shell command with a timeout.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "command": {"type": "string"},
                    "timeout_ms": {"type": "integer", "minimum": 1, "maximum": 600000},
                    "run_in_background": {"type": "boolean"}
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
            let timeout = Duration::from_millis(
                input
                    .get("timeout_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(120_000)
                    .clamp(1, 600_000),
            );
            let policy = SandboxPolicy::new(context.sandbox_mode, &context.workspace)
                .with_roots(context.additional_roots.clone())
                .with_session(context.session_id)
                .with_read(context.sandbox_read)
                .with_network(context.sandbox_network);
            let argv = if cfg!(windows) {
                let wrapped = format!(
                    "[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false); $OutputEncoding = [Console]::OutputEncoding
{command}
; $_ec = if ($null -ne $LASTEXITCODE) {{ $LASTEXITCODE }} elseif ($?) {{ 0 }} else {{ 1 }}
; exit $_ec"
                );
                vec![
                    "powershell.exe".to_string(),
                    "-NoProfile".to_string(),
                    "-NonInteractive".to_string(),
                    "-ExecutionPolicy".to_string(),
                    "Bypass".to_string(),
                    "-Command".to_string(),
                    wrapped,
                ]
            } else {
                vec!["sh".to_string(), "-c".to_string(), command.to_string()]
            };
            let confined = match self.sandbox.confine(&argv, &policy) {
                Ok(confined) => confined,
                Err(error) => {
                    return Ok(tool_error(
                        &context,
                        ErrorCode::SandboxUnavailable,
                        error.to_string(),
                    ));
                }
            };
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
                    env: shell_environment(),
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
                    env: shell_environment(),
                };
                let view = match control.start(request) {
                    Ok(view) => view,
                    Err(error) => {
                        return Ok(tool_error(&context, error.code, error.message));
                    }
                };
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
                        return Ok(shell_error(
                            &context,
                            &confined,
                            ErrorCode::Aborted,
                            "command cancelled",
                        ));
                    }
                };
                if !waited.status.is_terminal() {
                    let mut result = text_result(
                        &context,
                        format!(
                            "command is still running as background job {job_id}\n{}",
                            waited.status_line()
                        ),
                        false,
                    );
                    result.meta = Some(json!({
                        "job_id": job_id.to_string(),
                        "kind": waited.kind,
                        "label": waited.label,
                        "sandbox": self.sandbox.name(),
                        "enforcement": format!("{:?}", confined.enforcement),
                        "unenforced": confined
                            .unenforced
                            .iter()
                            .map(|dimension| dimension.as_str())
                            .collect::<Vec<_>>(),
                        "session": context.session_id.map(|session| session.to_string()),
                        "backgrounded": true,
                    }));
                    return Ok(result);
                }
                let read = match control.read(job_id) {
                    Ok(read) => read,
                    Err(error) => {
                        return Ok(tool_error(&context, error.code, error.message));
                    }
                };
                let stdout = read
                    .chunks
                    .iter()
                    .filter(|chunk| chunk.channel == aox_types::JobChannel::Stdout)
                    .map(|chunk| chunk.text.as_str())
                    .collect::<String>();
                let stderr = read
                    .chunks
                    .iter()
                    .filter(|chunk| chunk.channel == aox_types::JobChannel::Stderr)
                    .map(|chunk| chunk.text.as_str())
                    .collect::<String>();
                let mut text = stdout;
                if !stderr.is_empty() {
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str("[stderr]\n");
                    text.push_str(&stderr);
                }
                let outcome = confined.classify(waited.exit_code, &stderr);
                let mut result = shell_result(&context, command, waited.exit_code, text, outcome);
                result.meta = Some(json!({
                    "exit_code": waited.exit_code,
                    "sandbox": self.sandbox.name(),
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
            let mut process = tokio::process::Command::new(&confined.argv[0]);
            process
                .args(&confined.argv[1..])
                .current_dir(&context.cwd)
                .kill_on_drop(true)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
            apply_environment(&mut process);
            let output = tokio::select! {
                result = process.output() => result,
                _ = tokio::time::sleep(timeout) => {
                    return Ok(shell_error(
                        &context,
                        &confined,
                        ErrorCode::Timeout,
                        format!("command timed out after {}ms", timeout.as_millis()),
                    ));
                }
                _ = context.cancel.cancelled() => {
                    return Ok(shell_error(&context, &confined, ErrorCode::Aborted, "command cancelled"));
                }
            }
            .map_err(|error| ToolError::new(format!("shell failed: {error}")))?;
            let mut text = String::from_utf8_lossy(&output.stdout).to_string();
            if !output.stderr.is_empty() {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str("[stderr]\n");
                text.push_str(&String::from_utf8_lossy(&output.stderr));
            }
            let stderr = String::from_utf8_lossy(&output.stderr);
            let outcome = confined.classify(output.status.code(), &stderr);
            let mut result = shell_result(&context, command, output.status.code(), text, outcome);
            result.meta = Some(json!({
                "exit_code": output.status.code(),
                "sandbox": self.sandbox.name(),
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

fn shell_result(
    context: &ToolContext,
    command: &str,
    code: Option<i32>,
    mut text: String,
    outcome: SandboxOutcome,
) -> ToolResult {
    let base = command_base(command);
    let semantic_success = match base.as_str() {
        "grep" | "rg" | "find" | "diff" | "test" | "[" => code == Some(0) || code == Some(1),
        _ => code == Some(0),
    };
    let denied = matches!(
        outcome,
        SandboxOutcome::Denied | SandboxOutcome::RunnerFailure
    );
    let is_error = denied || !semantic_success;
    if matches!(outcome, SandboxOutcome::Denied) {
        text = format!("[sandbox denied]\n{text}");
    } else if matches!(outcome, SandboxOutcome::RunnerFailure) {
        text = format!("[sandbox runner failure]\n{text}");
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
    } else if code == Some(1) && matches!(base.as_str(), "grep" | "rg") {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str("No matches found");
    } else if code == Some(1) && base == "diff" {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str("Files differ");
    }
    text_result(context, text, is_error)
}

fn command_base(command: &str) -> String {
    command
        .split(['&', '|', ';', '\n'])
        .filter(|segment| !segment.trim().is_empty())
        .next_back()
        .unwrap_or(command)
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .trim_matches(|character| character == '"' || character == '\\')
        .to_ascii_lowercase()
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

const SAFE_ENV: &[&str] = &[
    "PATH",
    "PATHEXT",
    "SYSTEMROOT",
    "SYSTEMDRIVE",
    "WINDIR",
    "COMSPEC",
    "TEMP",
    "TMP",
    "TMPDIR",
    "PSMODULEPATH",
    "PROCESSOR_ARCHITECTURE",
    "PROCESSOR_IDENTIFIER",
    "NUMBER_OF_PROCESSORS",
    "OS",
    "HOMEDRIVE",
    "HOMEPATH",
    "USERPROFILE",
    "HOME",
    "APPDATA",
    "LOCALAPPDATA",
    "PROGRAMDATA",
    "PROGRAMFILES",
    "PROGRAMFILES(X86)",
    "COMMONPROGRAMFILES",
    "USERNAME",
    "USERDOMAIN",
    "LOGONSERVER",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
    "CARGO_TARGET_DIR",
    "CARGO_BUILD_TARGET",
];

fn is_safe_env(name: &str) -> bool {
    SAFE_ENV.iter().any(|safe| safe.eq_ignore_ascii_case(name))
}

fn safe_environment() -> Vec<(OsString, OsString)> {
    std::env::vars_os()
        .filter(|(key, _)| is_safe_env(&key.to_string_lossy()))
        .collect()
}

fn shell_environment() -> Vec<(OsString, OsString)> {
    let mut environment = safe_environment();
    for (key, value) in [
        ("NO_COLOR", "1"),
        ("PAGER", "cat"),
        ("GIT_PAGER", "cat"),
        ("GIT_EDITOR", "true"),
        ("TERM", "dumb"),
    ] {
        environment.push((OsString::from(key), OsString::from(value)));
    }
    environment
}

fn apply_environment(process: &mut tokio::process::Command) {
    process.env_clear();
    for (key, value) in shell_environment() {
        process.env(key, value);
    }
}

fn validate_pattern(pattern: &str) -> Result<(), ToolError> {
    if pattern.trim().is_empty() {
        return Err(
            ToolError::new("pattern must not be empty").with_code(ErrorCode::InvalidArguments)
        );
    }
    if pattern.starts_with('/') || pattern.starts_with('\\') {
        return Err(
            ToolError::new("glob pattern must be relative").with_code(ErrorCode::InvalidArguments)
        );
    }
    if Path::new(pattern)
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(ToolError::new("glob pattern must not contain ..")
            .with_code(ErrorCode::InvalidArguments));
    }
    Ok(())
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
    registry.register(Arc::new(ReadFileTool));
    registry.register(Arc::new(NotebookReadTool));
    registry.register(Arc::new(PdfReadTool));
    registry.register(Arc::new(ListDirTool));
    registry.register(Arc::new(GlobTool));
    registry.register(Arc::new(GrepTool));
    registry.register(Arc::new(TodoWriteTool));
    registry.register(Arc::new(PresentTool));
    // A child can enter Plan through a preset; without a question answerer
    // the call fails closed instead of leaving the plan prompt without a tool.
    registry.register(Arc::new(ExitPlanModeTool));
}

/// Asks the user one to four structured questions and returns the answer batch
/// as JSON. Without a host answerer the call fails closed instead of inventing
/// an answer.
pub struct AskUserTool;

impl Tool for AskUserTool {
    fn is_interactive(&self) -> bool {
        true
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
        context.permission_mode == PermissionMode::Plan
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
    }

    #[test]
    fn environment_allowlist_excludes_common_secrets() {
        assert!(is_safe_env("PATH"));
        assert!(is_safe_env("SystemRoot"));
        assert!(is_safe_env("TEMP"));
        for name in [
            "GITHUB_PAT",
            "AWS_SECRET_ACCESS_KEY",
            "DATABASE_URL",
            "DOCKER_AUTH_CONFIG",
            "SSH_AUTH_SOCK",
            "CI_JOB_JWT",
        ] {
            assert!(!is_safe_env(name), "{name} should not pass");
        }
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
}
