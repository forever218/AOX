use std::sync::Arc;

use aox_agent::{Agent, AgentConfig, MemorySession};
use aox_llm::{LlmAdapter, MockAdapter, MockResponse};
use aox_policy::AllowAllPolicy;
use aox_sandbox::LocalSandbox;
use aox_session::SessionEventData;
use aox_tools::ToolRegistry;
use aox_types::{display_path, ToolCallId, TurnId};
use serde_json::json;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn a_turn_presents_files_and_records_changed_files() {
    let temp = tempfile::TempDir::new().unwrap();
    let mut tools = ToolRegistry::new();
    aox_tools_builtin::register_builtins(&mut tools, Arc::new(LocalSandbox));
    let adapter = Arc::new(MockAdapter::new(vec![
        MockResponse::tool_call(
            ToolCallId::new("call-write").unwrap(),
            "write_file",
            json!({"file_path": "report.txt", "content": "one\ntwo\n"}).to_string(),
        ),
        MockResponse::tool_call(
            ToolCallId::new("call-present").unwrap(),
            "present",
            json!({"files": [{"path": "report.txt", "description": "final report"}]}).to_string(),
        ),
        MockResponse::text("done"),
    ]));
    let agent = Agent::new(
        adapter.clone() as Arc<dyn LlmAdapter>,
        tools,
        Arc::new(AllowAllPolicy),
        AgentConfig::default(),
    );
    let mut session = MemorySession::new(temp.path().to_string_lossy().into_owned());
    agent
        .run_turn(
            &mut session,
            "make a report",
            CancellationToken::new(),
            None,
        )
        .await
        .unwrap();

    let events = session.events_snapshot();
    let changes = events
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::WorkspaceChanges { summary } => Some(summary.clone()),
            _ => None,
        })
        .expect("workspace changes");
    assert_eq!(changes.turn, TurnId::new(1));
    assert_eq!(changes.total, 1);
    assert_eq!(changes.files[0].path, "report.txt");
    assert_eq!(changes.files[0].display, "report.txt");
    assert_eq!((changes.added, changes.deleted), (2, 0));

    let delivery = events
        .iter()
        .find_map(|event| match &event.data {
            SessionEventData::DeliverablePresented {
                turn,
                call_id,
                files,
            } => Some((*turn, call_id.clone(), files.clone())),
            _ => None,
        })
        .expect("presented delivery");
    assert_eq!(delivery.0, TurnId::new(1));
    assert_eq!(delivery.1.to_string(), "call-present");
    assert_eq!(delivery.2.len(), 1);
    assert_eq!(
        delivery.2[0].path,
        display_path(&temp.path().join("report.txt").canonicalize().unwrap())
    );
    assert_eq!(delivery.2[0].description.as_deref(), Some("final report"));

    assert!(events.iter().all(|event| {
        !matches!(
            event.data,
            SessionEventData::DeliverablePresented { .. }
                | SessionEventData::WorkspaceChanges { .. }
        ) || event.surface.is_none()
    }));

    let requests = adapter.requests();
    let last = requests.last().expect("final request");
    assert!(last
        .messages
        .iter()
        .flat_map(|message| &message.content)
        .all(|block| block
            .as_text()
            .is_none_or(|text| !text.contains("workspace_changes"))));
}
