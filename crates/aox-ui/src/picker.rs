//! Picker query and selection. Filtering and ordering stay with the owning
//! surface; the picker maps the selected visible position back to a source row
//! so callers never duplicate selection clamping.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::list::ListModel;

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub struct PickerId(String);

impl PickerId {
    #[must_use]
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for PickerId {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl fmt::Display for PickerId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct PickerModel {
    query: String,
    total: usize,
    visible: Vec<usize>,
    list: ListModel,
}

impl PickerModel {
    #[must_use]
    pub fn new(total: usize) -> Self {
        let visible = (0..total).collect::<Vec<usize>>();
        Self {
            query: String::new(),
            total,
            list: ListModel::new(visible.len()),
            visible,
        }
    }

    /// Replaces the source size and visible rows after a filter or catalog
    /// change. The selection stays on the same visible position, clamped.
    pub fn reset(&mut self, total: usize, visible: Vec<usize>) {
        self.total = total;
        self.visible = visible.into_iter().filter(|index| *index < total).collect();
        self.list.set_len(self.visible.len());
    }

    pub fn set_query(&mut self, query: impl Into<String>) {
        self.query = query.into();
    }

    pub fn clear_query(&mut self) {
        self.query.clear();
    }

    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    #[must_use]
    pub fn total(&self) -> usize {
        self.total
    }

    #[must_use]
    pub fn visible(&self) -> &[usize] {
        &self.visible
    }

    #[must_use]
    pub fn selected(&self) -> usize {
        self.list.selected()
    }

    #[must_use]
    pub fn selected_source(&self) -> Option<usize> {
        self.visible.get(self.list.selected()).copied()
    }

    pub fn select_visible(&mut self, index: usize) {
        self.list.select(index);
    }

    pub fn move_by(&mut self, delta: isize) {
        self.list.move_by(delta);
    }

    pub fn move_by_wrapping(&mut self, delta: isize) {
        self.list.move_by_wrapping(delta);
    }

    pub fn page(&mut self, delta: isize, page: usize) {
        self.list.page(delta, page);
    }

    pub fn home(&mut self) {
        self.list.home();
    }

    pub fn end(&mut self) {
        self.list.end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_maps_back_to_the_source_row() {
        let mut picker = PickerModel::new(5);
        picker.reset(5, vec![2, 3]);
        picker.move_by(1);
        assert_eq!(picker.selected(), 1);
        assert_eq!(picker.selected_source(), Some(3));
        picker.reset(5, vec![4]);
        assert_eq!(picker.selected(), 0);
        assert_eq!(picker.selected_source(), Some(4));
    }

    #[test]
    fn filtered_rows_outside_the_source_are_dropped() {
        let mut picker = PickerModel::new(3);
        picker.reset(3, vec![0, 9, 2]);
        assert_eq!(picker.visible(), &[0, 2]);
        picker.set_query("so");
        assert_eq!(picker.query(), "so");
        picker.clear_query();
        assert!(picker.query().is_empty());
    }

    #[test]
    fn an_empty_result_has_no_selection() {
        let mut picker = PickerModel::new(4);
        picker.reset(4, Vec::new());
        picker.move_by(2);
        picker.end();
        assert_eq!(picker.selected(), 0);
        assert_eq!(picker.selected_source(), None);
    }
}
