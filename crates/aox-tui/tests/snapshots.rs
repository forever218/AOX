use aox_api::{
    AgentStatus, ApprovalId, ApprovalView, ContentBlock, ConversationView, CoreEvent,
    DiagnosticsView, DiffKind, DiffLine, DiffView, ErrorCode, LifecycleEntry, Message, Notice,
    PrunePreview, RecoveryReport, SelectionView, SessionId, SessionSummary, StreamDelta,
    TokenUsage, ToolCallId, ToolCardStatus, ToolCardView, TurnId,
};
use aox_i18n::{I18n, Locale};
use aox_tui::app::App;
use aox_tui::keymap::Action;
use aox_tui::screens;
use aox_types::EventSeq;
use aox_types::JobOutputInfo;
use aox_ui::{ActivityTab, ConfirmModel, ExtensionTab, NoticeLevel};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn app() -> App {
    App::new(I18n::new(Locale::EnUs).unwrap())
}

fn draw(app: &mut App, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|frame| screens::render(frame, app)).unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}

fn session_id() -> SessionId {
    "00000000-0000-0000-0000-000000000001".parse().unwrap()
}

fn empty_view(messages: Vec<Message>) -> ConversationView {
    ConversationView {
        session_id: session_id(),
        messages: messages.into(),
        status: AgentStatus::Idle,
        last_error: None,
        last_turn_end: None,
        queued_inputs: 0,
        usage: TokenUsage::default(),
        tool_cards: std::sync::Arc::new(Vec::new()),
        pending_approval: None,
        pending_question: None,
        goal: None,
    }
}

#[test]
fn snapshot_empty_shell() {
    let mut app = app();
    insta::assert_snapshot!("empty_shell", draw(&mut app, 80, 24));
}

#[test]
fn snapshot_transcript() {
    let mut app = app();
    let mut assistant = Message::assistant(
        "Here is the plan:\n\n1. Read the file\n2. Apply the edit\n\n```rust\nfn main() {}\n```",
        "mock",
        "mock-1",
    );
    assistant.content.push(ContentBlock::Reasoning {
        text: "I should inspect the file first.".to_string(),
        signature: None,
    });
    app.apply_event(CoreEvent::Conversation(empty_view(vec![
        Message::user("fix the parser"),
        assistant,
    ])));
    app.apply_event(CoreEvent::Stream(StreamDelta::Text(
        "Working on the change".to_string(),
    )));
    insta::assert_snapshot!("transcript", draw(&mut app, 80, 24));
}

fn plan_snapshot() -> aox_api::ProjectionSnapshot {
    aox_api::ProjectionSnapshot {
        as_of_seq: EventSeq::new(0),
        values: [(
            "todos".to_string(),
            serde_json::json!([
                {"content": "Read parser", "status": "completed"},
                {"content": "Apply edit", "status": "in_progress"},
                {"content": "Run tests", "status": "pending"}
            ]),
        )]
        .into_iter()
        .collect(),
    }
}

#[test]
fn plan_sidebar_shows_the_todo_projection() {
    let mut app = app();
    app.apply_event(CoreEvent::Projections(plan_snapshot()));
    let screen = draw(&mut app, 100, 24);
    assert!(screen.contains("Plan"));
    assert!(screen.contains("[x] Read parser"));
    assert!(screen.contains("[~] Apply edit"));
    assert!(screen.contains("[ ] Run tests"));
}

#[test]
fn a_narrow_terminal_keeps_the_plan_sidebar_hidden() {
    let mut app = app();
    app.apply_event(CoreEvent::Projections(plan_snapshot()));
    let screen = draw(&mut app, 60, 24);
    assert!(!screen.contains("Plan"));
}

#[test]
fn completed_todos_clear_the_plan_sidebar() {
    let mut app = app();
    app.apply_event(CoreEvent::Projections(plan_snapshot()));
    app.apply_event(CoreEvent::Projections(aox_api::ProjectionSnapshot {
        as_of_seq: EventSeq::new(1),
        values: [("todos".to_string(), serde_json::json!([]))]
            .into_iter()
            .collect(),
    }));
    assert!(!draw(&mut app, 100, 24).contains("Plan"));
}

#[test]
fn snapshot_tool_card() {
    let call_id = ToolCallId::new("call-1").unwrap();
    let mut assistant = Message::assistant("Editing the file.", "mock", "mock-1");
    assistant.content.push(ContentBlock::ToolCall {
        id: call_id.clone(),
        name: "edit_file".to_string(),
        arguments: "{}".to_string(),
    });
    let mut view = empty_view(vec![Message::user("fix it"), assistant]);
    view.tool_cards = std::sync::Arc::new(vec![ToolCardView {
        call_id,
        name: "edit_file".to_string(),
        turn: TurnId::new(1),
        step: aox_api::StepId::new(1),
        status: ToolCardStatus::Succeeded,
        input: serde_json::json!({
            "file_path": "src/parser.rs",
            "old_string": "let value = parse(input);",
            "new_string": "let value = parse(input)?;"
        }),
        output: "updated".to_string(),
        output_truncated: false,
        error: None,
        diff: Some(DiffView {
            path: "src/parser.rs".to_string(),
            lines: vec![
                DiffLine {
                    kind: DiffKind::Remove,
                    text: "let value = parse(input);".to_string(),
                    old_line: Some(4),
                    new_line: None,
                },
                DiffLine {
                    kind: DiffKind::Add,
                    text: "let value = parse(input)?;".to_string(),
                    old_line: None,
                    new_line: Some(4),
                },
            ],
            truncated: false,
        }),
    }]);
    let mut app = app();
    app.apply_event(CoreEvent::Conversation(view));
    insta::assert_snapshot!("tool_card", draw(&mut app, 80, 24));
}

#[test]
fn snapshot_approval() {
    let mut app = app();
    let mut view = empty_view(vec![Message::user("run the tests")]);
    view.status = AgentStatus::Running;
    view.pending_approval = Some(ApprovalView {
        id: ApprovalId::new(),
        call_id: ToolCallId::new("call-1").unwrap(),
        tool_name: "shell".to_string(),
        reason: "shell command needs approval".to_string(),
        input: serde_json::json!({"command": "cargo test --workspace"}),
        rule_preview: "shell(cargo test:*)".to_string(),
    });
    app.apply_event(CoreEvent::Conversation(view));
    insta::assert_snapshot!("approval", draw(&mut app, 90, 26));
}

#[test]
fn snapshot_picker_and_prune() {
    let mut app = app();
    app.sessions = vec![
        SessionSummary {
            id: session_id(),
            created_at: 1_700_000_000_000,
            updated_at: 1_700_000_500_000,
            cwd: "E:/alpha".to_string(),
            parent: None,
            title: Some("fix the parser".to_string()),
            message_count: 12,
            bytes: 4_096,
            origin: aox_api::SessionOrigin::User,
            format_version: aox_session::CURRENT_FORMAT_VERSION,
            delegation_depth: 0,
            interpretable: true,
            model: Some(aox_session::ModelSelectionRecord {
                provider_id: "work".to_string(),
                provider_kind: "anthropic".to_string(),
                model_key: "sonnet".to_string(),
                upstream_model: "claude-sonnet-5-5".to_string(),
                reasoning_effort: Some("high".to_string()),
            }),
            archived: false,
            pinned: false,
        },
        SessionSummary {
            id: "00000000-0000-0000-0000-000000000002".parse().unwrap(),
            created_at: 1_699_000_000_000,
            updated_at: 1_699_000_500_000,
            cwd: "E:/beta".to_string(),
            parent: Some(session_id()),
            title: Some("add a test".to_string()),
            message_count: 4,
            bytes: 1_024,
            origin: aox_api::SessionOrigin::Fork,
            format_version: aox_session::CURRENT_FORMAT_VERSION,
            delegation_depth: 0,
            interpretable: true,
            model: None,
            archived: false,
            pinned: false,
        },
    ];
    app.picker = Some(aox_tui::app::SessionPicker::default());
    insta::assert_snapshot!("picker", draw(&mut app, 100, 28));

    let picker = app.picker.as_mut().unwrap();
    picker.confirming_prune = true;
    picker.prune = Some(PrunePreview {
        sessions: app.sessions.clone(),
        total_bytes: 5_120,
    });
    insta::assert_snapshot!("prune_preview", draw(&mut app, 100, 28));
}

#[test]
fn snapshot_help_palette_settings_diagnostics() {
    let mut app = app();
    app.open_surface(aox_ui::Surface::Help);
    insta::assert_snapshot!("help", draw(&mut app, 80, 24));

    app.close_surface(aox_ui::Surface::Help);
    app.handle_action(aox_tui::keymap::Action::PaletteOpen);
    insta::assert_snapshot!("palette", draw(&mut app, 80, 24));

    app.palette = None;
    app.diagnostics = DiagnosticsView {
        session_id: session_id(),
        provider: "anthropic".to_string(),
        model: "claude-sonnet-5".to_string(),
        base_url: Some("https://api.anthropic.com".to_string()),
        workspace: "E:/work".to_string(),
        session_root: "E:/work/.aox/sessions".to_string(),
        permission_mode: "default".to_string(),
        sandbox_mode: "workspace_write".to_string(),
        workspace_trusted: true,
        ..DiagnosticsView::default()
    };
    app.open_surface(aox_ui::Surface::Settings);
    insta::assert_snapshot!("settings", draw(&mut app, 80, 24));

    app.close_surface(aox_ui::Surface::Settings);
    app.open_surface(aox_ui::Surface::Diagnostics);
    insta::assert_snapshot!("diagnostics", draw(&mut app, 80, 24));
}

#[test]
fn snapshot_search_and_mention_surfaces() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    let mut search_app = app();
    search_app.messages = std::sync::Arc::new(vec![
        Message::user("message alpha"),
        Message::user("other text"),
    ]);
    let _ = draw(&mut search_app, 90, 26);
    search_app.handle_action(Action::SearchOpen);
    for character in "message".chars() {
        search_app.handle_key(KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE));
    }
    insta::assert_snapshot!("search_overlay", draw(&mut search_app, 90, 26));

    let temp = tempfile::TempDir::new().unwrap();
    std::fs::create_dir_all(temp.path().join("src")).unwrap();
    std::fs::write(temp.path().join("src/app.rs"), "").unwrap();
    let mut mention_app = app();
    mention_app.working_directory = temp.path().display().to_string();
    mention_app.diagnostics.workspace = temp.path().display().to_string();
    for character in "@app".chars() {
        mention_app.handle_key(KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE));
    }
    mention_app.working_directory = "workspace".to_string();
    mention_app.diagnostics.workspace = "workspace".to_string();
    insta::assert_snapshot!("mention_overlay", draw(&mut mention_app, 90, 26));
}

#[test]
fn snapshot_recovery_banner() {
    let mut app = app();
    app.recovery = RecoveryReport {
        interrupted_turn: true,
        closed_tool_calls: 2,
        closed_approvals: 1,
        closed_compaction: false,
        truncated_tail_bytes: 12,
    };
    app.recovery_banner = true;
    app.apply_event(CoreEvent::Conversation(empty_view(vec![Message::user(
        "continue after the crash",
    )])));
    insta::assert_snapshot!("recovery", draw(&mut app, 90, 24));
}

#[test]
fn snapshots_are_locale_independent_by_state() {
    let mut app = app();
    let mut view = empty_view(vec![Message::user("hello")]);
    view.status = AgentStatus::Idle;
    app.apply_event(CoreEvent::Conversation(view));
    let english = draw(&mut app, 80, 24);
    app.handle_action(aox_tui::keymap::Action::SettingsOpen);
    app.handle_action(aox_tui::keymap::Action::Char('l'));
    app.handle_action(aox_tui::keymap::Action::Escape);
    assert_eq!(app.i18n.locale(), Locale::ZhCn);
    let chinese = draw(&mut app, 80, 24);
    assert_ne!(english, chinese);
}

#[test]
fn snapshot_error_details() {
    let mut app = app();
    app.error = Some(Notice::new(ErrorCode::SessionOpen, "io failed"));
    app.handle_action(Action::ErrorDetails);
    insta::assert_snapshot!("error_details", draw(&mut app, 80, 24));
}

#[test]
fn snapshot_wide_transcript() {
    let mut app = app();
    app.apply_event(CoreEvent::Conversation(empty_view(vec![
        Message::assistant(
            "# Result\n\n- first item\n- second item with `code`\n\n> quoted note",
            "mock",
            "mock-1",
        ),
    ])));
    insta::assert_snapshot!("transcript_wide", draw(&mut app, 120, 40));
}

fn catalog() -> aox_api::ProviderCatalogView {
    use aox_api::{
        CredentialInfo, CredentialSource, ModelPriceView, ModelSelection, ModelSource, ModelStatus,
        ModelView, ProviderAuth, ProviderStatus, ProviderView,
    };
    let model = |key: &str, name: &str, window: u64| ModelView {
        key: key.to_string(),
        model: format!("{key}-upstream"),
        display_name: name.to_string(),
        context_window: window,
        max_output_tokens: 8_192,
        image_input: true,
        reasoning_efforts: vec!["low".to_string(), "high".to_string()],
        default_reasoning: Some("high".to_string()),
        price: Some(ModelPriceView {
            input: 1.0,
            output: 2.0,
            cache_write: 0.0,
            cache_read: 0.0,
        }),
        status: ModelStatus::Available,
        source: ModelSource::Config,
    };
    aox_api::ProviderCatalogView {
        default: Some(ModelSelection {
            provider: "work".to_string(),
            model: "sonnet".to_string(),
            reasoning_effort: Some("high".to_string()),
        }),
        fallback: None,
        failures: Vec::new(),
        providers: vec![
            ProviderView {
                id: "work".to_string(),
                display_name: "Work".to_string(),
                kind: "anthropic".to_string(),
                base_url: None,
                auth: ProviderAuth::Credential,
                status: ProviderStatus::Ready,
                credential: CredentialInfo {
                    configured: true,
                    source: Some(CredentialSource::Stored),
                    writable: true,
                    masked: Some("****".to_string()),
                },
                models: vec![
                    model("sonnet", "Sonnet", 200_000),
                    model("haiku", "Haiku", 200_000),
                ],
            },
            ProviderView {
                id: "local".to_string(),
                display_name: "Local".to_string(),
                kind: "openai-compatible".to_string(),
                base_url: None,
                auth: ProviderAuth::Credential,
                status: ProviderStatus::CredentialMissing,
                credential: CredentialInfo::default(),
                models: vec![model("coder", "Coder", 131_072)],
            },
        ],
    }
}

fn selection_view() -> SelectionView {
    SelectionView {
        selected: Some(aox_session::ModelSelectionRecord {
            provider_id: "work".to_string(),
            provider_kind: "anthropic".to_string(),
            model_key: "sonnet".to_string(),
            upstream_model: "claude-sonnet-5-5".to_string(),
            reasoning_effort: Some("high".to_string()),
        }),
        last_used: None,
        pending: false,
        degraded: None,
    }
}

#[test]
fn snapshot_model_picker_and_providers() {
    let mut app = app();
    app.catalog = Some(catalog());
    app.model_selection = selection_view();
    app.model_picker = Some(aox_tui::model_picker::ModelPicker::new(
        app.catalog.as_ref().unwrap(),
        &app.model_selection,
    ));
    insta::assert_snapshot!("model_picker", draw(&mut app, 100, 30));

    app.model_picker = None;
    app.open_surface(aox_ui::Surface::Providers);
    insta::assert_snapshot!("providers", draw(&mut app, 100, 30));
}

#[test]
fn snapshot_settings_with_core_options() {
    let core = aox_api::CoreHandle::mock().unwrap();
    let mut app = app().with_core(core.clone());
    app.diagnostics.session_id = session_id();
    app.handle_action(Action::SettingsOpen);
    insta::assert_snapshot!("settings_core", draw(&mut app, 100, 32));
    core.shutdown().unwrap();
}

#[test]
fn snapshot_activity_jobs() {
    let mut app = app();
    app.open_activity(ActivityTab::Jobs);
    app.jobs = vec![aox_api::JobView {
        id: "00000000-0000-0000-0000-000000000012".parse().unwrap(),
        kind: "shell".to_string(),
        label: "cargo test --workspace".to_string(),
        status: aox_api::JobStatus::Running,
        progress: Some("42 tests".to_string()),
        detail: None,
        exit_code: None,
        started_at: 0,
        finished_at: None,
        output: JobOutputInfo {
            total: 2048,
            earliest: 0,
            spill_paths: Vec::new(),
        },
    }];
    insta::assert_snapshot!("activity_jobs", draw(&mut app, 100, 30));
}

#[test]
fn snapshot_activity_timeline() {
    let mut app = app();
    app.open_activity(ActivityTab::Timeline);
    app.timeline = vec![
        LifecycleEntry {
            seq: EventSeq::new(3),
            time: 1_700_000_000_000,
            source: "job".to_string(),
            action: "started".to_string(),
            subject: "cargo test --workspace".to_string(),
            status: Some("running".to_string()),
            detail: Some("shell".to_string()),
        },
        LifecycleEntry {
            seq: EventSeq::new(4),
            time: 1_700_000_001_000,
            source: "team".to_string(),
            action: "task_claimed".to_string(),
            subject: "t1".to_string(),
            status: None,
            detail: Some("owner=worker · v2".to_string()),
        },
        LifecycleEntry {
            seq: EventSeq::new(5),
            time: 1_700_000_002_000,
            source: "schedule".to_string(),
            action: "created".to_string(),
            subject: "nightly".to_string(),
            status: Some("active".to_string()),
            detail: Some("at=1700003600000".to_string()),
        },
    ];
    app.timeline_selected = 2;
    insta::assert_snapshot!("activity_timeline", draw(&mut app, 100, 30));
}

#[test]
fn snapshot_extensions_mcp() {
    let mut app = app();
    app.open_extensions(ExtensionTab::Mcp);
    app.mcp_servers = vec![aox_api::McpServerView {
        name: "remote".to_string(),
        connected: true,
        state: "ready".to_string(),
        enabled: true,
        needs_auth: false,
        tools: 3,
        sandbox: "read-only".to_string(),
        error: None,
        auth_url: None,
        oauth_phase: None,
    }];
    insta::assert_snapshot!("extensions_mcp", draw(&mut app, 100, 30));
}

#[test]
fn snapshot_notifications_center() {
    let mut app = app();
    app.apply_event(CoreEvent::Error(Notice::new(
        ErrorCode::LlmError,
        "the provider rejected the request",
    )));
    app.notices
        .push(NoticeLevel::Warning, "approval required", 0);
    app.notices.push(NoticeLevel::Success, "model switched", 0);
    app.open_notifications();
    insta::assert_snapshot!("notifications", draw(&mut app, 100, 30));
}

#[test]
fn snapshot_confirm_dialog() {
    let mut app = app();
    app.confirm = Some(
        ConfirmModel::new(
            "confirm-kill-job-title",
            "Stop cargo test --workspace? Running work is interrupted.",
            aox_ui::ActionRef::new(aox_ui::ActionId::new("job.kill")),
        )
        .destructive(),
    );
    insta::assert_snapshot!("confirm", draw(&mut app, 100, 30));
}
