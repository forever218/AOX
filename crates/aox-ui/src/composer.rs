//! Composer text, submit priority, and input history. Cursor movement, IME,
//! and text editing stay renderer-local; the renderer writes the resulting
//! string back through `set_text`.

use serde::{Deserialize, Serialize};

pub const MAX_HISTORY: usize = 200;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubmitPriority {
    #[default]
    Next,
    Now,
    Later,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ComposerState {
    text: String,
    priority: SubmitPriority,
    history: Vec<String>,
    history_index: Option<usize>,
    history_draft: String,
}

impl ComposerState {
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn set_text(&mut self, text: impl Into<String>) {
        self.text = text.into();
        self.history_index = None;
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
    }

    #[must_use]
    pub fn priority(&self) -> SubmitPriority {
        self.priority
    }

    pub fn set_priority(&mut self, priority: SubmitPriority) {
        self.priority = priority;
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.text.len()
    }

    /// Takes non-empty text for submission and records it in history.
    pub fn take_text(&mut self) -> Option<String> {
        let text = self.text.trim().to_string();
        if text.is_empty() {
            return None;
        }
        self.record(&text);
        self.text.clear();
        self.history_index = None;
        self.history_draft.clear();
        Some(text)
    }

    /// Records a submitted text without consuming the current draft.
    pub fn record(&mut self, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        if self.history.last().is_some_and(|last| last == text) {
            return;
        }
        self.history.push(text.to_string());
        if self.history.len() > MAX_HISTORY {
            let excess = self.history.len() - MAX_HISTORY;
            self.history.drain(..excess);
        }
    }

    #[must_use]
    pub fn history(&self) -> &[String] {
        &self.history
    }

    pub fn clear_history_navigation(&mut self) {
        self.history_index = None;
        self.history_draft.clear();
    }

    /// Moves to an older history entry. The first call stashes the current
    /// draft so `history_next` can restore it.
    pub fn history_prev(&mut self) -> Option<String> {
        if self.history.is_empty() {
            return None;
        }
        let next = match self.history_index {
            None => {
                self.history_draft = self.text.clone();
                self.history.len() - 1
            }
            Some(0) => 0,
            Some(index) => index - 1,
        };
        self.history_index = Some(next);
        Some(self.history[next].clone())
    }

    pub fn history_next(&mut self) -> Option<String> {
        let index = self.history_index?;
        if index + 1 < self.history.len() {
            self.history_index = Some(index + 1);
            return Some(self.history[index + 1].clone());
        }
        self.history_index = None;
        Some(std::mem::take(&mut self.history_draft))
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.history_index = None;
        self.history_draft.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn submission_trims_and_records_history_without_duplicates() {
        let mut composer = ComposerState::default();
        composer.set_text("  hello  ");
        assert_eq!(composer.take_text().as_deref(), Some("hello"));
        assert!(composer.text().is_empty());
        composer.set_text("hello");
        assert_eq!(composer.take_text().as_deref(), Some("hello"));
        assert_eq!(composer.history(), ["hello"]);
        composer.set_text("   ");
        assert!(composer.take_text().is_none());
    }

    #[test]
    fn history_navigation_restores_the_draft() {
        let mut composer = ComposerState::default();
        composer.record("one");
        composer.record("two");
        composer.set_text("draft");
        assert_eq!(composer.history_prev().as_deref(), Some("two"));
        assert_eq!(composer.history_prev().as_deref(), Some("one"));
        assert_eq!(composer.history_prev().as_deref(), Some("one"));
        assert_eq!(composer.history_next().as_deref(), Some("two"));
        assert_eq!(composer.history_next().as_deref(), Some("draft"));
        assert_eq!(composer.history_next(), None);
    }

    #[test]
    fn history_is_bounded() {
        let mut composer = ComposerState::default();
        for index in 0..MAX_HISTORY + 5 {
            composer.record(&format!("entry {index}"));
        }
        assert_eq!(composer.history().len(), MAX_HISTORY);
        assert_eq!(composer.history().last().unwrap(), "entry 204");
    }
}
