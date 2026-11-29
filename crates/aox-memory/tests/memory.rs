use std::fs;
use std::path::Path;

use aox_memory::{session_memory, session_title, write_session_memory, MemoryStore, MemoryType};
use aox_session::{NewSessionEvent, SessionEvent, SessionEventData, TurnEndReason};
use aox_types::{
    ContentBlock, ErrorCode, EventSeq, Message, MessageRole, MessageSource, StepId, ToolCallId,
    ToolResult, TurnId,
};

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, text).unwrap();
}

fn memory(workspace: &Path, name: &str, kind: &str, description: &str, body: &str) {
    write(
        &workspace.join(".aox/memory").join(name),
        &format!("---\nname: {name}\ndescription: {description}\ntype: {kind}\n---\n{body}\n"),
    );
}

#[test]
fn memory_scan_and_recall_are_deterministic() {
    let temp = tempfile::TempDir::new().unwrap();
    let workspace = temp.path();
    write(
        &workspace.join(".aox/memory/MEMORY.md"),
        "- [Feedback](feedback.md) — replies\n- [Project](project.md) — P5\n",
    );
    memory(
        workspace,
        "feedback.md",
        "feedback",
        "The user prefers Chinese replies",
        "Reply in Chinese; code stays English.",
    );
    memory(
        workspace,
        "project.md",
        "project",
        "P5 memory and subagents",
        "Implement deterministic memory recall and in-process subagents.",
    );
    memory(
        workspace,
        "user.md",
        "user",
        "Rust developer",
        "Works on the AOX agent runtime.",
    );
    let store = MemoryStore::new(workspace);
    let scanned = store.scan();
    assert_eq!(scanned.len(), 3);
    let feedback = scanned
        .iter()
        .find(|header| header.name == "feedback.md")
        .unwrap();
    assert_eq!(feedback.kind, Some(MemoryType::Feedback));
    assert_eq!(
        feedback.description.as_deref(),
        Some("The user prefers Chinese replies")
    );
    let index = store.index().unwrap();
    assert!(index.contains("feedback.md"));
    let recalled = store.recall("memory subagents");
    assert_eq!(recalled[0].header.path.file_name().unwrap(), "project.md");
    let again = store.recall("memory subagents");
    assert_eq!(recalled, again);
}

#[test]
fn memory_recall_supports_cjk_queries() {
    let temp = tempfile::TempDir::new().unwrap();
    let workspace = temp.path();
    memory(
        workspace,
        "language.md",
        "feedback",
        "中文交流",
        "使用中文回复，代码保持英文。",
    );
    let recalled = MemoryStore::new(workspace).recall("中文");
    assert_eq!(recalled.len(), 1);
    assert!(recalled[0].content.contains("中文回复"));
}

#[test]
fn missing_memory_directory_is_empty() {
    let temp = tempfile::TempDir::new().unwrap();
    let store = MemoryStore::new(temp.path());
    assert!(store.scan().is_empty());
    assert!(store.index().is_none());
    assert!(store.recall("anything").is_empty());
}

fn event(seq: u64, data: SessionEventData) -> SessionEvent {
    SessionEvent::materialize_at(NewSessionEvent::new(data), EventSeq::new(seq), 0)
}

#[test]
fn session_memory_is_a_deterministic_digest() {
    let turn = TurnId::new(1);
    let step = StepId::new(1);
    let read_id = ToolCallId::new("call-read").unwrap();
    let shell_id = ToolCallId::new("call-shell").unwrap();
    let events = vec![
        event(
            0,
            SessionEventData::UserMessage {
                message: Message::new(
                    MessageRole::User,
                    MessageSource::Plugin {
                        name: "aox.context.instructions".to_string(),
                    },
                    vec![ContentBlock::text("hidden context")],
                ),
            },
        ),
        event(
            1,
            SessionEventData::UserMessage {
                message: Message::user("Build the widget"),
            },
        ),
        event(
            2,
            SessionEventData::AssistantMessage {
                turn,
                step,
                message: Message::assistant("Working on it", "mock", "mock-1"),
                usage: None,
                interrupted: false,
            },
        ),
        event(
            3,
            SessionEventData::ToolCall {
                turn,
                step,
                call_id: read_id.clone(),
                name: "read_file".to_string(),
                arguments: "{\"file_path\":\"src/lib.rs\"}".to_string(),
            },
        ),
        event(
            4,
            SessionEventData::ToolResult {
                turn,
                step,
                result: ToolResult::text(read_id.clone(), "contents", false),
            },
        ),
        event(
            5,
            SessionEventData::ToolCall {
                turn,
                step,
                call_id: shell_id.clone(),
                name: "shell".to_string(),
                arguments: "{\"command\":\"cargo test --workspace\"}".to_string(),
            },
        ),
        event(
            6,
            SessionEventData::ToolResult {
                turn,
                step,
                result: ToolResult::error(shell_id, ErrorCode::ApprovalDenied, "denied"),
            },
        ),
        event(
            7,
            SessionEventData::TurnEnd {
                turn,
                reason: TurnEndReason::Completed,
            },
        ),
    ];
    let text = session_memory(&events);
    assert!(text.starts_with("# Session Title\nBuild the widget"));
    assert!(text.contains("# Current State\nLast turn: completed"));
    // The short task equals the title, so the duplicate section is omitted.
    assert!(!text.contains("# Task specification"));
    assert_eq!(text.matches("Build the widget").count(), 1);
    assert!(!text.contains("# Learnings"));
    assert!(!text.contains("# Codebase and System Documentation"));
    assert!(!text.contains("# Key results"));
    assert!(text.contains("- src/lib.rs (read)"));
    assert!(text.contains("- `cargo test --workspace`"));
    assert!(text.contains("APPROVAL_DENIED: denied"));
    assert!(text.contains("read_file: src/lib.rs [ok]"));
    assert!(text.contains("shell: cargo test --workspace [APPROVAL_DENIED]"));
    assert!(!text.contains("hidden context"));
    assert_eq!(text, session_memory(&events));
    assert_eq!(session_title(&events).as_deref(), Some("Build the widget"));
}

#[test]
fn current_session_memory_requires_a_matching_marker() {
    let turn = TurnId::new(1);
    let step = StepId::new(1);
    let mut events = vec![
        event(
            0,
            SessionEventData::UserMessage {
                message: Message::user("Build the widget"),
            },
        ),
        event(
            1,
            SessionEventData::AssistantMessage {
                turn,
                step,
                message: Message::assistant("Working on it", "mock", "mock-1"),
                usage: None,
                interrupted: false,
            },
        ),
        event(
            2,
            SessionEventData::TurnEnd {
                turn,
                reason: TurnEndReason::Completed,
            },
        ),
    ];
    assert!(aox_memory::current_session_memory(&events).is_none());
    let text = session_memory(&events);
    let marker = event(
        3,
        SessionEventData::Custom {
            type_name: aox_memory::SESSION_MEMORY_EVENT.to_string(),
            payload: serde_json::json!({"digest": aox_memory::session_memory_digest(&text)}),
        },
    );
    events.push(marker);
    assert_eq!(
        aox_memory::current_session_memory(&events).as_deref(),
        Some(text.as_str())
    );
    events.push(event(
        4,
        SessionEventData::TurnEnd {
            turn,
            reason: TurnEndReason::Interrupted,
        },
    ));
    assert!(aox_memory::current_session_memory(&events).is_none());
}

#[test]
fn session_memory_deduplicates_repeated_entries() {
    let turn = TurnId::new(1);
    let step = StepId::new(1);
    let mut events = vec![event(
        0,
        SessionEventData::UserMessage {
            message: Message::user("check the build"),
        },
    )];
    for seq in 1..=2u64 {
        let call_id = ToolCallId::new(format!("call-{seq}")).unwrap();
        events.push(event(
            seq * 2 - 1,
            SessionEventData::ToolCall {
                turn,
                step,
                call_id: call_id.clone(),
                name: "shell".to_string(),
                arguments: "{\"command\":\"cargo test --workspace\"}".to_string(),
            },
        ));
        events.push(event(
            seq * 2,
            SessionEventData::ToolResult {
                turn,
                step,
                result: ToolResult::error(call_id, ErrorCode::ApprovalDenied, "denied"),
            },
        ));
    }
    let text = session_memory(&events);
    assert_eq!(text.matches("cargo test --workspace").count(), 2);
    assert_eq!(text.matches("APPROVAL_DENIED: denied").count(), 1);
    assert_eq!(
        text.matches("shell: cargo test --workspace [APPROVAL_DENIED]")
            .count(),
        1
    );
}

#[test]
fn session_memory_redacts_secrets_and_writes_atomically() {
    let temp = tempfile::TempDir::new().unwrap();
    let session_dir = temp.path().join("session");
    fs::create_dir_all(&session_dir).unwrap();
    let turn = TurnId::new(1);
    let step = StepId::new(1);
    let events = vec![
        event(
            0,
            SessionEventData::UserMessage {
                message: Message::user(
                    "Use the token sk-ant-abcdefghijklmnopqrstuvwxyz0123456789",
                ),
            },
        ),
        event(
            1,
            SessionEventData::ToolCall {
                turn,
                step,
                call_id: ToolCallId::new("call-1").unwrap(),
                name: "shell".to_string(),
                arguments:
                    "{\"command\":\"curl -H 'Authorization: Bearer sk-ant-abcdefghijklmnopqrstuvwxyz0123456789' x\"}"
                        .to_string(),
            },
        ),
    ];
    let text = session_memory(&events);
    assert!(!text.contains("sk-ant-abcdefghijklmnopqrstuvwxyz0123456789"));
    assert!(text.contains("[REDACTED]") || text.contains("REDACTED"));
    let path = write_session_memory(&session_dir, &events).unwrap();
    assert_eq!(path, session_dir.join("memory/summary.md"));
    let first = fs::read_to_string(&path).unwrap();
    assert_eq!(first, text);
    let second = write_session_memory(&session_dir, &events).unwrap();
    assert_eq!(second, path);
    assert_eq!(fs::read_to_string(&path).unwrap(), first);
}

#[test]
fn conditional_rules_load_only_for_touched_paths() {
    let temp = tempfile::TempDir::new().unwrap();
    let workspace = temp.path();
    write(
        &workspace.join(".aox/rules/rust.md"),
        "---\npaths:\n  - src/**/*.rs\n---\nRust rule body\n",
    );
    let base = aox_memory::load_project_instructions(workspace).unwrap();
    assert!(!base.text.contains("Rust rule body"));
    assert_eq!(base.conditional.len(), 1);
    assert!(aox_memory::conditional_rule_messages(workspace, &[]).is_empty());
    let messages = aox_memory::conditional_rule_messages(workspace, &["src/lib.rs".to_string()]);
    assert_eq!(messages.len(), 1);
    assert!(messages[0].text().contains("Rust rule body"));
    assert!(matches!(
        &messages[0].source,
        MessageSource::Plugin { name } if name.starts_with("aox.context.rule:")
    ));
}

#[test]
fn touched_paths_only_include_successful_workspace_files() {
    let temp = tempfile::TempDir::new().unwrap();
    let workspace = temp.path();
    let absolute = workspace.join("src/lib.rs");
    let turn = TurnId::new(1);
    let step = StepId::new(1);
    let read_id = ToolCallId::new("call-read").unwrap();
    let denied_id = ToolCallId::new("call-denied").unwrap();
    let events = vec![
        event(
            0,
            SessionEventData::ToolCall {
                turn,
                step,
                call_id: read_id.clone(),
                name: "read_file".to_string(),
                arguments: serde_json::json!({"file_path": absolute.to_string_lossy()}).to_string(),
            },
        ),
        event(
            1,
            SessionEventData::ToolResult {
                turn,
                step,
                result: ToolResult::text(read_id, "ok", false),
            },
        ),
        event(
            2,
            SessionEventData::ToolCall {
                turn,
                step,
                call_id: denied_id.clone(),
                name: "read_file".to_string(),
                arguments: "{\"file_path\":\"src/secret.rs\"}".to_string(),
            },
        ),
        event(
            3,
            SessionEventData::ToolResult {
                turn,
                step,
                result: ToolResult::error(denied_id, ErrorCode::ApprovalDenied, "no"),
            },
        ),
    ];
    let touched = aox_memory::touched_paths(&events, workspace);
    assert_eq!(touched, ["src/lib.rs"]);
}

#[test]
fn relative_touched_paths_use_the_directory_in_effect_at_the_call() {
    let temp = tempfile::TempDir::new().unwrap();
    let workspace = temp.path();
    let turn = TurnId::new(1);
    let step = StepId::new(1);
    let call_id = ToolCallId::new("call-moved").unwrap();
    let events = vec![
        event(
            0,
            SessionEventData::WorkingDirectoryChanged {
                cwd: workspace.join("src").to_string_lossy().to_string(),
            },
        ),
        event(
            1,
            SessionEventData::ToolCall {
                turn,
                step,
                call_id: call_id.clone(),
                name: "write_file".to_string(),
                arguments: "{\"file_path\":\"lib.rs\"}".to_string(),
            },
        ),
        event(
            2,
            SessionEventData::ToolResult {
                turn,
                step,
                result: ToolResult::text(call_id, "ok", false),
            },
        ),
    ];
    let touched = aox_memory::touched_paths(&events, workspace);
    assert_eq!(touched, ["src/lib.rs"]);
}
