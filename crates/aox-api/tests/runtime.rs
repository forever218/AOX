use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use aox_api::{
    CoreHandle, CoreSettings, MessageSource, PermissionMode, RuntimeBuilder, WorkspaceProvider,
};
use aox_compact::{CompactionPolicy, CompactionProvider};
use aox_llm::{MockAdapter, MockResponse};
use aox_memory::{MemoryProvider, SessionMemoryWrite};
use aox_prompt::{ContextProvider, ContextRegistry, Prompt, PromptFacts, PromptProvider};
use aox_sandbox::{ConfinedArgv, SandboxError, SandboxExecutionPolicy, SandboxProvider};
use aox_session::{Access, SessionEvent, SessionEventData, SessionHandle, SessionStore};
use aox_session_jsonl::JsonlSessionStore;
use aox_types::{ContentBlock, Message, MessageRole, ToolCallId};
use tempfile::TempDir;

#[derive(Default)]
struct RecordingSandbox {
    calls: AtomicUsize,
}

impl SandboxProvider for RecordingSandbox {
    fn name(&self) -> &str {
        "recording"
    }

    fn available(&self) -> bool {
        true
    }

    fn confine(
        &self,
        _argv: &[String],
        _policy: &SandboxExecutionPolicy,
    ) -> Result<ConfinedArgv, SandboxError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(SandboxError::Unavailable)
    }
}

#[derive(Default)]
struct NeverCompact {
    consulted: AtomicUsize,
}

impl CompactionProvider for NeverCompact {
    fn should_compact(
        &self,
        _policy: &CompactionPolicy,
        _tokens: u64,
        _context_window: u64,
        _max_output_tokens: u64,
    ) -> bool {
        self.consulted.fetch_add(1, Ordering::SeqCst);
        false
    }
}

#[derive(Default)]
struct ScriptedMemory {
    instruction_calls: AtomicUsize,
    index_calls: AtomicUsize,
    recall_calls: AtomicUsize,
    writes: AtomicUsize,
}

impl MemoryProvider for ScriptedMemory {
    fn project_instructions(&self, _workspace: &Path) -> Option<String> {
        self.instruction_calls.fetch_add(1, Ordering::SeqCst);
        Some("MOCK PROJECT INSTRUCTIONS".to_string())
    }

    fn index_messages(&self, _workspace: &Path) -> Vec<Message> {
        self.index_calls.fetch_add(1, Ordering::SeqCst);
        vec![Message::new(
            MessageRole::User,
            MessageSource::Plugin {
                name: "aox.context.memory-index".to_string(),
            },
            vec![aox_types::ContentBlock::text("MOCK MEMORY INDEX")],
        )]
    }

    fn recall(&self, _workspace: &Path, _query: &str) -> Option<Message> {
        self.recall_calls.fetch_add(1, Ordering::SeqCst);
        Some(Message::new(
            MessageRole::User,
            MessageSource::Plugin {
                name: "aox.context.memory-recall".to_string(),
            },
            vec![ContentBlock::text("MOCK RECALL")],
        ))
    }

    fn write_session_memory_if_changed(
        &self,
        _session_dir: &Path,
        _events: &[SessionEvent],
    ) -> std::io::Result<Option<SessionMemoryWrite>> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(None)
    }
}

struct FixedContext;

impl ContextProvider for FixedContext {
    fn name(&self) -> &str {
        "mock-context"
    }

    fn order(&self) -> u32 {
        1
    }

    fn collect(&self, _input: &aox_prompt::ContextInput) -> Result<Option<String>, String> {
        Ok(Some("MOCK CONTEXT ITEM".to_string()))
    }
}

#[derive(Default)]
struct FixedPrompt {
    calls: AtomicUsize,
}

impl PromptProvider for FixedPrompt {
    fn system_prompt(&self, _facts: &PromptFacts<'_>) -> Prompt {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Prompt {
            sections: Vec::new(),
            text: "MOCK SYSTEM PROMPT".to_string(),
            cache_boundary: None,
        }
    }

    fn context_registry(&self) -> ContextRegistry {
        ContextRegistry::new(vec![Arc::new(FixedContext)])
    }
}

struct FixedWorkspace {
    root: PathBuf,
    calls: AtomicUsize,
}

impl WorkspaceProvider for FixedWorkspace {
    fn project_root(&self, _requested: &Path) -> PathBuf {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.root.clone()
    }
}

#[tokio::test]
async fn an_all_mock_runtime_assembles_and_runs_a_turn() {
    let temp = TempDir::new().unwrap();
    let requested = temp.path().join("requested");
    let mapped = temp.path().join("mapped");
    std::fs::create_dir_all(&mapped).unwrap();
    let root = temp.path().join("sessions");

    let adapter = Arc::new(MockAdapter::new(vec![
        MockResponse::tool_call(
            ToolCallId::new("call-1").unwrap(),
            "shell",
            r#"{"command":"echo mock"}"#,
        ),
        MockResponse::text("done"),
    ]));
    let sandbox = Arc::new(RecordingSandbox::default());
    let compaction = Arc::new(NeverCompact::default());
    let memory = Arc::new(ScriptedMemory::default());
    let prompt = Arc::new(FixedPrompt::default());
    let workspace_provider = Arc::new(FixedWorkspace {
        root: mapped.clone(),
        calls: AtomicUsize::new(0),
    });
    let builder = RuntimeBuilder::new()
        .with_adapter(adapter.clone())
        .with_sandbox(sandbox.clone())
        .with_compaction(compaction.clone())
        .with_memory(memory.clone())
        .with_prompt(prompt.clone())
        .with_workspace(workspace_provider.clone());
    let settings = CoreSettings {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        workspace: requested.clone(),
        trust_project: true,
        permission_mode: PermissionMode::BypassPermissions,
        compaction: CompactionPolicy {
            enabled: true,
            trigger_tokens: Some(1),
            retain_percent: 100,
            max_summary_tokens: 100,
        },
        ..CoreSettings::default()
    };

    let core = CoreHandle::open_local_with_builder(
        &root,
        None,
        requested.to_string_lossy(),
        &settings,
        builder,
    )
    .unwrap();
    assert_eq!(
        core.runtime_context().project_origin,
        mapped.to_string_lossy(),
        "a new session is rooted at the provider's project root"
    );
    assert!(
        core.diagnostics().sandbox_available,
        "the builder's sandbox provider drives diagnostics"
    );
    let id = core.session_id();
    core.submit("go").unwrap();
    core.when_idle().await.unwrap();
    core.shutdown().unwrap();

    // Each provider was consulted by the assembled runtime, not a global.
    assert!(workspace_provider.calls.load(Ordering::SeqCst) >= 1);
    assert!(memory.instruction_calls.load(Ordering::SeqCst) >= 1);
    assert!(memory.index_calls.load(Ordering::SeqCst) >= 1);
    assert!(memory.recall_calls.load(Ordering::SeqCst) >= 1);
    assert!(memory.writes.load(Ordering::SeqCst) >= 1);
    assert!(prompt.calls.load(Ordering::SeqCst) >= 1);
    assert!(compaction.consulted.load(Ordering::SeqCst) >= 1);
    assert_eq!(sandbox.calls.load(Ordering::SeqCst), 1);

    let requests = adapter.requests();
    assert!(requests.len() >= 2);
    assert_eq!(requests[0].system.as_deref(), Some("MOCK SYSTEM PROMPT"));

    let mut read = JsonlSessionStore::new(&root)
        .open(id, Access::Read)
        .unwrap();
    let events = read.read_all().unwrap();
    assert!(
        events.iter().any(|event| matches!(
            &event.data,
            SessionEventData::ToolResult { result, .. }
                if result.is_error && result.text_content().contains("sandbox is unavailable")
        )),
        "the shell call failed through the injected sandbox"
    );
    assert!(
        events.iter().any(|event| matches!(
            &event.data,
            SessionEventData::ContextSnapshot { message, .. }
                if message.text().contains("MOCK CONTEXT ITEM")
        )),
        "the prompt provider's context registry supplied the snapshot item"
    );
    assert!(
        events.iter().any(|event| matches!(
            &event.data,
            SessionEventData::UserMessage { message }
                if message.text() == "MOCK RECALL"
        )),
        "the memory provider supplied the recall message"
    );
    assert!(
        events
            .iter()
            .all(|event| !matches!(event.data, SessionEventData::CompactionStart { .. })),
        "the injected compaction provider disabled auto-compaction"
    );
}

#[tokio::test]
async fn a_host_agent_memory_provider_reaches_the_core() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let root = temp.path().join("sessions");
    let settings = CoreSettings {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        workspace: workspace.clone(),
        ..CoreSettings::default()
    };
    let memory = Arc::new(ScriptedMemory::default());
    let agent = aox_api::local_agent(
        Arc::new(MockAdapter::new(vec![MockResponse::text("ok")])),
        &settings,
    )
    .unwrap()
    .with_memory_provider(memory.clone());
    let store = JsonlSessionStore::new(&root);
    let header = aox_session::SessionHeader::new(workspace.to_string_lossy());
    let id = header.id;
    store.create(header).unwrap();
    let core = CoreHandle::open_jsonl(store, id, agent).unwrap();
    core.submit("go").unwrap();
    core.when_idle().await.unwrap();
    core.shutdown().unwrap();
    assert!(
        memory.writes.load(Ordering::SeqCst) >= 1,
        "the core used the host agent's memory provider for session memory"
    );
}

#[tokio::test]
async fn a_large_skill_catalog_is_bounded_and_unchanged_catalogs_are_not_resent() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let skills = workspace.join(".aox/skills");
    for index in 0..64 {
        let directory = skills.join(format!("s{index}"));
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(
            directory.join("SKILL.md"),
            format!(
                "---\nname: skill-{index}\ndescription: {}\n---\nBody {index}.\n",
                "d".repeat(180)
            ),
        )
        .unwrap();
    }
    let adapter = Arc::new(MockAdapter::new(vec![
        MockResponse::text("first"),
        MockResponse::text("second"),
    ]));
    let settings = CoreSettings {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        workspace: workspace.clone(),
        trust_project: true,
        permission_mode: PermissionMode::BypassPermissions,
        subagent_enabled: false,
        ..CoreSettings::default()
    };
    let core = CoreHandle::open_local_with_builder(
        temp.path().join("sessions"),
        None,
        workspace.to_string_lossy(),
        &settings,
        RuntimeBuilder::new().with_adapter(adapter.clone()),
    )
    .unwrap();
    let id = core.session_id();
    core.submit("one").unwrap();
    core.when_idle().await.unwrap();
    assert!(adapter
        .requests()
        .first()
        .is_some_and(|request| request.tools.iter().any(|tool| tool.name == "skill")));
    core.submit("two").unwrap();
    core.when_idle().await.unwrap();
    core.shutdown().unwrap();

    let mut read = JsonlSessionStore::new(temp.path().join("sessions"))
        .open(id, Access::Read)
        .unwrap();
    let events = read.read_all().unwrap();
    let snapshots = events
        .iter()
        .filter_map(|event| match &event.data {
            SessionEventData::ContextSnapshot { message, .. } => Some(message),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        snapshots.len(),
        1,
        "an unchanged catalog must not produce a second snapshot"
    );
    let text = snapshots[0].text();
    let skill_lines = text
        .lines()
        .filter(|line| line.trim_start().starts_with("- skill-"))
        .collect::<Vec<_>>();
    let bytes = skill_lines.iter().map(|line| line.len() + 1).sum::<usize>();
    assert!(bytes <= aox_skills::MAX_CATALOG_BYTES, "{bytes}");
    assert!(text.contains("[skill catalog truncated]"));
    assert!(text.contains("- skill-0:"));
}
