//! Explicit overlay order. The renderer draws entries in stack order from
//! back to front; only the top entry receives dismissal and input priority.

use std::fmt;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub struct OverlayId(String);

impl OverlayId {
    #[must_use]
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for OverlayId {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for OverlayId {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl fmt::Display for OverlayId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayKind {
    /// Blocks input to every surface below it.
    Modal,
    /// A transient popup that also takes input priority.
    Popup,
    /// A side panel; the composer may remain interactive.
    Panel,
}

impl OverlayKind {
    #[must_use]
    pub fn blocks_input(self) -> bool {
        matches!(self, Self::Modal | Self::Popup)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct OverlayEntry {
    pub id: OverlayId,
    pub kind: OverlayKind,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct OverlayStack {
    entries: Vec<OverlayEntry>,
}

impl OverlayStack {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Opens an overlay or moves an already open one to the top.
    pub fn open(&mut self, id: impl Into<OverlayId>, kind: OverlayKind) -> &OverlayId {
        let id = id.into();
        self.entries.retain(|entry| entry.id != id);
        self.entries.push(OverlayEntry {
            id: id.clone(),
            kind,
        });
        &self.entries.last().expect("just pushed").id
    }

    pub fn close(&mut self, id: &OverlayId) -> bool {
        let before = self.entries.len();
        self.entries.retain(|entry| &entry.id != id);
        self.entries.len() != before
    }

    pub fn close_top(&mut self) -> Option<OverlayEntry> {
        self.entries.pop()
    }

    #[must_use]
    pub fn top(&self) -> Option<&OverlayEntry> {
        self.entries.last()
    }

    #[must_use]
    pub fn top_id(&self) -> Option<&str> {
        self.top().map(|entry| entry.id.as_str())
    }

    /// The top entry that takes input; non-blocking panels are skipped.
    #[must_use]
    pub fn top_blocking(&self) -> Option<&OverlayEntry> {
        self.entries
            .iter()
            .rev()
            .find(|entry| entry.kind.blocks_input())
    }

    #[must_use]
    pub fn entry(&self, id: &OverlayId) -> Option<&OverlayEntry> {
        self.entries.iter().find(|entry| &entry.id == id)
    }

    #[must_use]
    pub fn contains_id(&self, id: &str) -> bool {
        self.entries.iter().any(|entry| entry.id.as_str() == id)
    }

    #[must_use]
    pub fn top_blocks_input(&self) -> bool {
        self.top().is_some_and(|entry| entry.kind.blocks_input())
    }

    #[must_use]
    pub fn contains(&self, id: &OverlayId) -> bool {
        self.entries.iter().any(|entry| &entry.id == id)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn iter(&self) -> impl Iterator<Item = &OverlayEntry> {
        self.entries.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reopening_moves_an_overlay_to_the_top() {
        let mut stack = OverlayStack::new();
        stack.open("help", OverlayKind::Modal);
        stack.open("palette", OverlayKind::Popup);
        assert_eq!(stack.top().unwrap().id.as_str(), "palette");
        stack.open("help", OverlayKind::Modal);
        assert_eq!(stack.top().unwrap().id.as_str(), "help");
        assert_eq!(stack.len(), 2);
    }

    #[test]
    fn input_blocking_follows_the_top_entry() {
        let mut stack = OverlayStack::new();
        assert!(!stack.top_blocks_input());
        stack.open("panel", OverlayKind::Panel);
        assert!(!stack.top_blocks_input());
        stack.open("dialog", OverlayKind::Modal);
        assert!(stack.top_blocks_input());
        stack.close(&OverlayId::new("dialog"));
        assert!(!stack.top_blocks_input());
    }

    #[test]
    fn closing_the_top_restores_the_previous_overlay() {
        let mut stack = OverlayStack::new();
        stack.open("help", OverlayKind::Modal);
        stack.open("palette", OverlayKind::Popup);
        assert_eq!(stack.close_top().unwrap().id.as_str(), "palette");
        assert_eq!(stack.top().unwrap().id.as_str(), "help");
        assert!(!stack.close(&OverlayId::new("palette")));
    }
}
