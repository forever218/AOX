use std::collections::{BTreeMap, BTreeSet};

use aox_ui::{ActivityTab, ExtensionTab, NoticeLevel, Surface};

use aox_api::{
    AgentStatus, ContentBlock, DiffKind, GoalActivation, GoalPhase, MessageRole, MessageSource,
    PluginSurfaceView, QuestionIntent, SubagentTaskStatus, ToolCallId, ToolCardStatus,
    ToolCardView,
};
use ratatui::layout::{Alignment, Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Clear, Paragraph, Wrap};
use ratatui::Frame;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::app::App;
use crate::hits::HitAction;
use crate::theme::token;

pub fn render(frame: &mut Frame<'_>, app: &mut App) {
    app.reset_hits();
    app.sync_surfaces();
    let area = frame.area();
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        render_minimum_size(frame, app, area);
        crate::theme::apply(app.theme, frame.buffer_mut());
        return;
    }
    let composer = ComposerLayout::new(&app.input, app.cursor, composer_width(area));
    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(1),
        Constraint::Length(composer.height() + 2),
        Constraint::Length(3),
    ])
    .split(area);

    render_header(frame, chunks[0], app);
    if !app.todos.is_empty() && area.width >= 72 {
        let panes =
            Layout::horizontal([Constraint::Min(20), Constraint::Length(28)]).split(chunks[1]);
        render_transcript(frame, panes[0], app);
        render_plan(frame, panes[1], app);
    } else {
        render_transcript(frame, chunks[1], app);
    }
    render_context_bar(frame, chunks[2], app);
    render_composer(frame, chunks[3], app, &composer);
    render_footer(frame, chunks[4], app);
    match app.active_surface() {
        Some(Surface::Approval) => render_approval(frame, area, app),
        Some(Surface::Question) => render_question(frame, area, app),
        Some(Surface::DirectoryPicker) => render_directory_picker(frame, area, app),
        Some(Surface::Sessions) => render_sessions(frame, area, app),
        Some(Surface::ModelPicker) => render_model_picker(frame, area, app),
        Some(Surface::Providers) => render_providers(frame, area, app),
        Some(Surface::Palette) => render_palette(frame, area, app),
        Some(Surface::Activity) => render_activity(frame, area, app),
        Some(Surface::Extensions) => render_extensions(frame, area, app),
        Some(Surface::Notifications) => render_notifications(frame, area, app),
        Some(Surface::Confirm) => render_confirm(frame, area, app),
        Some(Surface::Settings) => render_settings(frame, area, app),
        Some(Surface::Diagnostics) => render_diagnostics(frame, area, app),
        Some(Surface::ErrorDetails) => render_error_details(frame, area, app),
        Some(Surface::Search) => render_search(frame, area, app),
        Some(Surface::Mention) => render_mention(frame, area, app),
        Some(Surface::InfoPanel) => render_info_panel(frame, area, app),
        Some(Surface::Help) => render_help(frame, area, app),
        None => place_cursor(frame, chunks[3], &composer),
    }
    render_toasts(frame, area, app);
    app.end_hits();
    crate::theme::apply(app.theme, frame.buffer_mut());
}

const MIN_WIDTH: u16 = 40;
const MIN_HEIGHT: u16 = 12;

fn render_minimum_size(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let lines = vec![
        Line::from(Span::styled(
            app.i18n.text("terminal-too-small"),
            Style::default()
                .fg(token::WARNING)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(format!("{}x{}", area.width, area.height)),
        Line::from(app.i18n.text("terminal-minimum")),
    ];
    let message = Paragraph::new(Text::from(lines))
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: true });
    frame.render_widget(message, area);
}

fn render_header(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    let mut parts = vec![
        app.i18n.text("app-name"),
        app.i18n.locale().as_str().to_string(),
        app.status_text(),
    ];
    if !app.working_directory.is_empty()
        && app.working_directory != app.diagnostics.workspace
        && !app.diagnostics.workspace.is_empty()
    {
        parts.push(format!(
            "{} -> {}",
            app.diagnostics.workspace, app.working_directory
        ));
    } else if !app.diagnostics.workspace.is_empty() {
        parts.push(app.diagnostics.workspace.clone());
    }
    let mode = app.diagnostics.permission_mode.to_ascii_lowercase();
    if !mode.is_empty() && mode != "default" {
        parts.push(mode);
    }
    if let Some(goal) = &app.goal {
        parts.push(app.i18n.text_args(
            "goal-header",
            &[
                ("phase", goal.phase.as_str()),
                ("rounds", &goal.rounds_started.to_string()),
                ("max", &goal.max_goal_rounds.to_string()),
            ],
        ));
    }
    if app.diagnostics.read_only {
        parts.push(app.i18n.text("read-only"));
    }
    if app.has_core() {
        let session = app.diagnostics.session_id.to_string();
        if !session.is_empty() {
            parts.push(session.chars().take(8).collect());
        }
    }
    if let Some(usage) = app.usage_text() {
        parts.push(usage);
    }
    let header = Paragraph::new(format!(" {} ", parts.join(" | ")))
        .style(Style::default().fg(token::ACCENT))
        .alignment(Alignment::Left);
    frame.render_widget(header, area);
}

fn render_context_bar(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    let interactive = app.composer_active();
    let mut left_width = 0u16;
    if let Some((text, style)) = model_chip(app) {
        let text = format!(" {} ", truncate_display(&text, 48));
        let width = (text.chars().count() as u16).min(area.width.saturating_sub(20));
        let rect = Rect::new(area.x, area.y, width, 1);
        frame.render_widget(Paragraph::new(Span::styled(text, style)), rect);
        if interactive {
            app.push_hit(rect, crate::hits::HitAction::OpenModelPicker);
        }
        left_width = width.saturating_add(1);
    }
    let running = matches!(
        app.status,
        aox_api::AgentStatus::Running | aox_api::AgentStatus::Maintenance
    );
    let action_text = if running {
        app.i18n.text("context-stop")
    } else {
        app.i18n.text("context-send")
    };
    let action_width = (action_text.chars().count() as u16 + 2).min(area.width / 3);
    let action_rect = Rect::new(
        area.right().saturating_sub(action_width),
        area.y,
        action_width,
        1,
    );
    let action_style = if running {
        Style::default()
            .fg(token::TEXT)
            .bg(token::DANGER)
            .add_modifier(Modifier::BOLD)
    } else if app.input.trim().is_empty() {
        Style::default().fg(token::MUTED)
    } else {
        Style::default()
            .fg(token::INVERSE)
            .bg(token::SUCCESS)
            .add_modifier(Modifier::BOLD)
    };
    frame.render_widget(
        Paragraph::new(Span::styled(format!(" {} ", action_text), action_style))
            .alignment(Alignment::Center),
        action_rect,
    );
    if interactive {
        if running {
            app.push_hit(action_rect, crate::hits::HitAction::Stop);
        } else if !app.input.trim().is_empty() {
            app.push_hit(action_rect, crate::hits::HitAction::Send);
        }
    }
    let mode = app.diagnostics.permission_mode.clone();
    if !mode.is_empty() {
        let text = format!(" {mode} ");
        let width = (text.chars().count() as u16)
            .min(area.width.saturating_sub(left_width + action_width + 2));
        if width > 0 {
            let rect = Rect::new(area.x.saturating_add(left_width), area.y, width, 1);
            frame.render_widget(
                Paragraph::new(Span::styled(
                    truncate_display(&text, usize::from(width)),
                    Style::default().fg(token::SUBTLE),
                )),
                rect,
            );
            if interactive {
                app.push_hit(rect, crate::hits::HitAction::OpenSettings);
            }
        }
    }
}

fn model_chip(app: &App) -> Option<(String, Style)> {
    let record = app
        .model_selection
        .selected
        .as_ref()
        .or(app.model_selection.last_used.as_ref());
    let default = app
        .catalog
        .as_ref()
        .and_then(|catalog| catalog.default.as_ref());
    let (provider_id, model_key, effort, legacy_kind) = if let Some(record) = record {
        (
            record.provider_id.clone(),
            record.model_key.clone(),
            record.reasoning_effort.clone(),
            record.provider_kind.clone(),
        )
    } else if let Some(default) = default {
        (
            default.provider.clone(),
            default.model.clone(),
            default.reasoning_effort.clone(),
            String::new(),
        )
    } else {
        if app.diagnostics.provider.is_empty() {
            return None;
        }
        (String::new(), String::new(), None, String::new())
    };
    let (provider, model) = if provider_id.is_empty() {
        (
            app.diagnostics.provider.clone(),
            app.diagnostics.model.clone(),
        )
    } else {
        let provider = app
            .catalog
            .as_ref()
            .and_then(|catalog| {
                catalog
                    .providers
                    .iter()
                    .find(|provider| provider.id == provider_id)
            })
            .map(|provider| {
                if provider.display_name.starts_with("Legacy ") {
                    legacy_kind.clone()
                } else {
                    provider.display_name.clone()
                }
            })
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| provider_id.clone());
        let model = app
            .catalog
            .as_ref()
            .and_then(|catalog| {
                catalog
                    .providers
                    .iter()
                    .find(|provider| provider.id == provider_id)
            })
            .and_then(|provider| provider.models.iter().find(|model| model.key == model_key))
            .map(|model| model.display_name.clone())
            .unwrap_or(model_key);
        (provider, model)
    };
    let mut text = format!("{provider} / {model}");
    if let Some(effort) = effort {
        text.push_str(" · ");
        text.push_str(&effort);
    }
    let style = if app.model_selection.degraded.is_some() {
        Style::default()
            .fg(token::TEXT)
            .bg(token::DANGER)
            .add_modifier(Modifier::BOLD)
    } else if app.model_selection.pending {
        text.insert_str(0, "* ");
        Style::default().fg(token::INVERSE).bg(token::WARNING)
    } else {
        Style::default().fg(token::INVERSE).bg(token::ACCENT)
    };
    Some((text, style))
}

fn render_plan(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let lines = app
        .todos
        .iter()
        .map(|todo| {
            let (marker, color) = match todo.status {
                aox_api::TodoStatus::Pending => ("[ ]", token::MUTED),
                aox_api::TodoStatus::InProgress => ("[~]", token::WARNING),
                aox_api::TodoStatus::Completed => ("[x]", token::SUCCESS),
            };
            Line::from(vec![
                Span::styled(format!("{marker} "), Style::default().fg(color)),
                Span::styled(todo.content.clone(), Style::default()),
            ])
        })
        .collect::<Vec<_>>();
    let plan = Paragraph::new(Text::from(lines))
        .block(Block::bordered().title(app.i18n.text("plan-title")))
        .wrap(Wrap { trim: true });
    frame.render_widget(plan, area);
}

fn render_transcript(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    let inner_width = area.width.saturating_sub(2).max(1);
    if app.transcript_dirty
        || app
            .transcript_cache
            .as_ref()
            .is_none_or(|cache| cache.width != inner_width)
    {
        let (unwrapped, card_headers) = build_committed_lines_with_cards(app);
        let (lines, tool_card_lines) =
            wrap_lines_with_tags(unwrapped, usize::from(inner_width), &card_headers);
        app.transcript_cache = Some(crate::app::TranscriptCache {
            width: inner_width,
            lines,
            tool_card_lines,
        });
        app.transcript_dirty = false;
    }
    let live = wrap_lines(build_live_lines(app), usize::from(inner_width));
    let committed = app
        .transcript_cache
        .as_ref()
        .map_or(&[][..], |cache| cache.lines.as_slice());
    let total = committed.len() + live.len();
    let view_height = usize::from(area.height.saturating_sub(2));
    let max_scroll = total.saturating_sub(view_height);
    app.transcript_max_scroll = max_scroll;
    if !app.follow_tail {
        app.scroll_top = app.scroll_top.min(max_scroll);
        if app.scroll_top >= max_scroll {
            app.follow_tail = true;
        }
    }
    let scroll = if app.follow_tail {
        max_scroll
    } else {
        app.scroll_top
    };
    let mut visible = if total == 0 {
        onboarding_lines(app)
    } else {
        visible_lines(committed, &live, scroll, view_height, total)
    };
    if let Some(search) = &app.search {
        for (offset, line) in visible.iter_mut().enumerate() {
            let index = scroll + offset;
            if search.matches.contains(&index) {
                line.style = Style::default().bg(token::MUTED);
            }
        }
    }
    if !app.selection.is_empty() {
        for (offset, line) in visible.iter_mut().enumerate() {
            let row = area.y.saturating_add(1).saturating_add(offset as u16);
            if app.selection.contains(row) {
                line.style = Style::default().bg(token::SELECTION);
            }
        }
    }
    app.transcript_view = Some(crate::app::TranscriptView {
        lines: visible.clone(),
        top_row: area.y.saturating_add(1),
    });
    let transcript = Paragraph::new(Text::from(visible)).block(Block::bordered());
    frame.render_widget(transcript, area);
    if app.active_surface().is_none() {
        let card_hits = app
            .transcript_cache
            .as_ref()
            .map(|cache| {
                cache
                    .tool_card_lines
                    .iter()
                    .filter(|(line_idx, _)| {
                        *line_idx >= scroll && *line_idx < scroll.saturating_add(view_height)
                    })
                    .map(|(line_idx, call_id)| {
                        let row = area
                            .y
                            .saturating_add(1)
                            .saturating_add((*line_idx - scroll) as u16);
                        (row, call_id.clone())
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        for (row, call_id) in card_hits {
            app.push_hit(
                Rect::new(
                    area.x.saturating_add(1),
                    row,
                    area.width.saturating_sub(2),
                    1,
                ),
                HitAction::ToggleToolCard(call_id),
            );
        }
    }
    render_error_card(frame, area, app);
    if let Some(prompt) = app.sticky_prompt() {
        let width = usize::from(area.width.saturating_sub(2));
        let sticky = Paragraph::new(Line::from(truncate_display(&format!("> {prompt}"), width)))
            .style(
                Style::default()
                    .fg(token::ACCENT)
                    .add_modifier(Modifier::BOLD),
            );
        frame.render_widget(
            sticky,
            Rect {
                x: area.x.saturating_add(1),
                y: area.y.saturating_add(1),
                width: area.width.saturating_sub(2),
                height: 1,
            },
        );
    }
    if app.unseen > 0 {
        let pill = Paragraph::new(Line::from(format!(
            "↓ {}",
            app.i18n
                .text_args("transcript-new", &[("count", &app.unseen.to_string())])
        )))
        .alignment(Alignment::Right)
        .style(Style::default().fg(token::INVERSE).bg(token::WARNING));
        frame.render_widget(
            pill,
            Rect {
                x: area.x.saturating_add(1),
                y: area.bottom().saturating_sub(2),
                width: area.width.saturating_sub(2),
                height: 1,
            },
        );
    }
}

fn visible_lines(
    committed: &[Line<'static>],
    live: &[Line<'static>],
    scroll: usize,
    view_height: usize,
    total: usize,
) -> Vec<Line<'static>> {
    let start = scroll.min(total);
    let end = scroll.saturating_add(view_height).min(total);
    let mut visible = Vec::with_capacity(end.saturating_sub(start));
    if start < committed.len() {
        let committed_end = end.min(committed.len());
        visible.extend(committed[start..committed_end].iter().cloned());
    }
    if end > committed.len() {
        let live_start = start.saturating_sub(committed.len());
        let live_end = end - committed.len();
        visible.extend(live[live_start..live_end].iter().cloned());
    }
    visible
}

fn onboarding_lines(app: &App) -> Vec<Line<'static>> {
    let step = |done: bool| if done { "[x]" } else { "[ ]" };
    let lines = vec![
        Line::from(Span::styled(
            app.i18n.text("onboarding-title"),
            Style::default()
                .fg(token::ACCENT)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(format!(
            "{} {}",
            step(app.diagnostics.workspace_trusted),
            app.i18n.text("onboarding-trusted")
        )),
        Line::from(format!(
            "{} {}",
            step(!app.diagnostics.provider.is_empty()),
            app.i18n.text("onboarding-connect-provider")
        )),
        Line::from(format!(
            "{} {}",
            step(app.model_selection.selected.is_some()),
            app.i18n.text("onboarding-pick-model")
        )),
        Line::from(format!(
            "{} {}",
            step(!app.messages.is_empty()),
            app.i18n.text("onboarding-send")
        )),
        Line::from(""),
        Line::from(Span::styled(
            app.i18n.text("transcript-empty"),
            Style::default().fg(token::MUTED),
        )),
    ];
    lines
}

fn render_error_card(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    let Some(error) = &app.error else {
        return;
    };
    if area.height < 8 || area.width < 30 {
        return;
    }
    let message = app.notice_text(error);
    let code = error.code().to_string();
    let width = area.width.saturating_sub(4).min(90);
    let height = 4;
    let rect = Rect::new(
        area.x + 2,
        area.bottom().saturating_sub(height + 1),
        width,
        height,
    );
    frame.render_widget(Clear, rect);
    let summary = truncate_display(
        &format!(
            "{} ({code}) · F6 {}",
            message,
            app.i18n.text("error-details-title")
        ),
        usize::from(width.saturating_sub(4)),
    );
    let card = Paragraph::new(Text::from(vec![Line::from(summary)])).block(
        Block::bordered()
            .title(app.i18n.text("error-prefix"))
            .border_style(Style::default().fg(token::DANGER)),
    );
    frame.render_widget(card, rect);
    if app.active_surface().is_none() {
        app.push_hit(rect, HitAction::OpenErrorDetails);
    }
}

#[cfg(test)]
fn build_committed_lines(app: &App) -> Vec<Line<'static>> {
    build_committed_lines_with_cards(app).0
}

fn build_committed_lines_with_cards(app: &App) -> (Vec<Line<'static>>, Vec<(usize, ToolCallId)>) {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut card_headers: Vec<(usize, ToolCallId)> = Vec::new();
    let cards: BTreeMap<&ToolCallId, &ToolCardView> = app
        .tool_cards
        .iter()
        .map(|card| (&card.call_id, card))
        .collect();
    let mut rendered_cards: BTreeSet<ToolCallId> = BTreeSet::new();
    if app.recovery_banner {
        lines.push(Line::from(Span::styled(
            recovery_text(app),
            Style::default()
                .fg(token::WARNING)
                .add_modifier(Modifier::BOLD),
        )));
        lines.push(Line::from(""));
    }
    for message in app.messages.iter() {
        if message.role == MessageRole::Tool {
            continue;
        }
        let plugin_source = match &message.source {
            MessageSource::Plugin { name } if name.starts_with("aox.context.") => continue,
            MessageSource::Plugin { name } if name == "aox.subagent" => true,
            _ => false,
        };
        let runtime_notice = matches!(message.source, MessageSource::WorkingDirectory);
        let goal_round = matches!(message.source, MessageSource::Goal { .. });
        let job_notice = matches!(
            &message.source,
            MessageSource::Plugin { name } if name == "jobs"
        );
        let schedule_notice = matches!(message.source, MessageSource::Schedule { .. });
        let role = if goal_round {
            app.i18n.text("role-goal")
        } else if schedule_notice {
            app.i18n.text("role-schedule")
        } else if job_notice {
            app.i18n.text("role-job")
        } else if plugin_source {
            app.i18n.text("role-subagent")
        } else if runtime_notice {
            app.i18n.text("role-system")
        } else {
            match message.role {
                MessageRole::User => app.i18n.text("role-user"),
                MessageRole::Assistant => app.i18n.text("role-assistant"),
                MessageRole::System | MessageRole::Developer => app.i18n.text("role-system"),
                MessageRole::Tool => app.i18n.text("role-tool"),
            }
        };
        let style = if message.is_error {
            Style::default().fg(token::DANGER)
        } else if goal_round || job_notice || schedule_notice {
            Style::default().fg(token::ACCENT)
        } else if plugin_source {
            Style::default().fg(token::INFO)
        } else {
            match message.role {
                MessageRole::User => Style::default().fg(token::SUCCESS),
                MessageRole::Assistant => Style::default().fg(token::TEXT),
                MessageRole::Tool => Style::default().fg(token::WARNING),
                MessageRole::System | MessageRole::Developer => Style::default().fg(token::MUTED),
            }
        };
        let prefix = format!("{role}: ");
        let mut rendered = false;
        for block in &message.content {
            match block {
                ContentBlock::Text { text } if !text.trim().is_empty() => {
                    if message.role == MessageRole::Assistant {
                        push_markdown(&mut lines, &prefix, text, style);
                    } else {
                        push_wrapped(&mut lines, &prefix, text, style);
                    }
                    rendered = true;
                }
                ContentBlock::Reasoning {
                    text: reasoning, ..
                } if !reasoning.is_empty() => {
                    let prefix = format!(
                        "  {} ({}): ",
                        app.i18n.text("role-assistant"),
                        app.i18n.text("reasoning-label")
                    );
                    push_wrapped(
                        &mut lines,
                        &prefix,
                        reasoning,
                        Style::default().fg(token::MUTED),
                    );
                    rendered = true;
                }
                ContentBlock::ToolCall { id, .. } => {
                    if rendered_cards.contains(id) {
                        continue;
                    }
                    if let Some(card) = cards.get(id) {
                        card_headers.push((lines.len(), card.call_id.clone()));
                        push_tool_card(&mut lines, app, card);
                        rendered_cards.insert(id.clone());
                        rendered = true;
                    }
                }
                _ => {}
            }
        }
        if !rendered && message.content.is_empty() {
            lines.push(Line::from(Span::styled(
                prefix,
                style.add_modifier(Modifier::BOLD),
            )));
        }
        lines.push(Line::from(""));
    }
    for card in app.tool_cards.iter() {
        if !rendered_cards.contains(&card.call_id) {
            card_headers.push((lines.len(), card.call_id.clone()));
            push_tool_card(&mut lines, app, card);
        }
    }
    push_presentation_cards(&mut lines, app);
    (lines, card_headers)
}

/// Delivered files and the latest turn's changed-file summary. Both events
/// are client-only; the cards appear once the turn that produced them ends.
fn push_presentation_cards(lines: &mut Vec<Line<'static>>, app: &App) {
    if matches!(app.status, AgentStatus::Running | AgentStatus::Maintenance) {
        return;
    }
    if let Some(delivery) = app.deliverables.last() {
        lines.push(Line::from(Span::styled(
            format!(
                "  ⏺ {}",
                app.i18n.text_args(
                    "deliverables-title",
                    &[("turn", &delivery.turn.get().to_string())]
                )
            ),
            Style::default()
                .fg(token::ACCENT)
                .add_modifier(Modifier::BOLD),
        )));
        for file in &delivery.files {
            let text = match &file.description {
                Some(description) => format!("    {} — {description}", file.path),
                None => format!("    {}", file.path),
            };
            lines.push(Line::from(Span::styled(
                text,
                Style::default().fg(token::TEXT),
            )));
        }
        lines.push(Line::from(""));
    }
    let Some(summary) = app.workspace_changes.last() else {
        return;
    };
    lines.push(Line::from(Span::styled(
        format!(
            "  ⏺ {}",
            app.i18n.text_args(
                "changed-files-title",
                &[("turn", &summary.turn.get().to_string())]
            )
        ),
        Style::default()
            .fg(token::ACCENT)
            .add_modifier(Modifier::BOLD),
    )));
    lines.push(Line::from(Span::styled(
        format!(
            "    {}",
            app.i18n.text_args(
                "changed-files-counts",
                &[
                    ("added", &summary.added.to_string()),
                    ("deleted", &summary.deleted.to_string()),
                    ("total", &summary.total.to_string()),
                ],
            )
        ),
        Style::default().fg(token::SUBTLE),
    )));
    const SHOWN_FILES: usize = 20;
    for file in summary.files.iter().take(SHOWN_FILES) {
        let counts = if file.oversized {
            app.i18n.text("changed-files-oversized")
        } else if file.binary {
            app.i18n.text("changed-files-binary")
        } else {
            format!("+{} -{}", file.added, file.deleted)
        };
        lines.push(Line::from(Span::styled(
            format!("    {}  {counts}", file.display),
            Style::default().fg(token::MUTED),
        )));
    }
    if summary.total > SHOWN_FILES {
        lines.push(Line::from(Span::styled(
            format!(
                "    {}",
                app.i18n.text_args(
                    "changed-files-more",
                    &[("count", &(summary.total - SHOWN_FILES).to_string())]
                )
            ),
            Style::default().fg(token::MUTED),
        )));
    }
    lines.push(Line::from(""));
}

fn build_live_lines(app: &App) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    if !app.stream_reasoning.is_empty() {
        let prefix = format!(
            "{} ({}): ",
            app.i18n.text("role-assistant"),
            app.i18n.text("reasoning-label")
        );
        push_wrapped(
            &mut lines,
            &prefix,
            &app.stream_reasoning,
            Style::default().fg(token::MUTED),
        );
    }
    if !app.stream_text.is_empty() {
        let prefix = format!("{}: ", app.i18n.text("role-assistant"));
        push_markdown(
            &mut lines,
            &prefix,
            &app.stream_text,
            Style::default().fg(token::TEXT),
        );
    }
    if let Some(tool) = &app.tool_activity {
        lines.push(Line::from(Span::styled(
            format!("{} {tool}", app.i18n.text("tool-calling")),
            Style::default().fg(token::WARNING),
        )));
    }
    lines
}

fn wrap_lines(lines: Vec<Line<'static>>, width: usize) -> Vec<Line<'static>> {
    wrap_lines_with_tags(lines, width, &[]).0
}

fn wrap_lines_with_tags(
    lines: Vec<Line<'static>>,
    width: usize,
    tags: &[(usize, ToolCallId)],
) -> (Vec<Line<'static>>, Vec<(usize, ToolCallId)>) {
    if width == 0 {
        return (lines, tags.to_vec());
    }
    let tag_map: BTreeMap<usize, &ToolCallId> =
        tags.iter().map(|(index, id)| (*index, id)).collect();
    let mut tagged_out = Vec::new();
    let mut out = Vec::new();
    for (input_index, line) in lines.into_iter().enumerate() {
        if let Some(id) = tag_map.get(&input_index) {
            tagged_out.push((out.len(), (*id).clone()));
        }
        if line.spans.is_empty() {
            out.push(Line::from(""));
            continue;
        }
        let mut current_spans: Vec<Span<'static>> = Vec::new();
        let mut current_text = String::new();
        let mut current_style = Style::default();
        let mut column = 0usize;
        for span in line.spans {
            let style = span.style;
            for grapheme in span.content.into_owned().graphemes(true) {
                let glyph_width = UnicodeWidthStr::width(grapheme);
                if column > 0 && column + glyph_width > width {
                    if !current_text.is_empty() {
                        current_spans.push(Span::styled(
                            std::mem::take(&mut current_text),
                            current_style,
                        ));
                    }
                    out.push(Line::from(std::mem::take(&mut current_spans)));
                    column = 0;
                }
                if current_text.is_empty() {
                    current_style = style;
                } else if current_style != style {
                    current_spans.push(Span::styled(
                        std::mem::take(&mut current_text),
                        current_style,
                    ));
                    current_style = style;
                }
                current_text.push_str(grapheme);
                column = column.saturating_add(glyph_width);
            }
        }
        if !current_text.is_empty() {
            current_spans.push(Span::styled(current_text, current_style));
        }
        if current_spans.is_empty() {
            out.push(Line::from(""));
        } else {
            out.push(Line::from(current_spans));
        }
    }
    (out, tagged_out)
}

fn recovery_text(app: &App) -> String {
    let mut parts = Vec::new();
    if app.recovery.interrupted_turn {
        parts.push(app.i18n.text("recovery-turn"));
    }
    if app.recovery.closed_tool_calls > 0 {
        parts.push(format!(
            "{} {}",
            app.recovery.closed_tool_calls,
            app.i18n.text("recovery-tools")
        ));
    }
    if app.recovery.closed_approvals > 0 {
        parts.push(format!(
            "{} {}",
            app.recovery.closed_approvals,
            app.i18n.text("recovery-approvals")
        ));
    }
    if app.recovery.truncated_tail_bytes > 0 {
        parts.push(format!(
            "{} B {}",
            app.recovery.truncated_tail_bytes,
            app.i18n.text("recovery-bytes")
        ));
    }
    format!("{}: {}", app.i18n.text("recovery-title"), parts.join(" · "))
}

fn push_tool_card(lines: &mut Vec<Line<'static>>, app: &App, card: &ToolCardView) {
    let expanded = app.diff_expanded || app.expanded_tool_cards.contains(&card.call_id);
    let (status, color) = match card.status {
        ToolCardStatus::Running => ("tool-status-running", token::WARNING),
        ToolCardStatus::Succeeded => ("tool-status-succeeded", token::SUCCESS),
        ToolCardStatus::Failed => ("tool-status-failed", token::DANGER),
        ToolCardStatus::Denied => ("tool-status-denied", token::DANGER),
        ToolCardStatus::Aborted => ("tool-status-aborted", token::MUTED),
    };
    lines.push(Line::from(vec![
        Span::styled(
            format!("  ⏺ {} ", card.name),
            Style::default()
                .fg(token::WARNING)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            app.i18n.text(status),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ),
    ]));
    if let Some(summary) = tool_input_summary(card) {
        lines.push(Line::from(Span::styled(
            format!("    {summary}"),
            Style::default().fg(token::SUBTLE),
        )));
    }
    if let Some(diff) = &card.diff {
        let limit = if expanded { usize::MAX } else { 20 };
        let mut shown = 0;
        for line in diff.lines.iter().take(limit) {
            let number = line
                .new_line
                .or(line.old_line)
                .map_or_else(String::new, |number| number.to_string());
            let (prefix, color) = match line.kind {
                DiffKind::Add => ("+ ", token::SUCCESS),
                DiffKind::Remove => ("- ", token::DANGER),
                DiffKind::Context => ("  ", token::MUTED),
            };
            lines.push(Line::from(Span::styled(
                format!("    {number:>4} {prefix}{}", line.text),
                Style::default().fg(color),
            )));
            shown += 1;
        }
        if diff.lines.len() > shown {
            let key = if expanded {
                "tool-diff-truncated"
            } else {
                "tool-diff-expand"
            };
            lines.push(Line::from(Span::styled(
                format!("    … {}", app.i18n.text(key)),
                Style::default().fg(token::MUTED),
            )));
        } else if diff.truncated {
            lines.push(Line::from(Span::styled(
                format!("    … {}", app.i18n.text("tool-diff-truncated")),
                Style::default().fg(token::MUTED),
            )));
        }
    }
    if let Some(error) = &card.error {
        lines.push(Line::from(Span::styled(
            format!(
                "    {} ({})",
                app.i18n.text(error.kind.message_key().as_str()),
                error.code
            ),
            Style::default().fg(token::DANGER),
        )));
        lines.push(Line::from(Span::styled(
            format!("    {}", error.message),
            Style::default().fg(token::MUTED),
        )));
    }
    if !card.output.is_empty() && (card.diff.is_none() || expanded) {
        let limit = if expanded { usize::MAX } else { 6 };
        let mut shown = 0usize;
        for line in card.output.lines().take(limit) {
            lines.push(Line::from(Span::styled(
                format!("    {line}"),
                Style::default().fg(token::MUTED),
            )));
            shown += 1;
        }
        if card.output.lines().count() > shown || card.output_truncated {
            lines.push(Line::from(Span::styled(
                format!("    … {}", app.i18n.text("tool-more-lines")),
                Style::default().fg(token::MUTED),
            )));
        }
    }
}

fn tool_input_summary(card: &ToolCardView) -> Option<String> {
    for key in ["command", "file_path", "path", "pattern", "query", "prompt"] {
        if let Some(value) = card.input.get(key).and_then(|value| value.as_str()) {
            if !value.is_empty() {
                return Some(value.lines().next().unwrap_or(value).to_string());
            }
        }
    }
    None
}

fn push_markdown(lines: &mut Vec<Line<'static>>, prefix: &str, text: &str, style: Style) {
    let rendered = crate::markdown::lines(text, style);
    if rendered.is_empty() {
        lines.push(Line::from(Span::styled(
            prefix.to_string(),
            style.add_modifier(Modifier::BOLD),
        )));
        return;
    }
    let pad = " ".repeat(Span::raw(prefix.to_string()).width());
    for (index, mut line) in rendered.into_iter().enumerate() {
        if index == 0 {
            line.spans.insert(
                0,
                Span::styled(prefix.to_string(), style.add_modifier(Modifier::BOLD)),
            );
            lines.push(line);
        } else if line.spans.iter().all(|span| span.content.is_empty()) {
            lines.push(Line::from(""));
        } else {
            line.spans.insert(0, Span::raw(pad.clone()));
            lines.push(line);
        }
    }
}

fn push_wrapped(lines: &mut Vec<Line<'static>>, prefix: &str, text: &str, style: Style) {
    let expanded = text.replace('\t', "    ");
    let pad = " ".repeat(Span::raw(prefix.to_string()).width());
    for (index, raw) in expanded.split('\n').enumerate() {
        let content = raw.strip_suffix('\r').unwrap_or(raw);
        if index == 0 {
            lines.push(Line::from(vec![
                Span::styled(prefix.to_string(), style.add_modifier(Modifier::BOLD)),
                Span::styled(content.to_string(), style),
            ]));
        } else if content.is_empty() {
            lines.push(Line::from(""));
        } else {
            lines.push(Line::from(vec![
                Span::raw(pad.clone()),
                Span::styled(content.to_string(), style),
            ]));
        }
    }
}

const COMPOSER_MAX_ROWS: usize = 8;

struct ComposerLayout {
    rows: Vec<String>,
    cursor_row: usize,
    cursor_column: usize,
}

impl ComposerLayout {
    fn new(input: &str, cursor: usize, width: usize) -> Self {
        let width = width.max(1);
        let mut rows = Vec::new();
        let mut position = None;
        let mut remaining = cursor;
        for (index, line) in input.split('\n').enumerate() {
            let prefix = if index == 0 { "> " } else { "  " };
            if position.is_none() {
                if remaining <= line.len() {
                    let mut row = 0usize;
                    let mut column = 0usize;
                    for grapheme in line[..remaining].graphemes(true) {
                        let glyph = UnicodeWidthStr::width(grapheme);
                        if column > 0 && column + glyph > width {
                            row += 1;
                            column = 0;
                        }
                        column += glyph;
                    }
                    if column >= width {
                        row += 1;
                        column = 0;
                    }
                    position = Some((rows.len() + row, column));
                } else {
                    remaining = remaining.saturating_sub(line.len() + 1);
                }
            }
            for (chunk_index, chunk) in wrap_composer_line(line, width).into_iter().enumerate() {
                let prefix = if chunk_index == 0 { prefix } else { "  " };
                rows.push(format!("{prefix}{chunk}"));
            }
        }
        let (mut cursor_row, cursor_column) = position.unwrap_or((0, 0));
        if cursor_row >= rows.len() {
            rows.push("  ".to_string());
            cursor_row = rows.len() - 1;
        }
        Self {
            rows,
            cursor_row,
            cursor_column,
        }
    }

    fn height(&self) -> u16 {
        self.rows.len().clamp(1, COMPOSER_MAX_ROWS) as u16
    }

    fn scroll_for(&self, visible: usize) -> usize {
        let visible = visible.min(self.rows.len()).max(1);
        let scroll = self.cursor_row.saturating_sub(visible - 1);
        scroll.min(self.rows.len().saturating_sub(visible))
    }
}

fn composer_width(area: Rect) -> usize {
    usize::from(area.width.saturating_sub(4)).max(1)
}

fn wrap_composer_line(line: &str, width: usize) -> Vec<String> {
    let mut rows = Vec::new();
    let mut row = String::new();
    let mut used = 0usize;
    for grapheme in line.graphemes(true) {
        let glyph = UnicodeWidthStr::width(grapheme);
        if used > 0 && used + glyph > width {
            rows.push(std::mem::take(&mut row));
            used = 0;
        }
        row.push_str(grapheme);
        used += glyph;
    }
    rows.push(row);
    rows
}

fn render_composer(frame: &mut Frame<'_>, area: Rect, app: &App, layout: &ComposerLayout) {
    let visible = usize::from(area.height.saturating_sub(2)).min(COMPOSER_MAX_ROWS);
    if visible == 0 {
        return;
    }
    let scroll = layout.scroll_for(visible);
    let lines = layout
        .rows
        .iter()
        .skip(scroll)
        .take(visible)
        .map(|row| Line::from(row.clone()))
        .collect::<Vec<_>>();
    let mut title = app.i18n.text("composer-placeholder");
    for chip in crate::input::image_chips(&app.input).iter().take(3) {
        title.push_str(&format!(" [image: {chip}]"));
    }
    let composer = Paragraph::new(Text::from(lines)).block(Block::bordered().title(title));
    frame.render_widget(composer, area);
}

fn place_cursor(frame: &mut Frame<'_>, area: Rect, layout: &ComposerLayout) {
    let visible = usize::from(area.height.saturating_sub(2)).min(COMPOSER_MAX_ROWS);
    if visible == 0 {
        return;
    }
    let scroll = layout.scroll_for(visible);
    let x = area
        .x
        .saturating_add(3)
        .saturating_add(layout.cursor_column as u16)
        .min(area.right().saturating_sub(2));
    let y = area
        .y
        .saturating_add(1)
        .saturating_add((layout.cursor_row - scroll) as u16)
        .min(area.bottom().saturating_sub(2));
    frame.set_cursor_position(Position { x, y });
}

fn render_footer(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let mut lines = vec![Line::from(format!(
        "{} | F1 {} | F2 {} | F3 {} | F4 {} | F5 {} | F7 {} | Ctrl+K {} | Ctrl+C {} | Ctrl+Q {}",
        app.status_text(),
        app.i18n.text("help-title"),
        app.i18n.text("sessions-title"),
        app.i18n.text("diagnostics-title"),
        app.i18n.text("settings-title"),
        app.i18n.text("tasks-title"),
        app.i18n.text("schedule-title"),
        app.i18n.text("palette-title"),
        app.i18n.text("footer-cancel"),
        app.i18n.text("footer-quit"),
    ))];
    if app.queued_inputs > 0 {
        lines.push(Line::from(app.i18n.text_args(
            "queued-label",
            &[("count", &app.queued_inputs.to_string())],
        )));
    }
    if let Some(goal) = &app.goal {
        if goal.phase == GoalPhase::Active && goal.activation == GoalActivation::Disarmed {
            lines.push(
                Line::from(app.i18n.text("goal-restart-hint"))
                    .style(Style::default().fg(token::MUTED)),
            );
        }
        if let Some(reason) = &goal.blocked_reason {
            lines.push(
                Line::from(app.i18n.text_args(
                    "goal-blocker",
                    &[("code", &reason.code), ("message", &reason.message)],
                ))
                .style(Style::default().fg(token::WARNING)),
            );
        }
    }
    if let Some(notice) = &app.goal_notice {
        lines.push(Line::from(notice.clone()).style(Style::default().fg(token::ACCENT)));
    }
    if let Some(text) = app.turn_end_text() {
        lines.push(Line::from(text).style(Style::default().fg(token::WARNING)));
    }
    if let Some(error) = &app.error {
        lines.insert(
            0,
            Line::from(format!(
                "{}: {} ({}) | F6 {}",
                app.i18n.text("error-prefix"),
                app.notice_text(error),
                error.code(),
                app.i18n.text("error-details-title")
            ))
            .style(Style::default().fg(token::DANGER)),
        );
    }
    let footer = Paragraph::new(Text::from(lines)).wrap(Wrap { trim: true });
    frame.render_widget(footer, area);
}

fn render_approval(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    let Some(approval) = &app.pending_approval else {
        return;
    };
    let popup = centered_rect(80, 85, area);
    frame.render_widget(Clear, popup);
    let width = usize::from(popup.width.saturating_sub(4)).max(8);
    let inner_height = usize::from(popup.height.saturating_sub(2));
    let hint_rows = if inner_height >= 12 {
        wrap_composer_line(&app.i18n.text("approval-hint"), width)
            .len()
            .min(2)
    } else {
        0
    };
    let show_rule = inner_height >= 9;
    let overhead = if show_rule { 9 } else { 6 } + hint_rows;
    let input_budget = inner_height.saturating_sub(overhead);
    let tool = format!("{}: {}", app.i18n.text("approval-tool"), approval.tool_name);
    let mut lines = vec![
        Line::from(Span::styled(
            truncate_display(&tool, width),
            Style::default()
                .fg(token::WARNING)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(truncate_display(
            &format!("{}: {}", app.i18n.text("approval-reason"), approval.reason),
            width,
        )),
    ];
    let input = approval_input(approval);
    if !input.is_empty() && input_budget >= 2 {
        lines.push(Line::from(Span::styled(
            app.i18n.text("approval-input"),
            Style::default().fg(token::MUTED),
        )));
        let capacity = input_budget - 1;
        let total = input.lines().count();
        let shown = if total > capacity {
            capacity.saturating_sub(1)
        } else {
            total
        };
        for line in input.lines().take(shown) {
            lines.push(Line::from(Span::styled(
                truncate_display(&format!("  {line}"), width),
                Style::default().fg(token::SUBTLE),
            )));
        }
        if total > shown {
            lines.push(Line::from(Span::styled(
                app.i18n.text_args(
                    "approval-more-lines",
                    &[("count", &(total - shown).to_string())],
                ),
                Style::default().fg(token::MUTED),
            )));
        }
    }
    if show_rule {
        let rule = format!(
            "{} ({}): {}",
            app.i18n.text("approval-rule"),
            app.i18n.text("approval-rule-scope"),
            approval.rule_preview
        );
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            truncate_display(&rule, width),
            Style::default().fg(token::ACCENT),
        )));
        lines.push(Line::from(""));
    } else {
        lines.push(Line::from(""));
    }
    let mut choice_hits = Vec::new();
    for (index, key) in [
        "approval-deny",
        "approval-allow-once",
        "approval-allow-always",
    ]
    .iter()
    .enumerate()
    {
        let label = app.i18n.text(key);
        let style = if index == app.approval_choice {
            Style::default()
                .fg(token::INVERSE)
                .bg(token::WARNING)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(token::TEXT)
        };
        let marker = if index == app.approval_choice {
            ">"
        } else {
            " "
        };
        choice_hits.push((lines.len(), index));
        lines.push(Line::from(Span::styled(format!("{marker} {label}"), style)));
    }
    if hint_rows > 0 {
        lines.push(Line::from(""));
        for row in wrap_composer_line(&app.i18n.text("approval-hint"), width)
            .into_iter()
            .take(hint_rows)
        {
            lines.push(Line::from(Span::styled(
                row,
                Style::default().fg(token::MUTED),
            )));
        }
    }
    let title = app.i18n.text("approval-title");
    let modal = Paragraph::new(Text::from(lines))
        .block(Block::bordered().title(title))
        .wrap(Wrap { trim: false });
    frame.render_widget(modal, popup);
    for (line_index, choice_index) in choice_hits {
        let row = popup.y.saturating_add(1 + line_index as u16);
        if row < popup.y.saturating_add(popup.height.saturating_sub(1)) {
            app.push_hit(
                Rect::new(
                    popup.x.saturating_add(1),
                    row,
                    popup.width.saturating_sub(2),
                    1,
                ),
                HitAction::ChooseApproval(choice_index),
            );
        }
    }
}

fn render_question(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    let popup = centered_rect(80, 75, area);
    frame.render_widget(Clear, popup);
    let (lines, option_hits, title_block) = {
        let Some(view) = &app.pending_question else {
            return;
        };
        let Some(question) = view.questions.get(app.question_index) else {
            return;
        };
        let width = usize::from(popup.width.saturating_sub(4)).max(8);
        let progress = app.i18n.text_args(
            "question-progress",
            &[
                ("current", &(app.question_index + 1).to_string()),
                ("total", &view.questions.len().to_string()),
            ],
        );
        let plan_review = view.intent == QuestionIntent::PlanReview;
        let title = if plan_review {
            app.i18n.text("plan-review-title")
        } else {
            format!("{}: {}", question.header, progress)
        };
        let mut lines = vec![
            Line::from(Span::styled(
                truncate_display(&title, width),
                Style::default()
                    .fg(token::WARNING)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
        ];
        if let Some(detail) = view.detail.as_deref().filter(|_| plan_review) {
            let mut detail_rows = Vec::new();
            for line in detail.lines() {
                detail_rows.extend(wrap_composer_line(line, width));
            }
            // Reserve the title, blanks, option rows, and hint; on a short
            // terminal the options win over the plan preview.
            let base = question.options.len() * 2 + 5;
            let visible = usize::from(popup.height.saturating_sub(2)).saturating_sub(base);
            let max_scroll = if visible == 0 {
                0
            } else {
                detail_rows.len().saturating_sub(visible)
            };
            let scroll = usize::from(app.question_scroll).min(max_scroll);
            app.question_scroll = scroll.min(u16::MAX as usize) as u16;
            app.question_scroll_max = max_scroll.min(u16::MAX as usize) as u16;
            if visible > 0 {
                for row in detail_rows.iter().skip(scroll).take(visible) {
                    lines.push(Line::from(Span::styled(
                        row.clone(),
                        Style::default().fg(token::SUBTLE),
                    )));
                }
                lines.push(Line::from(""));
            }
        } else {
            app.question_scroll = 0;
            app.question_scroll_max = 0;
        }
        if !plan_review {
            for row in wrap_composer_line(&question.question, width) {
                lines.push(Line::from(row));
            }
            lines.push(Line::from(""));
        }
        let selected = app
            .question_selected
            .get(app.question_index)
            .cloned()
            .unwrap_or_default();
        let mut option_hits = Vec::new();
        for (index, option) in question.options.iter().enumerate() {
            let checked = selected.contains(&option.label);
            let marker = if checked { "[x]" } else { "[ ]" };
            let style = if checked {
                Style::default()
                    .fg(token::INVERSE)
                    .bg(token::WARNING)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(token::TEXT)
            };
            let line = format!("{marker} {}. {}", index + 1, option.label);
            option_hits.push((lines.len(), index));
            lines.push(Line::from(Span::styled(
                truncate_display(&line, width),
                style,
            )));
            if !option.description.is_empty() {
                lines.push(Line::from(Span::styled(
                    truncate_display(&format!("      {}", option.description), width),
                    Style::default().fg(token::SUBTLE),
                )));
            }
        }
        if question.options.is_empty() {
            let custom = app
                .question_custom
                .get(app.question_index)
                .map(String::as_str)
                .unwrap_or_default();
            lines.push(Line::from(Span::styled(
                format!("{}: {custom}", app.i18n.text("question-input")),
                Style::default().fg(token::WARNING),
            )));
        }
        lines.push(Line::from(""));
        let hint = if plan_review {
            app.i18n.text("plan-review-hint")
        } else {
            app.i18n.text("question-hint")
        };
        for row in wrap_composer_line(&hint, width) {
            lines.push(Line::from(Span::styled(
                row,
                Style::default().fg(token::MUTED),
            )));
        }
        (lines, option_hits, app.i18n.text("question-title"))
    };
    let modal = Paragraph::new(Text::from(lines))
        .block(Block::bordered().title(title_block))
        .wrap(Wrap { trim: false });
    frame.render_widget(modal, popup);
    for (line_index, option_index) in option_hits {
        let row = popup.y.saturating_add(1 + line_index as u16);
        if row < popup.y.saturating_add(popup.height.saturating_sub(1)) {
            app.push_hit(
                Rect::new(
                    popup.x.saturating_add(1),
                    row,
                    popup.width.saturating_sub(2),
                    1,
                ),
                HitAction::SelectQuestionOption(option_index),
            );
        }
    }
}

fn truncate_display(value: &str, width: usize) -> String {
    let mut output = String::new();
    let mut used = 0usize;
    for grapheme in value.graphemes(true) {
        let glyph = UnicodeWidthStr::width(grapheme);
        if used + glyph > width {
            output.push('…');
            break;
        }
        output.push_str(grapheme);
        used += glyph;
    }
    output
}

fn approval_input(approval: &aox_api::ApprovalView) -> String {
    if let Some(command) = approval
        .input
        .get("command")
        .and_then(|value| value.as_str())
    {
        return command.to_string();
    }
    serde_json::to_string_pretty(&approval.input).unwrap_or_default()
}

fn render_sessions(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    let Some(picker) = &app.picker else {
        return;
    };
    let popup = centered_rect(80, 70, area);
    frame.render_widget(Clear, popup);
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut row_hits: Vec<(usize, usize)> = Vec::new();
    let untitled = app.i18n.text("sessions-untitled");
    if picker.confirming_prune {
        lines.push(Line::from(app.i18n.text("sessions-prune-title")));
        if let Some(preview) = &picker.prune {
            for summary in preview.sessions.iter().take(20) {
                let title = summary
                    .title
                    .as_deref()
                    .filter(|title| !title.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| untitled.clone());
                lines.push(Line::from(format!(
                    "{}  [{}]  {}",
                    title,
                    short_id(summary.id),
                    summary.cwd
                )));
            }
            if preview.sessions.len() > 20 {
                lines.push(Line::from(app.i18n.text_args(
                    "sessions-prune-more",
                    &[("count", &(preview.sessions.len() - 20).to_string())],
                )));
            }
            lines.push(Line::from(""));
            lines.push(Line::from(format!(
                "{}: {}",
                app.i18n.text("sessions-prune-bytes"),
                preview.total_bytes
            )));
            let retention = if app.retention_days == 0 {
                app.i18n.text("sessions-prune-retention-all")
            } else {
                app.i18n.text_args(
                    "sessions-prune-retention",
                    &[("days", &app.retention_days.to_string())],
                )
            };
            lines.push(Line::from(retention));
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                app.i18n.text("sessions-prune-hint"),
                Style::default().fg(token::MUTED),
            )));
        }
    } else {
        lines.push(Line::from(format!("/{}", app.picker_filter)));
        let sessions = app.filtered_sessions();
        if sessions.is_empty() {
            lines.push(Line::from(app.i18n.text("sessions-empty")));
        } else {
            for (index, summary) in sessions.iter().take(20).enumerate() {
                let marker = if index == picker.selected { "> " } else { "  " };
                let title = summary
                    .title
                    .as_deref()
                    .filter(|title| !title.is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| untitled.clone());
                let current = if summary.id == app.diagnostics.session_id {
                    format!("  {}", app.i18n.text("sessions-current"))
                } else {
                    String::new()
                };
                let model = summary.model.as_ref().map_or_else(String::new, |model| {
                    format!(
                        "  {}",
                        truncate_display(
                            &format!("{}/{}", model.provider_kind, model.model_key),
                            24
                        )
                    )
                });
                row_hits.push((lines.len(), index));
                let row = format!(
                    "{marker}{title}  [{}]  {}  {}  {}{model}{current}",
                    short_id(summary.id),
                    summary.cwd,
                    app.i18n.text_args(
                        "sessions-message-count",
                        &[("count", &summary.message_count.to_string())]
                    ),
                    format_timestamp(summary.updated_at)
                );
                lines.push(Line::from(truncate_display(
                    &row,
                    usize::from(popup.width.saturating_sub(3)),
                )));
            }
        }
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            app.i18n.text("sessions-hint"),
            Style::default().fg(token::MUTED),
        )));
    }
    let title = if picker.confirming_prune {
        "sessions-prune-title"
    } else {
        "sessions-title"
    };
    let modal = Paragraph::new(Text::from(lines))
        .block(Block::bordered().title(app.i18n.text(title)))
        .wrap(Wrap { trim: false });
    frame.render_widget(modal, popup);
    if !picker.confirming_prune {
        for (line_index, session_index) in row_hits {
            let row = popup.y.saturating_add(1 + line_index as u16);
            if row < popup.y.saturating_add(popup.height.saturating_sub(1)) {
                let rect = Rect::new(
                    popup.x.saturating_add(1),
                    row,
                    popup.width.saturating_sub(2),
                    1,
                );
                app.push_hit(rect, crate::hits::HitAction::PickSession(session_index));
            }
        }
    }
}

fn render_directory_picker(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let Some(picker) = &app.directory_picker else {
        return;
    };
    let popup = centered_rect(70, 70, area);
    frame.render_widget(Clear, popup);
    let mut labels = vec!["..".to_string()];
    labels.extend(picker.entries.iter().map(|entry| {
        entry
            .file_name()
            .map(|name| format!("{}/", name.to_string_lossy()))
            .unwrap_or_default()
    }));
    let mut lines = vec![
        Line::from(picker.current.display().to_string()),
        Line::from(""),
    ];
    let visible = popup.height.saturating_sub(7) as usize;
    for (index, label) in labels.iter().enumerate().take(visible) {
        let style = if index == picker.selected {
            Style::default()
                .fg(token::INVERSE)
                .bg(token::ACCENT)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        let marker = if index == picker.selected { ">" } else { " " };
        lines.push(Line::from(Span::styled(format!("{marker} {label}"), style)));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        app.i18n.text("directory-picker-hint"),
        Style::default().fg(token::MUTED),
    )));
    if picker.trust {
        lines.push(Line::from(Span::styled(
            app.i18n.text("directory-picker-trust"),
            Style::default().fg(token::WARNING),
        )));
    }
    let title = match picker.purpose {
        crate::app::DirectoryPurpose::WorkingDirectory => "directory-picker-title",
        crate::app::DirectoryPurpose::AdditionalRoot => "directory-picker-add-title",
    };
    let modal = Paragraph::new(Text::from(lines))
        .block(Block::bordered().title(app.i18n.text(title)))
        .wrap(Wrap { trim: false });
    frame.render_widget(modal, popup);
}

fn render_palette(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let Some(palette) = &app.palette else {
        return;
    };
    let popup = centered_rect(60, 60, area);
    frame.render_widget(Clear, popup);
    let items = app
        .filtered_palette()
        .into_iter()
        .take(popup.height.saturating_sub(5) as usize)
        .collect::<Vec<_>>();
    let mut lines = vec![Line::from(format!("/{}", palette.filter)), Line::from("")];
    for (index, (label, _)) in items.iter().enumerate() {
        let style = if index == palette.selected {
            Style::default()
                .fg(token::INVERSE)
                .bg(token::ACCENT)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        let marker = if index == palette.selected { ">" } else { " " };
        lines.push(Line::from(Span::styled(format!("{marker} {label}"), style)));
    }
    if let Some((_, action)) = items.get(palette.selected) {
        if let Some(hint) = app.hint_for(action) {
            lines.push(Line::from(Span::styled(
                truncate_display(&hint, usize::from(popup.width.saturating_sub(4))),
                Style::default().fg(token::SUBTLE),
            )));
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        app.i18n.text("palette-hint"),
        Style::default().fg(token::MUTED),
    )));
    let modal = Paragraph::new(Text::from(lines))
        .block(Block::bordered().title(app.i18n.text("palette-title")))
        .wrap(Wrap { trim: false });
    frame.render_widget(modal, popup);
}

fn render_model_picker(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    let popup = centered_rect(70, 70, area);
    frame.render_widget(Clear, popup);
    let i18n = &app.i18n;
    let (lines, hit_rows) = {
        let Some(picker) = app.model_picker.as_ref() else {
            return;
        };
        let mut lines = vec![Line::from(format!("> {}", picker.filter)), Line::from("")];
        let mut hit_rows = Vec::new();
        let visible = picker.visible_rows().count();
        if picker.rows().is_empty() {
            lines.push(Line::from(Span::styled(
                i18n.text("model-picker-empty"),
                Style::default().fg(token::MUTED),
            )));
        } else if visible == 0 {
            lines.push(Line::from(Span::styled(
                i18n.text("model-picker-no-match"),
                Style::default().fg(token::MUTED),
            )));
        }
        let height = usize::from(popup.height.saturating_sub(6));
        let start = picker.selected.saturating_sub(height.saturating_sub(1));
        let current = app
            .model_selection
            .selected
            .as_ref()
            .or(app.model_selection.last_used.as_ref());
        let mut last_provider: Option<&str> = None;
        for (offset, (visible_index, row)) in
            picker.visible_rows().skip(start).take(height).enumerate()
        {
            if last_provider != Some(row.provider_id.as_str()) {
                last_provider = Some(row.provider_id.as_str());
                lines.push(Line::from(Span::styled(
                    row.provider_name.clone(),
                    Style::default()
                        .fg(token::ACCENT)
                        .add_modifier(Modifier::BOLD),
                )));
            }
            let is_current = current.is_some_and(|record| {
                record.provider_id == row.provider_id && record.model_key == row.model_key
            });
            let marker = if is_current { "\u{25cf}" } else { " " };
            let selected = picker.selected == start + offset;
            let mut style = if selected {
                Style::default()
                    .fg(token::INVERSE)
                    .bg(token::ACCENT)
                    .add_modifier(Modifier::BOLD)
            } else if row.selectable() {
                Style::default()
            } else {
                Style::default().fg(token::MUTED)
            };
            if selected && !row.selectable() {
                style = style.fg(token::INVERSE).bg(token::MUTED);
            }
            let mut text = format!(
                "{marker} {:<22} {}k/{}k",
                truncate_display(&row.model_name, 22),
                row.context_window / 1000,
                row.max_output_tokens / 1000
            );
            if !row.selectable() {
                text.push_str("  ");
                text.push_str(&i18n.text("model-picker-unavailable"));
            }
            hit_rows.push((lines.len(), visible_index));
            lines.push(Line::from(Span::styled(text, style)));
        }
        if let Some(row) = picker.selected_row() {
            if !row.efforts.is_empty() {
                lines.push(Line::from(""));
                let mut spans = vec![Span::styled(
                    format!("{}: ", i18n.text("model-picker-effort")),
                    Style::default().fg(token::MUTED),
                )];
                for effort in &row.efforts {
                    let selected = picker.effort.as_deref() == Some(effort.as_str());
                    spans.push(Span::styled(
                        format!(" {effort} "),
                        if selected {
                            Style::default().fg(token::INVERSE).bg(token::WARNING)
                        } else {
                            Style::default().fg(token::SUBTLE)
                        },
                    ));
                }
                lines.push(Line::from(spans));
            }
        }
        if app.model_selection.pending {
            lines.push(Line::from(Span::styled(
                i18n.text("model-picker-pending"),
                Style::default().fg(token::WARNING),
            )));
        }
        lines.push(Line::from(Span::styled(
            i18n.text("model-picker-hint"),
            Style::default().fg(token::MUTED),
        )));
        (lines, hit_rows)
    };
    let modal = Paragraph::new(Text::from(lines))
        .block(Block::bordered().title(i18n.text("model-picker-title")))
        .wrap(Wrap { trim: false });
    frame.render_widget(modal, popup);
    for (line_index, visible_index) in hit_rows {
        let row = popup.y.saturating_add(1 + line_index as u16);
        if row < popup.y.saturating_add(popup.height.saturating_sub(1)) {
            let rect = Rect::new(
                popup.x.saturating_add(1),
                row,
                popup.width.saturating_sub(2),
                1,
            );
            app.push_hit(rect, crate::hits::HitAction::PickModel(visible_index));
        }
    }
}

fn render_providers(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    let popup = centered_rect(72, 70, area);
    frame.render_widget(Clear, popup);
    let i18n = &app.i18n;
    let mut lines = Vec::new();
    let mut row_hits = Vec::new();
    let providers = app
        .catalog
        .as_ref()
        .map_or(&[][..], |catalog| catalog.providers.as_slice());
    if providers.is_empty() {
        lines.push(Line::from(Span::styled(
            i18n.text("providers-empty"),
            Style::default().fg(token::MUTED),
        )));
    }
    for (index, provider) in providers.iter().enumerate() {
        let marker = if index == app.provider_selected {
            ">"
        } else {
            " "
        };
        let status = if provider.credential.configured {
            i18n.text("providers-configured")
        } else {
            i18n.text("providers-missing")
        };
        let style = if index == app.provider_selected {
            Style::default()
                .fg(token::INVERSE)
                .bg(token::ACCENT)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        row_hits.push((lines.len(), index));
        lines.push(Line::from(Span::styled(
            format!(
                "{marker} {:<18} {:<18} {status}  {}: {}",
                truncate_display(&provider.display_name, 18),
                provider.kind,
                i18n.text("providers-models"),
                provider.models.len()
            ),
            style,
        )));
    }
    if let Some(provider) = providers.get(app.provider_selected) {
        lines.push(Line::from(""));
        if let Some(url) = &provider.credential.source {
            lines.push(Line::from(format!(
                "{}: {url}",
                i18n.text("providers-credential")
            )));
        } else {
            lines.push(Line::from(format!(
                "{}: {}",
                i18n.text("providers-credential"),
                if provider.credential.configured {
                    i18n.text("providers-configured")
                } else {
                    i18n.text("providers-missing")
                }
            )));
        }
        lines.push(Line::from(format!(
            "{}: {}",
            i18n.text("providers-models"),
            provider
                .models
                .iter()
                .map(|model| model.display_name.clone())
                .collect::<Vec<_>>()
                .join(", ")
        )));
        if let Some(test) = app.provider_tests.get(&provider.id) {
            lines.push(Line::from(Span::styled(
                format!("{}: {}", i18n.text("providers-test"), test.message),
                Style::default().fg(if test.reachable {
                    token::SUCCESS
                } else {
                    token::DANGER
                }),
            )));
        }
    }
    lines.push(Line::from(""));
    if let Some(input) = &app.provider_edit {
        let (label, shown) = match app.provider_edit_kind {
            crate::app::ProviderEditKind::Credential => (
                i18n.text("providers-edit"),
                "*".repeat(input.chars().count()),
            ),
            crate::app::ProviderEditKind::Provider => {
                (i18n.text("providers-add-provider"), input.clone())
            }
            crate::app::ProviderEditKind::Model => {
                (i18n.text("providers-add-model"), input.clone())
            }
        };
        lines.push(Line::from(format!("{label}: {shown}")));
    }
    if let Some(notice) = &app.provider_notice {
        lines.push(Line::from(Span::styled(
            notice.clone(),
            Style::default().fg(token::WARNING),
        )));
    }
    lines.push(Line::from(Span::styled(
        i18n.text("providers-hint"),
        Style::default().fg(token::MUTED),
    )));
    let modal = Paragraph::new(Text::from(lines))
        .block(Block::bordered().title(i18n.text("providers-title")))
        .wrap(Wrap { trim: false });
    frame.render_widget(modal, popup);
    for (line_index, provider_index) in row_hits {
        let row = popup.y.saturating_add(1 + line_index as u16);
        if row < popup.y.saturating_add(popup.height.saturating_sub(1)) {
            let rect = Rect::new(
                popup.x.saturating_add(1),
                row,
                popup.width.saturating_sub(2),
                1,
            );
            app.push_hit(rect, crate::hits::HitAction::PickProvider(provider_index));
        }
    }
}

fn short_id(id: aox_api::SessionId) -> String {
    let text = id.to_string();
    text.get(text.len().saturating_sub(8)..)
        .unwrap_or(&text)
        .to_string()
}

fn format_timestamp(ms: i64) -> String {
    let seconds = ms.div_euclid(1_000);
    let days = seconds.div_euclid(86_400);
    let remainder = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}",
        remainder / 3_600,
        (remainder % 3_600) / 60
    )
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn render_settings(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let popup = centered_rect(84, 76, area);
    frame.render_widget(Clear, popup);
    let trust = app.i18n.text(if app.diagnostics.workspace_trusted {
        "trust-trusted"
    } else {
        "trust-untrusted"
    });
    let mut lines = Vec::new();
    let model = app
        .model_selection
        .selected
        .as_ref()
        .map(|record| format!("{}/{}", record.provider_kind, record.model_key))
        .or_else(|| {
            app.catalog
                .as_ref()
                .and_then(|catalog| catalog.default.as_ref())
                .map(|default| format!("{}/{}", default.provider, default.model))
        })
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| format!("{}/{}", app.diagnostics.provider, app.diagnostics.model));
    let providers = app
        .catalog
        .as_ref()
        .map_or(0, |catalog| catalog.providers.len());
    lines.push(settings_row(app, 0, "settings-model-route", &model));
    lines.push(settings_row(
        app,
        1,
        "settings-providers",
        &providers.to_string(),
    ));
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        app.i18n.text("settings-core-options"),
        Style::default()
            .fg(token::ACCENT)
            .add_modifier(Modifier::BOLD),
    )));
    if let Some(view) = &app.settings_view {
        for (offset, setting) in view.settings.iter().enumerate() {
            let index = offset + 2;
            let marker = if index == app.settings_selected {
                "> "
            } else {
                "  "
            };
            let hot = match setting.hot {
                aox_config::options::SettingHot::Live => "settings-live",
                aox_config::options::SettingHot::Restart => "settings-restart",
            };
            lines.push(Line::from(vec![
                Span::styled(marker.to_string(), Style::default().fg(token::ACCENT)),
                Span::styled(
                    format!("{}: ", app.i18n.text(&setting.label_key)),
                    Style::default()
                        .fg(token::ACCENT)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    crate::app::setting_value_label(&setting.value),
                    Style::default(),
                ),
                Span::styled(
                    format!("  [{}]", app.i18n.text(hot)),
                    Style::default().fg(token::MUTED),
                ),
            ]));
        }
        if let Some(setting) = app.settings_option(app.settings_selected) {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                truncate_display(
                    &app.i18n.text(&setting.description_key),
                    usize::from(popup.width.saturating_sub(4)),
                ),
                Style::default().fg(token::MUTED),
            )));
        }
    } else {
        lines.push(Line::from(Span::styled(
            app.i18n.text("settings-unavailable"),
            Style::default().fg(token::MUTED),
        )));
    }
    lines.push(Line::from(""));
    for (label, value) in [
        (
            "settings-base-url",
            app.diagnostics
                .base_url
                .clone()
                .unwrap_or_else(|| "-".to_string()),
        ),
        ("settings-workspace", app.diagnostics.workspace.clone()),
        ("settings-sandbox", app.diagnostics.sandbox_mode.clone()),
        ("settings-trust", trust),
    ] {
        lines.push(Line::from(format!("{}: {}", app.i18n.text(label), value)));
    }
    lines.push(Line::from(""));
    if let Some(input) = &app.settings_edit {
        let label = app.settings_option(app.settings_selected).map_or_else(
            || app.i18n.text("settings-model-route"),
            |setting| app.i18n.text(&setting.label_key),
        );
        lines.push(Line::from(format!("{label}: {input}_")));
        lines.push(Line::from(Span::styled(
            app.i18n.text("settings-edit-hint"),
            Style::default().fg(token::MUTED),
        )));
    } else {
        if let Some(notice) = &app.settings_notice {
            lines.push(Line::from(Span::styled(
                notice.clone(),
                Style::default().fg(token::SUCCESS),
            )));
        }
        lines.push(Line::from(Span::styled(
            app.i18n.text("settings-config-hint"),
            Style::default().fg(token::MUTED),
        )));
        lines.push(Line::from(Span::styled(
            app.i18n.text("settings-hint"),
            Style::default().fg(token::MUTED),
        )));
    }
    let modal = Paragraph::new(Text::from(lines))
        .block(Block::bordered().title(app.i18n.text("settings-title")))
        .wrap(Wrap { trim: false });
    frame.render_widget(modal, popup);
}

fn settings_row(app: &App, index: usize, label: &str, value: &str) -> Line<'static> {
    let marker = if index == app.settings_selected {
        "> "
    } else {
        "  "
    };
    Line::from(vec![
        Span::styled(marker.to_string(), Style::default().fg(token::ACCENT)),
        Span::styled(
            format!("{}: ", app.i18n.text(label)),
            Style::default()
                .fg(token::ACCENT)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(value.to_string(), Style::default()),
    ])
}

fn auto_decision_line(app: &App) -> Line<'static> {
    let audit = app
        .projections
        .as_ref()
        .and_then(|projections| projections.values.get("policy_audit"));
    let count = |key: &str| {
        audit
            .and_then(|audit| audit.get(key))
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
            .to_string()
    };
    setting_line(
        app.i18n.text("diagnostics-auto"),
        &app.i18n.text_args(
            "diagnostics-auto-decisions",
            &[
                ("allows", &count("allows")),
                ("asks", &count("asks")),
                ("denies", &count("denies")),
            ],
        ),
    )
}

fn token_histogram_text(app: &App) -> String {
    if app.metrics.token_histogram.is_empty() {
        return "—".to_string();
    }
    app.metrics
        .token_histogram
        .iter()
        .map(|(bucket, count)| format!("{bucket}: {count}"))
        .collect::<Vec<_>>()
        .join(" · ")
}

fn setting_line(label: String, value: &str) -> Line<'static> {
    Line::from(vec![
        Span::styled(
            format!("{label}: "),
            Style::default()
                .fg(token::ACCENT)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(value.to_string(), Style::default()),
    ])
}

fn tab_labels(app: &App, activity: bool) -> Vec<String> {
    if activity {
        ActivityTab::ALL
            .iter()
            .map(|tab| app.i18n.text(tab.label_key()))
            .collect()
    } else {
        ExtensionTab::ALL
            .iter()
            .map(|tab| app.i18n.text(tab.label_key()))
            .collect()
    }
}

fn tab_line(labels: &[String], selected: usize) -> Line<'static> {
    let mut spans = Vec::new();
    for (index, label) in labels.iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw(" "));
        }
        let style = if index == selected {
            Style::default()
                .fg(token::INVERSE)
                .bg(token::ACCENT)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(token::SUBTLE)
        };
        spans.push(Span::styled(format!(" {label} "), style));
    }
    Line::from(spans)
}

fn push_tab_hits(app: &mut App, popup: Rect, labels: &[String], y: u16, activity: bool) {
    let mut column = popup.x + 2;
    for (index, label) in labels.iter().enumerate() {
        let width = u16::try_from(UnicodeWidthStr::width(label.as_str())).unwrap_or(0) + 2;
        let action = if activity {
            HitAction::SelectActivityTab(index)
        } else {
            HitAction::SelectExtensionTab(index)
        };
        app.push_hit(Rect::new(column, y, width, 1), action);
        column = column.saturating_add(width).saturating_add(1);
    }
}

fn render_activity(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    match app.activity_tab {
        ActivityTab::Tasks => render_tasks(frame, area, app),
        ActivityTab::Jobs => render_jobs(frame, area, app),
        ActivityTab::Schedules => render_schedules(frame, area, app),
        ActivityTab::Queue => render_queue(frame, area, app),
        ActivityTab::Timeline => render_timeline(frame, area, app),
    }
}

fn render_extensions(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    match app.extension_tab {
        ExtensionTab::Mcp => render_mcp(frame, area, app),
        ExtensionTab::Plugins => render_plugins(frame, area, app),
        ExtensionTab::Market => render_discover(frame, area, app),
    }
}

fn render_tasks(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    let popup = centered_rect(84, 78, area);
    frame.render_widget(Clear, popup);
    let labels = tab_labels(app, true);
    push_tab_hits(app, popup, &labels, popup.y + 1, true);
    let inner_width = usize::from(popup.width.saturating_sub(2)).max(1);
    let inner_height = usize::from(popup.height.saturating_sub(2));
    let mut header_lines: Vec<Line<'static>> = vec![
        tab_line(&labels, ActivityTab::Tasks.index()),
        Line::from(""),
    ];
    let mut row_hits: Vec<(usize, usize)> = Vec::new();
    let mut body_lines: Vec<Line<'static>> = Vec::new();
    if app.tasks.is_empty() {
        body_lines.push(Line::from(app.i18n.text("tasks-empty")));
    } else if app.task_inspect {
        if let Some(task) = app.tasks.get(app.task_selected) {
            let status_label = app
                .i18n
                .text(&format!("task-status-{}", task.status.label()));
            let summary = app.i18n.text_args(
                "tasks-summary",
                &[
                    ("duration", &task.duration_ms.to_string()),
                    ("tools", &task.tool_uses.to_string()),
                    ("tokens", &task.usage.total_tokens().to_string()),
                ],
            );
            body_lines.push(Line::from(vec![
                Span::styled(
                    format!("[{status_label}] "),
                    Style::default().fg(task_color(task.status)),
                ),
                Span::styled(
                    task.name.clone(),
                    Style::default().add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!("  {summary}"), Style::default().fg(token::MUTED)),
            ]));
            body_lines.push(Line::from(format!(
                "{}: {}",
                app.i18n.text("tasks-id"),
                task.id
            )));
            if let Some(activity) = &task.last_activity {
                let activity_text = if task.interrupted {
                    app.i18n
                        .text_args("tasks-interrupted", &[("activity", activity)])
                } else {
                    activity.clone()
                };
                body_lines.push(Line::from(Span::styled(
                    format!("{}: {activity_text}", app.i18n.text("tasks-activity")),
                    Style::default().fg(token::SUBTLE),
                )));
            }
            if !task.recent_tools.is_empty() {
                body_lines.push(Line::from(Span::styled(
                    format!(
                        "{}: {}",
                        app.i18n.text("tasks-recent-tools"),
                        task.recent_tools.join(", ")
                    ),
                    Style::default().fg(token::SUBTLE),
                )));
            }
            body_lines.push(Line::from(""));
            body_lines.push(Line::from(Span::styled(
                format!("{}: {}", app.i18n.text("tasks-prompt"), task.prompt),
                Style::default().fg(token::SUBTLE),
            )));
            if !task.output.is_empty() {
                body_lines.push(Line::from(""));
                body_lines.push(Line::from(Span::styled(
                    format!("{}:", app.i18n.text("tasks-output")),
                    Style::default()
                        .fg(token::ACCENT)
                        .add_modifier(Modifier::BOLD),
                )));
                body_lines.extend(task.output.lines().map(|line| Line::from(line.to_string())));
            }
        }
    } else {
        for (index, task) in app.tasks.iter().enumerate() {
            let marker = if index == app.task_selected {
                "> "
            } else {
                "  "
            };
            let status_color = task_color(task.status);
            let summary = app.i18n.text_args(
                "tasks-summary",
                &[
                    ("duration", &task.duration_ms.to_string()),
                    ("tools", &task.tool_uses.to_string()),
                    ("tokens", &task.usage.total_tokens().to_string()),
                ],
            );
            row_hits.push((header_lines.len() + body_lines.len(), index));
            body_lines.push(Line::from(vec![
                Span::styled(marker.to_string(), Style::default().fg(token::ACCENT)),
                Span::styled(
                    format!(
                        "[{}] ",
                        app.i18n
                            .text(&format!("task-status-{}", task.status.label()))
                    ),
                    Style::default().fg(status_color),
                ),
                Span::styled(
                    task.name.clone(),
                    Style::default().add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!("  {summary}"), Style::default().fg(token::MUTED)),
            ]));
            if let Some(activity) = &task.last_activity {
                let label = if task.interrupted {
                    format!(
                        "    {}",
                        app.i18n
                            .text_args("tasks-interrupted", &[("activity", activity)])
                    )
                } else {
                    format!("    {activity}")
                };
                body_lines.push(Line::from(Span::styled(
                    label,
                    Style::default().fg(token::SUBTLE),
                )));
            }
            if !task.recent_tools.is_empty() {
                body_lines.push(Line::from(Span::styled(
                    format!(
                        "    {}: {}",
                        app.i18n.text("tasks-recent-tools"),
                        task.recent_tools.join(", ")
                    ),
                    Style::default().fg(token::MUTED),
                )));
            }
        }
        if let Some(task) = app.tasks.get(app.task_selected) {
            body_lines.push(Line::from(""));
            body_lines.push(Line::from(Span::styled(
                format!("{}: {}", app.i18n.text("tasks-prompt"), task.prompt),
                Style::default().fg(token::SUBTLE),
            )));
            if !task.output.is_empty() {
                body_lines.push(Line::from(""));
                body_lines.push(Line::from(Span::styled(
                    format!("{}:", app.i18n.text("tasks-output")),
                    Style::default()
                        .fg(token::ACCENT)
                        .add_modifier(Modifier::BOLD),
                )));
                body_lines.extend(task.output.lines().map(|line| Line::from(line.to_string())));
            }
        }
    }
    let mut footer_lines: Vec<Line<'static>> = vec![Line::from("")];
    if let Some(input) = &app.task_steer_edit {
        footer_lines.push(Line::from(format!(
            "{}: {input}_",
            app.i18n.text("tasks-steer-label")
        )));
        footer_lines.push(Line::from(Span::styled(
            app.i18n.text("tasks-steer-hint"),
            Style::default().fg(token::MUTED),
        )));
    } else {
        if let Some(notice) = &app.task_notice {
            footer_lines.push(Line::from(Span::styled(
                notice.clone(),
                Style::default().fg(token::SUCCESS),
            )));
        }
        let hint_key = if app.task_inspect {
            "tasks-inspect-hint"
        } else {
            "tasks-hint"
        };
        footer_lines.push(Line::from(Span::styled(
            app.i18n.text(hint_key),
            Style::default().fg(token::MUTED),
        )));
    }
    let wrapped_body = wrap_lines(body_lines, inner_width);
    let wrapped_footer = wrap_lines(footer_lines, inner_width);
    let body_budget = inner_height.saturating_sub(header_lines.len() + wrapped_footer.len());
    let max_scroll = wrapped_body.len().saturating_sub(body_budget);
    app.task_scroll = app.task_scroll.min(max_scroll);
    header_lines.extend(
        wrapped_body
            .into_iter()
            .skip(app.task_scroll)
            .take(body_budget),
    );
    header_lines.extend(wrapped_footer);
    let modal = Paragraph::new(Text::from(header_lines))
        .block(Block::bordered().title(app.i18n.text("tasks-title")));
    frame.render_widget(modal, popup);
    if !app.task_inspect {
        for (line_index, task_index) in row_hits {
            if let Some(screen_offset) = line_index.checked_sub(app.task_scroll) {
                let row = popup.y.saturating_add(1 + screen_offset as u16);
                if row < popup.y.saturating_add(popup.height.saturating_sub(1)) {
                    app.push_hit(
                        Rect::new(
                            popup.x.saturating_add(1),
                            row,
                            popup.width.saturating_sub(2),
                            1,
                        ),
                        HitAction::PickTask(task_index),
                    );
                }
            }
        }
    }
}

fn render_jobs(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    let popup = centered_rect(84, 70, area);
    frame.render_widget(Clear, popup);
    let labels = tab_labels(app, true);
    push_tab_hits(app, popup, &labels, popup.y + 1, true);
    let mut lines: Vec<Line<'static>> =
        vec![tab_line(&labels, ActivityTab::Jobs.index()), Line::from("")];
    if app.jobs.is_empty() {
        lines.push(Line::from(app.i18n.text("jobs-empty")));
    } else {
        for (index, job) in app.jobs.iter().enumerate() {
            let marker = if index == app.job_selected {
                "> "
            } else {
                "  "
            };
            lines.push(Line::from(vec![
                Span::styled(marker.to_string(), Style::default().fg(token::ACCENT)),
                Span::styled(
                    format!("[{}] ", job.status.as_str()),
                    Style::default().fg(job_color(job.status)),
                ),
                Span::styled(format!("{} ", job.kind), Style::default().fg(token::MUTED)),
                Span::styled(
                    job.label_line(),
                    Style::default().add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!("  {}", job.id), Style::default().fg(token::MUTED)),
            ]));
        }
        if let Some(job) = app.jobs.get(app.job_selected) {
            lines.push(Line::from(""));
            lines.push(Line::from(job.status_line()));
            if let Some(detail) = &job.detail {
                lines.push(Line::from(Span::styled(
                    detail.clone(),
                    Style::default().fg(token::SUBTLE),
                )));
            }
            if !job.output.spill_paths.is_empty() {
                lines.push(Line::from(Span::styled(
                    format!(
                        "{}: {}",
                        app.i18n.text("jobs-spill"),
                        job.output.spill_paths.join(", ")
                    ),
                    Style::default().fg(token::MUTED),
                )));
            }
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        app.i18n.text("jobs-hint"),
        Style::default().fg(token::MUTED),
    )));
    let modal = Paragraph::new(Text::from(lines))
        .block(Block::bordered().title(app.i18n.text("jobs-title")))
        .wrap(Wrap { trim: false });
    frame.render_widget(modal, popup);
}

fn render_schedules(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    let popup = centered_rect(84, 70, area);
    frame.render_widget(Clear, popup);
    let labels = tab_labels(app, true);
    push_tab_hits(app, popup, &labels, popup.y + 1, true);
    let mut lines: Vec<Line<'static>> = vec![
        tab_line(&labels, ActivityTab::Schedules.index()),
        Line::from(""),
    ];
    if app.schedules.is_empty() {
        lines.push(Line::from(app.i18n.text("schedule-empty")));
    } else {
        for (index, task) in app.schedules.iter().enumerate() {
            let marker = if index == app.schedule_selected {
                "> "
            } else {
                "  "
            };
            lines.push(Line::from(vec![
                Span::styled(marker.to_string(), Style::default().fg(token::ACCENT)),
                Span::styled(
                    format!("[{}] ", task.status.as_str()),
                    Style::default().fg(schedule_color(task.status)),
                ),
                Span::styled(
                    task.title.clone(),
                    Style::default().add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("  {}", task.scheduled_at),
                    Style::default().fg(token::MUTED),
                ),
            ]));
        }
        if let Some(task) = app.schedules.get(app.schedule_selected) {
            lines.push(Line::from(""));
            lines.push(Line::from(format!(
                "{}: {}",
                app.i18n.text("schedule-kind"),
                task.timing.kind()
            )));
            lines.push(Line::from(format!(
                "{}: {}",
                app.i18n.text("schedule-target"),
                task.target.summary()
            )));
            if let Some(receipt) = &task.last_delivery {
                lines.push(Line::from(format!(
                    "{}: {} -> {}",
                    app.i18n.text("schedule-last"),
                    aox_api::format_instant(receipt.scheduled_at_ms),
                    receipt.target_session_id
                )));
            }
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                task.prompt.clone(),
                Style::default().fg(token::SUBTLE),
            )));
            if let Some(error) = &task.last_error {
                lines.push(Line::from(Span::styled(
                    error.clone(),
                    Style::default().fg(token::DANGER),
                )));
            }
        }
    }
    if let Some(error) = &app.schedule_error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            error.clone(),
            Style::default().fg(token::DANGER),
        )));
    }
    if let Some(notice) = &app.schedule_notice {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            notice.clone(),
            Style::default().fg(token::SUCCESS),
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        app.i18n.text("schedule-hint"),
        Style::default().fg(token::MUTED),
    )));
    let modal = Paragraph::new(Text::from(lines))
        .block(Block::bordered().title(app.i18n.text("schedule-title")))
        .wrap(Wrap { trim: false });
    frame.render_widget(modal, popup);
}

fn schedule_color(status: aox_api::ScheduleStatus) -> Color {
    match status {
        aox_api::ScheduleStatus::Active => token::SUCCESS,
        aox_api::ScheduleStatus::Paused => token::WARNING,
        aox_api::ScheduleStatus::Ended => token::MUTED,
    }
}

fn job_color(status: aox_api::JobStatus) -> Color {
    match status {
        aox_api::JobStatus::Running | aox_api::JobStatus::Stopping => token::WARNING,
        aox_api::JobStatus::Completed => token::SUCCESS,
        aox_api::JobStatus::Killed => token::MUTED,
        aox_api::JobStatus::Failed => token::DANGER,
    }
}

fn task_color(status: SubagentTaskStatus) -> Color {
    match status {
        SubagentTaskStatus::Running => token::WARNING,
        SubagentTaskStatus::Completed => token::SUCCESS,
        SubagentTaskStatus::Aborted => token::MUTED,
        SubagentTaskStatus::Error | SubagentTaskStatus::Blocked => token::DANGER,
        SubagentTaskStatus::MaxTokens | SubagentTaskStatus::MaxTurns => token::INFO,
    }
}

fn render_queue(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    let popup = centered_rect(80, 70, area);
    frame.render_widget(Clear, popup);
    let labels = tab_labels(app, true);
    push_tab_hits(app, popup, &labels, popup.y + 1, true);
    let mut lines: Vec<Line<'static>> = vec![
        tab_line(&labels, ActivityTab::Queue.index()),
        Line::from(""),
    ];
    let entries = app
        .queue
        .next_turn
        .iter()
        .map(|entry| (app.i18n.text("queue-next"), entry))
        .chain(
            app.queue
                .next_step
                .iter()
                .map(|entry| (app.i18n.text("queue-now"), entry)),
        )
        .collect::<Vec<_>>();
    if entries.is_empty() && app.later_count == 0 {
        lines.push(Line::from(app.i18n.text("queue-empty")));
    } else {
        for (index, (target, entry)) in entries.iter().enumerate() {
            let marker = if index == app.queue_selected {
                "> "
            } else {
                "  "
            };
            lines.push(Line::from(format!("{marker}[{target}] {}", entry.text)));
        }
        if app.later_count > 0 {
            lines.push(Line::from(Span::styled(
                format!("  [{}] {}", app.i18n.text("queue-later"), app.later_count),
                Style::default().fg(token::MUTED),
            )));
        }
    }
    lines.push(Line::from(""));
    if let Some(input) = &app.queue_edit {
        lines.push(Line::from(format!("{input}_")));
        lines.push(Line::from(Span::styled(
            app.i18n.text("queue-edit-hint"),
            Style::default().fg(token::MUTED),
        )));
    } else {
        if let Some(notice) = &app.queue_notice {
            lines.push(Line::from(Span::styled(
                notice.clone(),
                Style::default().fg(token::SUCCESS),
            )));
        }
        lines.push(Line::from(Span::styled(
            app.i18n.text("queue-hint"),
            Style::default().fg(token::MUTED),
        )));
    }
    let modal = Paragraph::new(Text::from(lines))
        .block(Block::bordered().title(app.i18n.text("queue-title")))
        .wrap(Wrap { trim: false });
    frame.render_widget(modal, popup);
}

fn render_timeline(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    let popup = centered_rect(84, 72, area);
    frame.render_widget(Clear, popup);
    let labels = tab_labels(app, true);
    push_tab_hits(app, popup, &labels, popup.y + 1, true);
    let mut lines: Vec<Line<'static>> = vec![
        tab_line(&labels, ActivityTab::Timeline.index()),
        Line::from(""),
    ];
    if app.timeline.is_empty() {
        lines.push(Line::from(app.i18n.text("timeline-empty")));
    } else {
        let visible = 12usize;
        let selected = app.timeline_selected.min(app.timeline.len() - 1);
        let start = selected
            .saturating_sub(visible / 2)
            .min(app.timeline.len().saturating_sub(visible));
        let end = (start + visible).min(app.timeline.len());
        for (index, entry) in app.timeline.iter().enumerate().take(end).skip(start) {
            let marker = if index == selected { "> " } else { "  " };
            let source_color = match entry.source.as_str() {
                "job" => token::WARNING,
                "team" => token::INFO,
                "schedule" => token::SUCCESS,
                _ => token::SUBTLE,
            };
            let mut spans = vec![
                Span::styled(marker.to_string(), Style::default().fg(token::ACCENT)),
                Span::styled(
                    format!("[{}] ", entry.source),
                    Style::default().fg(source_color),
                ),
                Span::styled(
                    format!("{} ", entry.action),
                    Style::default().add_modifier(Modifier::BOLD),
                ),
                Span::raw(entry.subject.clone()),
            ];
            if let Some(status) = &entry.status {
                spans.push(Span::styled(
                    format!("  [{status}]"),
                    Style::default().fg(token::SUBTLE),
                ));
            }
            lines.push(Line::from(spans));
        }
        if let Some(entry) = app.timeline.get(selected) {
            lines.push(Line::from(""));
            let mut meta = format!(
                "#{} · {} · {}",
                entry.seq,
                aox_api::format_instant(entry.time),
                entry.action
            );
            if let Some(detail) = &entry.detail {
                meta.push_str(&format!(" · {detail}"));
            }
            lines.push(Line::from(Span::styled(
                meta,
                Style::default().fg(token::SUBTLE),
            )));
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        app.i18n.text("timeline-hint"),
        Style::default().fg(token::MUTED),
    )));
    let modal = Paragraph::new(Text::from(lines))
        .block(Block::bordered().title(app.i18n.text("timeline-title")))
        .wrap(Wrap { trim: false });
    frame.render_widget(modal, popup);
}

fn render_discover(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    let popup = centered_rect(80, 70, area);
    frame.render_widget(Clear, popup);
    let width = usize::from(popup.width.saturating_sub(4)).max(8);
    let labels = tab_labels(app, false);
    push_tab_hits(app, popup, &labels, popup.y + 3, false);
    let mut lines = vec![
        Line::from(Span::styled(
            app.i18n.text("discover-title"),
            Style::default()
                .fg(token::WARNING)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        tab_line(&labels, ExtensionTab::Market.index()),
    ];
    if app.discover.is_empty() {
        lines.push(Line::from(app.i18n.text("discover-empty")));
    }
    for (index, plugin) in app.discover.iter().enumerate() {
        let selected = index == app.discover_selected;
        let marker = if selected { ">" } else { " " };
        let installed = plugin.installed_version.as_deref().unwrap_or("-");
        let style = if selected {
            Style::default()
                .fg(token::INVERSE)
                .bg(token::WARNING)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(token::TEXT)
        };
        lines.push(Line::from(Span::styled(
            truncate_display(
                &format!(
                    "{marker} {}  {}  installed={installed}",
                    plugin.id, plugin.name
                ),
                width,
            ),
            style,
        )));
        if selected {
            if let Some(description) = &plugin.description {
                lines.push(Line::from(Span::styled(
                    truncate_display(&format!("    {description}"), width),
                    Style::default().fg(token::SUBTLE),
                )));
            }
            lines.push(Line::from(Span::styled(
                truncate_display(
                    &app.i18n.text_args(
                        "discover-versions",
                        &[("versions", &plugin.versions.join(", "))],
                    ),
                    width,
                ),
                Style::default().fg(token::MUTED),
            )));
        }
    }
    if let Some(notice) = &app.discover_notice {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            truncate_display(notice, width),
            Style::default().fg(token::SUCCESS),
        )));
    }
    if let Some(error) = &app.discover_error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            truncate_display(error, width),
            Style::default().fg(token::DANGER),
        )));
    }
    lines.push(Line::from(""));
    for row in wrap_composer_line(&app.i18n.text("discover-hint"), width) {
        lines.push(Line::from(Span::styled(
            row,
            Style::default().fg(token::MUTED),
        )));
    }
    let modal = Paragraph::new(Text::from(lines))
        .block(Block::bordered().title(app.i18n.text("discover-title")))
        .wrap(Wrap { trim: false });
    frame.render_widget(modal, popup);
}

fn render_mcp(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    let popup = centered_rect(80, 70, area);
    frame.render_widget(Clear, popup);
    let width = usize::from(popup.width.saturating_sub(4)).max(8);
    let labels = tab_labels(app, false);
    push_tab_hits(app, popup, &labels, popup.y + 3, false);
    let mut lines = vec![
        Line::from(Span::styled(
            app.i18n.text("mcp-title"),
            Style::default()
                .fg(token::WARNING)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        tab_line(&labels, ExtensionTab::Mcp.index()),
    ];
    if app.mcp_servers.is_empty() {
        lines.push(Line::from(app.i18n.text("mcp-empty")));
    }
    for (index, server) in app.mcp_servers.iter().enumerate() {
        let selected = index == app.mcp_selected;
        let marker = if selected { ">" } else { " " };
        let style = if selected {
            Style::default()
                .fg(token::INVERSE)
                .bg(token::WARNING)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(token::TEXT)
        };
        lines.push(Line::from(Span::styled(
            truncate_display(
                &format!(
                    "{marker} {}  {}  {} tools  {}",
                    server.name, server.state, server.tools, server.sandbox
                ),
                width,
            ),
            style,
        )));
        if server.needs_auth || server.oauth_phase.is_some() {
            let mut detail = Vec::new();
            if server.needs_auth {
                detail.push(app.i18n.text("mcp-needs-auth"));
            }
            if let Some(phase) = &server.oauth_phase {
                detail.push(format!("oauth: {phase}"));
            }
            lines.push(Line::from(Span::styled(
                truncate_display(&format!("    {}", detail.join(" · ")), width),
                Style::default().fg(token::ACCENT),
            )));
        }
        if selected {
            if let Some(url) = &server.auth_url {
                lines.push(Line::from(Span::styled(
                    truncate_display(&app.i18n.text_args("mcp-auth-url", &[("url", url)]), width),
                    Style::default().fg(token::WARNING),
                )));
            }
            if let Some(error) = &server.error {
                lines.push(Line::from(Span::styled(
                    truncate_display(&format!("    {error}"), width),
                    Style::default().fg(token::DANGER),
                )));
            }
        }
    }
    if let Some(notice) = &app.mcp_notice {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            truncate_display(notice, width),
            Style::default().fg(token::SUCCESS),
        )));
    }
    if let Some(error) = &app.mcp_error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            truncate_display(error, width),
            Style::default().fg(token::DANGER),
        )));
    }
    lines.push(Line::from(""));
    for row in wrap_composer_line(&app.i18n.text("mcp-hint"), width) {
        lines.push(Line::from(Span::styled(
            row,
            Style::default().fg(token::MUTED),
        )));
    }
    let modal = Paragraph::new(Text::from(lines))
        .block(Block::bordered().title(app.i18n.text("mcp-title")))
        .wrap(Wrap { trim: false });
    frame.render_widget(modal, popup);
}

fn render_plugins(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    let popup = centered_rect(88, 82, area);
    frame.render_widget(Clear, popup);
    let labels = tab_labels(app, false);
    push_tab_hits(app, popup, &labels, popup.y + 2, false);
    let mut lines: Vec<Line<'static>> = vec![
        Line::from(""),
        tab_line(&labels, ExtensionTab::Plugins.index()),
    ];
    if app.plugins.is_empty() {
        lines.push(Line::from(app.i18n.text("plugins-empty")));
    } else {
        for (index, plugin) in app.plugins.iter().enumerate() {
            let marker = if index == app.plugin_selected {
                ">"
            } else {
                " "
            };
            let state = app.i18n.text(if plugin.enabled {
                "plugins-enabled"
            } else {
                "plugins-disabled"
            });
            let digest = app.i18n.text(if plugin.digest_ok {
                "plugins-digest-ok"
            } else {
                "plugins-digest-failed"
            });
            let mut details = format!("{marker} [{state}] {} {}", plugin.id, plugin.version);
            details.push_str(&format!("  {digest}"));
            if plugin.executable {
                details.push_str("  exec");
            }
            let color = if !plugin.digest_ok {
                token::DANGER
            } else if plugin.enabled {
                token::SUCCESS
            } else {
                token::SUBTLE
            };
            lines.push(Line::from(Span::styled(
                details,
                Style::default().fg(color),
            )));
        }
        if let Some(plugin) = app.plugins.get(app.plugin_selected) {
            lines.push(Line::from(""));
            lines.push(setting_line(app.i18n.text("plugins-name"), &plugin.name));
            lines.push(setting_line(
                app.i18n.text("plugins-declared"),
                &surface_summary(&plugin.declared),
            ));
            if let Some(grant) = &plugin.grant {
                lines.push(setting_line(
                    app.i18n.text("plugins-grant"),
                    &surface_summary(grant),
                ));
            }
            if let Some(edit) = &app.plugin_grant_edit {
                let surfaces = [
                    ("plugin-surface-tools", edit.tools),
                    ("plugin-surface-resources", edit.resources),
                    ("plugin-surface-instructions", edit.instructions),
                    ("plugin-surface-commands", edit.commands),
                    ("plugin-surface-skills", edit.skills),
                    ("plugin-surface-agents", edit.agents),
                    ("plugin-surface-hooks", edit.hooks),
                    ("plugin-surface-lsp", edit.lsp),
                    ("plugin-surface-prompts", edit.prompt_sections),
                ];
                for (chunk_index, chunk) in surfaces.chunks(5).enumerate() {
                    let mut spans = Vec::new();
                    for (index, (key, enabled)) in chunk.iter().enumerate() {
                        let focus = app.plugin_grant_focus == chunk_index * 5 + index;
                        let marker = if focus { ">" } else { " " };
                        let state = if *enabled { "x" } else { " " };
                        spans.push(Span::styled(
                            format!("{marker}[{state}]{} ", app.i18n.text(key)),
                            Style::default().fg(if focus { token::ACCENT } else { token::SUBTLE }),
                        ));
                    }
                    lines.push(Line::from(spans));
                }
                let sandbox_focus = app.plugin_grant_focus == 9;
                lines.push(Line::from(Span::styled(
                    format!(
                        "{}[{}]{}: {}",
                        if sandbox_focus { ">" } else { " " },
                        if edit.sandbox == "off" { "x" } else { " " },
                        app.i18n.text("plugin-surface-sandbox"),
                        edit.sandbox
                    ),
                    Style::default().fg(if sandbox_focus {
                        token::ACCENT
                    } else {
                        token::SUBTLE
                    }),
                )));
                lines.push(Line::from(Span::styled(
                    app.i18n.text("plugins-grant-hint"),
                    Style::default().fg(token::MUTED),
                )));
            }
            lines.push(setting_line(
                app.i18n.text("plugins-contributions"),
                &contribution_summary(plugin),
            ));
            if let Some(error) = &plugin.error {
                lines.push(Line::from(Span::styled(
                    error.clone(),
                    Style::default().fg(token::DANGER),
                )));
            }
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        app.i18n.text("plugins-mcp"),
        Style::default()
            .fg(token::ACCENT)
            .add_modifier(Modifier::BOLD),
    )));
    for pending in &app.diagnostics.pending_mcp {
        let digest = pending.digest.chars().take(12).collect::<String>();
        lines.push(Line::from(Span::styled(
            app.i18n.text_args(
                "plugins-mcp-pending",
                &[("name", &pending.name), ("digest", &digest)],
            ),
            Style::default().fg(token::WARNING),
        )));
    }
    let live_servers = if !app.mcp_servers.is_empty() || app.has_core() {
        &app.mcp_servers
    } else {
        &app.diagnostics.mcp_servers
    };
    if live_servers.is_empty() && app.diagnostics.pending_mcp.is_empty() {
        lines.push(Line::from(app.i18n.text("plugins-mcp-empty")));
    } else {
        for server in live_servers {
            let status = if server.connected {
                app.i18n.text_args(
                    "plugins-mcp-connected",
                    &[
                        ("tools", &server.tools.to_string()),
                        ("sandbox", &server.sandbox),
                    ],
                )
            } else if !server.enabled {
                app.i18n.text("plugins-disabled")
            } else {
                format!(
                    "{}: {}",
                    app.i18n.text("plugins-mcp-failed"),
                    server.error.as_deref().unwrap_or(server.state.as_str())
                )
            };
            lines.push(Line::from(format!("{}: {status}", server.name)));
        }
    }
    if let Some(notice) = &app.plugin_notice {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            notice.clone(),
            Style::default().fg(token::SUCCESS),
        )));
    }
    if let Some(error) = &app.plugin_error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            error.clone(),
            Style::default().fg(token::DANGER),
        )));
    }
    lines.push(Line::from(""));
    if let Some(input) = &app.plugin_input {
        lines.push(Line::from(format!(
            "{} {input}_",
            app.i18n.text("plugins-install")
        )));
        lines.push(Line::from(Span::styled(
            app.i18n.text("plugins-install-hint"),
            Style::default().fg(token::MUTED),
        )));
    } else {
        lines.push(Line::from(Span::styled(
            app.i18n.text("plugins-hint"),
            Style::default().fg(token::MUTED),
        )));
    }
    let modal = Paragraph::new(Text::from(lines))
        .block(Block::bordered().title(app.i18n.text("plugins-title")))
        .wrap(Wrap { trim: false });
    frame.render_widget(modal, popup);
}

fn surface_summary(surface: &PluginSurfaceView) -> String {
    let surfaces = [
        ("tools", surface.tools),
        ("resources", surface.resources),
        ("instructions", surface.instructions),
        ("commands", surface.commands),
        ("skills", surface.skills),
        ("agents", surface.agents),
        ("hooks", surface.hooks),
        ("lsp", surface.lsp),
        ("prompt", surface.prompt_sections),
    ];
    let active = surfaces
        .into_iter()
        .filter_map(|(name, active)| active.then_some(name))
        .collect::<Vec<_>>();
    let summary = if active.is_empty() {
        "none".to_string()
    } else {
        active.join(", ")
    };
    format!("{summary} · sandbox={}", surface.sandbox)
}

fn contribution_summary(plugin: &aox_api::PluginView) -> String {
    let contributions = [
        ("commands", plugin.contributions.commands),
        ("skills", plugin.contributions.skills),
        ("agents", plugin.contributions.agents),
        ("hooks", plugin.contributions.hooks),
        ("lsp", plugin.contributions.lsp),
        ("prompts", plugin.contributions.prompt_sections),
    ];
    let active = contributions
        .into_iter()
        .filter(|(_, count)| *count > 0)
        .map(|(name, count)| format!("{name}={count}"))
        .collect::<Vec<_>>();
    if active.is_empty() {
        "none".to_string()
    } else {
        active.join(" ")
    }
}

fn render_diagnostics(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let popup = centered_rect(74, 80, area);
    frame.render_widget(Clear, popup);
    let recovery = if app.recovery.recovered() {
        app.i18n.text("diagnostics-yes")
    } else {
        app.i18n.text("diagnostics-no")
    };
    let mut lines = vec![
        setting_line(
            app.i18n.text("diagnostics-version"),
            &format!("aox {}", env!("CARGO_PKG_VERSION")),
        ),
        setting_line(app.i18n.text("diagnostics-status"), &app.status_text()),
        setting_line(
            app.i18n.text("diagnostics-session"),
            &app.diagnostics.session_id.to_string(),
        ),
        setting_line(
            app.i18n.text("diagnostics-root"),
            &app.diagnostics.session_root,
        ),
        setting_line(
            app.i18n.text("settings-workspace"),
            &app.diagnostics.workspace,
        ),
        setting_line(
            app.i18n.text("settings-permission"),
            &app.diagnostics.permission_mode,
        ),
        setting_line(
            app.i18n.text("settings-sandbox"),
            &app.i18n.text_args(
                "diagnostics-sandbox-value",
                &[
                    ("mode", &app.diagnostics.sandbox_mode),
                    (
                        "state",
                        &app.i18n.text(if app.diagnostics.sandbox_available {
                            "diagnostics-available"
                        } else {
                            "diagnostics-unavailable"
                        }),
                    ),
                ],
            ),
        ),
        auto_decision_line(app),
        setting_line(
            app.i18n.text("diagnostics-provider"),
            &format!(
                "{} / {} · {}",
                app.diagnostics.provider,
                app.diagnostics.model,
                app.i18n.text(match app.metrics.provider_reachable {
                    Some(true) => "diagnostics-provider-ok",
                    Some(false) => "diagnostics-provider-failed",
                    None => "diagnostics-provider-untested",
                })
            ),
        ),
        setting_line(
            app.i18n.text("diagnostics-credentials"),
            &app.i18n.text_args(
                "diagnostics-credentials-value",
                &[
                    (
                        "state",
                        &app.i18n.text(if app.diagnostics.credential_present {
                            "diagnostics-present"
                        } else {
                            "diagnostics-missing"
                        }),
                    ),
                    (
                        "name",
                        app.diagnostics.api_key_env.as_deref().unwrap_or("—"),
                    ),
                ],
            ),
        ),
        setting_line(
            app.i18n.text("diagnostics-runtime"),
            &app.i18n.text_args(
                "diagnostics-runtime-values",
                &[
                    ("turns", &app.metrics.turns_completed.to_string()),
                    ("tools", &app.metrics.tool_calls.to_string()),
                    ("failed", &app.metrics.tool_failures.to_string()),
                    ("errors", &app.metrics.errors.to_string()),
                    ("llm", &app.metrics.llm_ms.to_string()),
                    ("tool", &app.metrics.tool_ms.to_string()),
                    ("turn", &app.metrics.turn_ms.to_string()),
                ],
            ),
        ),
        {
            let free = app.diagnostics.disk_free_bytes.map_or_else(
                || app.i18n.text("diagnostics-free-unknown"),
                |bytes| {
                    app.i18n.text_args(
                        "diagnostics-free",
                        &[("gib", &format!("{:.1}", bytes as f64 / 1_073_741_824.0))],
                    )
                },
            );
            let locale = if app.diagnostics.locale.is_empty() {
                app.i18n.locale().as_str().to_string()
            } else {
                app.diagnostics.locale.clone()
            };
            setting_line(
                app.i18n.text("diagnostics-disk"),
                &app.i18n.text_args(
                    "diagnostics-disk-values",
                    &[("free", &free), ("locale", &locale)],
                ),
            )
        },
        setting_line(
            app.i18n.text("diagnostics-usage"),
            &app.i18n.text_args(
                "diagnostics-usage-values",
                &[
                    ("input", &app.usage.context_tokens().to_string()),
                    ("output", &app.usage.output_tokens.to_string()),
                    (
                        "cache",
                        &(app.usage.cache_read_input_tokens
                            + app.usage.cache_creation_input_tokens)
                            .to_string(),
                    ),
                    ("used", &app.metrics.context_tokens.to_string()),
                    (
                        "window",
                        &app.metrics
                            .context_window
                            .map_or_else(|| "—".to_string(), |window| window.to_string()),
                    ),
                    ("percent", &format!("{:.1}", app.metrics.context_percent)),
                ],
            ),
        ),
        setting_line(
            app.i18n.text("diagnostics-cache-write-read"),
            &app.i18n.text_args(
                "diagnostics-cache-write-read-values",
                &[
                    ("write", &app.metrics.cache_creation_tokens.to_string()),
                    ("read", &app.metrics.cache_read_tokens.to_string()),
                ],
            ),
        ),
        setting_line(
            app.i18n.text("diagnostics-cost"),
            &if app.metrics.cost_known {
                format!("USD {:.4}", app.metrics.cost_usd)
            } else {
                app.i18n.text("diagnostics-value-unavailable")
            },
        ),
        setting_line(
            app.i18n.text("diagnostics-token-sizes"),
            &token_histogram_text(app),
        ),
        {
            let reason = app.metrics.last_cache_break.as_deref().unwrap_or("—");
            setting_line(
                app.i18n.text("diagnostics-cache-breaks"),
                &app.i18n.text_args(
                    "diagnostics-cache-breaks-values",
                    &[
                        ("count", &app.metrics.cache_breaks.to_string()),
                        ("reason", reason),
                    ],
                ),
            )
        },
        setting_line(
            app.i18n.text("diagnostics-queue"),
            &app.queued_inputs.to_string(),
        ),
        setting_line(
            app.i18n.text("diagnostics-trust"),
            &app.i18n.text(if app.diagnostics.workspace_trusted {
                "trust-trusted"
            } else {
                "trust-untrusted"
            }),
        ),
        setting_line(app.i18n.text("diagnostics-recovery"), &recovery),
    ];
    if !app.diagnostics.mcp.is_empty() {
        lines.push(setting_line(
            app.i18n.text("diagnostics-mcp"),
            &app.diagnostics.mcp,
        ));
    }
    if !app.diagnostics.plugins.is_empty() {
        lines.push(setting_line(
            app.i18n.text("diagnostics-plugins"),
            &app.diagnostics.plugins,
        ));
    }
    if app.diagnostics.policy_rules > 0
        || (!app.diagnostics.policy_source.is_empty() && app.diagnostics.policy_source != "none")
    {
        let policy_rules = app.diagnostics.policy_rules.to_string();
        lines.push(setting_line(
            app.i18n.text("diagnostics-policy"),
            &app.i18n.text_args(
                "diagnostics-policy-value",
                &[
                    ("source", &app.diagnostics.policy_source),
                    ("rules", &policy_rules),
                ],
            ),
        ));
    }
    if app.diagnostics.policy_bypass_locked || app.diagnostics.policy_auto_locked {
        let mut locks = Vec::new();
        if app.diagnostics.policy_bypass_locked {
            locks.push(app.i18n.text("diagnostics-policy-bypass-locked"));
        }
        if app.diagnostics.policy_auto_locked {
            locks.push(app.i18n.text("diagnostics-policy-auto-locked"));
        }
        lines.push(setting_line(
            app.i18n.text("diagnostics-policy-locks"),
            &app.i18n.text_args(
                "diagnostics-policy-lock-value",
                &[
                    ("locks", &locks.join(" · ")),
                    ("source", &app.diagnostics.policy_source),
                ],
            ),
        ));
    }
    if let Some(reason) = &app.last_turn_end {
        lines.push(setting_line(
            app.i18n.text("diagnostics-turn"),
            &app.turn_status_text(reason),
        ));
    }
    if let Some(trace) = &app.diagnostics.trace_path {
        lines.push(setting_line(app.i18n.text("diagnostics-trace"), trace));
    }
    if let Some(notice) = &app.diagnostics_notice {
        lines.push(setting_line(app.i18n.text("diagnostics-exported"), notice));
    }
    if let Some(error) = &app.error {
        lines.push(setting_line(
            app.i18n.text("diagnostics-error"),
            &format!("{} ({})", app.notice_text(error), error.code()),
        ));
        if let Some(detail) = error.detail() {
            lines.push(setting_line(app.i18n.text("diagnostics-detail"), detail));
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        app.i18n.text("diagnostics-hint"),
        Style::default().fg(token::MUTED),
    )));
    let modal = Paragraph::new(Text::from(lines))
        .block(Block::bordered().title(app.i18n.text("diagnostics-title")))
        .wrap(Wrap { trim: false });
    frame.render_widget(modal, popup);
}

fn notice_color(level: NoticeLevel) -> Color {
    match level {
        NoticeLevel::Info => token::ACCENT,
        NoticeLevel::Success => token::SUCCESS,
        NoticeLevel::Warning => token::WARNING,
        NoticeLevel::Error => token::DANGER,
    }
}

fn notice_level_label(app: &App, level: NoticeLevel) -> String {
    let key = match level {
        NoticeLevel::Info => "notice-level-info",
        NoticeLevel::Success => "notice-level-success",
        NoticeLevel::Warning => "notice-level-warning",
        NoticeLevel::Error => "notice-level-error",
    };
    app.i18n.text(key)
}

fn render_notifications(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    let popup = centered_rect(76, 70, area);
    frame.render_widget(Clear, popup);
    let items = app.notices.items().to_vec();
    let visible_rows = usize::from(popup.height.saturating_sub(4)).max(1);
    let selected = app.notice_selected.min(items.len().saturating_sub(1));
    let start = selected.saturating_sub(visible_rows.saturating_sub(1));
    let mut lines: Vec<Line<'static>> = Vec::new();
    if items.is_empty() {
        lines.push(Line::from(app.i18n.text("notifications-empty")));
    }
    for (index, item) in items.iter().enumerate().skip(start).take(visible_rows) {
        let marker = if index == selected { ">" } else { " " };
        let mut spans = vec![
            Span::styled(marker.to_string(), Style::default().fg(token::ACCENT)),
            Span::styled(
                format!("[{}] ", notice_level_label(app, item.level)),
                Style::default().fg(notice_color(item.level)),
            ),
            Span::styled(item.message.clone(), Style::default().fg(token::TEXT)),
        ];
        if let Some(code) = &item.code {
            spans.push(Span::styled(
                format!("  {code}"),
                Style::default().fg(token::MUTED),
            ));
        }
        lines.push(Line::from(spans));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        app.i18n.text("notifications-hint"),
        Style::default().fg(token::MUTED),
    )));
    let modal = Paragraph::new(Text::from(lines))
        .block(Block::bordered().title(app.i18n.text("notifications-title")))
        .wrap(Wrap { trim: false });
    frame.render_widget(modal, popup);
    for (row, index) in (start..items.len()).take(visible_rows).enumerate() {
        app.push_hit(
            Rect::new(
                popup.x + 2,
                popup.y + 1 + u16::try_from(row).unwrap_or(0),
                popup.width.saturating_sub(4),
                1,
            ),
            HitAction::PickNotice(index),
        );
    }
}

fn render_confirm(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    let Some(confirm) = app.confirm.clone() else {
        return;
    };
    let popup = centered_rect(60, 24, area);
    frame.render_widget(Clear, popup);
    let border = if confirm.destructive {
        token::DANGER
    } else {
        token::ACCENT
    };
    let title = app.i18n.text(&confirm.title_key);
    let width = usize::from(popup.width.saturating_sub(4)).max(8);
    let mut lines = wrap_composer_line(&confirm.message, width)
        .into_iter()
        .map(Line::from)
        .collect::<Vec<_>>();
    let yes = format!("[ {} ]", app.i18n.text("confirm-yes"));
    let no = format!("[ {} ]", app.i18n.text("confirm-no"));
    let yes_width = u16::try_from(UnicodeWidthStr::width(yes.as_str())).unwrap_or(0);
    let no_width = u16::try_from(UnicodeWidthStr::width(no.as_str())).unwrap_or(0);
    let mut button_row = popup.y + 1 + u16::try_from(lines.len()).unwrap_or(0) + 1;
    button_row = button_row.min(popup.bottom().saturating_sub(3));
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled(
            yes,
            Style::default()
                .fg(token::INVERSE)
                .bg(border)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled(no, Style::default().fg(token::INVERSE).bg(token::MUTED)),
    ]));
    lines.push(Line::from(Span::styled(
        app.i18n.text("confirm-hint"),
        Style::default().fg(token::MUTED),
    )));
    let modal = Paragraph::new(Text::from(lines)).block(
        Block::bordered()
            .title(title)
            .border_style(Style::default().fg(border)),
    );
    frame.render_widget(modal, popup);
    app.push_hit(
        Rect::new(popup.x + 1, button_row, yes_width, 1),
        HitAction::ConfirmAccept,
    );
    app.push_hit(
        Rect::new(popup.x + 1 + yes_width + 2, button_row, no_width, 1),
        HitAction::ConfirmCancel,
    );
}

fn render_toasts(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    if let Some(surface) = app.active_surface() {
        if surface.kind().blocks_input() {
            return;
        }
    }
    let visible = app.notices.visible(crate::app::now_ms());
    if visible.is_empty() || app.surface_open(Surface::Notifications) {
        return;
    }
    let take = visible.len().min(3);
    let count = u16::try_from(take).unwrap_or(3);
    let width = 56.min(area.width.saturating_sub(2));
    if width < 24 || area.height < 10 {
        return;
    }
    let height = count + 2;
    let rect = Rect::new(
        area.x + area.width.saturating_sub(width + 1),
        area.y + area.height.saturating_sub(height + 4),
        width,
        height,
    );
    frame.render_widget(Clear, rect);
    let lines = visible[visible.len() - take..]
        .iter()
        .map(|item| {
            Line::from(vec![
                Span::styled(
                    format!("{} ", notice_level_label(app, item.level)),
                    Style::default()
                        .fg(notice_color(item.level))
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(item.message.clone(), Style::default().fg(token::TEXT)),
            ])
        })
        .collect::<Vec<_>>();
    let toast = Paragraph::new(Text::from(lines)).block(
        Block::bordered()
            .title(app.i18n.text("notifications-title"))
            .border_style(Style::default().fg(token::MUTED)),
    );
    frame.render_widget(toast, rect);
    app.push_hit(rect, HitAction::OpenNotifications);
}
fn render_error_details(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let Some(error) = &app.error else {
        return;
    };
    let popup = centered_rect(72, 42, area);
    frame.render_widget(Clear, popup);
    let detail = error
        .detail()
        .map(str::to_string)
        .unwrap_or_else(|| app.i18n.text("error-details-none"));
    let lines = vec![
        Line::from(Span::styled(
            format!("{}: {}", app.i18n.text("error-details-code"), error.code()),
            Style::default()
                .fg(token::WARNING)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(format!(
            "{}: {}",
            app.i18n.text("error-details-message"),
            app.notice_text(error)
        )),
        Line::from(""),
        Line::from(Span::styled(
            app.i18n.text("error-details-detail"),
            Style::default().fg(token::MUTED),
        )),
        Line::from(detail),
        Line::from(""),
        Line::from(Span::styled(
            app.i18n.text("error-details-hint"),
            Style::default().fg(token::MUTED),
        )),
    ];
    let modal = Paragraph::new(Text::from(lines))
        .block(Block::bordered().title(app.i18n.text("error-details-title")))
        .wrap(Wrap { trim: false });
    frame.render_widget(modal, popup);
}

fn render_search(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let Some(search) = &app.search else {
        return;
    };
    let popup = bottom_rect(area, 4);
    frame.render_widget(Clear, popup);
    let position = app.i18n.text_args(
        "search-position",
        &[
            ("current", &(search.index.saturating_add(1)).to_string()),
            ("total", &search.matches.len().to_string()),
        ],
    );
    let lines = vec![
        Line::from(format!(
            "/{}_{}",
            search.query,
            if search.editing { "" } else { "  " }
        )),
        Line::from(position),
        Line::from(Span::styled(
            app.i18n.text("search-hint"),
            Style::default().fg(token::MUTED),
        )),
    ];
    frame.render_widget(
        Paragraph::new(Text::from(lines))
            .block(Block::bordered().title(app.i18n.text("search-title"))),
        popup,
    );
}

fn render_mention(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let Some(mention) = &app.mention else {
        return;
    };
    let height = (mention.candidates.len() as u16 + 3).min(12);
    let popup = bottom_rect(area, height);
    frame.render_widget(Clear, popup);
    let width = usize::from(popup.width.saturating_sub(4)).max(8);
    let mut lines = mention
        .candidates
        .iter()
        .enumerate()
        .map(|(index, path)| {
            let marker = if index == mention.selected { ">" } else { " " };
            Line::from(truncate_display(&format!("{marker} @{path}"), width))
        })
        .collect::<Vec<_>>();
    lines.push(Line::from(Span::styled(
        app.i18n.text("mention-hint"),
        Style::default().fg(token::MUTED),
    )));
    frame.render_widget(
        Paragraph::new(Text::from(lines))
            .block(Block::bordered().title(app.i18n.text("mention-title"))),
        popup,
    );
}

fn bottom_rect(area: Rect, height: u16) -> Rect {
    let height = height.min(area.height);
    Rect {
        x: area.x.saturating_add(2),
        y: area.bottom().saturating_sub(height.saturating_add(4)),
        width: area.width.saturating_sub(4),
        height,
    }
}

fn render_info_panel(frame: &mut Frame<'_>, area: Rect, app: &mut App) {
    let Some(panel) = &mut app.info_panel else {
        return;
    };
    let popup = centered_rect(76, 70, area);
    frame.render_widget(Clear, popup);
    let inner_width = usize::from(popup.width.saturating_sub(2)).max(1);
    let visible = usize::from(popup.height.saturating_sub(2));
    let wrapped = wrap_lines(
        panel
            .lines
            .iter()
            .map(|line| Line::from(line.clone()))
            .collect(),
        inner_width,
    );
    let max_scroll = wrapped.len().saturating_sub(visible);
    panel.scroll = panel.scroll.min(max_scroll);
    let lines = wrapped
        .into_iter()
        .skip(panel.scroll)
        .take(visible)
        .collect::<Vec<_>>();
    let modal =
        Paragraph::new(Text::from(lines)).block(Block::bordered().title(panel.title.clone()));
    frame.render_widget(modal, popup);
}

fn render_help(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let popup = centered_rect(72, 70, area);
    frame.render_widget(Clear, popup);
    let width = usize::from(popup.width.saturating_sub(4)).max(8);
    let filter = app
        .i18n
        .text_args("help-filter", &[("query", app.help_filter.as_str())]);
    let entries = app.filtered_help_entries();
    let selected = app.help_selected.min(entries.len().saturating_sub(1));
    let visible_rows = usize::from(popup.height.saturating_sub(10)).max(3);
    let start = selected.saturating_sub(visible_rows.saturating_sub(1));
    let mut lines = vec![Line::from(format!("{filter}_")), Line::from("")];
    if entries.is_empty() {
        lines.push(Line::from(app.i18n.text("help-empty")));
    }
    for (index, (label, detail, _)) in entries.iter().enumerate().skip(start).take(visible_rows) {
        let marker = if index == selected { ">" } else { " " };
        let mut text = format!("{marker} {label}");
        if let Some(detail) = detail {
            if !detail.is_empty() {
                text.push_str("  ");
                text.push_str(detail);
            }
        }
        let style = if index == selected {
            Style::default()
                .fg(token::INVERSE)
                .bg(token::ACCENT)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(token::TEXT)
        };
        lines.push(Line::from(Span::styled(
            truncate_display(&text, width),
            style,
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(app.i18n.text("help-submit")));
    lines.push(Line::from(app.i18n.text("help-close")));
    lines.push(Line::from(app.i18n.text("help-quit")));
    let conflicts = app.keybindings.conflicts();
    if !conflicts.is_empty() {
        lines.push(Line::from(Span::styled(
            app.i18n.text("help-conflicts"),
            Style::default().fg(token::WARNING),
        )));
        for conflict in conflicts.iter().take(4) {
            lines.push(Line::from(Span::styled(
                truncate_display(conflict, width),
                Style::default().fg(token::MUTED),
            )));
        }
    }
    let help = Paragraph::new(Text::from(lines))
        .block(Block::bordered().title(app.i18n.text("help-title")))
        .wrap(Wrap { trim: true });
    frame.render_widget(help, popup);
}

pub(crate) fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let vertical = Layout::vertical([
        Constraint::Percentage((100 - percent_y) / 2),
        Constraint::Percentage(percent_y),
        Constraint::Percentage((100 - percent_y) / 2),
    ])
    .split(area);
    Layout::horizontal([
        Constraint::Percentage((100 - percent_x) / 2),
        Constraint::Percentage(percent_x),
        Constraint::Percentage((100 - percent_x) / 2),
    ])
    .split(vertical[1])[1]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composer_cursor_tracks_wrapped_and_trailing_lines() {
        let layout = ComposerLayout::new("", 0, 10);
        assert_eq!(layout.rows, ["> "]);
        assert_eq!((layout.cursor_row, layout.cursor_column), (0, 0));

        let layout = ComposerLayout::new("abc\n", 4, 10);
        assert_eq!(layout.rows.len(), 2);
        assert_eq!((layout.cursor_row, layout.cursor_column), (1, 0));

        let filled = "a".repeat(10);
        let layout = ComposerLayout::new(&filled, 10, 10);
        assert_eq!(layout.rows, [format!("> {filled}"), "  ".to_string()]);
        assert_eq!((layout.cursor_row, layout.cursor_column), (1, 0));

        let wrapped = format!("{}{}", "a".repeat(10), "bbbb");
        let layout = ComposerLayout::new(&wrapped, wrapped.len(), 10);
        assert_eq!(
            layout.rows,
            [format!("> {}", "a".repeat(10)), "  bbbb".to_string()]
        );
        assert_eq!((layout.cursor_row, layout.cursor_column), (1, 4));

        let layout = ComposerLayout::new("123456\nab", 9, 4);
        assert_eq!(layout.rows, ["> 1234", "  56", "  ab"]);
        assert_eq!((layout.cursor_row, layout.cursor_column), (2, 2));

        let layout = ComposerLayout::new("你a", 3, 1);
        assert_eq!(layout.rows, ["> 你", "  a"]);
        assert_eq!((layout.cursor_row, layout.cursor_column), (1, 0));
    }

    #[test]
    fn composer_scroll_keeps_the_cursor_in_view() {
        let input = (0..20)
            .map(|index| format!("l{index}"))
            .collect::<Vec<_>>()
            .join("\n");
        let layout = ComposerLayout::new(&input, input.len(), 10);
        assert_eq!(layout.height(), 8);
        assert_eq!(layout.cursor_row, 19);
        assert_eq!(layout.scroll_for(COMPOSER_MAX_ROWS), 12);
        assert_eq!(layout.rows[12], "  l12");
    }

    #[test]
    fn presentation_cards_render_only_after_the_turn_ends() {
        let mut app = App::new(aox_i18n::I18n::new(aox_i18n::Locale::EnUs).unwrap());
        app.deliverables.push(aox_api::DeliverableView {
            turn: aox_api::TurnId::new(2),
            call_id: ToolCallId::new("call-present").unwrap(),
            files: vec![aox_api::PresentedFile {
                path: "E:/work/report.md".to_string(),
                description: Some("final".to_string()),
            }],
        });
        app.workspace_changes
            .push(aox_api::WorkspaceChangesSummary {
                turn: aox_api::TurnId::new(2),
                cwd: "E:/work".to_string(),
                files: vec![aox_api::WorkspaceChangedFile {
                    path: "src/main.rs".to_string(),
                    display: "src/main.rs".to_string(),
                    added: 2,
                    deleted: 1,
                    binary: false,
                    oversized: false,
                }],
                total: 1,
                added: 2,
                deleted: 1,
            });

        app.status = AgentStatus::Running;
        let running = text_of(build_committed_lines(&app));
        assert!(!running.contains("Delivered files"));

        app.status = AgentStatus::Idle;
        let idle = text_of(build_committed_lines(&app));
        assert!(idle.contains("Delivered files (turn 2)"));
        assert!(idle.contains("E:/work/report.md — final"));
        assert!(idle.contains("Changed files (turn 2)"));
        assert!(idle.contains("src/main.rs  +2 -1"));
    }

    fn text_of(lines: Vec<Line<'static>>) -> String {
        lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}
