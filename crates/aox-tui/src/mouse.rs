//! Transcript mouse selection and OSC 52 clipboard copy.

use base64::Engine;
use ratatui::text::Line;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Selection {
    anchor: Option<(u16, u16)>,
    cursor: (u16, u16),
}

impl Selection {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.anchor.is_none()
    }

    pub fn start(&mut self, column: u16, row: u16) {
        self.anchor = Some((column, row));
        self.cursor = (column, row);
    }

    pub fn drag(&mut self, column: u16, row: u16) {
        if self.anchor.is_some() {
            self.cursor = (column, row);
        }
    }

    pub fn clear(&mut self) {
        self.anchor = None;
    }

    /// Copies the selected rows and clears the selection. `first_line` is the
    /// transcript line index shown at `top_row`.
    pub fn take_text(&mut self, lines: &[Line<'_>], top_row: u16) -> Option<String> {
        let anchor = self.anchor.take()?;
        let (start, end) = if (anchor.1, anchor.0) <= (self.cursor.1, self.cursor.0) {
            (anchor, self.cursor)
        } else {
            (self.cursor, anchor)
        };
        let first = usize::from(start.1.saturating_sub(top_row));
        let last = usize::from(end.1.saturating_sub(top_row));
        if last >= lines.len() {
            return None;
        }
        let mut selected = Vec::new();
        if first > last {
            return None;
        }
        for (offset, line) in lines[first..=last].iter().enumerate() {
            let index = first + offset;
            let text = span_text(line);
            let from = if index == first {
                usize::from(start.0).min(text.chars().count())
            } else {
                0
            };
            let to = if index == last {
                usize::from(end.0.saturating_add(1)).min(text.chars().count())
            } else {
                text.chars().count()
            };
            let slice = text
                .chars()
                .skip(from)
                .take(to.saturating_sub(from))
                .collect::<String>();
            selected.push(slice);
        }
        let text = selected.join("\n").trim().to_string();
        (!text.is_empty()).then_some(text)
    }

    /// Whether a rendered row is inside the current selection.
    #[must_use]
    pub fn contains(&self, row: u16) -> bool {
        let Some(anchor) = self.anchor else {
            return false;
        };
        let (top, bottom) = if anchor.1 <= self.cursor.1 {
            (anchor.1, self.cursor.1)
        } else {
            (self.cursor.1, anchor.1)
        };
        row >= top && row <= bottom
    }
}

fn span_text(line: &Line<'_>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

/// OSC 52 clipboard sequence. Most terminals accept this without a clipboard
/// dependency; unsupported terminals ignore it.
#[must_use]
pub fn osc52(text: &str) -> String {
    format!(
        "\x1b]52;c;{}\x07",
        base64::engine::general_purpose::STANDARD.encode(text)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines() -> Vec<Line<'static>> {
        vec![
            Line::from("first line"),
            Line::from("second line"),
            Line::from("third line"),
        ]
    }

    #[test]
    fn selection_extracts_rows_and_columns() {
        let mut selection = Selection::default();
        selection.start(3, 1);
        selection.drag(6, 2);
        let text = selection.take_text(&lines(), 0).unwrap();
        assert_eq!(text, "ond line\nthird l");
        assert!(selection.is_empty());
        assert!(selection.take_text(&lines(), 0).is_none());
    }

    #[test]
    fn selection_is_normalized_when_dragged_upwards() {
        let mut selection = Selection::default();
        selection.start(0, 2);
        selection.drag(5, 1);
        assert_eq!(selection.take_text(&lines(), 0).unwrap(), "d line\nt");
    }

    #[test]
    fn osc52_encodes_utf8() {
        let encoded = osc52("héllo");
        assert!(encoded.starts_with("\x1b]52;c;"));
        let payload = encoded
            .trim_start_matches("\x1b]52;c;")
            .trim_end_matches('\x07');
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(payload)
            .unwrap();
        assert_eq!(String::from_utf8(decoded).unwrap(), "héllo");
    }
}
