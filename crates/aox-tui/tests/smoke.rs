use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

use aox_api::{
    AgentStatus, ApprovalId, ApprovalView, ContentBlock, ConversationView, CoreEvent, CoreHandle,
    DiagnosticsView, DiffKind, DiffLine, DiffView, ErrorCode, GoalActivation, GoalId, GoalPhase,
    GoalView, Message, MessageSource, Notice, PermissionMode, QuestionIntent, QuestionView,
    RecoveryReport, SessionId, StepId, StreamDelta, SubagentTaskStatus, SubagentTaskView,
    TokenUsage, ToolCallId, ToolCardError, ToolCardStatus, ToolCardView, TurnId, UserQuestion,
    UserQuestionOption,
};
use aox_config::AoxConfig;
use aox_i18n::{I18n, Locale};
use aox_session::{NewSessionEvent, SessionEventData, SessionHandle, SessionHeader, SessionStore};
use aox_session_jsonl::JsonlSessionStore;
use aox_tui::app::{App, VimMode};
use aox_tui::hits::HitAction;
use aox_tui::keymap::{map_key, map_key_with_question, Action};
use aox_tui::launch::LaunchArgs;
use aox_tui::screens;
use aox_tui::startup;
use aox_tui::theme::Theme;
use aox_types::{JobOutputInfo, ScheduleTarget, ScheduleTiming};
use aox_ui::{ActivityTab, ExtensionTab, NoticeLevel};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::backend::TestBackend;
use ratatui::style::Color;
use ratatui::Terminal;

fn app() -> App {
    App::new(I18n::new(Locale::EnUs).unwrap())
}

fn conversation(messages: Vec<Message>) -> ConversationView {
    ConversationView {
        session_id: SessionId::new(),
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

fn create_session(store: &JsonlSessionStore, cwd: &str, text: &str) -> aox_api::SessionId {
    let mut handle = store.create(SessionHeader::new(cwd)).unwrap();
    handle
        .append(&[NewSessionEvent::visible(SessionEventData::UserMessage {
            message: Message::user(text),
        })])
        .unwrap();
    handle.flush().unwrap();
    let id = handle.header().id;
    handle.close().unwrap();
    id
}

#[test]
fn launch_flags_parse_without_subcommands() {
    let args = LaunchArgs::parse([
        "--session".to_string(),
        "s-1".to_string(),
        "--locale".to_string(),
        "zh-CN".to_string(),
    ])
    .unwrap();
    assert_eq!(args.session.as_deref(), Some("s-1"));
    assert_eq!(args.locale.as_deref(), Some("zh-CN"));
    assert!(LaunchArgs::parse(["serve".to_string()]).is_err());
    assert!(LaunchArgs::parse(["--resume".to_string()]).unwrap().resume);
    assert!(
        LaunchArgs::parse(["--read-only".to_string()])
            .unwrap()
            .read_only
    );
    assert!(aox_tui::launch::help_text().contains("--read-only"));
    assert!(
        LaunchArgs::parse(["--trust-project".to_string()])
            .unwrap()
            .trust_project
    );
    assert!(LaunchArgs::parse(["--unknown".to_string()]).is_err());
}

#[test]
fn actions_and_events_mark_the_app_dirty() {
    let mut app = app();
    app.dirty = false;
    app.apply_event(CoreEvent::Stream(StreamDelta::Text("x".to_string())));
    assert!(app.dirty);
    app.dirty = false;
    app.handle_action(Action::Char('a'));
    assert!(app.dirty);
    app.dirty = false;
    assert!(!app.drain_events());
    assert!(!app.dirty);
}

#[test]
fn function_keys_open_overlays() {
    let f2 = KeyEvent::new(KeyCode::F(2), KeyModifiers::NONE);
    assert_eq!(map_key(f2, false, false, false), Action::OpenSessions);
    let f3 = KeyEvent::new(KeyCode::F(3), KeyModifiers::NONE);
    assert_eq!(map_key(f3, false, false, false), Action::DiagnosticsOpen);
    let f4 = KeyEvent::new(KeyCode::F(4), KeyModifiers::NONE);
    assert_eq!(map_key(f4, false, false, false), Action::SettingsOpen);
    let f5 = KeyEvent::new(KeyCode::F(5), KeyModifiers::NONE);
    assert_eq!(map_key(f5, false, false, false), Action::TasksOpen);
    let f6 = KeyEvent::new(KeyCode::F(6), KeyModifiers::NONE);
    assert_eq!(map_key(f6, false, false, false), Action::ErrorDetails);
    let ctrl_k = KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL);
    assert_eq!(map_key(ctrl_k, false, false, false), Action::PaletteOpen);
    let ctrl_b = KeyEvent::new(KeyCode::Char('b'), KeyModifiers::CONTROL);
    assert_eq!(map_key(ctrl_b, false, false, false), Action::JobsOpen);
    let f7 = KeyEvent::new(KeyCode::F(7), KeyModifiers::NONE);
    assert_eq!(map_key(f7, false, false, false), Action::ScheduleOpen);
}

#[test]
fn schedule_panel_opens_and_closes() {
    let mut app = app();
    app.handle_action(Action::ScheduleOpen);
    assert!(app.surface_open(aox_ui::Surface::Activity));
    assert_eq!(app.activity_tab, ActivityTab::Schedules);
    app.handle_action(Action::Escape);
    assert!(!app.surface_open(aox_ui::Surface::Activity));
}

#[test]
fn key_release_does_not_duplicate_input() {
    let release = KeyEvent::new_with_kind(
        KeyCode::Char('j'),
        KeyModifiers::NONE,
        KeyEventKind::Release,
    );
    assert_eq!(map_key(release, false, false, false), Action::None);
    let press = KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE);
    assert_eq!(map_key(press, false, false, false), Action::Char('j'));
}

#[test]
fn typing_and_help_toggle_work() {
    let mut app = app();
    for character in "hi".chars() {
        app.handle_action(Action::Char(character));
    }
    assert_eq!(app.input, "hi");
    app.handle_action(Action::ToggleHelp);
    assert!(app.surface_open(aox_ui::Surface::Help));
    app.handle_action(Action::CloseHelp);
    assert!(!app.surface_open(aox_ui::Surface::Help));
}

#[test]
fn composer_edits_at_the_cursor_and_pastes() {
    let mut app = app();
    app.handle_action(Action::Char('a'));
    app.handle_action(Action::Char('b'));
    app.handle_action(Action::CursorLeft);
    app.handle_action(Action::Char('X'));
    assert_eq!(app.input, "aXb");
    app.handle_action(Action::CursorHome);
    app.handle_action(Action::Delete);
    assert_eq!(app.input, "Xb");
    app.handle_action(Action::Paste("c\r\nd".to_string()));
    assert_eq!(app.input, "c\ndXb");
    app.handle_action(Action::Newline);
    assert_eq!(app.input, "c\nd\nXb");
    app.handle_action(Action::CursorHome);
    assert_eq!(&app.input[..app.cursor], "c\nd\n");
    app.handle_action(Action::Char('你'));
    assert_eq!(app.input, "c\nd\n你Xb");
}

#[test]
fn composer_strips_controls_and_expands_tabs() {
    let mut app = app();
    app.handle_action(Action::Paste("a\tb\u{1b}c\r\nd".to_string()));
    assert_eq!(app.input, "a    bc\nd");
    assert_eq!(app.cursor, app.input.len());
}

#[test]
fn palette_and_picker_accept_sanitized_paste() {
    let mut app = app();
    app.handle_action(Action::PaletteOpen);
    app.handle_action(Action::Paste("diag\n".to_string()));
    assert_eq!(app.filtered_palette().len(), 1);
    app.handle_action(Action::Escape);

    let temp = tempfile::TempDir::new().unwrap();
    let store = JsonlSessionStore::new(temp.path().join("sessions"));
    create_session(&store, "E:/work", "My title");
    app = app.with_session_root(temp.path().join("sessions"));
    app.open_sessions();
    app.handle_action(Action::Paste("My title\n".to_string()));
    assert_eq!(app.filtered_sessions().len(), 1);
}

#[test]
fn composer_moves_over_grapheme_clusters() {
    let mut app = app();
    app.handle_action(Action::Char('a'));
    app.handle_action(Action::Paste("👩‍💻".to_string()));
    app.handle_action(Action::Char('b'));
    assert_eq!(app.input, "a👩‍💻b");
    app.handle_action(Action::CursorLeft);
    app.handle_action(Action::Backspace);
    assert_eq!(app.input, "ab");
    app.handle_action(Action::Delete);
    assert_eq!(app.input, "a");
    app.handle_action(Action::Paste("👩‍💻".to_string()));
    assert_eq!(app.input, "a👩‍💻");
}

#[test]
fn composer_history_recalls_submitted_inputs() {
    let mut app = app().with_core(aox_api::CoreHandle::mock().unwrap());
    app.handle_action(Action::Char('a'));
    app.submit();
    app.handle_action(Action::Char('b'));
    app.submit();
    app.handle_action(Action::HistoryPrev);
    assert_eq!(app.input, "b");
    app.handle_action(Action::HistoryPrev);
    assert_eq!(app.input, "a");
    app.handle_action(Action::HistoryNext);
    assert_eq!(app.input, "b");
    app.handle_action(Action::HistoryNext);
    assert_eq!(app.input, "");
}

#[test]
fn composer_history_stops_at_the_oldest_entry() {
    let mut app = app().with_core(aox_api::CoreHandle::mock().unwrap());
    app.handle_action(Action::Char('a'));
    app.submit();
    app.handle_action(Action::HistoryPrev);
    assert_eq!(app.input, "a");
    app.handle_action(Action::HistoryPrev);
    assert_eq!(app.input, "a");
    app.handle_action(Action::HistoryNext);
    assert_eq!(app.input, "");
}

#[test]
fn composer_wraps_long_input_and_tracks_the_cursor() {
    let mut app = app();
    app.handle_action(Action::Paste("x".repeat(200)));
    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("xxxx"));
    let cursor = terminal.get_cursor_position().unwrap();
    assert!(
        cursor.y >= 15,
        "cursor row {cursor:?} moved with wrapped input"
    );
    assert!(cursor.x < 80);
    app.handle_action(Action::CursorHome);
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let home = terminal.get_cursor_position().unwrap();
    assert_eq!(home.x, 3);
}

#[test]
fn composer_keeps_the_last_rows_visible_on_a_short_terminal() {
    let mut app = app();
    let input = (0..8)
        .map(|index| format!("l{index}"))
        .collect::<Vec<_>>()
        .join("\n");
    app.input = input;
    app.cursor = app.input.len();
    for height in [12, 15] {
        let backend = TestBackend::new(80, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| screens::render(frame, &mut app))
            .unwrap();
        let text = buffer_text(terminal.backend().buffer());
        assert!(text.contains("l7"), "last line hidden at height {height}");
        let cursor = terminal.get_cursor_position().unwrap();
        assert!(
            cursor.y < height - 3,
            "cursor landed on the footer at height {height}: {cursor:?}"
        );
    }
}

#[test]
fn composer_scrolls_more_than_eight_rows_to_the_cursor() {
    let mut app = app();
    let input = (0..12)
        .map(|index| format!("l{index}"))
        .collect::<Vec<_>>()
        .join(
            "
",
        );
    app.input = input;
    app.cursor = app.input.len();
    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("l11"));
    assert!(!text.contains("l0"));
    let cursor = terminal.get_cursor_position().unwrap();
    assert_eq!(cursor.y, 19);
}

#[test]
fn modified_letters_do_not_trigger_approval_shortcuts() {
    let ctrl_a = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL);
    assert_eq!(map_key(ctrl_a, false, true, false), Action::None);
    let alt_y = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::ALT);
    assert_eq!(map_key(alt_y, false, true, false), Action::None);
    let altgr = KeyEvent::new(
        KeyCode::Char('@'),
        KeyModifiers::CONTROL | KeyModifiers::ALT,
    );
    assert_eq!(map_key(altgr, false, false, false), Action::Char('@'));
    let ctrl_alt_q = KeyEvent::new(
        KeyCode::Char('q'),
        KeyModifiers::CONTROL | KeyModifiers::ALT,
    );
    assert_ne!(map_key(ctrl_alt_q, false, false, false), Action::Quit);
}

#[test]
fn scrolled_transcript_stays_put_while_output_arrives() {
    let mut app = app();
    let mut messages = (0..40)
        .map(|index| Message::user(format!("message {index:02}")))
        .collect::<Vec<_>>();
    app.apply_event(CoreEvent::Conversation(conversation(messages.clone())));
    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let max = app.transcript_max_scroll;
    assert!(max > 3);
    assert!(app.follow_tail);
    app.handle_action(Action::Up);
    assert!(!app.follow_tail);
    let anchor = app.scroll_top;
    assert_eq!(anchor, max - 3);
    messages.push(Message::user("message 40"));
    app.apply_event(CoreEvent::Conversation(conversation(messages)));
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    assert_eq!(app.scroll_top, anchor);
    assert!(!app.follow_tail);
    let text = buffer_text(terminal.backend().buffer());
    assert!(!text.contains("message 40"));
    app.handle_action(Action::Down);
    app.handle_action(Action::Down);
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("message 40"));
}

#[test]
fn context_attachments_are_hidden_and_subagent_notices_are_labeled() {
    let mut app = app();
    app.apply_event(CoreEvent::Conversation(conversation(vec![
        Message::new(
            aox_api::MessageRole::User,
            MessageSource::Plugin {
                name: "aox.context.instructions".to_string(),
            },
            vec![ContentBlock::text("HIDDEN INSTRUCTIONS")],
        ),
        Message::user("hello"),
        Message::new(
            aox_api::MessageRole::User,
            MessageSource::Plugin {
                name: "aox.subagent".to_string(),
            },
            vec![ContentBlock::text("child finished")],
        ),
    ])));
    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(!text.contains("HIDDEN INSTRUCTIONS"));
    assert!(text.contains("Subagent: child finished"));
}

#[test]
fn conversation_events_update_the_transcript() {
    let mut app = app();
    app.apply_event(CoreEvent::Conversation(ConversationView {
        session_id: SessionId::new(),
        messages: vec![Message::user("hello")].into(),
        status: AgentStatus::Running,
        last_error: None,
        last_turn_end: None,
        queued_inputs: 0,
        usage: TokenUsage::default(),
        tool_cards: std::sync::Arc::new(Vec::new()),
        pending_approval: None,
        pending_question: None,
        goal: None,
    }));
    assert_eq!(app.messages.len(), 1);
    assert_eq!(app.status, AgentStatus::Running);
}

#[test]
fn live_stream_text_renders_and_clears_on_commit() {
    let mut app = app();
    app.apply_event(CoreEvent::Stream(StreamDelta::Text(
        "live text".to_string(),
    )));
    app.apply_event(CoreEvent::Stream(StreamDelta::ToolCall(
        "read_file".to_string(),
    )));
    app.apply_event(CoreEvent::Stream(StreamDelta::ToolProgress {
        call_id: ToolCallId::new("call-1").unwrap(),
        tool: "shell".to_string(),
        message: "halfway".to_string(),
    }));
    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("live text"));
    assert!(text.contains("shell: halfway"));
    app.apply_event(CoreEvent::Conversation(ConversationView {
        session_id: SessionId::new(),
        messages: vec![Message::assistant("done", "mock", "mock-1")].into(),
        status: AgentStatus::Idle,
        last_error: None,
        last_turn_end: None,
        queued_inputs: 0,
        usage: TokenUsage::default(),
        tool_cards: std::sync::Arc::new(Vec::new()),
        pending_approval: None,
        pending_question: None,
        goal: None,
    }));
    assert!(app.stream_text.is_empty());
    assert!(app.tool_activity.is_none());
}

#[test]
fn turn_end_reason_is_visible_after_a_turn() {
    let mut app = app();
    app.apply_event(CoreEvent::Conversation(ConversationView {
        session_id: SessionId::new(),
        messages: std::sync::Arc::new(Vec::new()),
        status: AgentStatus::Idle,
        last_error: None,
        last_turn_end: Some(aox_api::TurnEndReason::Aborted {
            reason: aox_api::AbortReason::Interrupt,
        }),
        queued_inputs: 0,
        usage: TokenUsage::default(),
        tool_cards: std::sync::Arc::new(Vec::new()),
        pending_approval: None,
        pending_question: None,
        goal: None,
    }));
    assert_eq!(app.turn_end_text().as_deref(), Some("Turn cancelled"));
}

#[test]
fn turn_end_error_uses_the_localized_condition_key() {
    let mut app = app();
    app.apply_event(CoreEvent::Conversation(ConversationView {
        session_id: SessionId::new(),
        messages: std::sync::Arc::new(Vec::new()),
        status: AgentStatus::Idle,
        last_error: None,
        last_turn_end: Some(aox_api::TurnEndReason::Error {
            code: "RATE_LIMIT".to_string(),
            message: "slow down".to_string(),
        }),
        queued_inputs: 0,
        usage: TokenUsage::default(),
        tool_cards: std::sync::Arc::new(Vec::new()),
        pending_approval: None,
        pending_question: None,
        goal: None,
    }));
    assert_eq!(
        app.turn_end_text().as_deref(),
        Some("The model provider rate limit was reached. (RATE_LIMIT): slow down")
    );

    app.last_turn_end = Some(aox_api::TurnEndReason::Error {
        code: "LEGACY_CODE".to_string(),
        message: "old log".to_string(),
    });
    assert_eq!(
        app.turn_end_text().as_deref(),
        Some("Turn failed (LEGACY_CODE): old log")
    );
}

#[test]
fn screens_render_header_and_transcript() {
    let mut app = app();
    app.apply_event(CoreEvent::Conversation(ConversationView {
        session_id: SessionId::new(),
        messages: vec![Message::user("hello")].into(),
        status: AgentStatus::Idle,
        last_error: None,
        last_turn_end: None,
        queued_inputs: 0,
        usage: TokenUsage::default(),
        tool_cards: std::sync::Arc::new(Vec::new()),
        pending_approval: None,
        pending_question: None,
        goal: None,
    }));
    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("AOX"));
    assert!(text.contains("hello"));
    assert!(text.contains("You"));
}

#[test]
fn header_shows_provider_and_workspace() {
    let mut app = app();
    app.diagnostics = DiagnosticsView {
        provider: "anthropic".to_string(),
        model: "claude-sonnet-5".to_string(),
        workspace: "E:/work".to_string(),
        ..DiagnosticsView::default()
    };
    let backend = TestBackend::new(120, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("anthropic / claude-sonnet-5"));
    assert!(text.contains("E:/work"));
}

#[test]
fn multiline_messages_keep_their_line_breaks() {
    let mut app = app();
    app.apply_event(CoreEvent::Conversation(ConversationView {
        session_id: SessionId::new(),
        messages: vec![Message::assistant(
            "line one
line two
	tabbed",
            "mock",
            "mock-1",
        )]
        .into(),
        status: AgentStatus::Idle,
        last_error: None,
        last_turn_end: None,
        queued_inputs: 0,
        usage: TokenUsage::default(),
        tool_cards: std::sync::Arc::new(Vec::new()),
        pending_approval: None,
        pending_question: None,
        goal: None,
    }));
    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("line one"));
    assert!(text.contains("line two"));
    assert!(text.contains("    tabbed"));
}

#[test]
fn transcript_follows_new_output_at_the_tail() {
    let mut app = app();
    let messages: Vec<Message> = (0..30)
        .map(|index| Message::user(format!("line-{index}")))
        .collect();
    app.apply_event(CoreEvent::Conversation(ConversationView {
        session_id: SessionId::new(),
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
    }));
    let backend = TestBackend::new(80, 12);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("line-29"));
    assert!(!text.contains("line-0"));
    app.handle_action(Action::Up);
    assert!(!app.follow_tail);
    app.handle_action(Action::Down);
    assert!(app.follow_tail);
}

#[test]
fn recovery_banner_reports_closed_work() {
    let mut app = app();
    app.recovery = RecoveryReport {
        interrupted_turn: true,
        closed_tool_calls: 2,
        closed_approvals: 1,
        closed_compaction: false,
        truncated_tail_bytes: 12,
    };
    app.recovery_banner = true;
    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("Recovered session"));
    assert!(text.contains("2"));
    assert!(text.contains("approvals closed"));
    assert!(text.contains("12 B"));
}

#[test]
fn session_picker_lists_filters_and_selects() {
    let temp = tempfile::TempDir::new().unwrap();
    let root = temp.path().join("sessions");
    let store = JsonlSessionStore::new(&root);
    let alpha = create_session(&store, "E:/alpha", "alpha task");
    let beta = create_session(&store, "E:/beta", "beta task");
    let mut app = app().with_session_root(root);
    app.open_sessions();
    assert_eq!(app.sessions.len(), 2);

    let backend = TestBackend::new(90, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("Sessions"));
    assert!(text.contains("alpha task"));
    assert!(text.contains("beta task"));

    for character in "beta".chars() {
        app.handle_action(Action::Char(character));
    }
    assert_eq!(app.filtered_sessions().len(), 1);
    app.handle_action(Action::Submit);
    assert_eq!(app.switch_to, Some(Some(beta)));
    let _ = alpha;
}

#[test]
fn session_picker_keeps_open_errors_visible() {
    let temp = tempfile::TempDir::new().unwrap();
    let root = temp.path().join("sessions");
    let store = JsonlSessionStore::new(&root);
    let mut locked = store.create(SessionHeader::new("E:/locked")).unwrap();
    locked.flush().unwrap();
    let mut app = app().with_session_root(root);
    app.open_sessions();
    assert_eq!(app.sessions.len(), 1);
    app.handle_action(Action::Submit);
    assert!(app.switch_to.is_none());
    let error = app.error.as_ref().unwrap();
    assert_eq!(error.code(), aox_api::ErrorCode::SessionLocked);
    locked.close().unwrap();
}

#[test]
fn session_picker_prune_previews_then_deletes() {
    let temp = tempfile::TempDir::new().unwrap();
    let root = temp.path().join("sessions");
    let store = JsonlSessionStore::new(&root);
    let id = create_session(&store, "E:/alpha", "prune me");
    let mut app = app().with_session_root(root.clone());
    app.open_sessions();
    app.handle_action(Action::SessionPrune);
    assert!(app.picker.as_ref().unwrap().confirming_prune);
    // The default 30-day window keeps a fresh session.
    let preview = app.picker.as_ref().unwrap().prune.as_ref().unwrap();
    assert!(preview.sessions.is_empty());
    let backend = TestBackend::new(90, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("Delete sessions"));
    assert!(text.contains("Older than 30 days"));
    app.handle_action(Action::Char('n'));

    // An explicit prune with retention 0 selects every other session.
    app.retention_days = 0;
    app.handle_action(Action::SessionPrune);
    let preview = app.picker.as_ref().unwrap().prune.as_ref().unwrap();
    assert_eq!(preview.sessions.len(), 1);
    let backend = TestBackend::new(90, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("All other sessions"));
    app.handle_action(Action::Char('n'));
    assert!(root.join(id.to_string()).exists());

    app.handle_action(Action::SessionPrune);
    app.handle_action(Action::Submit);
    assert!(!root.join(id.to_string()).exists());
    assert!(app.sessions.is_empty());
}

#[test]
fn session_picker_new_and_fork_actions_are_routed() {
    let temp = tempfile::TempDir::new().unwrap();
    let root = temp.path().join("sessions");
    let store = JsonlSessionStore::new(&root);
    let id = create_session(&store, "E:/alpha", "fork me");
    let mut app = app().with_session_root(root.clone());
    app.open_sessions();
    app.handle_action(Action::SessionFork);
    let forked = app.switch_to.take().unwrap().unwrap();
    assert_ne!(forked, id);
    assert!(root.join(forked.to_string()).exists());
    app.handle_action(Action::SessionNew);
    assert_eq!(app.switch_to, Some(None));
}

#[test]
fn tool_cards_render_status_and_diffs() {
    let call_id = ToolCallId::new("call-1").unwrap();
    let mut assistant = Message::assistant("editing", "mock", "mock-1");
    assistant.content.push(ContentBlock::ToolCall {
        id: call_id.clone(),
        name: "edit_file".to_string(),
        arguments: "{}".to_string(),
    });
    let mut app = app();
    app.apply_event(CoreEvent::Conversation(ConversationView {
        session_id: SessionId::new(),
        messages: vec![assistant].into(),
        status: AgentStatus::Idle,
        last_error: None,
        last_turn_end: None,
        queued_inputs: 0,
        usage: TokenUsage::default(),
        tool_cards: std::sync::Arc::new(vec![ToolCardView {
            call_id,
            name: "edit_file".to_string(),
            turn: TurnId::new(1),
            step: StepId::new(1),
            status: ToolCardStatus::Succeeded,
            input: serde_json::json!({
                "file_path": "src/a.rs",
                "old_string": "one",
                "new_string": "two"
            }),
            output: "updated".to_string(),
            output_truncated: false,
            error: None,
            diff: Some(DiffView {
                path: "src/a.rs".to_string(),
                lines: vec![
                    DiffLine {
                        kind: DiffKind::Remove,
                        text: "one".to_string(),
                        old_line: Some(1),
                        new_line: None,
                    },
                    DiffLine {
                        kind: DiffKind::Add,
                        text: "two".to_string(),
                        old_line: None,
                        new_line: Some(1),
                    },
                ],
                truncated: false,
            }),
        }]),
        pending_approval: None,
        pending_question: None,
        goal: None,
    }));
    let backend = TestBackend::new(80, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("edit_file"));
    assert!(text.contains("src/a.rs"));
    assert!(text.contains("   1 - one"));
    assert!(text.contains("   1 + two"));
    assert!(text.contains("done"));
}

#[test]
fn question_modal_renders_and_tracks_selection() {
    let mut app = app();
    let mut view = conversation(Vec::new());
    view.status = AgentStatus::Running;
    view.pending_question = Some(QuestionView {
        call_id: aox_api::ToolCallId::new("call-q").unwrap(),
        intent: QuestionIntent::Plain,
        detail: None,
        questions: vec![UserQuestion {
            id: "q1".to_string(),
            header: "Pick".to_string(),
            question: "Which option?".to_string(),
            multi_select: false,
            options: vec![
                UserQuestionOption {
                    label: "A".to_string(),
                    description: "first".to_string(),
                },
                UserQuestionOption {
                    label: "B".to_string(),
                    description: "second".to_string(),
                },
            ],
        }],
    });
    app.apply_event(CoreEvent::Conversation(view));
    assert!(app.pending_question.is_some());
    app.handle_action(Action::QuestionSelect(1));
    assert!(app.question_selected[0].contains("B"));
    let backend = TestBackend::new(90, 28);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("Which option?"));
    assert!(text.contains("[x] 2. B"));
    assert!(text.contains("second"));
}

#[test]
fn question_keys_select_navigate_skip_and_cancel() {
    let select = KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE);
    assert_eq!(
        map_key_with_question(select, false, false, false, true),
        Action::QuestionSelect(1)
    );
    let next = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(
        map_key_with_question(next, false, false, false, true),
        Action::QuestionNext
    );
    let skip = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE);
    assert_eq!(
        map_key_with_question(skip, false, false, false, true),
        Action::QuestionSkip
    );
    let escape = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(
        map_key_with_question(escape, false, false, false, true),
        Action::QuestionCancel
    );
    let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(
        map_key_with_question(ctrl_c, false, false, false, true),
        Action::Cancel,
        "Ctrl+C aborts the turn like every other modal"
    );
    let up = KeyEvent::new(KeyCode::Up, KeyModifiers::NONE);
    assert_eq!(
        map_key_with_question(up, false, false, false, true),
        Action::QuestionScroll(-1)
    );
    let page_down = KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE);
    assert_eq!(
        map_key_with_question(page_down, false, false, false, true),
        Action::QuestionScroll(8)
    );
}

#[test]
fn an_active_disarmed_goal_renders_and_hints_at_resume() {
    let mut app = app();
    let mut view = conversation(Vec::new());
    view.goal = Some(GoalView {
        id: GoalId::new(),
        revision: 1,
        objective: "ship the migration".to_string(),
        phase: GoalPhase::Active,
        blocked_reason: None,
        max_goal_rounds: 2,
        rounds_started: 0,
        created_at: 0,
        updated_at: 0,
        activation: GoalActivation::Disarmed,
    });
    app.apply_event(CoreEvent::Conversation(view));
    assert!(app.goal.is_some());
    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("goal active 0/2"));
    assert!(text.contains("paused after restart"));
}

#[test]
fn plan_review_modal_renders_the_plan_and_scrolls() {
    let mut app = app();
    let mut view = conversation(Vec::new());
    view.status = AgentStatus::Running;
    view.pending_question = Some(QuestionView {
        call_id: aox_api::ToolCallId::new("call-plan").unwrap(),
        intent: QuestionIntent::PlanReview,
        detail: Some(
            "# Plan

- first step
- second step"
                .to_string(),
        ),
        questions: vec![UserQuestion {
            id: "plan-review".to_string(),
            header: "Plan".to_string(),
            question: "Do you approve this plan?".to_string(),
            multi_select: false,
            options: vec![
                UserQuestionOption {
                    label: "Approve".to_string(),
                    description: "Leave plan mode and start implementing.".to_string(),
                },
                UserQuestionOption {
                    label: "Keep planning".to_string(),
                    description: "Keep planning and revise the approach.".to_string(),
                },
            ],
        }],
    });
    app.apply_event(CoreEvent::Conversation(view));
    let backend = TestBackend::new(100, 32);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("Plan review"));
    assert!(text.contains("# Plan"));
    assert!(text.contains("Approve"));
    assert!(text.contains("Keep planning"));
}

#[test]
fn plan_review_keeps_actions_visible_on_a_short_terminal() {
    let mut app = app();
    let mut view = conversation(Vec::new());
    view.status = AgentStatus::Running;
    view.pending_question = Some(QuestionView {
        call_id: aox_api::ToolCallId::new("call-plan").unwrap(),
        intent: QuestionIntent::PlanReview,
        detail: Some(
            "# Plan

- first step"
                .to_string(),
        ),
        questions: vec![UserQuestion {
            id: "plan-review".to_string(),
            header: "Plan".to_string(),
            question: "Do you approve this plan?".to_string(),
            multi_select: false,
            options: vec![
                UserQuestionOption {
                    label: "Approve".to_string(),
                    description: "Leave plan mode.".to_string(),
                },
                UserQuestionOption {
                    label: "Keep planning".to_string(),
                    description: "Revise the approach.".to_string(),
                },
            ],
        }],
    });
    app.apply_event(CoreEvent::Conversation(view));
    let backend = TestBackend::new(40, 12);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("1. Approve"));
    assert!(text.contains("2. Keep planning"));
    assert_eq!(app.question_scroll_max, 0, "no room for a detail window");
}

#[test]
fn a_long_plan_scrolls_to_its_end() {
    let mut app = app();
    let detail = (0..60)
        .map(|index| format!("- line {index:02}"))
        .collect::<Vec<_>>()
        .join(
            "
",
        );
    let mut view = conversation(Vec::new());
    view.status = AgentStatus::Running;
    view.pending_question = Some(QuestionView {
        call_id: aox_api::ToolCallId::new("call-plan").unwrap(),
        intent: QuestionIntent::PlanReview,
        detail: Some(format!(
            "# Plan

{detail}"
        )),
        questions: vec![UserQuestion {
            id: "plan-review".to_string(),
            header: "Plan".to_string(),
            question: "Do you approve this plan?".to_string(),
            multi_select: false,
            options: vec![
                UserQuestionOption {
                    label: "Approve".to_string(),
                    description: "Leave plan mode.".to_string(),
                },
                UserQuestionOption {
                    label: "Keep planning".to_string(),
                    description: "Revise the approach.".to_string(),
                },
            ],
        }],
    });
    app.apply_event(CoreEvent::Conversation(view));
    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    assert!(app.question_scroll_max > 0);
    app.handle_action(Action::QuestionScroll(i32::from(u16::MAX)));
    assert_eq!(app.question_scroll, app.question_scroll_max);
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("line 59"));
}

#[test]
fn question_modal_navigates_and_skips() {
    let mut app = app();
    let question = |id: &str, question: &str| UserQuestion {
        id: id.to_string(),
        header: "Pick".to_string(),
        question: question.to_string(),
        multi_select: false,
        options: vec![
            UserQuestionOption {
                label: "A".to_string(),
                description: "first".to_string(),
            },
            UserQuestionOption {
                label: "B".to_string(),
                description: "second".to_string(),
            },
        ],
    };
    let mut view = conversation(Vec::new());
    view.status = AgentStatus::Running;
    view.pending_question = Some(QuestionView {
        call_id: aox_api::ToolCallId::new("call-q2").unwrap(),
        intent: QuestionIntent::Plain,
        detail: None,
        questions: vec![question("q1", "First?"), question("q2", "Second?")],
    });
    app.apply_event(CoreEvent::Conversation(view));
    app.handle_action(Action::QuestionSelect(0));
    app.handle_action(Action::QuestionNext);
    assert_eq!(app.question_index, 1);
    assert_eq!(
        app.question_answers[0].as_ref().unwrap().selected,
        ["A".to_string()]
    );
    app.handle_action(Action::QuestionSkip);
    assert_eq!(
        app.question_answers[1].as_ref().unwrap().selected,
        Vec::<String>::new()
    );
    assert!(app.error.is_some(), "no core is attached to answer");
    assert!(app.pending_question.is_some());
}

#[test]
fn approval_modal_renders_and_defaults_to_deny() {
    let mut app = app();
    app.apply_event(CoreEvent::Conversation(ConversationView {
        session_id: SessionId::new(),
        messages: std::sync::Arc::new(Vec::new()),
        status: AgentStatus::Running,
        last_error: None,
        last_turn_end: None,
        queued_inputs: 0,
        usage: TokenUsage::default(),
        tool_cards: std::sync::Arc::new(Vec::new()),
        pending_approval: Some(ApprovalView {
            id: ApprovalId::new(),
            call_id: aox_api::ToolCallId::new("call-1").unwrap(),
            tool_name: "shell".to_string(),
            reason: "shell command needs approval".to_string(),
            input: serde_json::json!({"command": "git status --short"}),
            rule_preview: "shell(git status:*)".to_string(),
        }),
        pending_question: None,
        goal: None,
    }));
    assert_eq!(app.approval_choice, 0);
    let backend = TestBackend::new(90, 28);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("git status --short"));
    assert!(text.contains("shell(git status:*)"));
    assert!(text.contains("Deny"));
    assert!(text.contains("Allow once"));
    app.handle_action(Action::ApprovalNext);
    assert_eq!(app.approval_choice, 1);
    app.handle_action(Action::ApprovalNext);
    app.handle_action(Action::ApprovalNext);
    assert_eq!(app.approval_choice, 2);
    app.handle_action(Action::ApprovalPrev);
    assert_eq!(app.approval_choice, 1);
}

#[test]
fn approval_modal_keeps_choices_visible_for_large_input() {
    let mut app = app();
    let command = (0..40)
        .map(|index| format!("echo line {index}"))
        .collect::<Vec<_>>()
        .join("\n");
    app.apply_event(CoreEvent::Conversation(ConversationView {
        session_id: SessionId::new(),
        messages: std::sync::Arc::new(Vec::new()),
        status: AgentStatus::Running,
        last_error: None,
        last_turn_end: None,
        queued_inputs: 0,
        usage: TokenUsage::default(),
        tool_cards: std::sync::Arc::new(Vec::new()),
        pending_approval: Some(ApprovalView {
            id: ApprovalId::new(),
            call_id: aox_api::ToolCallId::new("call-2").unwrap(),
            tool_name: "write_file".to_string(),
            reason: "write needs approval".to_string(),
            input: serde_json::json!({"command": command}),
            rule_preview: "write_file".to_string(),
        }),
        pending_question: None,
        goal: None,
    }));
    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("Deny"));
    assert!(text.contains("Allow once"));
    assert!(text.contains("Always allow"));
    assert!(text.contains("more"));
}

#[test]
fn approval_choices_stay_visible_on_short_terminals() {
    let mut app = app();
    let command = (0..40)
        .map(|index| format!("echo line {index}"))
        .collect::<Vec<_>>()
        .join("\n");
    app.apply_event(CoreEvent::Conversation(ConversationView {
        pending_approval: Some(ApprovalView {
            id: ApprovalId::new(),
            call_id: aox_api::ToolCallId::new("call-3").unwrap(),
            tool_name: "write_file".to_string(),
            reason: "write needs approval".to_string(),
            input: serde_json::json!({"command": command}),
            rule_preview: "write_file".to_string(),
        }),
        ..conversation(Vec::new())
    }));
    for height in [12, 13, 14, 15] {
        let backend = TestBackend::new(80, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| screens::render(frame, &mut app))
            .unwrap();
        let text = buffer_text(terminal.backend().buffer());
        assert!(text.contains("Deny"), "Deny hidden at height {height}");
        assert!(
            text.contains("Allow once"),
            "Allow once hidden at height {height}"
        );
        assert!(
            text.contains("Always allow"),
            "Always allow hidden at height {height}"
        );
    }
}

#[test]
fn approval_keys_are_routed_to_the_modal() {
    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(map_key(enter, false, true, false), Action::ApprovalConfirm);
    let escape = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
    assert_eq!(map_key(escape, false, true, false), Action::ApprovalDeny);
    let yes = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE);
    assert_eq!(map_key(yes, false, true, false), Action::ApprovalAllowOnce);
    let always = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE);
    assert_eq!(
        map_key(always, false, true, false),
        Action::ApprovalAllowAlways
    );
    let up = KeyEvent::new(KeyCode::Up, KeyModifiers::NONE);
    assert_eq!(map_key(up, false, true, false), Action::ApprovalPrev);
}

#[test]
fn opening_an_overlay_closes_help() {
    let mut app = app();
    app.handle_action(Action::ToggleHelp);
    app.handle_action(Action::PaletteOpen);
    assert!(!app.surface_open(aox_ui::Surface::Help));
    assert!(app.palette.is_some());
    app.handle_action(Action::Escape);
    app.handle_action(Action::ToggleHelp);
    app.handle_action(Action::SettingsOpen);
    assert!(!app.surface_open(aox_ui::Surface::Help));
    assert!(app.surface_open(aox_ui::Surface::Settings));
    let f4 = KeyEvent::new(KeyCode::F(4), KeyModifiers::NONE);
    assert_eq!(map_key(f4, true, false, false), Action::SettingsOpen);
}

#[test]
fn palette_filters_and_dispatches() {
    let mut app = app();
    app.handle_action(Action::PaletteOpen);
    for character in "diag".chars() {
        app.handle_action(Action::Char(character));
    }
    assert_eq!(app.filtered_palette().len(), 1);
    let backend = TestBackend::new(90, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("Commands"));
    assert!(text.contains("Diagnostics"));
    app.handle_action(Action::Submit);
    assert!(app.palette.is_none());
    assert!(app.surface_open(aox_ui::Surface::Diagnostics));
}

#[test]
fn settings_switches_locale_and_diagnostics_render() {
    let mut app = app();
    app.diagnostics = DiagnosticsView {
        session_id: SessionId::new(),
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        base_url: None,
        workspace: "E:/work".to_string(),
        session_root: "E:/sessions".to_string(),
        permission_mode: "Default".to_string(),
        sandbox_mode: "WorkspaceWrite".to_string(),
        workspace_trusted: false,
        ..DiagnosticsView::default()
    };
    app.handle_action(Action::SettingsOpen);
    assert!(app.surface_open(aox_ui::Surface::Settings));
    app.handle_action(Action::Char('l'));
    assert_eq!(app.i18n.locale(), Locale::ZhCn);
    let backend = TestBackend::new(90, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.replace(' ', "").contains("设置"));
    assert!(text.contains("mock-1"));
    app.handle_action(Action::Escape);
    assert!(!app.surface_open(aox_ui::Surface::Settings));
    app.handle_action(Action::DiagnosticsOpen);
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.replace(' ', "").contains("诊断"));
    assert!(text.contains("E:/sessions"));
    assert!(text.contains("Default"));
}

#[test]
fn help_overlay_renders() {
    let mut app = app();
    app.open_surface(aox_ui::Surface::Help);
    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("Help"));
    assert!(text.contains("Enter submits"));
}

#[test]
fn version_and_help_work_without_a_tty() {
    let binary = env!("CARGO_BIN_EXE_aox");
    let version = Command::new(binary).arg("--version").output().unwrap();
    assert!(version.status.success());
    assert!(String::from_utf8_lossy(&version.stdout).contains("aox"));
    let help = Command::new(binary).arg("--help").output().unwrap();
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("Usage: aox"));
    assert!(String::from_utf8_lossy(&help.stdout).contains("--resume"));
    assert!(String::from_utf8_lossy(&help.stdout).contains("--trust-project"));
}

#[test]
fn startup_maps_config_to_core_settings() {
    let mut config = AoxConfig::default();
    config.permissions.mode = PermissionMode::Plan;
    config.permissions.allow = vec!["shell(git status:*)".to_string()];
    config.tools.allow = vec!["glob".to_string()];
    config.tools.deny = vec!["shell(rm:*)".to_string()];
    config.provider.name = "mock".to_string();
    config.provider.model = "mock-2".to_string();
    config.agent.max_steps = 3;
    let settings = startup::core_settings(&config, PathBuf::from("workspace"));
    assert_eq!(settings.workspace, PathBuf::from("workspace"));
    assert_eq!(settings.permission_mode, PermissionMode::Plan);
    assert_eq!(
        settings.allow,
        vec!["shell(git status:*)".to_string(), "glob".to_string()]
    );
    assert_eq!(settings.deny, vec!["shell(rm:*)".to_string()]);
    assert_eq!(settings.provider, "mock");
    assert_eq!(settings.model, "mock-2");
    assert_eq!(settings.max_steps, 3);
    assert_eq!(settings.context_window, 200_000);
    assert_eq!(settings.idle_timeout_ms, 90_000);
    assert!(settings.compaction.enabled);
}

#[test]
fn explicit_config_is_loaded() {
    let temp = tempfile::TempDir::new().unwrap();
    let path = temp.path().join("config.toml");
    std::fs::write(
        &path,
        "[permissions]\nmode = \"plan\"\nallow = [\"shell(git status:*)\"]\n[provider]\ncontext_window = 64000\n[compaction]\nretain_percent = 10\n",
    )
    .unwrap();
    let args = LaunchArgs {
        config: Some(path),
        ..LaunchArgs::default()
    };
    let config = startup::load_config(&args, true).unwrap();
    assert_eq!(config.permissions.mode, PermissionMode::Plan);
    assert_eq!(
        config.permissions.allow,
        vec!["shell(git status:*)".to_string()]
    );
    assert_eq!(config.provider.context_window, Some(64_000));
    assert_eq!(config.compaction.retain_percent, 10);
}

#[test]
fn missing_explicit_config_is_reported() {
    let temp = tempfile::TempDir::new().unwrap();
    let args = LaunchArgs {
        config: Some(temp.path().join("missing.toml")),
        ..LaunchArgs::default()
    };
    assert!(startup::load_config(&args, true).is_err());
}

#[test]
fn startup_rejects_an_invalid_session_id() {
    assert!(startup::session_id(Some("not-a-session")).is_err());
    assert!(startup::session_id(None).unwrap().is_none());
    let id = SessionId::new();
    assert_eq!(
        startup::session_id(Some(&id.to_string())).unwrap(),
        Some(id)
    );
}

fn buffer_text(buffer: &ratatui::buffer::Buffer) -> String {
    buffer
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>()
}

#[test]
fn tasks_panel_renders_the_registry() {
    let mut app = app();
    app.open_activity(ActivityTab::Tasks);
    app.tasks = vec![SubagentTaskView {
        id: SessionId::new(),
        name: "scout".to_string(),
        run_seq: 1,
        prompt: "inspect the parser".to_string(),
        status: SubagentTaskStatus::Running,
        output: String::new(),
        usage: TokenUsage::default(),
        tool_uses: 2,
        duration_ms: 120,
        last_activity: Some("tool grep".to_string()),
        recent_tools: vec!["grep".to_string()],
        interrupted: false,
    }];
    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("Tasks"));
    assert!(text.contains("scout"));
    assert!(text.contains("inspect the parser"));
    assert!(text.contains("[running]"));
}

#[test]
fn mcp_config_maps_to_core_settings() {
    use aox_config::McpServerSettings;
    use std::collections::BTreeMap;
    use std::time::Duration;

    let mut config = AoxConfig::default();
    config.mcp.enabled = true;
    config.mcp.servers.insert(
        "fixture".to_string(),
        McpServerSettings {
            enabled: true,
            on_demand: false,
            command: "fixture.exe".to_string(),
            url: None,
            headers: BTreeMap::new(),
            auth_token_env: None,
            max_retries: None,
            retry_backoff_ms: None,
            args: vec!["arg".to_string()],
            env: BTreeMap::from([("TOKEN".to_string(), "value".to_string())]),
            cwd: Some("E:/work".to_string()),
            tool_timeout_ms: Some(1_234),
            startup_timeout_ms: Some(5_678),
            fail_on_startup: true,
            max_instruction_bytes: Some(1_024),
            sandbox: Some(aox_config::McpSandboxMode::ReadOnly),
            oauth: None,
            preset: None,
        },
    );
    let settings = startup::core_settings(&config, PathBuf::from("E:/work"));
    assert_eq!(settings.mcp_servers.len(), 1);
    let server = &settings.mcp_servers[0];
    assert_eq!(server.name, "fixture");
    assert_eq!(server.tool_timeout, Duration::from_millis(1_234));
    assert_eq!(server.startup_timeout, Duration::from_millis(5_678));
    assert!(server.fail_on_startup);
    assert_eq!(server.max_instruction_bytes, 1_024);
    assert_eq!(server.sandbox, Some(aox_sandbox::SandboxMode::ReadOnly));
    config.mcp.servers.get_mut("fixture").unwrap().sandbox = None;
    let settings = startup::core_settings(&config, PathBuf::from("E:/work"));
    assert_eq!(
        settings.mcp_servers[0].sandbox,
        Some(aox_sandbox::SandboxMode::ReadOnly)
    );
    config.mcp.servers.get_mut("fixture").unwrap().sandbox = Some(aox_config::McpSandboxMode::Off);
    let settings = startup::core_settings(&config, PathBuf::from("E:/work"));
    assert_eq!(settings.mcp_servers[0].sandbox, None);
    config.mcp.enabled = false;
    assert!(startup::core_settings(&config, PathBuf::from("E:/work"))
        .mcp_servers
        .is_empty());
}

#[test]
fn f6_opens_error_details_only_when_an_error_exists() {
    let mut app = app();
    app.handle_action(Action::ErrorDetails);
    assert!(!app.surface_open(aox_ui::Surface::ErrorDetails));
    app.error = Some(Notice::new(ErrorCode::SessionOpen, "io failed"));
    app.handle_action(Action::ErrorDetails);
    assert!(app.surface_open(aox_ui::Surface::ErrorDetails));
    app.handle_action(Action::Escape);
    assert!(!app.surface_open(aox_ui::Surface::ErrorDetails));
}

#[test]
fn error_details_overlay_shows_the_code_and_redacts_the_detail() {
    let mut app = app();
    app.error = Some(Notice::new(ErrorCode::SessionOpen, "api_key=hunter2"));
    app.handle_action(Action::ErrorDetails);
    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("Error details"));
    assert!(text.contains("SESSION_OPEN"));
    assert!(text.contains("The session could not be opened."));
    assert!(text.contains("[REDACTED]"));
    assert!(!text.contains("hunter2"));
}

#[test]
fn tool_card_errors_use_the_localized_message_key() {
    let mut app = app();
    app.tool_cards = std::sync::Arc::new(vec![ToolCardView {
        call_id: ToolCallId::new("call-1").unwrap(),
        name: "shell".to_string(),
        turn: TurnId::new(1),
        step: StepId::new(1),
        status: ToolCardStatus::Denied,
        input: serde_json::json!({"command": "rm x"}),
        output: String::new(),
        output_truncated: false,
        error: Some(ToolCardError {
            code: "APPROVAL_DENIED".to_string(),
            kind: ErrorCode::ApprovalDenied,
            message: "denied by the user".to_string(),
        }),
        diff: None,
    }]);
    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("The user denied the tool call."));
    assert!(text.contains("APPROVAL_DENIED"));
    assert!(text.contains("denied by the user"));
}

#[test]
fn composer_slash_commands_dispatch_builtins_without_a_core() {
    let mut app = app();
    app.input = "/help".to_string();
    app.cursor = "/help".len();
    app.submit();
    assert!(app.surface_open(aox_ui::Surface::Help));
    assert!(app.input.is_empty());
    assert_eq!(app.history.last().map(String::as_str), Some("/help"));

    app.input = "/model".to_string();
    app.submit();
    assert_eq!(
        app.error.as_ref().map(Notice::code),
        Some(ErrorCode::CoreUnavailable)
    );
    app.error = None;

    app.input = "/quit".to_string();
    app.submit();
    assert!(app.should_quit);

    app.input = "/missing".to_string();
    app.submit();
    let error = app
        .error
        .as_ref()
        .expect("unknown command reports an error");
    assert_eq!(error.code(), ErrorCode::InvalidInput);
    assert!(error.detail().unwrap_or_default().contains("/missing"));
    assert_eq!(app.input, "/missing");
}

#[test]
fn the_palette_filters_registry_commands() {
    let mut app = app();
    app.palette = Some(aox_tui::app::PaletteState {
        selected: 0,
        filter: "comp".to_string(),
    });
    let items = app.filtered_palette();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].0, "/compact");
    assert_eq!(items[0].1, Action::RunCommand("compact".to_string()));
}

#[test]
fn plugin_panel_shows_status_grants_and_mcp_servers() {
    let mut app = app();
    app.open_extensions(ExtensionTab::Plugins);
    app.plugins = vec![aox_api::PluginView {
        id: "contrib".to_string(),
        name: "Contribution plugin".to_string(),
        version: "1.0.0".to_string(),
        enabled: true,
        digest_ok: true,
        executable: false,
        error: None,
        declared: aox_api::PluginSurfaceView {
            commands: true,
            prompt_sections: true,
            sandbox: "read-only".to_string(),
            ..aox_api::PluginSurfaceView::default()
        },
        grant: Some(aox_api::PluginSurfaceView {
            commands: true,
            sandbox: "read-only".to_string(),
            ..aox_api::PluginSurfaceView::default()
        }),
        contributions: aox_api::PluginContributionView {
            commands: 1,
            prompt_sections: 1,
            ..aox_api::PluginContributionView::default()
        },
        user_config: Vec::new(),
    }];
    app.diagnostics.mcp_servers = vec![aox_api::McpServerView {
        name: "fixture-mcp".to_string(),
        connected: true,
        state: "connected".to_string(),
        enabled: true,
        needs_auth: false,
        tools: 3,
        sandbox: "read-only".to_string(),
        error: None,
        auth_url: None,
        oauth_phase: None,
    }];
    let backend = TestBackend::new(100, 32);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("Plugins"));
    assert!(text.contains("[enabled] contrib 1.0.0"));
    assert!(text.contains("digest=ok"));
    assert!(text.contains("commands, prompt"));
    assert!(text.contains("sandbox=read-only"));
    assert!(text.contains("MCP servers"));
    assert!(text.contains("fixture-mcp: 3 tools"));
}

#[test]
fn plugin_command_opens_the_panel_and_install_input_edits() {
    let mut app = app();
    app.input = "/plugin".to_string();
    app.submit();
    assert!(app.surface_open(aox_ui::Surface::Extensions));
    assert!(!app.surface_open(aox_ui::Surface::Diagnostics));
    app.handle_action(Action::Char('i'));
    assert_eq!(app.plugin_input.as_deref(), Some(""));
    app.handle_action(Action::Char('x'));
    assert_eq!(app.plugin_input.as_deref(), Some("x"));
    app.handle_action(Action::Backspace);
    assert_eq!(app.plugin_input.as_deref(), Some(""));
    app.handle_action(Action::Escape);
    assert!(app.plugin_input.is_none());
    app.handle_action(Action::Escape);
    assert!(!app.surface_open(aox_ui::Surface::Extensions));
}

#[test]
fn http_mcp_config_maps_to_core_settings() {
    use aox_config::McpServerSettings;
    use std::collections::BTreeMap;

    let mut config = AoxConfig::default();
    config.mcp.enabled = true;
    config.mcp.servers.insert(
        "remote".to_string(),
        McpServerSettings {
            enabled: true,
            on_demand: false,
            command: String::new(),
            url: Some("https://example.com/mcp".to_string()),
            headers: BTreeMap::from([("X-Api-Key".to_string(), "value".to_string())]),
            auth_token_env: Some("MCP_TOKEN".to_string()),
            max_retries: Some(1),
            retry_backoff_ms: Some(100),
            args: Vec::new(),
            env: BTreeMap::new(),
            cwd: None,
            tool_timeout_ms: None,
            startup_timeout_ms: None,
            fail_on_startup: false,
            max_instruction_bytes: None,
            sandbox: None,
            oauth: None,
            preset: None,
        },
    );
    let settings = startup::core_settings(&config, PathBuf::from("E:/work"));
    let server = &settings.mcp_servers[0];
    assert_eq!(server.url.as_deref(), Some("https://example.com/mcp"));
    assert!(server.command.is_empty());
    assert_eq!(server.auth_token_env.as_deref(), Some("MCP_TOKEN"));
    assert_eq!(server.max_retries, 1);
    assert_eq!(server.retry_backoff, std::time::Duration::from_millis(100));
    assert_eq!(server.headers["X-Api-Key"], "value");
    assert!(server.sandbox.is_none());
}

#[test]
fn discover_panel_lists_market_versions_and_installed_state() {
    let mut app = app();
    app.open_extensions(ExtensionTab::Market);
    app.discover = vec![aox_api::MarketPluginView {
        id: "app".to_string(),
        name: "Application".to_string(),
        description: Some("An application plugin".to_string()),
        versions: vec!["1.1.0".to_string(), "1.0.0".to_string()],
        installed_version: Some("1.0.0".to_string()),
        can_rollback: true,
    }];
    let backend = TestBackend::new(100, 32);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("Discover plugins"));
    assert!(text.contains("app  Application  installed=1.0.0"));
    assert!(text.contains("1.1.0, 1.0.0"));
    assert!(text.contains("i install latest"));
}

#[test]
fn mcp_panel_shows_auth_state_and_url() {
    let mut app = app();
    app.open_extensions(ExtensionTab::Mcp);
    app.mcp_servers = vec![aox_api::McpServerView {
        name: "remote".to_string(),
        connected: false,
        state: "needs-auth".to_string(),
        enabled: true,
        needs_auth: true,
        tools: 0,
        sandbox: "off".to_string(),
        error: Some("authorization required".to_string()),
        auth_url: Some("https://example.com/authorize".to_string()),
        oauth_phase: Some("waiting-browser".to_string()),
    }];
    let backend = TestBackend::new(100, 32);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("MCP servers"));
    assert!(text.contains("needs authorization"));
    assert!(text.contains("oauth: waiting-browser"));
    assert!(text.contains("https://example.com/authorize"));
    assert!(text.contains("r restart"));
}

#[test]
fn plugin_panel_shows_pending_mcp_approvals() {
    let mut app = app();
    app.open_extensions(ExtensionTab::Plugins);
    app.diagnostics.pending_mcp = vec![aox_api::PendingMcpView {
        name: "remote".to_string(),
        digest: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_string(),
        reason: "server approval is missing or its digest changed".to_string(),
    }];
    let backend = TestBackend::new(100, 32);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("approval required: remote"));
    assert!(text.contains("0123456789ab"));
    assert!(text.contains("approve MCP"));
}

#[test]
fn attention_events_emit_terminal_notifications_once() {
    let mut app = app().with_notifications(aox_config::NotificationMode::Bell);
    let notice = |seed: &str, text: &str| {
        let mut message = Message::new(
            aox_api::MessageRole::User,
            MessageSource::Plugin {
                name: aox_subagent_name(),
            },
            vec![ContentBlock::text(text)],
        );
        message.id = aox_api::MessageId::from_seed(seed);
        message
    };
    let first = conversation(vec![notice("notice-1", "first")]);
    app.apply_event(CoreEvent::Conversation(first));
    assert!(app.take_notifications().is_empty());

    let mut second = conversation(vec![
        notice("notice-1", "first"),
        notice("notice-2", "second"),
    ]);
    app.apply_event(CoreEvent::Conversation(second.clone()));
    let notifications = app.take_notifications();
    assert_eq!(notifications.len(), 1);
    assert!(notifications[0].contains('\u{7}'));

    second.pending_approval = Some(ApprovalView {
        id: ApprovalId::new(),
        call_id: ToolCallId::new("call-1").unwrap(),
        tool_name: "shell".to_string(),
        reason: "needs approval".to_string(),
        input: serde_json::json!({"command": "git status"}),
        rule_preview: "shell(git status:*)".to_string(),
    });
    app.apply_event(CoreEvent::Conversation(second));
    let notifications = app.take_notifications();
    assert_eq!(notifications.len(), 1);
    assert!(notifications[0].contains('\u{7}'));
}

fn aox_subagent_name() -> String {
    "aox.subagent".to_string()
}

#[test]
fn settings_panel_edits_core_options_live() {
    let core = CoreHandle::mock().unwrap();
    let mut app = app().with_core(core.clone());
    app.handle_action(Action::SettingsOpen);
    assert!(app.surface_open(aox_ui::Surface::Settings));
    let view = app.settings_view.as_ref().expect("settings view");
    let index = view
        .settings
        .iter()
        .position(|setting| setting.key == "agent.max_steps")
        .unwrap();
    app.settings_selected = index + 2;
    app.handle_action(Action::Submit);
    assert!(app.settings_edit.is_some());
    app.settings_edit = Some(String::new());
    app.handle_action(Action::Char('3'));
    app.handle_action(Action::Submit);
    assert!(app.settings_edit.is_none());
    assert_eq!(core.agent_options().max_steps, 3);
    assert!(app.settings_notice.is_some());
    app.handle_action(Action::Escape);
    assert!(!app.surface_open(aox_ui::Surface::Settings));
    core.shutdown().unwrap();
}

#[test]
fn settings_panel_opens_without_a_core() {
    let mut app = app();
    app.handle_action(Action::SettingsOpen);
    assert!(app.surface_open(aox_ui::Surface::Settings));
    assert!(app.settings_view.is_none());
    app.handle_action(Action::Escape);
    assert!(!app.surface_open(aox_ui::Surface::Settings));
}

#[test]
fn queue_panel_renders_next_turn_and_step_entries() {
    let mut app = app();
    app.open_activity(ActivityTab::Queue);
    app.queue = aox_api::QueueView {
        next_turn: vec![aox_api::QueueEntry {
            id: aox_api::MessageId::from_seed("queued-1"),
            text: "first queued".to_string(),
            target: aox_api::QueueTarget::NextTurn,
        }],
        next_step: vec![aox_api::QueueEntry {
            id: aox_api::MessageId::from_seed("queued-2"),
            text: "steer text".to_string(),
            target: aox_api::QueueTarget::NextStep,
        }],
    };
    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("Queue"));
    assert!(text.contains("[next] first queued"));
    assert!(text.contains("[now] steer text"));
}

#[test]
fn panel_commands_execute_immediately_while_a_turn_runs() {
    let mut app = app().with_core(CoreHandle::mock().unwrap());
    app.status = AgentStatus::Running;
    app.metrics.cost_usd = 1.2345;
    app.metrics.cost_known = true;
    app.metrics.cache_creation_tokens = 10;
    app.metrics.cache_read_tokens = 20;
    app.metrics.cache_breaks = 1;
    app.metrics.last_cache_break = Some("tools_changed".to_string());
    app.metrics.auto_allowed = 2;
    app.metrics.token_histogram.insert("1k-8k".to_string(), 3);
    app.input = "/cost".to_string();
    app.cursor = app.input.len();
    app.submit();
    let panel = app.info_panel.as_ref().expect("cost panel");
    assert_eq!(panel.title, "Usage");
    assert!(panel
        .lines
        .iter()
        .any(|line| line.contains("Tokens") || line.contains("tokens")));
    assert!(panel.lines.iter().any(|line| line.contains("USD 1.2345")));
    assert!(panel
        .lines
        .iter()
        .any(|line| line.contains("Cache write / read: 10 / 20")));
    assert!(panel
        .lines
        .iter()
        .any(|line| line.contains("tools_changed")));
    assert!(panel
        .lines
        .iter()
        .any(|line| line.contains("Auto decisions")));
    assert!(app.input.is_empty());
}

#[test]
fn input_priorities_route_steer_next_and_later() {
    let core = CoreHandle::mock().unwrap();
    let mut app = app().with_core(core.clone());
    app.status = AgentStatus::Running;

    fn delivered(core: &CoreHandle, text: &str) -> bool {
        if let Ok(queue) = core.queue() {
            if queue
                .next_turn
                .iter()
                .chain(queue.next_step.iter())
                .any(|entry| entry.text == text)
            {
                return true;
            }
        }
        core.initial_messages()
            .iter()
            .any(|message| message.text() == text)
    }
    fn wait_delivered(core: &CoreHandle, text: &str) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        while !delivered(core, text) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(delivered(core, text), "{text} was not delivered");
    }

    app.input = "steer text".to_string();
    app.cursor = app.input.len();
    app.handle_action(Action::SubmitNow);
    wait_delivered(&core, "steer text");

    app.input = "next text".to_string();
    app.cursor = app.input.len();
    app.handle_action(Action::Submit);
    wait_delivered(&core, "next text");

    app.input = "later text".to_string();
    app.cursor = app.input.len();
    app.handle_action(Action::SubmitLater);
    assert_eq!(app.later_count, 1);
    assert!(!delivered(&core, "later text"));

    app.status = AgentStatus::Idle;
    app.queued_inputs = 0;
    app.apply_event(CoreEvent::Status(AgentStatus::Idle));
    assert_eq!(app.later_count, 0);
    wait_delivered(&core, "later text");
}

#[test]
fn search_jumps_between_matches_with_n_and_shift_n() {
    let mut app = app();
    app.messages = Arc::new(vec![
        Message::user("alpha first"),
        Message::user("middle"),
        Message::user("alpha second"),
    ]);
    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    app.handle_action(Action::SearchOpen);
    for character in "alpha".chars() {
        app.handle_key(KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE));
    }
    let search = app.search.as_ref().unwrap();
    assert_eq!(search.matches.len(), 2);
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.search.as_ref().unwrap().index, 0);
    app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
    assert_eq!(app.search.as_ref().unwrap().index, 1);
    app.handle_key(KeyEvent::new(KeyCode::Char('N'), KeyModifiers::NONE));
    assert_eq!(app.search.as_ref().unwrap().index, 0);
}

#[test]
fn vim_normal_mode_edits_and_uses_the_kill_ring() {
    let mut app = app();
    app.vim_enabled = true;
    app.input = "hello".to_string();
    app.cursor = app.input.len();
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(app.vim_mode, VimMode::Normal);
    app.handle_key(KeyEvent::new(KeyCode::Char('0'), KeyModifiers::NONE));
    assert_eq!(app.cursor, 0);
    app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
    assert_eq!(app.input, "ello");
    app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
    assert_eq!(app.input, "");
    assert_eq!(app.kill_ring.last().map(String::as_str), Some("ello"));
    app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
    assert_eq!(app.input, "ello");
    app.handle_key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE));
    assert_eq!(app.vim_mode, VimMode::Insert);
}

#[test]
fn large_pastes_fold_and_keep_the_full_text() {
    let mut app = app();
    let text = (0..12)
        .map(|index| format!("line {index}"))
        .collect::<Vec<_>>()
        .join("\n");
    app.handle_action(Action::Paste(text.clone()));
    assert!(app.input.starts_with("[paste #1: 12 lines]"));
    assert_eq!(app.pasted.blocks().len(), 1);
    assert_eq!(app.pasted.expand(&app.input), text);
}

#[test]
fn mention_typeahead_selects_a_workspace_file() {
    let temp = tempfile::TempDir::new().unwrap();
    std::fs::create_dir_all(temp.path().join("src")).unwrap();
    std::fs::write(temp.path().join("src/app.rs"), "").unwrap();
    std::fs::write(temp.path().join("README.md"), "").unwrap();
    let mut app = app();
    app.diagnostics.workspace = temp.path().display().to_string();
    app.working_directory = temp.path().display().to_string();
    for character in "@app".chars() {
        app.handle_key(KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE));
    }
    let mention = app.mention.as_ref().expect("mention popup");
    assert!(mention.candidates.iter().any(|path| path == "src/app.rs"));
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.input, "@src/app.rs ");
}

#[test]
fn scrolled_output_shows_a_new_message_pill_and_sticky_prompt() {
    let mut app = app();
    let messages = (0..40)
        .map(|index| Message::user(format!("message {index}")))
        .collect::<Vec<_>>();
    app.messages = Arc::new(messages.clone());
    let backend = TestBackend::new(100, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    app.handle_action(Action::Up);
    let mut more = messages;
    more.push(Message::user("new newest"));
    app.apply_event(CoreEvent::Conversation(conversation(more)));
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    assert!(app.unseen > 0);
    assert_eq!(app.sticky_prompt().as_deref(), Some("message 0"));
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("message 0"));
    assert!(text.contains("new"));
}

#[test]
fn command_hints_show_descriptions_and_argument_forms() {
    let app = app();
    assert_eq!(
        app.command_hint("compact").as_deref(),
        Some("Compact the current session")
    );
    assert!(app.command_hint("cost").unwrap().contains("token usage"));
}

#[test]
fn diagnostics_render_managed_policy_origin_and_count() {
    let mut app = app();
    app.diagnostics = DiagnosticsView {
        policy_source: "C:/ProgramData/AOX/policy.toml".to_string(),
        policy_rules: 3,
        ..DiagnosticsView::default()
    };
    app.open_surface(aox_ui::Surface::Diagnostics);
    let backend = TestBackend::new(120, 40);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("Policy source"));
    assert!(text.contains("3 rules (C:/ProgramData/AOX/policy.toml)"));
}

#[test]
fn assistant_markdown_is_rendered_and_markers_disappear() {
    let mut app = app();
    app.apply_event(CoreEvent::Conversation(ConversationView {
        session_id: SessionId::new(),
        messages: vec![Message::assistant(
            "# Plan\n\nUse **bold** and `code`.\n\n```rust\nfn main() {}\n```",
            "mock",
            "mock-1",
        )]
        .into(),
        status: AgentStatus::Idle,
        last_error: None,
        last_turn_end: None,
        queued_inputs: 0,
        usage: TokenUsage::default(),
        tool_cards: std::sync::Arc::new(Vec::new()),
        pending_approval: None,
        pending_question: None,
        goal: None,
    }));
    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("Plan"));
    assert!(text.contains("bold"));
    assert!(text.contains("fn main() {}"));
    assert!(!text.contains("# Plan"));
    assert!(!text.contains("**bold**"));
    assert!(!text.contains("```"));
}

#[test]
fn toggling_diff_expansion_refreshes_the_transcript() {
    let mut app = app();
    assert!(!app.diff_expanded);
    app.handle_action(Action::ToggleDiff);
    assert!(app.diff_expanded);
    app.handle_action(Action::ToggleDiff);
    assert!(!app.diff_expanded);
}

#[test]
fn a_too_small_terminal_shows_a_stable_notice() {
    let mut app = app();
    let backend = TestBackend::new(30, 8);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("Terminal too small"));
    assert!(text.contains("40x12"));
}

#[test]
fn mono_theme_removes_all_colors() {
    let mut app = app();
    app.theme = Theme::Mono;
    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    assert!(terminal
        .backend()
        .buffer()
        .content
        .iter()
        .all(|cell| cell.fg == Color::Reset && cell.bg == Color::Reset));
}

#[test]
fn read_only_diagnostics_are_visible_in_the_header() {
    let mut app = app();
    app.diagnostics = DiagnosticsView {
        workspace: "E:/work".to_string(),
        read_only: true,
        ..DiagnosticsView::default()
    };
    let backend = TestBackend::new(100, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("Read-only"));
}

#[test]
fn diagnostics_show_runtime_health_and_export_a_report() {
    let temp = tempfile::TempDir::new().unwrap();
    let mut app = app()
        .with_session_root(temp.path().to_path_buf())
        .with_core(CoreHandle::mock().unwrap());
    app.diagnostics.session_root = temp.path().to_string_lossy().to_string();
    app.diagnostics.credential_present = true;
    app.diagnostics.api_key_env = Some("AOX_TEST_KEY".to_string());
    app.diagnostics.sandbox_available = true;
    app.diagnostics.disk_free_bytes = Some(2 * 1024 * 1024 * 1024);
    app.diagnostics.locale = "en-US".to_string();
    app.metrics.turns_completed = 2;
    app.metrics.tool_calls = 3;
    app.metrics.tool_failures = 1;
    app.metrics.provider_reachable = Some(true);
    app.open_surface(aox_ui::Surface::Diagnostics);
    let backend = TestBackend::new(100, 40);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("Credentials: present (AOX_TEST_KEY)"));
    assert!(text.contains("Runtime: 2 turns · 3 tools (1 failed) · 0 errors"));
    assert!(text.contains("reachable"));
    assert!(text.contains("2.0 GiB free · en-US"));

    let path = temp.path().join("diagnostics-export.json");
    std::fs::remove_file(&path).ok();
    app.handle_action(Action::Char('x'));
    let export = std::fs::read_to_string(&path).unwrap();
    let value: serde_json::Value = serde_json::from_str(&export).unwrap();
    assert_eq!(value["version"], env!("CARGO_PKG_VERSION"));
    assert!(value["metrics"]["turns_completed"].is_number());
    assert!(value["diagnostics"]["credential_present"].is_boolean());
}

#[test]
fn the_model_chip_opens_a_picker_that_switches_the_route() {
    let temp = tempfile::TempDir::new().unwrap();
    let user = temp.path().join("user.toml");
    std::fs::write(
        &user,
        r#"
[provider.default]
provider = "alpha"
model = "first"

[providers.alpha]
kind = "mock"
auth = "none"
display_name = "Alpha"

[providers.alpha.models.first]
model = "mock-1"
display_name = "First"
context_window = 200000
max_output_tokens = 8192

[providers.beta]
kind = "mock"
auth = "none"
display_name = "Beta"

[providers.beta.models.second]
model = "mock-2"
display_name = "Second"
context_window = 200000
max_output_tokens = 8192
"#,
    )
    .unwrap();
    let (config, _) = AoxConfig::load(&aox_config::ConfigSources {
        user: Some(user),
        ..aox_config::ConfigSources::default()
    })
    .unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let settings = aox_api::CoreSettings::from_config(&config, workspace.clone());
    let core = CoreHandle::open_local(
        temp.path().join("sessions"),
        None,
        workspace.to_string_lossy(),
        &settings,
    )
    .unwrap();
    let mut app = app().with_core(core.clone());
    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("Alpha / First"), "{text}");

    let chip = app
        .hits
        .regions()
        .iter()
        .find(|hit| hit.action == aox_tui::hits::HitAction::OpenModelPicker)
        .cloned()
        .expect("chip hit region");
    let column = chip.rect.x + chip.rect.width / 2;
    let row = chip.rect.y;
    app.mouse_down(column, row);
    app.mouse_up(column, row);
    assert!(app.model_picker.is_some());

    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.model_picker.is_none(), "{:?}", app.error);
    let selected = app
        .model_selection
        .selected
        .as_ref()
        .expect("selection applied");
    assert_eq!(selected.provider_id, "beta");
    assert_eq!(selected.model_key, "second");
    assert!(app.model_selection.pending);

    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("* Beta / Second"), "{text}");
    core.shutdown().unwrap();
}

#[test]
fn the_provider_panel_lists_status_and_stores_credentials() {
    use aox_credentials::MemoryCredentialStore;
    use aox_tui::keymap::Action;
    use std::sync::Arc;

    let temp = tempfile::TempDir::new().unwrap();
    let user = temp.path().join("user.toml");
    std::fs::write(
        &user,
        r#"
[provider.default]
provider = "work"
model = "sonnet"

[providers.work]
kind = "mock"
display_name = "Work"
credential = "AOX_TEST_PANEL_KEY"

[providers.work.models.sonnet]
model = "mock-1"
display_name = "Sonnet"
context_window = 200000
max_output_tokens = 8192
"#,
    )
    .unwrap();
    let (config, _) = AoxConfig::load(&aox_config::ConfigSources {
        user: Some(user),
        ..aox_config::ConfigSources::default()
    })
    .unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut settings = aox_api::CoreSettings::from_config(&config, workspace.clone());
    settings.credentials = Some(Arc::new(MemoryCredentialStore::new()));
    let core = CoreHandle::open_local(
        temp.path().join("sessions"),
        None,
        workspace.to_string_lossy(),
        &settings,
    )
    .unwrap();
    let mut app = app().with_core(core.clone());
    app.open_providers();
    let backend = TestBackend::new(100, 32);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("Providers"), "{text}");
    assert!(text.contains("missing"), "{text}");

    app.handle_action(Action::Submit);
    for character in "panel-secret".chars() {
        app.handle_action(Action::Char(character));
    }
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("API key: ************"), "{text}");
    assert!(!text.contains("panel-secret"), "{text}");

    app.handle_action(Action::Submit);
    assert!(app.provider_edit.is_none());
    let catalog = app.catalog.as_ref().expect("catalog");
    assert!(catalog.providers[0].credential.configured);
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("configured"), "{text}");
    assert!(!text.contains("panel-secret"), "{text}");
    core.shutdown().unwrap();
}

#[test]
fn transcript_selection_copies_the_rows_that_were_drawn() {
    fn line_text(line: &ratatui::text::Line<'_>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    let mut app = app();
    app.messages = std::sync::Arc::new(vec![
        Message::user("first message"),
        Message::user("second message"),
        Message::user("third message"),
    ]);
    let backend = TestBackend::new(60, 12);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let first = app.transcript_view.as_ref().unwrap().lines[0].clone();
    let top = app.transcript_view.as_ref().unwrap().top_row;
    app.selection.start(0, top);
    app.selection.drag(200, top);
    let copied = app.finish_selection().expect("copy");
    assert_eq!(copied, line_text(&first).trim());

    app.follow_tail = false;
    app.scroll_top = 2;
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let scrolled = app.transcript_view.as_ref().unwrap().lines[0].clone();
    let top = app.transcript_view.as_ref().unwrap().top_row;
    app.selection.start(0, top);
    app.selection.drag(200, top);
    let copied = app.finish_selection().expect("copy");
    assert_eq!(copied, line_text(&scrolled).trim());

    app.follow_tail = true;
    app.stream_text = "live stream tail".to_string();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let view = app.transcript_view.as_ref().unwrap();
    let last = view.lines.last().unwrap().clone();
    let row = view.top_row + (view.lines.len() as u16 - 1);
    app.selection.start(0, row);
    app.selection.drag(200, row);
    let copied = app.finish_selection().expect("copy");
    assert!(copied.contains("live stream tail"), "{copied}");
    assert_eq!(copied, line_text(&last).trim());
}

#[test]
fn the_context_bar_send_button_submits_the_composer() {
    let core = CoreHandle::mock().unwrap();
    let mut app = app().with_core(core.clone());
    app.input = "click to send".to_string();
    app.cursor = app.input.len();
    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let send = app
        .hits
        .regions()
        .iter()
        .find(|hit| hit.action == aox_tui::hits::HitAction::Send)
        .cloned()
        .expect("send hit");
    app.mouse_down(send.rect.x + 1, send.rect.y);
    app.mouse_up(send.rect.x + 1, send.rect.y);
    assert!(app.input.is_empty());
    assert_eq!(core.queue().map_or(0, |queue| queue.len()), 1);
    core.shutdown().unwrap();
}

#[test]
fn session_rows_show_the_model_badge_and_open_on_click() {
    let first: SessionId = "00000000-0000-0000-0000-000000000001".parse().unwrap();
    let second: SessionId = "00000000-0000-0000-0000-000000000002".parse().unwrap();
    let mut app = app();
    app.sessions = vec![
        aox_api::SessionSummary {
            id: first,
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
                reasoning_effort: None,
            }),
            archived: false,
            pinned: false,
        },
        aox_api::SessionSummary {
            id: second,
            created_at: 1_699_000_000_000,
            updated_at: 1_699_000_500_000,
            cwd: "E:/beta".to_string(),
            parent: None,
            title: Some("add a test".to_string()),
            message_count: 4,
            bytes: 1_024,
            origin: aox_api::SessionOrigin::User,
            format_version: aox_session::CURRENT_FORMAT_VERSION,
            delegation_depth: 0,
            interpretable: true,
            model: None,
            archived: false,
            pinned: false,
        },
    ];
    app.picker = Some(aox_tui::app::SessionPicker::default());
    let backend = TestBackend::new(120, 28);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("anthropic/sonnet"), "{text}");

    let hit = app
        .hits
        .regions()
        .iter()
        .find(|hit| hit.action == aox_tui::hits::HitAction::PickSession(1))
        .cloned()
        .expect("session hit");
    app.mouse_down(hit.rect.x + 2, hit.rect.y);
    app.mouse_up(hit.rect.x + 2, hit.rect.y);
    assert_eq!(app.picker.as_ref().unwrap().selected, 1);
    assert!(app.switch_to.is_none());
    app.mouse_down(hit.rect.x + 2, hit.rect.y);
    app.mouse_up(hit.rect.x + 2, hit.rect.y);
    assert_eq!(app.switch_to, Some(Some(second)));
}

#[test]
fn the_palette_lists_actions_and_help_documents_the_model_shortcut() {
    use aox_tui::keymap::Action;
    let mut app = app();
    app.handle_action(Action::PaletteOpen);
    app.palette.as_mut().unwrap().filter = "model".to_string();
    let items = app.filtered_palette();
    assert!(items
        .iter()
        .any(|(_, action)| *action == Action::OpenModelPicker));

    app.palette = Some(aox_tui::app::PaletteState {
        selected: 0,
        filter: "providers".to_string(),
    });
    let items = app.filtered_palette();
    assert!(items
        .iter()
        .any(|(_, action)| *action == Action::RunCommand("providers".to_string())));

    app.palette = None;
    app.open_surface(aox_ui::Surface::Help);
    let backend = TestBackend::new(100, 40);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("Alt+M"), "{text}");
    assert!(text.contains("providers"), "{text}");
}

#[test]
fn model_picker_and_provider_panel_handle_keyboard_navigation() {
    use aox_api::{
        CredentialInfo, ModelSource, ModelStatus, ModelView, ProviderAuth, ProviderStatus,
        ProviderView,
    };
    let model = || ModelView {
        key: "sonnet".to_string(),
        model: "claude-sonnet-5".to_string(),
        display_name: "Sonnet".to_string(),
        context_window: 200_000,
        max_output_tokens: 8_192,
        image_input: true,
        reasoning_efforts: vec!["low".to_string(), "high".to_string()],
        default_reasoning: Some("low".to_string()),
        price: None,
        status: ModelStatus::Available,
        source: ModelSource::Config,
    };
    let catalog = aox_api::ProviderCatalogView {
        default: None,
        fallback: None,
        failures: Vec::new(),
        providers: vec![ProviderView {
            id: "work".to_string(),
            display_name: "Work".to_string(),
            kind: "anthropic".to_string(),
            base_url: None,
            auth: ProviderAuth::Credential,
            status: ProviderStatus::Ready,
            credential: CredentialInfo {
                configured: true,
                source: None,
                writable: true,
                masked: None,
            },
            models: vec![model()],
        }],
    };
    let mut app = app();
    app.catalog = Some(catalog);
    app.model_picker = Some(aox_tui::model_picker::ModelPicker::new(
        app.catalog.as_ref().unwrap(),
        &app.model_selection,
    ));
    app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.model_picker.is_none());

    app.open_surface(aox_ui::Surface::Providers);
    app.handle_action(aox_tui::keymap::Action::Submit);
    assert!(app.provider_edit.is_some());
    app.handle_action(aox_tui::keymap::Action::Escape);
    assert!(app.provider_edit.is_none());
    assert!(app.surface_open(aox_ui::Surface::Providers));
    app.handle_action(aox_tui::keymap::Action::Escape);
    assert!(!app.surface_open(aox_ui::Surface::Providers));
}

#[tokio::test]
async fn daily_driver_switch_send_and_resume() {
    let temp = tempfile::TempDir::new().unwrap();
    let user = temp.path().join("user.toml");
    std::fs::write(
        &user,
        r#"
[provider.default]
provider = "alpha"
model = "first"

[providers.alpha]
kind = "mock"
auth = "none"
display_name = "Alpha"

[providers.alpha.models.first]
model = "mock-1"
display_name = "First"
context_window = 200000
max_output_tokens = 8192

[providers.beta]
kind = "mock"
auth = "none"
display_name = "Beta"

[providers.beta.models.second]
model = "mock-2"
display_name = "Second"
context_window = 200000
max_output_tokens = 8192
"#,
    )
    .unwrap();
    let (config, _) = AoxConfig::load(&aox_config::ConfigSources {
        user: Some(user),
        ..aox_config::ConfigSources::default()
    })
    .unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let settings = aox_api::CoreSettings::from_config(&config, workspace.clone());
    let core = CoreHandle::open_local(
        temp.path().join("sessions"),
        None,
        workspace.to_string_lossy(),
        &settings,
    )
    .unwrap();
    let id = core.session_id();
    let mut app = app().with_core(core.clone());

    app.handle_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::ALT));
    assert!(app.model_picker.is_some());
    app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(app.model_selection.pending);

    app.input = "hello".to_string();
    app.cursor = app.input.len();
    let backend = TestBackend::new(100, 28);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let send = app
        .hits
        .regions()
        .iter()
        .find(|hit| hit.action == aox_tui::hits::HitAction::Send)
        .cloned()
        .expect("send hit");
    app.mouse_down(send.rect.x + 1, send.rect.y);
    app.mouse_up(send.rect.x + 1, send.rect.y);
    core.when_idle().await.unwrap();
    while app.drain_events() {
        terminal
            .draw(|frame| screens::render(frame, &mut app))
            .unwrap();
    }
    let view = app.model_selection.clone();
    assert!(!view.pending, "{view:?}");
    assert_eq!(view.last_used.as_ref().unwrap().model_key, "second");
    core.shutdown().unwrap();

    let core = CoreHandle::open_local(
        temp.path().join("sessions"),
        Some(id),
        workspace.to_string_lossy(),
        &settings,
    )
    .unwrap();
    let resumed = App::new(I18n::new(Locale::EnUs).unwrap()).with_core(core.clone());
    assert_eq!(
        resumed.model_selection.selected.as_ref().unwrap().model_key,
        "second"
    );
    assert!(resumed.model_selection.degraded.is_none());
    core.shutdown().unwrap();
}

fn overlay_catalog() -> aox_api::ProviderCatalogView {
    use aox_api::{
        CredentialInfo, ModelSource, ModelStatus, ModelView, ProviderAuth, ProviderStatus,
        ProviderView,
    };
    let model = |key: &str| ModelView {
        key: key.to_string(),
        model: format!("{key}-upstream"),
        display_name: key.to_string(),
        context_window: 200_000,
        max_output_tokens: 8_192,
        image_input: true,
        reasoning_efforts: Vec::new(),
        default_reasoning: None,
        price: None,
        status: ModelStatus::Available,
        source: ModelSource::Config,
    };
    aox_api::ProviderCatalogView {
        default: None,
        fallback: None,
        failures: Vec::new(),
        providers: vec![ProviderView {
            id: "work".to_string(),
            display_name: "Work".to_string(),
            kind: "anthropic".to_string(),
            base_url: None,
            auth: ProviderAuth::Credential,
            status: ProviderStatus::Ready,
            credential: CredentialInfo::default(),
            models: vec![model("one"), model("two")],
        }],
    }
}

fn overlay_model_picker(app: &mut App) {
    app.model_picker = Some(aox_tui::model_picker::ModelPicker::new(
        &overlay_catalog(),
        &aox_api::SelectionView::default(),
    ));
}

fn overlay_question() -> aox_api::QuestionView {
    aox_api::QuestionView {
        call_id: aox_api::ToolCallId::new("call-q").unwrap(),
        intent: QuestionIntent::Plain,
        detail: None,
        questions: vec![UserQuestion {
            id: "q1".to_string(),
            header: "Pick".to_string(),
            question: "Which option?".to_string(),
            multi_select: false,
            options: vec![UserQuestionOption {
                label: "A".to_string(),
                description: "first".to_string(),
            }],
        }],
    }
}

fn overlay_approval() -> ApprovalView {
    ApprovalView {
        id: ApprovalId::new(),
        call_id: aox_api::ToolCallId::new("call-a").unwrap(),
        tool_name: "shell".to_string(),
        reason: "needs approval".to_string(),
        input: serde_json::json!({"command": "git status"}),
        rule_preview: "shell(git status:*)".to_string(),
    }
}

#[test]
fn approval_owns_input_over_model_picker_and_info_panel() {
    let mut app = app();
    overlay_model_picker(&mut app);
    app.info_panel = Some(aox_tui::app::InfoPanel::new(
        "Info",
        vec!["line".to_string()],
    ));
    app.pending_approval = Some(overlay_approval());
    app.sync_surfaces();
    assert_eq!(
        app.active_surface().map(aox_ui::Surface::id),
        Some("approval")
    );

    app.handle_action(Action::ApprovalNext);
    assert_eq!(app.approval_choice, 1);
    assert!(app.model_picker.is_some());
    assert!(app.info_panel.is_some());

    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.model_picker.is_some());
    assert!(app.info_panel.is_some());
}

#[test]
fn question_owns_input_over_providers() {
    let mut app = app();
    app.open_surface(aox_ui::Surface::Providers);
    app.pending_question = Some(overlay_question());
    app.sync_surfaces();
    assert_eq!(
        app.active_surface().map(aox_ui::Surface::id),
        Some("question")
    );

    app.handle_action(Action::QuestionCancel);
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.surface_open(aox_ui::Surface::Providers));
    assert!(app.pending_question.is_some());
}

#[test]
fn render_and_input_share_the_overlay_stack_top() {
    let mut app = app();
    overlay_model_picker(&mut app);
    app.info_panel = Some(aox_tui::app::InfoPanel::new(
        "Info",
        vec!["line".to_string()],
    ));
    app.sync_surfaces();
    assert_eq!(
        app.active_surface().map(aox_ui::Surface::id),
        Some("model_picker")
    );

    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("Models"), "{text}");
    assert!(!text.contains("Info"), "{text}");

    let before_selected = app.model_picker.as_ref().unwrap().selected;
    let before_scroll = app.info_panel.as_ref().unwrap().scroll;
    app.handle_action(Action::Down);
    assert_ne!(app.model_picker.as_ref().unwrap().selected, before_selected);
    assert_eq!(app.info_panel.as_ref().unwrap().scroll, before_scroll);

    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.model_picker.is_none());
    assert!(app.info_panel.is_some());
}

#[test]
fn a_click_is_dropped_when_the_hit_layout_changed() {
    let core = CoreHandle::mock().unwrap();
    let mut app = app().with_core(core.clone());
    app.input = "stale click".to_string();
    app.cursor = app.input.len();
    let backend = TestBackend::new(80, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let send = app
        .hits
        .regions()
        .iter()
        .find(|hit| hit.action == aox_tui::hits::HitAction::Send)
        .cloned()
        .expect("send hit");
    app.mouse_down(send.rect.x + 1, send.rect.y);
    app.reset_hits();
    app.push_hit(
        ratatui::layout::Rect::new(2, 2, 4, 1),
        aox_tui::hits::HitAction::Stop,
    );
    app.end_hits();
    app.mouse_up(send.rect.x + 1, send.rect.y);
    assert_eq!(app.input, "stale click");
    assert_eq!(core.queue().map_or(0, |queue| queue.len()), 0);
    core.shutdown().unwrap();
}

#[test]
fn opening_and_closing_surfaces_restores_focus() {
    fn active(app: &App) -> Option<String> {
        app.focus().active().map(|id| id.as_str().to_string())
    }

    let mut app = app();
    app.sync_surfaces();
    assert_eq!(active(&app).as_deref(), Some("shell.composer"));

    overlay_model_picker(&mut app);
    app.sync_surfaces();
    assert_eq!(active(&app).as_deref(), Some("model_picker.main"));

    app.pending_approval = Some(overlay_approval());
    app.sync_surfaces();
    assert_eq!(active(&app).as_deref(), Some("approval.main"));

    app.pending_approval = None;
    app.sync_surfaces();
    assert_eq!(active(&app).as_deref(), Some("model_picker.main"));

    app.model_picker = None;
    app.sync_surfaces();
    assert_eq!(active(&app).as_deref(), Some("shell.composer"));
}

#[test]
fn activity_tabs_switch_by_key_and_click() {
    let mut app = app();
    app.open_activity(ActivityTab::Tasks);
    let backend = TestBackend::new(120, 34);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();

    app.handle_action(Action::TabNext);
    assert_eq!(app.activity_tab, ActivityTab::Jobs);
    assert!(app.surface_open(aox_ui::Surface::Activity));

    let regions = app.hits.regions().to_vec();
    let tasks = regions
        .iter()
        .find(|region| region.action == HitAction::SelectActivityTab(0))
        .expect("tasks tab hit");
    app.mouse_down(tasks.rect.x + 1, tasks.rect.y);
    app.mouse_up(tasks.rect.x + 1, tasks.rect.y);
    assert_eq!(app.activity_tab, ActivityTab::Tasks);

    app.handle_action(Action::Escape);
    assert!(!app.surface_open(aox_ui::Surface::Activity));
}

#[test]
fn extensions_tabs_switch_by_key_and_close() {
    let mut app = app();
    app.open_extensions(ExtensionTab::Mcp);
    assert!(app.surface_open(aox_ui::Surface::Extensions));
    app.handle_action(Action::TabNext);
    assert_eq!(app.extension_tab, ExtensionTab::Plugins);
    app.handle_action(Action::Char('3'));
    assert_eq!(app.extension_tab, ExtensionTab::Market);
    app.handle_action(Action::Escape);
    assert!(!app.surface_open(aox_ui::Surface::Extensions));
}

#[test]
fn killing_a_job_asks_for_confirmation_first() {
    let mut app = app();
    app.open_activity(ActivityTab::Jobs);
    app.jobs = vec![aox_api::JobView {
        id: aox_api::JobId::new(),
        kind: "shell".to_string(),
        label: "cargo test".to_string(),
        status: aox_api::JobStatus::Running,
        progress: None,
        detail: None,
        exit_code: None,
        started_at: 0,
        finished_at: None,
        output: JobOutputInfo {
            total: 0,
            earliest: 0,
            spill_paths: Vec::new(),
        },
    }];
    app.handle_action(Action::Char('k'));
    let confirm = app.confirm.as_ref().expect("confirmation opened");
    assert_eq!(confirm.confirm.id.as_str(), "job.kill");
    assert!(confirm.destructive);
    app.handle_action(Action::Escape);
    assert!(app.confirm.is_none());

    app.handle_action(Action::Char('k'));
    app.handle_action(Action::Submit);
    assert!(app.confirm.is_none());
}

#[test]
fn deleting_a_schedule_asks_for_confirmation_first() {
    let mut app = app();
    app.open_activity(ActivityTab::Schedules);
    app.schedules = vec![aox_api::ScheduleView {
        id: aox_api::ScheduleId::new(),
        title: "nightly".to_string(),
        prompt: "run the checks".to_string(),
        timing: ScheduleTiming::Every {
            every_seconds: 3600,
        },
        target: ScheduleTarget::New { cwd: None },
        status: aox_api::ScheduleStatus::Active,
        scheduled_at_ms: 0,
        scheduled_at: "1970-01-01T00:00:00Z".to_string(),
        created_at_ms: 0,
        updated_at_ms: 0,
        last_delivery: None,
        delivery_count: 0,
        last_error: None,
    }];
    app.handle_action(Action::Char('d'));
    let confirm = app.confirm.as_ref().expect("confirmation opened");
    assert_eq!(confirm.confirm.id.as_str(), "schedule.delete");
    app.handle_action(Action::Char('n'));
    assert!(app.confirm.is_none());
}

#[test]
fn errors_and_attention_reach_the_notification_center() {
    let mut app = app();
    app.apply_event(CoreEvent::Error(Notice::new(
        ErrorCode::LlmError,
        "upstream boom",
    )));
    assert_eq!(app.notices.items().len(), 1);
    assert_eq!(app.notices.items()[0].level, NoticeLevel::Error);
    assert_eq!(
        app.notices.items()[0].code.as_deref(),
        Some(ErrorCode::LlmError.as_str())
    );
    assert_eq!(app.notices.unread(), 1);

    app.open_notifications();
    assert!(app.surface_open(aox_ui::Surface::Notifications));
    assert_eq!(app.notices.unread(), 0);
    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("Notifications"));
    assert!(text.contains("upstream boom"));
    assert!(text.contains("error"));

    app.handle_action(Action::Char('x'));
    assert!(app.notices.is_empty());
    app.handle_action(Action::Escape);
    assert!(!app.surface_open(aox_ui::Surface::Notifications));
}

#[test]
fn confirm_dialog_renders_and_accepts_clicks() {
    let mut app = app();
    app.confirm = Some(
        aox_ui::ConfirmModel::new(
            "confirm-kill-job-title",
            "Stop cargo test?",
            aox_ui::ActionRef::new(aox_ui::ActionId::new("job.kill")),
        )
        .destructive(),
    );
    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("Kill job"));
    assert!(text.contains("Stop cargo test?"));
    assert!(text.contains("Confirm"));

    let regions = app.hits.regions().to_vec();
    let yes = regions
        .iter()
        .find(|region| region.action == HitAction::ConfirmAccept)
        .expect("confirm button hit");
    app.mouse_down(yes.rect.x + 1, yes.rect.y);
    app.mouse_up(yes.rect.x + 1, yes.rect.y);
    assert!(app.confirm.is_none());
}

#[test]
fn provider_setup_and_default_model_write_the_session_config() {
    let temp = tempfile::TempDir::new().unwrap();
    let user = temp.path().join("user.toml");
    std::fs::write(
        &user,
        r#"
[provider.default]
provider = "alpha"
model = "first"

[providers.alpha]
kind = "mock"
auth = "none"

[providers.alpha.models.first]
model = "mock-1"
context_window = 200000
max_output_tokens = 8192

[providers.beta]
kind = "mock"
auth = "none"

[providers.beta.models.second]
model = "mock-2"
context_window = 200000
max_output_tokens = 8192
"#,
    )
    .unwrap();
    let (config, _) = AoxConfig::load(&aox_config::ConfigSources {
        user: Some(user.clone()),
        ..aox_config::ConfigSources::default()
    })
    .unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let sessions = temp.path().join("sessions");
    let mut settings = aox_api::CoreSettings::from_config(&config, workspace.clone());
    settings.user_config_path = Some(user.clone());
    let core =
        CoreHandle::open_local(&sessions, None, workspace.to_string_lossy(), &settings).unwrap();
    let mut app = app().with_core(core.clone());

    app.open_providers();
    app.handle_action(Action::Char('a'));
    for character in "local mock fast mock-9".chars() {
        app.handle_action(Action::Char(character));
    }
    app.handle_action(Action::Submit);
    let text = std::fs::read_to_string(&user).unwrap();
    assert!(text.contains("[providers.local]"));
    assert!(text.contains("[providers.local.models.fast]"), "{text}");
    assert!(text.contains("provider = \"local\""));
    assert!(text.contains("model = \"fast\""));

    app.close_surface(aox_ui::Surface::Providers);
    app.open_model_picker();
    for character in "second".chars() {
        app.handle_action(Action::Char(character));
    }
    app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
    assert!(app.model_picker.is_none());
    let text = std::fs::read_to_string(&user).unwrap();
    assert!(text.contains("provider = \"beta\""));
    assert!(text.contains("model = \"second\""));
    core.shutdown().unwrap();
}

#[test]
fn every_surface_renders_in_both_locales_and_all_themes() {
    fn prepare(app: &mut App, surface: aox_ui::Surface) {
        match surface {
            aox_ui::Surface::Approval => app.pending_approval = Some(overlay_approval()),
            aox_ui::Surface::Question => app.pending_question = Some(overlay_question()),
            aox_ui::Surface::Confirm => {
                app.confirm = Some(
                    aox_ui::ConfirmModel::new(
                        "confirm-kill-job-title",
                        "Stop the job?",
                        aox_ui::ActionRef::new(aox_ui::ActionId::new("job.kill")),
                    )
                    .destructive(),
                );
            }
            aox_ui::Surface::DirectoryPicker => {
                app.directory_picker = Some(aox_tui::app::DirectoryPicker {
                    current: PathBuf::from("."),
                    entries: Vec::new(),
                    selected: 0,
                    trust: false,
                    purpose: aox_tui::app::DirectoryPurpose::WorkingDirectory,
                });
            }
            aox_ui::Surface::Sessions => {
                app.picker = Some(aox_tui::app::SessionPicker::default());
            }
            aox_ui::Surface::ModelPicker => overlay_model_picker(app),
            aox_ui::Surface::Palette => {
                app.palette = Some(aox_tui::app::PaletteState::default());
            }
            aox_ui::Surface::ErrorDetails => {
                app.error = Some(Notice::new(ErrorCode::SessionOpen, "details"));
            }
            aox_ui::Surface::Search => {
                app.search = Some(aox_tui::app::SearchState::default());
            }
            aox_ui::Surface::Mention => {
                app.mention = Some(aox_tui::app::MentionState::default());
            }
            aox_ui::Surface::InfoPanel => {
                app.info_panel = Some(aox_tui::app::InfoPanel::new(
                    "Info",
                    vec!["line".to_string()],
                ));
            }
            _ => app.open_surface(surface),
        }
        if !matches!(
            surface,
            aox_ui::Surface::Approval
                | aox_ui::Surface::Question
                | aox_ui::Surface::Confirm
                | aox_ui::Surface::DirectoryPicker
                | aox_ui::Surface::Sessions
                | aox_ui::Surface::ModelPicker
                | aox_ui::Surface::Palette
                | aox_ui::Surface::Search
                | aox_ui::Surface::Mention
                | aox_ui::Surface::InfoPanel
        ) {
            app.open_surface(surface);
        }
    }

    for locale in [Locale::EnUs, Locale::ZhCn] {
        for theme in [Theme::Dark, Theme::Light, Theme::Mono, Theme::HighContrast] {
            for surface in aox_ui::Surface::ALL {
                for (width, height) in [(80, 24), (120, 40)] {
                    let mut app = App::new(I18n::new(locale).unwrap());
                    app.theme = theme;
                    prepare(&mut app, *surface);
                    let backend = TestBackend::new(width, height);
                    let mut terminal = Terminal::new(backend).unwrap();
                    terminal
                        .draw(|frame| screens::render(frame, &mut app))
                        .unwrap();
                    assert!(
                        terminal
                            .backend()
                            .buffer()
                            .content
                            .iter()
                            .any(|cell| cell.symbol() != " "),
                        "{:?} rendered blank in {locale:?}/{theme:?}",
                        surface
                    );
                }
            }
        }
    }
}

#[test]
fn activity_timeline_tab_syncs_and_renders_lifecycle_entries() {
    let mut app = app();
    let mut values = std::collections::BTreeMap::new();
    values.insert(
        "lifecycle".to_string(),
        serde_json::json!({
            "total": 2,
            "entries": [
                {
                    "seq": 3,
                    "time": 1_700_000_000_000i64,
                    "source": "job",
                    "action": "started",
                    "subject": "cargo check",
                    "status": "running",
                    "detail": "shell"
                },
                {
                    "seq": 4,
                    "time": 1_700_000_001_000i64,
                    "source": "team",
                    "action": "task_claimed",
                    "subject": "t1",
                    "status": null,
                    "detail": "owner=worker · v2"
                }
            ]
        }),
    );
    app.apply_event(CoreEvent::Projections(aox_api::ProjectionSnapshot {
        as_of_seq: aox_types::EventSeq::new(4),
        values,
    }));
    app.handle_action(Action::Char('5'));
    // Without Activity open, '5' goes to composer; open Activity and switch with '5'.
    app.input.clear();
    app.cursor = 0;
    app.open_activity(ActivityTab::Tasks);
    app.handle_action(Action::Char('5'));
    assert_eq!(app.activity_tab, ActivityTab::Timeline);
    let backend = TestBackend::new(100, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("[job] started cargo check"), "{text}");
    assert!(text.contains("[team] task_claimed t1"), "{text}");
    app.handle_action(Action::Down);
    assert_eq!(app.timeline_selected, 1);
    app.handle_action(Action::Up);
    assert_eq!(app.timeline_selected, 0);
}

#[test]
fn cancel_turn_clears_later_queue_before_idle() {
    let core = CoreHandle::mock().unwrap();
    let mut app = app().with_core(core.clone());
    app.status = AgentStatus::Running;
    app.input = "queued for later".to_string();
    app.cursor = app.input.len();
    app.handle_action(Action::SubmitLater);
    assert_eq!(app.later_count, 1);
    assert!(app.input.is_empty());

    app.handle_action(Action::Cancel);
    assert_eq!(app.later_count, 0);

    app.apply_event(CoreEvent::Status(AgentStatus::Idle));
    assert_eq!(core.queue().map_or(0, |queue| queue.len()), 0);
    core.shutdown().unwrap();
}

#[tokio::test]
async fn plan_and_permissions_commands_check_policy_and_sync_mode() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut settings = aox_api::CoreSettings {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        workspace: workspace.clone(),
        permission_mode: PermissionMode::Default,
        ..aox_api::CoreSettings::default()
    };
    settings.managed_policy.modes = aox_config::ManagedModes {
        allow_bypass: false,
        allow_auto: false,
    };
    let core = CoreHandle::open_local(
        temp.path().join("sessions"),
        None,
        workspace.to_string_lossy(),
        &settings,
    )
    .unwrap();
    let mut events = core.subscribe();
    let mut app = app().with_core(core.clone());
    assert_eq!(app.diagnostics.permission_mode, "default");

    async fn wait_for_mode_event(
        events: &mut tokio::sync::broadcast::Receiver<CoreEvent>,
        expected: PermissionMode,
    ) {
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                match events.recv().await {
                    Ok(CoreEvent::Session(event))
                        if matches!(
                            event.data,
                            SessionEventData::PermissionModeChanged { mode, .. } if mode == expected
                        ) =>
                    {
                        break;
                    }
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        panic!("core event stream closed before mode {expected:?}")
                    }
                }
            }
        })
        .await
        .expect("timed out waiting for PermissionModeChanged event");
    }

    // Refused mode via /permissions does not mutate diagnostics optimistically.
    app.input = "/permissions auto".to_string();
    app.cursor = app.input.len();
    app.submit();
    assert_eq!(app.diagnostics.permission_mode, "default");
    assert!(app.error.is_some());

    // /plan calls try_set_permission_mode and syncs on Ok; /plan off restores default.
    app.input = "/plan".to_string();
    app.cursor = app.input.len();
    app.submit();
    assert!(app.error.is_none(), "{:?}", app.error);
    assert_eq!(app.diagnostics.permission_mode, "plan");
    wait_for_mode_event(&mut events, PermissionMode::Plan).await;
    assert_eq!(core.permission_mode(), PermissionMode::Plan);

    app.input = "/plan off".to_string();
    app.cursor = app.input.len();
    app.submit();
    wait_for_mode_event(&mut events, PermissionMode::Default).await;
    while app.drain_events() {}
    assert_eq!(app.diagnostics.permission_mode, "default");
    assert_eq!(core.permission_mode(), PermissionMode::Default);

    // /plan without core reports an error and does not mutate diagnostics.
    let mut detached = self::app();
    detached.diagnostics.permission_mode = "default".to_string();
    detached.input = "/plan write a test".to_string();
    detached.cursor = detached.input.len();
    detached.submit();
    assert_eq!(detached.diagnostics.permission_mode, "default");
    assert_eq!(
        detached.error.as_ref().map(Notice::code),
        Some(ErrorCode::CoreUnavailable)
    );
    assert_eq!(detached.input, "/plan write a test");

    // Shift+Tab cycles allowed modes, skipping locked auto/bypass_permissions.
    app.handle_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    assert_eq!(app.diagnostics.permission_mode, "accept_edits");
    assert_eq!(core.permission_mode(), PermissionMode::AcceptEdits);
    core.shutdown().unwrap();
}

#[test]
fn inline_model_and_compact_commands_forward_arguments() {
    let temp = tempfile::tempdir().unwrap();
    let user = temp.path().join("user.toml");
    std::fs::write(
        &user,
        r#"
[provider.default]
provider = "alpha"
model = "first"

[providers.alpha]
kind = "mock"
auth = "none"

[providers.alpha.models.first]
model = "mock-1"
context_window = 200000
max_output_tokens = 8192

[providers.beta]
kind = "mock"
auth = "none"

[providers.beta.models.second]
model = "mock-2"
context_window = 200000
max_output_tokens = 8192
"#,
    )
    .unwrap();
    let (config, _) = AoxConfig::load(&aox_config::ConfigSources {
        user: Some(user),
        ..aox_config::ConfigSources::default()
    })
    .unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let settings = aox_api::CoreSettings::from_config(&config, workspace.clone());
    let core = CoreHandle::open_local(
        temp.path().join("sessions"),
        None,
        workspace.to_string_lossy(),
        &settings,
    )
    .unwrap();
    let mut app = app().with_core(core.clone());

    app.input = "/model beta/second".to_string();
    app.cursor = app.input.len();
    app.submit();
    assert!(app.error.is_none(), "{:?}", app.error);
    assert_eq!(
        app.model_selection
            .selected
            .as_ref()
            .map(|sel| sel.model_key.as_str()),
        Some("second")
    );

    app.input = "/compact focus on parser tests".to_string();
    app.cursor = app.input.len();
    app.submit();
    assert!(app.error.is_none(), "{:?}", app.error);
    assert!(app
        .notices
        .items()
        .iter()
        .any(|notice| notice.message.contains("focus on parser tests")));
    core.shutdown().unwrap();
}

#[test]
fn sequential_pending_approvals_reset_choice_and_arming() {
    let mut app = app();
    app.set_approval_arm_ms(5_000);
    let mut first_view = conversation(Vec::new());
    first_view.status = AgentStatus::Running;
    first_view.pending_approval = Some(ApprovalView {
        id: ApprovalId::new(),
        call_id: ToolCallId::new("call-1").unwrap(),
        tool_name: "shell".to_string(),
        reason: "first".to_string(),
        input: serde_json::json!({"command": "echo 1"}),
        rule_preview: "shell(echo:*)".to_string(),
    });
    app.apply_event(CoreEvent::Conversation(first_view));
    app.handle_action(Action::ApprovalNext);
    assert_eq!(app.approval_choice, 1);

    let mut second_view = conversation(Vec::new());
    second_view.status = AgentStatus::Running;
    second_view.pending_approval = Some(ApprovalView {
        id: ApprovalId::new(),
        call_id: ToolCallId::new("call-2").unwrap(),
        tool_name: "shell".to_string(),
        reason: "second".to_string(),
        input: serde_json::json!({"command": "echo 2"}),
        rule_preview: "shell(echo:*)".to_string(),
    });
    app.apply_event(CoreEvent::Conversation(second_view));
    assert_eq!(app.approval_choice, 0);
    app.handle_action(Action::ApprovalAllowOnce);
    assert!(
        app.pending_approval.is_some(),
        "sequential approval must re-arm before allow keys unlock"
    );
}

#[test]
fn esc_resets_provider_edit_kind_to_credential() {
    let mut app = app();
    app.open_surface(aox_ui::Surface::Providers);
    app.handle_action(Action::Char('a'));
    assert_eq!(
        app.provider_edit_kind,
        aox_tui::app::ProviderEditKind::Provider
    );
    app.handle_action(Action::Escape);
    assert!(app.provider_edit.is_none());
    assert_eq!(
        app.provider_edit_kind,
        aox_tui::app::ProviderEditKind::Credential
    );
}

#[tokio::test]
async fn prompt_fork_and_skill_turn_tools_honor_turn_scope() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    let cmd_dir = workspace.join(".aox").join("commands");
    std::fs::create_dir_all(&cmd_dir).unwrap();
    std::fs::write(
        cmd_dir.join("scoped.md"),
        "---\ndescription: Turn scoped tool command\nallowed-tools: shell(echo:*)\n---\nRun $ARGUMENTS\n",
    )
    .unwrap();
    std::fs::write(
        cmd_dir.join("forked.md"),
        "---\ndescription: Forked command\ncontext: fork\n---\nInvestigate $ARGUMENTS\n",
    )
    .unwrap();

    let mut settings = aox_api::CoreSettings {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        workspace: workspace.clone(),
        trust_project: true,
        ..aox_api::CoreSettings::default()
    };
    let core = CoreHandle::open_local(
        temp.path().join("sessions"),
        None,
        workspace.to_string_lossy(),
        &settings,
    )
    .unwrap();
    let mut app = app().with_core(core.clone());

    // /scoped grants SkillTurn tools rather than permanent Session rules, and submits prompt text.
    app.input = "/scoped hello".to_string();
    app.cursor = app.input.len();
    app.submit();
    assert!(app.error.is_none(), "{:?}", app.error);
    core.when_idle().await.unwrap();
    while app.drain_events() {}

    // /forked runs in a child session via fork_skill_with_options instead of parent turn.
    let messages_before = app.messages.len();
    app.input = "/forked bug".to_string();
    app.cursor = app.input.len();
    app.submit();
    assert!(app.error.is_none(), "{:?}", app.error);
    assert!(app
        .notices
        .items()
        .iter()
        .any(|notice| notice.message.contains("forked")));
    core.when_idle().await.unwrap();
    while app.drain_events() {}
    assert!(app
        .messages
        .iter()
        .skip(messages_before)
        .all(|msg| !msg.text().contains("Investigate bug")));
    let _ = &mut settings;
    core.shutdown().unwrap();
}

#[test]
fn tool_cards_expand_output_and_diff_without_hiding() {
    let call_id = ToolCallId::new("call-expand").unwrap();
    let mut assistant = Message::assistant("Done.", "mock", "mock-1");
    assistant.content.push(ContentBlock::ToolCall {
        id: call_id.clone(),
        name: "edit_file".to_string(),
        arguments: "{}".to_string(),
    });
    let long_output = (1..=10)
        .map(|i| format!("output line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut view = conversation(vec![assistant]);
    view.tool_cards = std::sync::Arc::new(vec![ToolCardView {
        call_id: call_id.clone(),
        name: "edit_file".to_string(),
        turn: TurnId::new(1),
        step: StepId::new(1),
        status: ToolCardStatus::Succeeded,
        input: serde_json::json!({"file_path": "src/lib.rs"}),
        output: long_output,
        output_truncated: false,
        error: None,
        diff: Some(DiffView {
            path: "src/lib.rs".to_string(),
            lines: vec![DiffLine {
                kind: DiffKind::Add,
                text: "added".to_string(),
                old_line: None,
                new_line: Some(1),
            }],
            truncated: false,
        }),
    }]);
    let mut app = app();
    app.apply_event(CoreEvent::Conversation(view));

    let backend = TestBackend::new(90, 30);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let collapsed = buffer_text(terminal.backend().buffer());
    assert!(!collapsed.contains("output line 10"));

    // Click the tool card header HitRegion to toggle expansion.
    let toggle = app
        .hits
        .regions()
        .iter()
        .find(|hit| hit.action == HitAction::ToggleToolCard(call_id.clone()))
        .cloned()
        .expect("tool card hit region");
    app.mouse_down(toggle.rect.x + 1, toggle.rect.y);
    app.mouse_up(toggle.rect.x + 1, toggle.rect.y);
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let expanded = buffer_text(terminal.backend().buffer());
    assert!(expanded.contains("output line 1"), "{expanded}");
    assert!(expanded.contains("output line 10"), "{expanded}");
}

#[test]
fn info_panel_wraps_and_scrolls_logical_lines() {
    let mut app = app();
    let long_first = format!("{} WRAP_TAIL", "A".repeat(45));
    app.info_panel = Some(aox_tui::app::InfoPanel::new(
        "Info",
        vec![
            long_first,
            "SECOND_LINE".to_string(),
            "THIRD_LINE".to_string(),
            "FOURTH_LINE".to_string(),
            "FIFTH_LINE".to_string(),
            "SIXTH_LINE".to_string(),
        ],
    ));
    let backend = TestBackend::new(60, 12);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains(&"A".repeat(43)), "{text}");
    assert!(text.contains("WRAP_TAIL"), "{text}");
    assert!(text.contains("SECOND_LINE"), "{text}");
    assert!(!text.contains("SIXTH_LINE"), "{text}");

    // Scrolling down by 1 skips only the first visual wrapped line, keeping WRAP_TAIL.
    app.handle_action(Action::Down);
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let scrolled = buffer_text(terminal.backend().buffer());
    assert!(!scrolled.contains(&"A".repeat(43)), "{scrolled}");
    assert!(scrolled.contains("WRAP_TAIL"), "{scrolled}");
    assert!(scrolled.contains("SECOND_LINE"), "{scrolled}");
    assert!(scrolled.contains("SIXTH_LINE"), "{scrolled}");
}

#[test]
fn modals_have_hit_regions_and_gate_background_selection() {
    let mut app = app();
    let mut view = conversation(vec![Message::user("background transcript text")]);
    view.status = AgentStatus::Running;
    view.pending_approval = Some(overlay_approval());
    app.apply_event(CoreEvent::Conversation(view));
    let backend = TestBackend::new(90, 26);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();

    // Background selection must not start while modal is open.
    app.mouse_down(2, 2);
    app.mouse_drag(10, 2);
    assert!(app.selection.is_empty());
    assert!(app.mouse_up(10, 2).is_none());

    let allow_hit = app
        .hits
        .regions()
        .iter()
        .find(|hit| hit.action == HitAction::ChooseApproval(1))
        .cloned()
        .expect("approval choice hit");
    app.mouse_down(allow_hit.rect.x + 1, allow_hit.rect.y);
    app.mouse_up(allow_hit.rect.x + 1, allow_hit.rect.y);
    assert_eq!(app.approval_choice, 1);

    let mut q_view = conversation(vec![Message::user("background transcript text")]);
    q_view.status = AgentStatus::Running;
    q_view.pending_question = Some(overlay_question());
    app.apply_event(CoreEvent::Conversation(q_view));
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    app.mouse_down(2, 2);
    app.mouse_drag(10, 2);
    assert!(app.selection.is_empty());
    let option_hit = app
        .hits
        .regions()
        .iter()
        .find(|hit| hit.action == HitAction::SelectQuestionOption(0))
        .cloned()
        .expect("question option hit");
    app.mouse_down(option_hit.rect.x + 1, option_hit.rect.y);
    app.mouse_up(option_hit.rect.x + 1, option_hit.rect.y);
    assert!(app.question_selected[0].contains("A"));
}

#[test]
fn help_panel_keeps_composer_active_and_dismisses_in_vim_mode() {
    let mut app = app();
    app.vim_enabled = true;
    app.vim_mode = VimMode::Insert;
    app.open_surface(aox_ui::Surface::Help);
    assert!(app.composer_active());
    app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(!app.surface_open(aox_ui::Surface::Help));
}

#[test]
fn tasks_view_supports_inspect_scroll_recent_tools_and_steer() {
    let core = CoreHandle::mock().unwrap();
    let mut app = app().with_core(core.clone());
    app.open_activity(ActivityTab::Tasks);
    app.tasks = vec![SubagentTaskView {
        id: SessionId::new(),
        name: "worker".to_string(),
        run_seq: 1,
        prompt: "fix bugs".to_string(),
        status: SubagentTaskStatus::Running,
        output: (1..=30)
            .map(|i| format!("task output line {i}"))
            .collect::<Vec<_>>()
            .join("\n"),
        usage: TokenUsage::default(),
        tool_uses: 3,
        duration_ms: 420,
        last_activity: Some("running cargo test".to_string()),
        recent_tools: vec!["read_file".to_string(), "shell".to_string()],
        interrupted: false,
    }];

    let backend = TestBackend::new(100, 24);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("read_file, shell"), "{text}");

    // Enter opens inspect mode and Up/Down scroll.
    app.handle_action(Action::Submit);
    assert!(app.task_inspect);
    app.handle_action(Action::Down);
    assert_eq!(app.task_scroll, 1);

    // 'm' enters steer input and submits a steer instruction.
    app.handle_action(Action::Char('m'));
    assert!(app.task_steer_edit.is_some());
    for character in "focus on tests".chars() {
        app.handle_action(Action::Char(character));
    }
    app.handle_action(Action::Submit);
    assert!(app.task_steer_edit.is_none());
    assert!(app
        .task_notice
        .as_deref()
        .is_some_and(|notice| notice.contains("worker")));

    // Esc exits inspect back to task list, then second Esc closes Activity.
    app.handle_action(Action::Escape);
    assert!(!app.task_inspect);
    assert!(app.surface_open(aox_ui::Surface::Activity));
    app.handle_action(Action::Escape);
    assert!(!app.surface_open(aox_ui::Surface::Activity));
    core.shutdown().unwrap();
}

#[test]
fn plugins_panel_uses_live_mcp_servers_over_stale_diagnostics() {
    let core = CoreHandle::mock().unwrap();
    let mut app = app().with_core(core.clone());
    app.diagnostics.mcp_servers = vec![aox_api::McpServerView {
        name: "stale-server".to_string(),
        connected: false,
        state: "failed".to_string(),
        enabled: true,
        needs_auth: false,
        tools: 0,
        sandbox: "read-only".to_string(),
        error: Some("stale".to_string()),
        auth_url: None,
        oauth_phase: None,
    }];
    app.open_extensions(ExtensionTab::Plugins);
    app.mcp_servers = vec![aox_api::McpServerView {
        name: "live-server".to_string(),
        connected: true,
        state: "ready".to_string(),
        enabled: true,
        needs_auth: false,
        tools: 5,
        sandbox: "read-only".to_string(),
        error: None,
        auth_url: None,
        oauth_phase: None,
    }];
    let backend = TestBackend::new(100, 32);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| screens::render(frame, &mut app))
        .unwrap();
    let text = buffer_text(terminal.backend().buffer());
    assert!(text.contains("live-server: 5 tools"), "{text}");
    assert!(!text.contains("stale-server"), "{text}");
    core.shutdown().unwrap();
}

#[test]
fn mention_cache_avoids_rescanning_deleted_files_within_ttl() {
    let temp = tempfile::TempDir::new().unwrap();
    std::fs::create_dir_all(temp.path().join("src")).unwrap();
    let file = temp.path().join("src/cached.rs");
    std::fs::write(&file, "").unwrap();
    let mut app = app();
    app.working_directory = temp.path().display().to_string();
    app.diagnostics.workspace = temp.path().display().to_string();

    // First keystroke populates cache; removing the file afterwards proves subsequent
    // keystrokes read from cache instead of walking the filesystem synchronously.
    app.handle_key(KeyEvent::new(KeyCode::Char('@'), KeyModifiers::NONE));
    std::fs::remove_file(&file).unwrap();
    for character in "cach".chars() {
        app.handle_key(KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE));
    }
    let mention = app.mention.as_ref().expect("cached mention popup");
    assert!(mention
        .candidates
        .iter()
        .any(|path| path == "src/cached.rs"));
}
