use std::time::{Duration, Instant};

use aox_api::{
    AgentStatus, ConversationView, CoreEvent, Message, SessionId, StreamDelta, TokenUsage,
};
use aox_i18n::{I18n, Locale};
use aox_tui::app::App;
use aox_tui::keymap::Action;
use aox_tui::screens;
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn draw(app: &mut App, width: u16, height: u16) {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal.draw(|frame| screens::render(frame, app)).unwrap();
}

fn p95(samples: &mut [Duration]) -> Duration {
    samples.sort();
    samples[(samples.len() * 95 / 100).min(samples.len() - 1)]
}

#[test]
fn latency_budgets_hold_for_a_large_transcript() {
    let mut app = App::new(I18n::new(Locale::EnUs).unwrap());
    let messages: Vec<Message> = (0..500)
        .map(|index| {
            if index % 2 == 0 {
                Message::user(format!("request {index}: inspect the parser"))
            } else {
                Message::assistant(
                    format!("response {index}: the parser handles the happy path"),
                    "mock",
                    "mock-1",
                )
            }
        })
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

    let start = Instant::now();
    draw(&mut app, 120, 40);
    let first_frame = start.elapsed();
    assert!(
        first_frame <= Duration::from_millis(200),
        "first frame took {first_frame:?}"
    );

    let mut keystrokes = Vec::with_capacity(100);
    for _ in 0..100 {
        let start = Instant::now();
        app.handle_action(Action::Char('a'));
        draw(&mut app, 120, 40);
        keystrokes.push(start.elapsed());
    }
    let keystroke_p95 = p95(&mut keystrokes);
    assert!(
        keystroke_p95 <= Duration::from_millis(50),
        "keystroke p95 took {keystroke_p95:?}"
    );

    let mut streaming = Vec::with_capacity(100);
    for index in 0..100 {
        let start = Instant::now();
        app.apply_event(CoreEvent::Stream(StreamDelta::Text(format!(
            "token{index} "
        ))));
        draw(&mut app, 120, 40);
        streaming.push(start.elapsed());
    }
    let streaming_p95 = p95(&mut streaming);
    assert!(
        streaming_p95 <= Duration::from_millis(100),
        "streaming p95 took {streaming_p95:?}"
    );

    println!(
        "first frame {first_frame:?}, keystroke p95 {keystroke_p95:?}, streaming p95 {streaming_p95:?}"
    );
}

#[test]
fn latency_budgets_hold_for_a_large_catalog_picker() {
    use aox_api::{
        CredentialInfo, ModelSource, ModelStatus, ModelView, ProviderAuth, ProviderCatalogView,
        ProviderStatus, ProviderView,
    };
    let model = |index: usize| ModelView {
        key: format!("model-{index}"),
        model: format!("upstream-{index}"),
        display_name: format!("Model {index}"),
        context_window: 200_000,
        max_output_tokens: 8_192,
        image_input: true,
        reasoning_efforts: vec!["low".to_string(), "high".to_string()],
        default_reasoning: Some("low".to_string()),
        price: None,
        status: ModelStatus::Available,
        source: ModelSource::Config,
    };
    let catalog = ProviderCatalogView {
        default: None,
        fallback: None,
        failures: Vec::new(),
        providers: (0..10)
            .map(|provider| ProviderView {
                id: format!("provider-{provider}"),
                display_name: format!("Provider {provider}"),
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
                models: (0..30).map(model).collect(),
            })
            .collect(),
    };
    let mut app = App::new(I18n::new(Locale::EnUs).unwrap());
    app.catalog = Some(catalog);
    app.model_picker = Some(aox_tui::model_picker::ModelPicker::new(
        app.catalog.as_ref().unwrap(),
        &app.model_selection,
    ));
    let start = Instant::now();
    draw(&mut app, 120, 40);
    let first_frame = start.elapsed();
    assert!(
        first_frame <= Duration::from_millis(200),
        "picker first frame took {first_frame:?}"
    );
    let mut keys = Vec::with_capacity(50);
    for index in 0..50 {
        let start = Instant::now();
        app.handle_key(crossterm::event::KeyEvent::new(
            if index % 2 == 0 {
                crossterm::event::KeyCode::Down
            } else {
                crossterm::event::KeyCode::Char('m')
            },
            crossterm::event::KeyModifiers::NONE,
        ));
        draw(&mut app, 120, 40);
        keys.push(start.elapsed());
    }
    let p95 = p95(&mut keys);
    assert!(p95 <= Duration::from_millis(50), "picker p95 took {p95:?}");
}
