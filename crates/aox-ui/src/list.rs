//! Selection state for a list. Item data stays in the owning surface or
//! snapshot; the model only tracks length and the selected index.

use std::fmt;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub struct ListId(String);

impl ListId {
    #[must_use]
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for ListId {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl fmt::Display for ListId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ListModel {
    len: usize,
    selected: usize,
}

impl ListModel {
    #[must_use]
    pub fn new(len: usize) -> Self {
        Self { len, selected: 0 }
    }

    pub fn set_len(&mut self, len: usize) {
        self.len = len;
        self.selected = self.selected.min(len.saturating_sub(1));
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.len
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[must_use]
    pub fn selected(&self) -> usize {
        self.selected
    }

    /// Clamps the index to the current length. Returns whether it changed.
    pub fn select(&mut self, index: usize) -> bool {
        let next = index.min(self.len.saturating_sub(1));
        if next == self.selected {
            return false;
        }
        self.selected = next;
        true
    }

    pub fn clear_selection(&mut self) {
        self.selected = 0;
    }

    pub fn move_by(&mut self, delta: isize) {
        if self.len == 0 {
            self.selected = 0;
            return;
        }
        let next = self.selected as isize + delta;
        self.selected = next.clamp(0, self.len as isize - 1) as usize;
    }

    pub fn move_by_wrapping(&mut self, delta: isize) {
        if self.len == 0 {
            self.selected = 0;
            return;
        }
        let len = self.len as isize;
        self.selected = (self.selected as isize + delta).rem_euclid(len) as usize;
    }

    pub fn page(&mut self, delta: isize, page: usize) {
        let delta = delta.saturating_mul(page as isize);
        self.move_by(delta);
    }

    pub fn home(&mut self) {
        self.selected = 0;
    }

    pub fn end(&mut self) {
        self.selected = self.len.saturating_sub(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_clamps_to_the_current_length() {
        let mut list = ListModel::new(3);
        assert!(list.select(2));
        assert!(!list.select(2));
        list.set_len(1);
        assert_eq!(list.selected(), 0);
        list.move_by(5);
        assert_eq!(list.selected(), 0);
        list.set_len(10);
        list.end();
        assert_eq!(list.selected(), 9);
        list.home();
        assert_eq!(list.selected(), 0);
    }

    #[test]
    fn wrapping_moves_through_both_ends() {
        let mut list = ListModel::new(3);
        list.move_by_wrapping(-1);
        assert_eq!(list.selected(), 2);
        list.move_by_wrapping(1);
        assert_eq!(list.selected(), 0);
        list.page(1, 2);
        assert_eq!(list.selected(), 2);
    }

    #[test]
    fn empty_lists_never_select_an_item() {
        let mut list = ListModel::default();
        list.move_by(1);
        list.end();
        assert_eq!(list.selected(), 0);
        assert!(list.is_empty());
    }
}
