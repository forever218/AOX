//! Palette and help descriptors for actions that are not slash commands.

use crate::keymap::Action;

pub struct UiAction {
    pub label_key: &'static str,
    pub action: Action,
    pub shortcut: &'static str,
}

pub fn ui_actions() -> Vec<UiAction> {
    vec![
        UiAction {
            label_key: "action-model-picker",
            action: Action::OpenModelPicker,
            shortcut: "Alt+M / F9",
        },
        UiAction {
            label_key: "action-providers",
            action: Action::RunCommand("providers".to_string()),
            shortcut: "/providers",
        },
        UiAction {
            label_key: "action-search",
            action: Action::SearchOpen,
            shortcut: "Ctrl+F",
        },
        UiAction {
            label_key: "action-diff",
            action: Action::ToggleDiff,
            shortcut: "Ctrl+E",
        },
        UiAction {
            label_key: "action-queue",
            action: Action::QueueOpen,
            shortcut: "Ctrl+U",
        },
    ]
}
