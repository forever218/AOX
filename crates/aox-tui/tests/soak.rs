use aox_api::{
    AgentStatus, ContentBlock, ConversationView, CoreEvent, Message, StreamDelta, TokenUsage,
};
use aox_i18n::{I18n, Locale};
use aox_tui::app::App;
use aox_tui::screens;
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn app() -> App {
    App::new(I18n::new(Locale::EnUs).unwrap())
}

#[test]
#[ignore = "soak: run explicitly or in CI with --ignored"]
fn render_soak_keeps_drawing_without_panicking() {
    let backend = TestBackend::new(120, 40);
    let mut terminal = Terminal::new(backend).unwrap();
    let mut app = app();
    let messages = (0..120)
        .map(|index| {
            let mut message = Message::assistant(format!("soak message {index}"), "mock", "mock-1");
            message.content.push(ContentBlock::Text {
                text: "```rust\nfn soak() -> usize { 1 }\n```".to_string(),
            });
            message
        })
        .collect::<Vec<_>>();
    for round in 0..2_000 {
        app.apply_event(CoreEvent::Conversation(ConversationView {
            session_id: aox_api::SessionId::new(),
            messages: messages.clone().into(),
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
        app.apply_event(CoreEvent::Stream(StreamDelta::Text(format!(
            "delta {round} "
        ))));
        terminal
            .draw(|frame| screens::render(frame, &mut app))
            .unwrap();
        assert!(!terminal.backend().buffer().content.is_empty());
    }
    assert!(app.messages.len() >= 120);
}
