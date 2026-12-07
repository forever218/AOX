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

#[derive(Default)]
struct RecordingPolicy {
    checks: AtomicUsize,
}

impl aox_policy::Policy for RecordingPolicy {
    fn check(&self, request: &aox_policy::PolicyRequest) -> aox_types::PermissionDecision {
        self.checks.fetch_add(1, Ordering::SeqCst);
        if request.tool_name == "custom_echo" {
            aox_types::PermissionDecision::Ask {
                reason: "embedder policy requires approval".to_string(),
            }
        } else {
            aox_types::PermissionDecision::Allow {
                updated_input: None,
            }
        }
    }
}

struct CustomEchoTool;

impl aox_tools::Tool for CustomEchoTool {
    fn spec(&self) -> aox_tools::ToolSpec {
        aox_tools::ToolSpec::new(
            aox_types::ToolSchema::new(
                "custom_echo",
                "custom embedder tool",
                serde_json::json!({"type": "object"}),
            ),
            false,
        )
    }

    fn execute<'a>(
        &'a self,
        _input: serde_json::Value,
        context: aox_tools::ToolContext,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<aox_types::ToolResult, aox_tools::ToolError>>
                + Send
                + 'a,
        >,
    > {
        Box::pin(async move {
            Ok(aox_types::ToolResult::text(
                context.call_id,
                "custom-tool-ok",
                false,
            ))
        })
    }
}

struct CustomToolContributor;

impl aox_api::ToolContributor for CustomToolContributor {
    fn contribute(&self, registry: &mut aox_tools::ToolRegistry) {
        registry.register(Arc::new(CustomEchoTool));
    }
}

#[derive(Default)]
struct RecordingApproval {
    calls: AtomicUsize,
}

impl aox_agent::ApprovalGate for RecordingApproval {
    fn request<'a>(
        &'a self,
        _request: &'a aox_types::ApprovalRequest,
        _cancel: &'a tokio_util::sync::CancellationToken,
    ) -> aox_agent::ApprovalFuture<'a> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move { aox_types::ApprovalOutcome::AllowedOnce })
    }
}

struct InMemorySessionProvider {
    calls: AtomicUsize,
    last_events: Arc<std::sync::Mutex<Vec<SessionEvent>>>,
}

struct SharedMemorySession {
    inner: aox_agent::MemorySession,
    snapshot_sink: Arc<std::sync::Mutex<Vec<SessionEvent>>>,
}

impl aox_agent::AgentSession for SharedMemorySession {
    fn header(&self) -> &aox_session::SessionHeader {
        self.inner.header()
    }

    fn events(&mut self) -> Result<Vec<SessionEvent>, aox_agent::AgentError> {
        self.inner.events()
    }

    fn append(
        &mut self,
        events: &[aox_session::NewSessionEvent],
    ) -> Result<Vec<SessionEvent>, aox_agent::AgentError> {
        let out = self.inner.append(events)?;
        *self.snapshot_sink.lock().unwrap() = self.inner.events_snapshot().to_vec();
        Ok(out)
    }

    fn flush(&mut self) -> Result<(), aox_agent::AgentError> {
        self.inner.flush()
    }
}

impl aox_api::SessionProvider for InMemorySessionProvider {
    fn open(
        &self,
        _session_root: &Path,
        target: &aox_api::SessionOpenTarget,
        cwd: &str,
        profile: Option<&str>,
        _read_only: bool,
    ) -> Result<aox_api::OpenedSession, aox_api::CoreError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut header = aox_session::SessionHeader::new(cwd);
        if let aox_api::SessionOpenTarget::Create(id) | aox_api::SessionOpenTarget::Open(id) =
            target
        {
            header.id = *id;
        }
        header.profile = profile.map(ToOwned::to_owned);
        Ok(aox_api::OpenedSession {
            session: Box::new(SharedMemorySession {
                inner: aox_agent::MemorySession::from_events(header, Vec::new()),
                snapshot_sink: self.last_events.clone(),
            }),
            recovery: Default::default(),
            file_history_path: None,
            team_path: None,
        })
    }
}

#[derive(Default)]
struct CustomSubagent {
    starts: AtomicUsize,
}

impl aox_subagent::SubagentProvider for CustomSubagent {
    fn start<'a>(
        &'a self,
        request: aox_subagent::SubagentStartRequest,
    ) -> aox_subagent::SubagentFuture<'a> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            let (tx, rx) = tokio::sync::oneshot::channel();
            let child_id = aox_types::SessionId::new();
            let child_name = request
                .name
                .clone()
                .unwrap_or_else(|| "custom-child".to_string());
            let _ = tx.send(aox_subagent::SubagentResult {
                child_id,
                name: child_name.clone(),
                output: "custom-subagent-done".to_string(),
                structured: None,
                usage: Default::default(),
                tool_uses: 0,
                stop_reason: aox_subagent::SubagentStopReason::Completed,
                duration: std::time::Duration::from_millis(1),
                run_seq: 1,
            });
            Ok(aox_subagent::SubagentRun {
                child_id,
                name: child_name,
                cancel: tokio_util::sync::CancellationToken::new(),
                result: rx,
            })
        })
    }
}

#[derive(Default)]
struct RecordingPresenter {
    core_events: AtomicUsize,
    session_events: AtomicUsize,
}

impl aox_api::PresenterSink for RecordingPresenter {
    fn on_core_event(&self, _event: &aox_api::CoreEvent) {
        self.core_events.fetch_add(1, Ordering::SeqCst);
    }

    fn on_session_event(&self, _event: &SessionEvent) {
        self.session_events.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn g1_embedder_can_replace_policy_tools_approval_session_subagent_and_presenter() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let policy = Arc::new(RecordingPolicy::default());
    let tools = Arc::new(CustomToolContributor);
    let approval = Arc::new(RecordingApproval::default());
    let recorded_events = Arc::new(std::sync::Mutex::new(Vec::new()));
    let session = Arc::new(InMemorySessionProvider {
        calls: AtomicUsize::new(0),
        last_events: recorded_events.clone(),
    });
    let subagent = Arc::new(CustomSubagent::default());
    let presenter = Arc::new(RecordingPresenter::default());

    let adapter = Arc::new(MockAdapter::new(vec![
        MockResponse::tool_call(ToolCallId::new("call-custom").unwrap(), "custom_echo", "{}"),
        MockResponse::tool_call(
            ToolCallId::new("call-subagent").unwrap(),
            "task",
            r#"{"prompt":"run custom child"}"#,
        ),
        MockResponse::text("all custom slots succeeded"),
    ]));
    let builder = RuntimeBuilder::new()
        .with_adapter(adapter.clone())
        .with_policy(policy.clone())
        .with_tools(tools)
        .with_approval(approval.clone())
        .with_session_store(session.clone())
        .with_subagent(subagent.clone())
        .with_presenter(presenter.clone());

    let settings = CoreSettings {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        workspace: workspace.clone(),
        trust_project: true,
        subagent_enabled: true,
        ..CoreSettings::default()
    };
    let core = CoreHandle::open_local_with_builder(
        temp.path().join("unused-session-root"),
        None,
        workspace.to_string_lossy(),
        &settings,
        builder,
    )
    .unwrap();
    core.submit("exercise all embedder slots").unwrap();
    core.when_idle().await.unwrap();
    core.shutdown().unwrap();

    assert!(policy.checks.load(Ordering::SeqCst) >= 1);
    assert_eq!(approval.calls.load(Ordering::SeqCst), 1);
    assert_eq!(session.calls.load(Ordering::SeqCst), 1);
    assert_eq!(subagent.starts.load(Ordering::SeqCst), 1);
    assert!(presenter.core_events.load(Ordering::SeqCst) >= 1);
    assert!(presenter.session_events.load(Ordering::SeqCst) >= 1);

    let events = recorded_events.lock().unwrap();
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::ToolResult { result, .. }
            if !result.is_error && result.text_content() == "custom-tool-ok"
    )));
    assert!(events.iter().any(|event| matches!(
        &event.data,
        SessionEventData::ToolResult { result, .. }
            if !result.is_error && result.text_content().contains("custom-subagent-done")
    )));
}
