use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use aox_session::{try_derive_messages, SessionEvent, SessionEventData, TurnEndReason};
use aox_types::{redact_secrets, ContentBlock, MessageRole, MessageSource, ToolResult};
use serde_json::Value;

pub const SESSION_MEMORY_DIR: &str = "memory";
pub const SESSION_MEMORY_FILE: &str = "summary.md";
pub const SESSION_MEMORY_EVENT: &str = "session_memory_updated";
pub const MAX_SESSION_MEMORY_BYTES: usize = 12_000;
const MAX_SECTION_CHARS: usize = 2_000;
const MAX_WORKLOG_ITEMS: usize = 20;

#[must_use]
pub fn session_memory(events: &[SessionEvent]) -> String {
    let title = session_title(events).unwrap_or_else(|| "(untitled)".to_string());
    let task = first_user_text(events).unwrap_or_default();
    let last_reason = events.iter().rev().find_map(|event| match &event.data {
        SessionEventData::TurnEnd { reason, .. } => Some(reason_text(reason)),
        _ => None,
    });
    let messages = try_derive_messages(events).unwrap_or_default();
    let last_assistant = messages
        .iter()
        .rev()
        .filter(|message| message.role == MessageRole::Assistant)
        .find_map(|message| {
            let text = message
                .content
                .iter()
                .filter_map(ContentBlock::as_text)
                .collect::<Vec<_>>()
                .join("\n");
            (!text.trim().is_empty()).then_some(text)
        })
        .unwrap_or_default();
    let files = file_touches(events);
    let workflow = shell_commands(events);
    let errors = errors(events);
    let worklog = worklog(events);

    let mut output = String::new();
    let mut seen = BTreeSet::new();
    section(&mut output, &mut seen, "Session Title", &title, 80);
    let mut current = String::new();
    if let Some(reason) = last_reason {
        current.push_str(&format!("Last turn: {reason}\n"));
    }
    if !last_assistant.trim().is_empty() {
        current.push_str("Latest assistant message:\n");
        current.push_str(last_assistant.trim());
    }
    section(&mut output, &mut seen, "Current State", &current, 1_500);
    section(
        &mut output,
        &mut seen,
        "Task specification",
        &task,
        MAX_SECTION_CHARS,
    );
    section(
        &mut output,
        &mut seen,
        "Files and Functions",
        &files
            .iter()
            .map(|(path, operations)| {
                let operations = operations.iter().cloned().collect::<Vec<_>>().join(", ");
                format!("- {path} ({operations})")
            })
            .collect::<Vec<_>>()
            .join("\n"),
        1_500,
    );
    section(
        &mut output,
        &mut seen,
        "Workflow",
        &workflow
            .iter()
            .map(|command| format!("- `{command}`"))
            .collect::<Vec<_>>()
            .join("\n"),
        1_000,
    );
    section(
        &mut output,
        &mut seen,
        "Errors & Corrections",
        &errors
            .iter()
            .map(|error| format!("- {error}"))
            .collect::<Vec<_>>()
            .join("\n"),
        1_000,
    );
    section(
        &mut output,
        &mut seen,
        "Worklog",
        &worklog.join("\n"),
        1_500,
    );
    crate::truncate_utf8(output.trim_end(), MAX_SESSION_MEMORY_BYTES)
}

#[must_use]
pub fn session_title(events: &[SessionEvent]) -> Option<String> {
    events.iter().find_map(|event| match &event.data {
        SessionEventData::UserMessage { message } if message.source == MessageSource::User => {
            let text = message
                .text()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            (!text.is_empty()).then(|| text.chars().take(80).collect::<String>().replace('\n', " "))
        }
        _ => None,
    })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionMemoryWrite {
    pub path: PathBuf,
    pub digest: String,
    pub bytes: u64,
}

/// Returns the current digest only when the latest persisted marker matches
/// it, so compaction never treats stale memory as a summary.
#[must_use]
pub fn current_session_memory(events: &[SessionEvent]) -> Option<String> {
    let text = session_memory(events);
    let digest = session_memory_digest(&text);
    let current = events.iter().rev().any(|event| {
        matches!(
            &event.data,
            SessionEventData::Custom { type_name, payload }
                if type_name == SESSION_MEMORY_EVENT
                    && payload.get("digest").and_then(Value::as_str)
                        == Some(digest.as_str())
        )
    });
    current.then_some(text)
}

#[must_use]
pub fn session_memory_digest(text: &str) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

pub fn write_session_memory(
    session_dir: &Path,
    events: &[SessionEvent],
) -> std::io::Result<PathBuf> {
    match write_session_memory_if_changed(session_dir, events)? {
        Some(write) => Ok(write.path),
        None => Ok(session_dir
            .join(SESSION_MEMORY_DIR)
            .join(SESSION_MEMORY_FILE)),
    }
}

pub fn write_session_memory_if_changed(
    session_dir: &Path,
    events: &[SessionEvent],
) -> std::io::Result<Option<SessionMemoryWrite>> {
    let dir = session_dir.join(SESSION_MEMORY_DIR);
    fs::create_dir_all(&dir)?;
    let path = dir.join(SESSION_MEMORY_FILE);
    let text = session_memory(events);
    if fs::read_to_string(&path).is_ok_and(|existing| existing == text) {
        return Ok(None);
    }
    let temporary = dir.join(format!(".summary.{}.tmp", std::process::id()));
    fs::write(&temporary, &text)?;
    fs::rename(&temporary, &path).or_else(|_| -> std::io::Result<()> {
        fs::write(&path, &text)?;
        let _ = fs::remove_file(&temporary);
        Ok(())
    })?;
    Ok(Some(SessionMemoryWrite {
        path,
        digest: session_memory_digest(&text),
        bytes: text.len() as u64,
    }))
}

fn section(
    output: &mut String,
    seen: &mut BTreeSet<String>,
    heading: &str,
    body: &str,
    limit: usize,
) {
    let body = redact_secrets(body.trim());
    if body.is_empty() || limit == 0 || !seen.insert(body.clone()) {
        return;
    }
    output.push_str("# ");
    output.push_str(heading);
    output.push('\n');
    output.push_str(&crate::truncate_utf8(&body, limit));
    output.push('\n');
    output.push('\n');
}

fn first_user_text(events: &[SessionEvent]) -> Option<String> {
    events.iter().find_map(|event| match &event.data {
        SessionEventData::UserMessage { message } if message.source == MessageSource::User => {
            Some(message.text())
        }
        _ => None,
    })
}

fn reason_text(reason: &TurnEndReason) -> String {
    match reason {
        TurnEndReason::Completed => "completed".to_string(),
        TurnEndReason::Forked => "forked".to_string(),
        TurnEndReason::Interrupted => "interrupted".to_string(),
        TurnEndReason::Aborted { .. } => "aborted".to_string(),
        TurnEndReason::Blocked { reason } => format!("blocked: {reason}"),
        TurnEndReason::Error { code, message } => format!("error: {message} ({code})"),
        TurnEndReason::MaxTokens => "output limit".to_string(),
        TurnEndReason::MaxSteps | TurnEndReason::MaxTurns => "step limit".to_string(),
    }
}

fn file_touches(events: &[SessionEvent]) -> BTreeMap<String, BTreeSet<String>> {
    let mut files: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for event in events {
        let SessionEventData::ToolCall {
            name, arguments, ..
        } = &event.data
        else {
            continue;
        };
        let Some(operation) = file_operation(name) else {
            continue;
        };
        let Ok(input) = serde_json::from_str::<Value>(arguments) else {
            continue;
        };
        if let Some(path) = input
            .get("file_path")
            .or_else(|| input.get("path"))
            .and_then(Value::as_str)
        {
            files
                .entry(path.to_string())
                .or_default()
                .insert(operation.to_string());
        }
    }
    files
}

fn file_operation(name: &str) -> Option<&'static str> {
    match name {
        "read_file" => Some("read"),
        "write_file" => Some("write"),
        "edit_file" => Some("edit"),
        "list_dir" => Some("list"),
        "grep" => Some("search"),
        "glob" => Some("search"),
        _ => None,
    }
}

fn shell_commands(events: &[SessionEvent]) -> Vec<String> {
    let mut commands = Vec::new();
    for event in events {
        let SessionEventData::ToolCall {
            name, arguments, ..
        } = &event.data
        else {
            continue;
        };
        if name != "shell" {
            continue;
        }
        let Ok(input) = serde_json::from_str::<Value>(arguments) else {
            continue;
        };
        if let Some(command) = input.get("command").and_then(Value::as_str) {
            let command = command.lines().next().unwrap_or(command).trim();
            if !command.is_empty() {
                commands.push(command.to_string());
            }
        }
    }
    let mut seen = BTreeSet::new();
    commands.retain(|command| seen.insert(command.clone()));
    commands.truncate(10);
    commands
}

fn errors(events: &[SessionEvent]) -> Vec<String> {
    let mut errors = Vec::new();
    for event in events {
        match &event.data {
            SessionEventData::ToolResult { result, .. } => {
                if let Some(error) = &result.error {
                    errors.push(format!("{}: {}", error.code, error.message));
                }
            }
            SessionEventData::TurnEnd { reason, .. } => match reason {
                TurnEndReason::Error { code, message } => {
                    errors.push(format!("{code}: {message}"));
                }
                TurnEndReason::Blocked { reason } => errors.push(format!("blocked: {reason}")),
                _ => {}
            },
            _ => {}
        }
    }
    let mut seen = BTreeSet::new();
    errors.retain(|error| seen.insert(error.clone()));
    errors.truncate(10);
    errors
}

fn worklog(events: &[SessionEvent]) -> Vec<String> {
    let mut results: BTreeMap<&aox_types::ToolCallId, &ToolResult> = BTreeMap::new();
    for event in events {
        if let SessionEventData::ToolResult { result, .. } = &event.data {
            results.insert(&result.call_id, result);
        }
    }
    let mut entries = Vec::new();
    for event in events {
        let SessionEventData::ToolCall {
            name,
            call_id,
            arguments,
            ..
        } = &event.data
        else {
            continue;
        };
        let input = serde_json::from_str::<Value>(arguments).unwrap_or(Value::Null);
        let summary = ["command", "file_path", "path", "pattern", "query", "prompt"]
            .iter()
            .find_map(|key| input.get(*key).and_then(Value::as_str))
            .map(|value| value.lines().next().unwrap_or(value).trim().to_string())
            .unwrap_or_default();
        let status = match results.get(call_id) {
            Some(result) if !result.is_error => "ok".to_string(),
            Some(result) => result
                .error
                .as_ref()
                .map_or_else(|| "error".to_string(), |error| error.code.clone()),
            None => "pending".to_string(),
        };
        entries.push(format!("- {name}: {summary} [{status}]"));
    }
    let mut seen = BTreeSet::new();
    entries.retain(|entry| seen.insert(entry.clone()));
    entries.truncate(MAX_WORKLOG_ITEMS);
    entries
}
