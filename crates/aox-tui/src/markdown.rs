//! Small, bounded markdown renderer for the transcript.
//!
//! The renderer covers the constructs that appear in assistant replies without
//! pulling a full CommonMark engine into the TUI. Unsupported syntax stays
//! literal; no construct can consume more than the input's line count.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::theme::token;

pub fn lines(text: &str, base: Style) -> Vec<Line<'static>> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut in_code = false;
    for raw in text.split('\n') {
        let expanded = raw.replace('\t', "    ");
        let line = expanded.strip_suffix('\r').unwrap_or(&expanded);
        let trimmed = line.trim_start();
        if let Some(info) = trimmed.strip_prefix("```") {
            if in_code {
                out.push(Line::from(Span::styled(
                    "  └",
                    Style::default().fg(token::MUTED),
                )));
            } else {
                let label = info.trim();
                let text = if label.is_empty() {
                    "  ┌".to_string()
                } else {
                    format!("  ┌ {label}")
                };
                out.push(Line::from(Span::styled(
                    text,
                    Style::default().fg(token::MUTED),
                )));
            }
            in_code = !in_code;
            continue;
        }
        if in_code {
            out.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(line.to_string(), Style::default().fg(token::ACCENT)),
            ]));
            continue;
        }
        if trimmed.is_empty() {
            out.push(Line::from(""));
            continue;
        }
        if let Some(heading) = heading(trimmed) {
            out.push(Line::from(Span::styled(
                heading.to_string(),
                base.fg(token::ACCENT).add_modifier(Modifier::BOLD),
            )));
            continue;
        }
        if let Some(quote) = trimmed.strip_prefix("> ") {
            let mut spans = vec![Span::styled("│ ", Style::default().fg(token::MUTED))];
            spans.extend(inline(quote, base.fg(token::MUTED)));
            out.push(Line::from(spans));
            continue;
        }
        if is_rule(trimmed) {
            out.push(Line::from(Span::styled(
                "────────",
                Style::default().fg(token::MUTED),
            )));
            continue;
        }
        out.push(Line::from(inline(line, base)));
    }
    out
}

fn heading(line: &str) -> Option<&str> {
    let level = line
        .chars()
        .take_while(|character| *character == '#')
        .count();
    if level == 0 || level > 6 {
        return None;
    }
    let rest = line[level..].strip_prefix(' ')?;
    (!rest.trim().is_empty()).then_some(rest)
}

fn is_rule(line: &str) -> bool {
    let trimmed = line.trim_end();
    trimmed.len() >= 3
        && trimmed
            .chars()
            .all(|character| matches!(character, '-' | '*' | '_'))
}

fn inline(text: &str, base: Style) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut plain = String::new();
    let mut rest = text;
    while !rest.is_empty() {
        let marker = if rest.starts_with("**") {
            Some(("**", base.add_modifier(Modifier::BOLD)))
        } else if rest.starts_with('`') {
            Some(("`", Style::default().fg(token::ACCENT)))
        } else if rest.starts_with('*') {
            Some(("*", base.add_modifier(Modifier::ITALIC)))
        } else {
            None
        };
        if let Some((marker, style)) = marker {
            let after = &rest[marker.len()..];
            if let Some(end) = after.find(marker) {
                if !plain.is_empty() {
                    spans.push(Span::styled(std::mem::take(&mut plain), base));
                }
                spans.push(Span::styled(after[..end].to_string(), style));
                rest = &after[end + marker.len()..];
                continue;
            }
        }
        let Some(character) = rest.chars().next() else {
            break;
        };
        plain.push(character);
        rest = &rest[character.len_utf8()..];
    }
    if !plain.is_empty() {
        spans.push(Span::styled(plain, base));
    }
    if spans.is_empty() {
        spans.push(Span::styled(String::new(), base));
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(line: &Line<'_>) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    #[test]
    fn headings_lists_and_inline_marks_keep_their_text() {
        let rendered = lines(
            "# Title\n\n- item with **bold** and `code`\n1. numbered",
            Style::default(),
        );
        assert_eq!(text(&rendered[0]), "Title");
        assert!(rendered[0].spans[0]
            .style
            .add_modifier
            .contains(Modifier::BOLD));
        assert_eq!(text(&rendered[2]), "- item with bold and code");
        assert_eq!(text(&rendered[3]), "1. numbered");
    }

    #[test]
    fn fenced_code_is_literal_and_unbalanced_markers_stay_literal() {
        let rendered = lines("```rust\nlet x = *y;\n```\n**open", Style::default());
        assert_eq!(text(&rendered[0]), "  ┌ rust");
        assert_eq!(text(&rendered[1]), "  let x = *y;");
        assert_eq!(text(&rendered[2]), "  └");
        assert_eq!(text(&rendered[3]), "**open");
    }

    #[test]
    fn empty_input_is_empty_and_rules_render() {
        assert!(lines("", Style::default()).is_empty());
        assert_eq!(text(&lines("---", Style::default())[0]), "────────");
    }
}
