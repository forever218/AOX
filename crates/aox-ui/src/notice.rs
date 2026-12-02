//! Notification center shared by renderers. Entries are derived from notices
//! and events; the center is transient UI state, never a second message store.

use serde::{Deserialize, Serialize};

use crate::action::ActionRef;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeLevel {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NoticeItem {
    pub id: u64,
    pub level: NoticeLevel,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<ActionRef>,
    pub created_ms: u64,
    /// Zero keeps the entry until it is dismissed.
    pub ttl_ms: u64,
}

impl NoticeItem {
    pub const DEFAULT_TTL_MS: u64 = 8_000;

    #[must_use]
    pub fn new(id: u64, level: NoticeLevel, message: impl Into<String>, created_ms: u64) -> Self {
        Self {
            id,
            level,
            message: message.into(),
            code: None,
            action: None,
            created_ms,
            ttl_ms: Self::DEFAULT_TTL_MS,
        }
    }

    #[must_use]
    pub fn sticky(mut self) -> Self {
        self.ttl_ms = 0;
        self
    }

    #[must_use]
    pub fn with_code(mut self, code: impl Into<String>) -> Self {
        self.code = Some(code.into());
        self
    }

    #[must_use]
    pub fn with_action(mut self, action: ActionRef) -> Self {
        self.action = Some(action);
        self
    }

    #[must_use]
    pub fn expired(&self, now_ms: u64) -> bool {
        self.ttl_ms > 0 && now_ms.saturating_sub(self.created_ms) >= self.ttl_ms
    }
}

#[derive(Debug, Default)]
pub struct NoticeCenter {
    items: Vec<NoticeItem>,
    next_id: u64,
    unread: usize,
}

impl NoticeCenter {
    pub const CAPACITY: usize = 100;

    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds an entry and returns its id. Repeating the latest entry refreshes
    /// it instead of stacking duplicates.
    pub fn push(&mut self, level: NoticeLevel, message: impl Into<String>, now_ms: u64) -> u64 {
        let message = message.into();
        if let Some(last) = self.items.last_mut() {
            if last.level == level && last.message == message && !last.expired(now_ms) {
                last.created_ms = now_ms;
                return last.id;
            }
        }
        self.next_id = self.next_id.wrapping_add(1);
        let id = self.next_id;
        self.items.push(NoticeItem::new(id, level, message, now_ms));
        self.trim();
        self.unread = self.unread.saturating_add(1);
        id
    }

    /// Adds an entry with a stable error code attached.
    pub fn push_coded(
        &mut self,
        level: NoticeLevel,
        message: impl Into<String>,
        code: Option<&str>,
        now_ms: u64,
    ) -> u64 {
        let id = self.push(level, message, now_ms);
        if let Some(item) = self.items.iter_mut().find(|item| item.id == id) {
            item.code = code.map(str::to_string);
        }
        id
    }

    pub fn push_item(&mut self, mut item: NoticeItem, now_ms: u64) -> u64 {
        self.next_id = self.next_id.wrapping_add(1);
        item.id = self.next_id;
        item.created_ms = now_ms;
        self.items.push(item);
        self.trim();
        self.unread = self.unread.saturating_add(1);
        self.next_id
    }

    #[must_use]
    pub fn items(&self) -> &[NoticeItem] {
        &self.items
    }

    #[must_use]
    pub fn visible(&self, now_ms: u64) -> Vec<&NoticeItem> {
        self.items
            .iter()
            .filter(|item| !item.expired(now_ms))
            .collect()
    }

    #[must_use]
    pub fn unread(&self) -> usize {
        self.unread
    }

    pub fn mark_read(&mut self) {
        self.unread = 0;
    }

    pub fn dismiss(&mut self, id: u64) {
        self.items.retain(|item| item.id != id);
    }

    pub fn dismiss_all(&mut self) {
        self.items.clear();
        self.unread = 0;
    }

    pub fn prune(&mut self, now_ms: u64) {
        let before = self.items.len();
        self.items.retain(|item| !item.expired(now_ms));
        if self.items.len() != before {
            self.unread = self.unread.min(self.items.len());
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    fn trim(&mut self) {
        if self.items.len() > Self::CAPACITY {
            let excess = self.items.len() - Self::CAPACITY;
            self.items.drain(..excess);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeats_refresh_the_latest_entry() {
        let mut center = NoticeCenter::new();
        let first = center.push(NoticeLevel::Error, "boom", 1_000);
        let second = center.push(NoticeLevel::Error, "boom", 2_000);
        assert_eq!(first, second);
        assert_eq!(center.items().len(), 1);
        assert_eq!(center.items()[0].created_ms, 2_000);
        center.push(NoticeLevel::Info, "other", 2_100);
        assert_eq!(center.items().len(), 2);
        assert_eq!(center.unread(), 2);
    }

    #[test]
    fn expiry_hides_entries_and_sticky_ones_survive() {
        let mut center = NoticeCenter::new();
        center.push(NoticeLevel::Info, "short", 0);
        center.push_item(
            NoticeItem::new(0, NoticeLevel::Error, "sticky", 0).sticky(),
            0,
        );
        assert_eq!(center.visible(1_000).len(), 2);
        assert_eq!(center.visible(NoticeItem::DEFAULT_TTL_MS).len(), 1);
        center.prune(NoticeItem::DEFAULT_TTL_MS);
        assert_eq!(center.items().len(), 1);
        assert_eq!(center.items()[0].message, "sticky");
    }

    #[test]
    fn the_center_is_bounded() {
        let mut center = NoticeCenter::new();
        for index in 0..NoticeCenter::CAPACITY + 5 {
            center.push(NoticeLevel::Info, format!("notice {index}"), 0);
        }
        assert_eq!(center.items().len(), NoticeCenter::CAPACITY);
        assert_eq!(center.items()[0].message, "notice 5");
        center.dismiss_all();
        assert!(center.is_empty());
        assert_eq!(center.unread(), 0);
    }
}
