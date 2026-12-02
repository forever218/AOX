//! Ratatui TUI shell and the `aox` binary.
#![forbid(unsafe_code)]

pub mod actions;
pub mod app;
pub mod attachments;
pub mod commands;
pub mod hits;
pub mod host;
pub mod input;
pub mod keybindings;
pub mod keymap;
pub mod launch;
pub mod markdown;
pub mod mouse;
pub use aox_ui::model_picker;
pub mod notifications;
pub mod screens;
pub mod startup;
pub mod theme;
pub mod trust;

use std::io::stdout;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Result;
use aox_api::{CoreHandle, ErrorCode, Notice};
use aox_i18n::{I18n, Locale};
use crossterm::event::{self, Event, MouseEventKind};
use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
};
use crossterm::execute;
use crossterm::style::Print;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;

use crate::app::App;
use crate::host::SessionHost;
use crate::launch::LaunchArgs;
use crate::theme::Theme;
use crate::trust::TrustChoice;

/// Fatal startup failures keep a stable code and a redacted detail on stderr.
pub(crate) fn coded(
    code: ErrorCode,
    context: &str,
    error: impl std::fmt::Display,
) -> anyhow::Error {
    anyhow::anyhow!(
        "{}",
        Notice::new(code, format!("{context}: {error}")).text()
    )
}

pub fn run(args: LaunchArgs) -> Result<()> {
    let cwd = std::env::current_dir().map_err(|error| {
        coded(
            ErrorCode::CoreRuntime,
            "failed to read working directory",
            error,
        )
    })?;
    let trust_store = aox_api::default_trust_store();
    if args.trust_project {
        if let Some(store) = &trust_store {
            store.grant(&cwd).map_err(|error| {
                coded(
                    ErrorCode::ConfigError,
                    "failed to save workspace trust",
                    error,
                )
            })?;
        }
    }
    // Untrusted project config must not steer policy or provider settings.
    let mut trusted = args.trust_project
        || trust_store
            .as_ref()
            .is_some_and(|store| store.is_trusted(&cwd));
    let mut config = startup::load_config(&args, trusted)?;
    let mut locale = Locale::parse(args.locale.as_deref().unwrap_or(config.ui.locale.as_str()));
    let guard = TerminalGuard::enter().map_err(|error| {
        coded(
            ErrorCode::TerminalIo,
            "failed to initialize terminal",
            error,
        )
    })?;
    let backend = CrosstermBackend::new(stdout());
    let mut terminal = Terminal::new(backend)
        .map_err(|error| coded(ErrorCode::TerminalIo, "failed to create terminal", error))?;
    let result = (|| -> Result<()> {
        if !args.trust_project && !trusted {
            if let Some(store) = &trust_store {
                let i18n = I18n::new(locale)
                    .map_err(|error| coded(ErrorCode::Locale, "failed to load locale", error))?;
                match trust::prompt(&mut terminal, &cwd, &i18n, store)? {
                    TrustChoice::Trusted => {
                        trusted = true;
                        config = startup::load_config(&args, true)?;
                        locale = Locale::parse(
                            args.locale.as_deref().unwrap_or(config.ui.locale.as_str()),
                        );
                    }
                    TrustChoice::Untrusted => {}
                    TrustChoice::Quit => return Ok(()),
                }
            }
        }
        let theme = Theme::from_setting(config.ui.theme, config.ui.plain);
        let mut settings = startup::core_settings(&config, cwd.clone());
        settings.trust_project = trusted;
        settings.launch_cwd = Some(cwd.clone());
        settings.trust_store = trust_store.clone();
        let session_root = config.session.root.clone();
        let mut session = startup::session_id(args.session.as_deref())?;
        let mut startup_error = None;
        if let Some(id) = session {
            if let Err(error) = aox_api::check_session(&session_root, id) {
                startup_error = Some(error.notice());
                session = None;
            }
        }
        let mut draft_input = String::new();
        let mut open_picker = args.resume || startup_error.is_some();
        let mut host = SessionHost::default();
        loop {
            if open_picker {
                open_picker = false;
                match run_picker(
                    &mut terminal,
                    &session_root,
                    locale,
                    config.session.retention_days,
                    theme,
                    startup_error.take(),
                    &mut draft_input,
                    args.read_only,
                )? {
                    LoopEnd::Quit => break,
                    LoopEnd::Switch {
                        session: next,
                        draft,
                    } => {
                        session = next;
                        draft_input = draft;
                        continue;
                    }
                }
            }
            let mut app = match session.and_then(|id| host.take(id)) {
                Some(mut app) => {
                    draft_input.clear();
                    app.drain_events();
                    app.dirty = true;
                    app
                }
                None => {
                    let opened = if args.read_only {
                        match session {
                            Some(id) => CoreHandle::open_local_read_only(
                                &session_root,
                                id,
                                cwd.to_string_lossy(),
                                &settings,
                            ),
                            None => Err(aox_api::CoreError::Config(
                                "--read-only requires an existing session; use --resume or --session"
                                    .to_string(),
                            )),
                        }
                    } else {
                        CoreHandle::open_local(
                            &session_root,
                            session,
                            cwd.to_string_lossy(),
                            &settings,
                        )
                    };
                    match opened {
                        Ok(core) => {
                            let i18n = I18n::new(locale).map_err(|error| {
                                coded(ErrorCode::Locale, "failed to load locale", error)
                            })?;
                            let mut app = App::new(i18n)
                                .with_session_root(std::path::PathBuf::from(session_root.clone()))
                                .with_retention_days(config.session.retention_days)
                                .with_theme(theme)
                                .with_notifications(config.ui.notifications)
                                .with_core(core);
                            if !draft_input.is_empty() {
                                app.cursor = draft_input.len();
                                app.input = std::mem::take(&mut draft_input);
                            }
                            app
                        }
                        Err(error) => {
                            if let LoopEnd::Switch {
                                session: next,
                                draft,
                            } = run_picker(
                                &mut terminal,
                                &session_root,
                                locale,
                                config.session.retention_days,
                                theme,
                                Some(error.notice()),
                                &mut draft_input,
                                args.read_only,
                            )? {
                                session = next;
                                draft_input = draft;
                                continue;
                            }
                            break;
                        }
                    }
                }
            };
            let end = event_loop(&mut terminal, &mut app);
            locale = app.i18n.locale();
            match end? {
                LoopEnd::Quit => break,
                LoopEnd::Switch {
                    session: next,
                    draft,
                } => {
                    host.park(app);
                    session = next;
                    draft_input = draft;
                }
            }
        }
        drop(host);
        Ok(())
    })();
    drop(guard);
    result
}

#[allow(clippy::too_many_arguments)]
fn run_picker(
    terminal: &mut Terminal<CrosstermBackend<std::io::Stdout>>,
    session_root: &str,
    locale: Locale,
    retention_days: u32,
    theme: Theme,
    error: Option<Notice>,
    draft: &mut String,
    read_only: bool,
) -> Result<LoopEnd> {
    let i18n = I18n::new(locale)
        .map_err(|error| coded(ErrorCode::Locale, "failed to load locale", error))?;
    let mut app = App::new(i18n)
        .with_session_root(std::path::PathBuf::from(session_root.to_string()))
        .with_retention_days(retention_days)
        .with_theme(theme);
    if !draft.is_empty() {
        app.cursor = draft.len();
        app.input = std::mem::take(draft);
    }
    if let Some(notice) = error {
        app.error = Some(notice);
    }
    app.diagnostics.read_only = read_only;
    app.open_sessions();
    event_loop(terminal, &mut app)
}

enum LoopEnd {
    Quit,
    Switch {
        session: Option<aox_api::SessionId>,
        draft: String,
    },
}

fn event_loop(
    terminal: &mut Terminal<CrosstermBackend<std::io::Stdout>>,
    app: &mut App,
) -> Result<LoopEnd> {
    loop {
        let events = app.drain_events();
        for sequence in app.take_notifications() {
            execute!(stdout(), Print(sequence)).map_err(|error| {
                coded(
                    ErrorCode::TerminalIo,
                    "failed to write a terminal notification",
                    error,
                )
            })?;
        }
        if app.dirty || events {
            terminal
                .draw(|frame| screens::render(frame, app))
                .map_err(|error| coded(ErrorCode::TerminalIo, "failed to draw TUI", error))?;
            app.dirty = false;
        }
        if app.should_quit {
            return Ok(LoopEnd::Quit);
        }
        if let Some(next) = app.switch_to.take() {
            return Ok(LoopEnd::Switch {
                session: next,
                draft: app.input.clone(),
            });
        }
        if event::poll(Duration::from_millis(100))
            .map_err(|error| coded(ErrorCode::TerminalIo, "failed to poll terminal", error))?
        {
            match event::read().map_err(|error| {
                coded(
                    ErrorCode::TerminalIo,
                    "failed to read terminal event",
                    error,
                )
            })? {
                Event::Key(key) => app.handle_key(key),
                Event::Mouse(mouse) if app.accepts_mouse() => match mouse.kind {
                    MouseEventKind::Down(crossterm::event::MouseButton::Left) => {
                        app.mouse_down(mouse.column, mouse.row);
                    }
                    MouseEventKind::Drag(crossterm::event::MouseButton::Left) => {
                        app.mouse_drag(mouse.column, mouse.row);
                    }
                    MouseEventKind::Up(crossterm::event::MouseButton::Left) => {
                        if let Some(text) = app.mouse_up(mouse.column, mouse.row) {
                            let _ = execute!(stdout(), Print(crate::mouse::osc52(&text)));
                        }
                    }
                    MouseEventKind::ScrollUp => app.handle_action(crate::keymap::Action::Up),
                    MouseEventKind::ScrollDown => app.handle_action(crate::keymap::Action::Down),
                    _ => {}
                },
                Event::Paste(text) => {
                    if app.accepts_paste() {
                        app.handle_action(crate::keymap::Action::Paste(text));
                    }
                }
                Event::Resize(_, _) => app.dirty = true,
                _ => {}
            }
        }
    }
}

static RESTORED: AtomicBool = AtomicBool::new(false);

struct TerminalGuard;

impl TerminalGuard {
    fn enter() -> Result<Self> {
        RESTORED.store(false, Ordering::SeqCst);
        enable_raw_mode()?;
        if let Err(error) = execute!(
            stdout(),
            EnterAlternateScreen,
            EnableBracketedPaste,
            EnableMouseCapture
        ) {
            let _ = disable_raw_mode();
            return Err(error.into());
        }
        let hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore_terminal();
            hook(info);
        }));
        Ok(Self)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
    }
}

fn restore_terminal() {
    if RESTORED.swap(true, Ordering::SeqCst) {
        return;
    }
    let _ = execute!(
        stdout(),
        LeaveAlternateScreen,
        DisableBracketedPaste,
        DisableMouseCapture
    );
    let _ = disable_raw_mode();
}
