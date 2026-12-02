use std::io::Stdout;
use std::path::Path;
use std::time::Duration;

use anyhow::Result;
use aox_api::TrustStore;
use aox_i18n::I18n;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Alignment;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Clear, Paragraph, Wrap};
use ratatui::Frame;
use ratatui::Terminal;

use crate::screens::centered_rect;
use crate::theme::token;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TrustChoice {
    Trusted,
    Untrusted,
    Quit,
}

pub fn prompt(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    workspace: &Path,
    i18n: &I18n,
    store: &TrustStore,
) -> Result<TrustChoice> {
    terminal
        .draw(|frame| render(frame, workspace, i18n))
        .map_err(|error| {
            crate::coded(
                aox_api::ErrorCode::TerminalIo,
                "failed to draw trust prompt",
                error,
            )
        })?;
    loop {
        if !event::poll(Duration::from_millis(100)).map_err(|error| {
            crate::coded(
                aox_api::ErrorCode::TerminalIo,
                "failed to poll terminal",
                error,
            )
        })? {
            continue;
        }
        match event::read().map_err(|error| {
            crate::coded(
                aox_api::ErrorCode::TerminalIo,
                "failed to read terminal event",
                error,
            )
        })? {
            Event::Key(key) => {
                let Some(choice) = choice_for(key) else {
                    continue;
                };
                if choice == TrustChoice::Trusted {
                    store.grant(workspace).map_err(|error| {
                        anyhow::anyhow!(
                            "{}",
                            aox_api::Notice::new(
                                aox_api::ErrorCode::ConfigError,
                                format!("failed to save workspace trust: {error}"),
                            )
                            .text()
                        )
                    })?;
                }
                return Ok(choice);
            }
            Event::Resize(_, _) => {
                terminal
                    .draw(|frame| render(frame, workspace, i18n))
                    .map_err(|error| {
                        crate::coded(
                            aox_api::ErrorCode::TerminalIo,
                            "failed to redraw trust prompt",
                            error,
                        )
                    })?;
            }
            _ => {}
        }
    }
}

fn choice_for(key: KeyEvent) -> Option<TrustChoice> {
    if key.kind == KeyEventKind::Release {
        return None;
    }
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    match key.code {
        KeyCode::Char('q') if !alt => Some(TrustChoice::Quit),
        KeyCode::Char('c') if ctrl && !alt => Some(TrustChoice::Quit),
        KeyCode::Char('y') | KeyCode::Char('Y') if !ctrl && !alt => Some(TrustChoice::Trusted),
        KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Enter
            if !ctrl && !alt =>
        {
            Some(TrustChoice::Untrusted)
        }
        _ => None,
    }
}

pub fn render(frame: &mut Frame<'_>, workspace: &Path, i18n: &I18n) {
    let area = centered_rect(76, 60, frame.area());
    frame.render_widget(Clear, area);
    let lines = vec![
        Line::from(i18n.text("trust-body")),
        Line::from(Span::styled(
            workspace.display().to_string(),
            Style::default()
                .fg(token::ACCENT)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(Span::styled(
            i18n.text("trust-warning"),
            Style::default().fg(token::WARNING),
        )),
        Line::from(""),
        Line::from(Span::styled(
            i18n.text("trust-allow"),
            Style::default().fg(token::SUCCESS),
        )),
        Line::from(Span::styled(
            i18n.text("trust-deny"),
            Style::default().fg(token::SUBTLE),
        )),
        Line::from(Span::styled(
            i18n.text("trust-quit"),
            Style::default().fg(token::MUTED),
        )),
    ];
    let paragraph = Paragraph::new(Text::from(lines))
        .block(
            Block::bordered()
                .title(i18n.text("trust-title"))
                .title_alignment(Alignment::Center),
        )
        .wrap(Wrap { trim: false });
    frame.render_widget(paragraph, area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use aox_i18n::Locale;
    use ratatui::backend::TestBackend;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn trust_keys_have_safe_defaults() {
        assert_eq!(
            choice_for(key(KeyCode::Char('y'))),
            Some(TrustChoice::Trusted)
        );
        assert_eq!(
            choice_for(key(KeyCode::Enter)),
            Some(TrustChoice::Untrusted)
        );
        assert_eq!(choice_for(key(KeyCode::Esc)), Some(TrustChoice::Untrusted));
        assert_eq!(choice_for(key(KeyCode::Char('q'))), Some(TrustChoice::Quit));
        assert_eq!(
            choice_for(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            Some(TrustChoice::Quit)
        );
    }

    #[test]
    fn prompt_renders_the_workspace_and_choices() {
        let i18n = I18n::new(Locale::EnUs).unwrap();
        let workspace = Path::new("E:/work/aox");
        let backend = TestBackend::new(100, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| render(frame, workspace, &i18n))
            .unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(text.contains("Trust this workspace?"));
        assert!(text.contains("E:/work/aox"));
        assert!(text.contains("y"));
        assert!(text.contains("n"));
    }
}
