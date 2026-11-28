use std::fs;
use std::path::Path;

use aox_memory::{
    post_compact_messages, INSTRUCTIONS_SOURCE, MEMORY_INDEX_SOURCE, RULE_SOURCE_PREFIX,
};
use aox_session::{NewSessionEvent, SessionEvent, SessionEventData, SurfaceCache};
use aox_types::{
    ContentBlock, EventSeq, Message, MessageSource, StepId, ToolCallId, ToolResult, TurnId,
};

fn write(path: &Path, text: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, text).unwrap();
}

fn event(seq: u64, data: SessionEventData) -> SessionEvent {
    SessionEvent::materialize_at(NewSessionEvent::visible(data), EventSeq::new(seq), 0)
}

fn plain_event(seq: u64, data: SessionEventData) -> SessionEvent {
    SessionEvent::materialize_at(NewSessionEvent::new(data), EventSeq::new(seq), 0)
}

fn read_events(workspace: &Path, files: &[&str]) -> Vec<SessionEvent> {
    let mut events = vec![event(
        0,
        SessionEventData::UserMessage {
            message: Message::user("go"),
        },
    )];
    for (index, file) in files.iter().enumerate() {
        let call_id = ToolCallId::new(format!("read-{index}")).unwrap();
        let mut assistant = Message::assistant("", "mock", "mock-1");
        assistant.content.push(ContentBlock::ToolCall {
            id: call_id.clone(),
            name: "read_file".to_string(),
            arguments: serde_json::json!({
                "file_path": workspace.join(file).to_string_lossy(),
            })
            .to_string(),
        });
        events.push(event(
            (index * 3 + 1) as u64,
            SessionEventData::AssistantMessage {
                turn: TurnId::new(1),
                step: StepId::new(1),
                message: assistant,
                usage: None,
                interrupted: false,
            },
        ));
        events.push(plain_event(
            (index * 3 + 2) as u64,
            SessionEventData::ToolCall {
                turn: TurnId::new(1),
                step: StepId::new(1),
                call_id: call_id.clone(),
                name: "read_file".to_string(),
                arguments: serde_json::json!({
                    "file_path": workspace.join(file).to_string_lossy(),
                })
                .to_string(),
            },
        ));
        events.push(event(
            (index * 3 + 3) as u64,
            SessionEventData::ToolResult {
                turn: TurnId::new(1),
                step: StepId::new(1),
                result: ToolResult::text(
                    call_id,
                    fs::read_to_string(workspace.join(file)).unwrap(),
                    false,
                ),
            },
        ));
    }
    events
}

fn sources(messages: &[Message]) -> Vec<String> {
    messages
        .iter()
        .map(|message| match &message.source {
            MessageSource::Plugin { name } => name.clone(),
            other => format!("{other:?}"),
        })
        .collect()
}

#[test]
fn post_compaction_restores_instructions_index_rules_and_files() {
    let temp = tempfile::TempDir::new().unwrap();
    let workspace = temp.path();
    write(&workspace.join("AGENTS.md"), "Always run the gates.");
    write(&workspace.join("src/lib.rs"), "pub fn alpha() {}\n");
    write(
        &workspace.join(".aox/memory/MEMORY.md"),
        "- [Note](note.md) - remember\n",
    );
    write(
        &workspace.join(".aox/memory/note.md"),
        "---\nname: note.md\ndescription: note\ntype: project\n---\nRemember the note.\n",
    );
    write(
        &workspace.join(".aox/rules/rust.md"),
        "---\npaths: [\"src/**\"]\n---\nUse cargo fmt.\n",
    );

    let events = read_events(workspace, &["src/lib.rs"]);
    let surface = SurfaceCache::from_events(&events[..2]).unwrap();
    let messages = post_compact_messages(workspace, &events, surface.rows());

    let sources = sources(&messages);
    assert_eq!(
        sources[..2],
        [
            INSTRUCTIONS_SOURCE.to_string(),
            MEMORY_INDEX_SOURCE.to_string(),
        ]
    );
    assert!(sources[2].starts_with(RULE_SOURCE_PREFIX));
    assert!(sources[2].contains(".aox/rules/rust.md"));
    assert_eq!(sources[3], "aox.context.recent-files");
    assert!(messages[0].text().contains("Always run the gates."));
    assert!(messages[1].text().contains("note.md"));
    assert!(messages[2].text().contains("Use cargo fmt."));
    let files = messages[3].text();
    assert!(files.contains("--- src/lib.rs ---"));
    assert!(files.contains("pub fn alpha() {}"));
}

#[test]
fn retained_tool_results_are_not_restored() {
    let temp = tempfile::TempDir::new().unwrap();
    let workspace = temp.path();
    write(&workspace.join("src/lib.rs"), "pub fn alpha() {}\n");
    let events = read_events(workspace, &["src/lib.rs"]);
    let surface = SurfaceCache::from_events(&events).unwrap();
    let messages = post_compact_messages(workspace, &events, surface.rows());
    assert!(messages.iter().all(|message| message.source
        != MessageSource::Plugin {
            name: "aox.context.recent-files".to_string(),
        }));
}

#[test]
fn recent_files_keep_the_five_most_recent_in_order() {
    let temp = tempfile::TempDir::new().unwrap();
    let workspace = temp.path();
    fs::create_dir(workspace.join(".git")).unwrap();
    let names = (0..7)
        .map(|index| format!("f{index}.txt"))
        .collect::<Vec<_>>();
    for name in &names {
        write(&workspace.join(name), &format!("content of {name}\n"));
    }
    let files = names.iter().map(String::as_str).collect::<Vec<_>>();
    let events = read_events(workspace, &files);
    let surface = SurfaceCache::from_events(&events[..2]).unwrap();
    let messages = post_compact_messages(workspace, &events, surface.rows());
    assert_eq!(messages.len(), 1);
    let text = messages[0].text();
    let mut previous = 0;
    for name in ["f6.txt", "f5.txt", "f4.txt", "f3.txt", "f2.txt"] {
        let position = text.find(&format!("--- {name} ---")).unwrap();
        assert!(position >= previous, "{name} is out of order");
        previous = position;
    }
    assert!(!text.contains("f1.txt"));
    assert!(!text.contains("f0.txt"));
}

#[test]
fn truncated_files_are_bounded() {
    let temp = tempfile::TempDir::new().unwrap();
    let workspace = temp.path();
    fs::create_dir(workspace.join(".git")).unwrap();
    write(&workspace.join("big.txt"), &"x".repeat(25_000));
    let events = read_events(workspace, &["big.txt"]);
    let surface = SurfaceCache::from_events(&events[..2]).unwrap();
    let messages = post_compact_messages(workspace, &events, surface.rows());
    let text = messages[0].text();
    assert!(text.contains("[truncated]"));
    assert!(text.chars().count() < 21_000);
}
