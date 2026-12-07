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
        UiAction {
            label_key: "action-tasks",
            action: Action::TasksOpen,
            shortcut: "F5",
        },
        UiAction {
            label_key: "action-jobs",
            action: Action::JobsOpen,
            shortcut: "Ctrl+B",
        },
        UiAction {
            label_key: "action-schedules",
            action: Action::ScheduleOpen,
            shortcut: "F7",
        },
        UiAction {
            label_key: "action-timeline",
            action: Action::TimelineOpen,
            shortcut: "",
        },
        UiAction {
            label_key: "action-mcp",
            action: Action::RunCommand("mcp".to_string()),
            shortcut: "/mcp",
        },
        UiAction {
            label_key: "action-plugins",
            action: Action::RunCommand("plugin".to_string()),
            shortcut: "/plugin",
        },
        UiAction {
            label_key: "action-market",
            action: Action::RunCommand("discover".to_string()),
            shortcut: "/discover",
        },
        UiAction {
            label_key: "action-notifications",
            action: Action::OpenNotifications,
            shortcut: "",
        },
    ]
}
