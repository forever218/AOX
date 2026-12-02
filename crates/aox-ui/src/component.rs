//! Renderer-free component state. Item payloads stay with the owning surface;
//! these models hold only labels, actions, selection, and availability.

use crate::action::ActionRef;
use crate::list::ListModel;

#[derive(Clone, Debug, PartialEq)]
pub struct ButtonModel {
    pub action: ActionRef,
    pub label_key: String,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
}

impl ButtonModel {
    #[must_use]
    pub fn new(action: ActionRef, label_key: impl Into<String>) -> Self {
        Self {
            action,
            label_key: label_key.into(),
            enabled: true,
            disabled_reason: None,
        }
    }

    #[must_use]
    pub fn disabled(mut self, reason: impl Into<String>) -> Self {
        self.enabled = false;
        self.disabled_reason = Some(reason.into());
        self
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DialogModel {
    pub title_key: String,
    pub buttons: Vec<ButtonModel>,
    pub initial: usize,
    pub dismiss: Option<ActionRef>,
    selected: usize,
}

impl DialogModel {
    #[must_use]
    pub fn new(title_key: impl Into<String>, buttons: Vec<ButtonModel>) -> Self {
        let initial = buttons
            .iter()
            .position(|button| button.enabled)
            .unwrap_or(0);
        Self {
            title_key: title_key.into(),
            buttons,
            initial,
            dismiss: None,
            selected: initial,
        }
    }

    #[must_use]
    pub fn selected(&self) -> usize {
        self.selected
    }

    pub fn move_by(&mut self, delta: isize) {
        let count = self.buttons.len();
        if count == 0 {
            return;
        }
        let mut next = self.selected as isize;
        for _ in 0..count {
            next = (next + delta).clamp(0, count as isize - 1);
            if self.buttons[next as usize].enabled {
                break;
            }
            if (next == 0 && delta < 0) || (next == count as isize - 1 && delta > 0) {
                break;
            }
        }
        self.selected = next as usize;
    }

    /// The action of the selected enabled button.
    #[must_use]
    pub fn activate(&self) -> Option<&ActionRef> {
        self.buttons
            .get(self.selected)
            .filter(|button| button.enabled)
            .map(|button| &button.action)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TabsModel {
    pub titles: Vec<String>,
    selected: usize,
}

impl TabsModel {
    #[must_use]
    pub fn new(titles: Vec<String>) -> Self {
        Self {
            titles,
            selected: 0,
        }
    }

    #[must_use]
    pub fn selected(&self) -> usize {
        self.selected
    }

    pub fn select(&mut self, index: usize) {
        if !self.titles.is_empty() {
            self.selected = index.min(self.titles.len() - 1);
        }
    }

    pub fn move_by(&mut self, delta: isize) {
        if self.titles.is_empty() {
            return;
        }
        let len = self.titles.len() as isize;
        self.selected = (self.selected as isize + delta).rem_euclid(len) as usize;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableColumn {
    pub key: String,
    pub label_key: String,
    pub width: Option<u16>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TableModel {
    pub columns: Vec<TableColumn>,
    pub rows: Vec<Vec<String>>,
    list: ListModel,
}

impl TableModel {
    #[must_use]
    pub fn new(columns: Vec<TableColumn>, rows: Vec<Vec<String>>) -> Self {
        Self {
            list: ListModel::new(rows.len()),
            columns,
            rows,
        }
    }

    pub fn set_rows(&mut self, rows: Vec<Vec<String>>) {
        self.list.set_len(rows.len());
        self.rows = rows;
    }

    #[must_use]
    pub fn selected(&self) -> usize {
        self.list.selected()
    }

    pub fn select(&mut self, index: usize) {
        self.list.select(index);
    }

    pub fn move_by(&mut self, delta: isize) {
        self.list.move_by(delta);
    }

    #[must_use]
    pub fn selected_row(&self) -> Option<&[String]> {
        self.rows.get(self.list.selected()).map(Vec::as_slice)
    }
}

/// A destructive or irreversible action waiting for explicit confirmation.
/// `confirm` carries the semantic action; `context` names its target.
#[derive(Clone, Debug, PartialEq)]
pub struct ConfirmModel {
    pub title_key: String,
    pub message: String,
    pub confirm: ActionRef,
    pub destructive: bool,
    pub context: Option<String>,
}

impl ConfirmModel {
    #[must_use]
    pub fn new(
        title_key: impl Into<String>,
        message: impl Into<String>,
        confirm: ActionRef,
    ) -> Self {
        Self {
            title_key: title_key.into(),
            message: message.into(),
            confirm,
            destructive: false,
            context: None,
        }
    }

    #[must_use]
    pub fn destructive(mut self) -> Self {
        self.destructive = true;
        self
    }

    #[must_use]
    pub fn with_context(mut self, context: impl Into<String>) -> Self {
        self.context = Some(context.into());
        self
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ToastLevel {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToastModel {
    pub message: String,
    pub level: ToastLevel,
    pub action: Option<ActionRef>,
}

impl ToastModel {
    #[must_use]
    pub fn new(message: impl Into<String>, level: ToastLevel) -> Self {
        Self {
            message: message.into(),
            level,
            action: None,
        }
    }

    #[must_use]
    pub fn with_action(mut self, action: ActionRef) -> Self {
        self.action = Some(action);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::action::ActionId;

    #[test]
    fn dialogs_skip_disabled_buttons_and_activate_the_selection() {
        let mut dialog = DialogModel::new(
            "dialog.approval",
            vec![
                ButtonModel::new(ActionRef::new(ActionId::new("deny")), "deny"),
                ButtonModel::new(ActionRef::new(ActionId::new("allow")), "allow")
                    .disabled("unavailable"),
                ButtonModel::new(ActionRef::new(ActionId::new("always")), "always"),
            ],
        );
        assert_eq!(dialog.selected(), 0);
        dialog.move_by(1);
        assert_eq!(dialog.selected(), 2);
        assert_eq!(
            dialog.activate().map(|action| action.id.as_str()),
            Some("always")
        );
        dialog.move_by(-1);
        assert_eq!(dialog.selected(), 0);
    }

    #[test]
    fn tabs_wrap_and_clamp() {
        let mut tabs = TabsModel::new(vec!["a".to_string(), "b".to_string()]);
        tabs.move_by(-1);
        assert_eq!(tabs.selected(), 1);
        tabs.move_by(1);
        assert_eq!(tabs.selected(), 0);
        tabs.select(9);
        assert_eq!(tabs.selected(), 1);
    }

    #[test]
    fn tables_clamp_selection_and_keep_column_metadata() {
        let mut table = TableModel::new(
            vec![TableColumn {
                key: "name".to_string(),
                label_key: "table.name".to_string(),
                width: Some(20),
            }],
            vec![vec!["one".to_string()], vec!["two".to_string()]],
        );
        table.move_by(9);
        assert_eq!(table.selected(), 1);
        assert_eq!(table.selected_row().unwrap(), ["two".to_string()]);
        table.set_rows(vec![vec!["three".to_string()]]);
        assert_eq!(table.selected(), 0);
    }

    #[test]
    fn confirmations_carry_their_target_and_kind() {
        let confirm = ConfirmModel::new(
            "confirm.kill",
            "kill job 12?",
            ActionRef::new(ActionId::new("job.kill")),
        )
        .destructive()
        .with_context("12");
        assert!(confirm.destructive);
        assert_eq!(confirm.context.as_deref(), Some("12"));
        assert_eq!(confirm.confirm.id.as_str(), "job.kill");
    }

    #[test]
    fn toasts_keep_level_and_action() {
        let toast = ToastModel::new("saved", ToastLevel::Success)
            .with_action(ActionRef::new(ActionId::new("undo")));
        assert_eq!(toast.level, ToastLevel::Success);
        assert!(toast.action.is_some());
    }
}
