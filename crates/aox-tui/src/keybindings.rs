//! User keybinding overrides, contexts, and chords.
//!
//! `~/.config/aox/keybindings.json` maps `context:keys` to an action name.
//! Missing entries fall through to the built-in keymap; a multi-key sequence
//! such as `g g` is a chord. The file is reloaded when its stamp changes.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde::Deserialize;

use crate::keymap::Action;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Context {
    Global,
    Composer,
    Transcript,
    Search,
    VimNormal,
    VimInsert,
    Mention,
    Palette,
    Queue,
}

impl Context {
    fn name(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Composer => "composer",
            Self::Transcript => "transcript",
            Self::Search => "search",
            Self::VimNormal => "vim-normal",
            Self::VimInsert => "vim-insert",
            Self::Mention => "mention",
            Self::Palette => "palette",
            Self::Queue => "queue",
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct BindingsFile {
    #[serde(default)]
    vim: bool,
    #[serde(default)]
    bindings: Vec<BindingFile>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BindingFile {
    context: String,
    keys: String,
    action: String,
}

#[derive(Clone, Debug, Default)]
pub struct KeyBindings {
    bindings: BTreeMap<String, Action>,
    conflicts: Vec<String>,
    pub vim: bool,
    path: Option<PathBuf>,
    stamp: Option<SystemTime>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Resolved {
    Action(Action),
    Pending(String),
    None,
}

impl KeyBindings {
    #[must_use]
    pub fn load_default() -> Self {
        let Some(path) = default_path() else {
            return Self::default();
        };
        Self::load(&path)
    }

    #[must_use]
    pub fn load(path: &Path) -> Self {
        let mut bindings = Self {
            path: Some(path.to_path_buf()),
            ..Self::default()
        };
        bindings.reload();
        bindings
    }

    /// Reloads the file when its modification stamp changed.
    pub fn reload_if_changed(&mut self) {
        let Some(path) = &self.path else {
            return;
        };
        let stamp = std::fs::metadata(path)
            .ok()
            .and_then(|metadata| metadata.modified().ok());
        if stamp != self.stamp {
            self.reload();
        }
    }

    fn reload(&mut self) {
        self.bindings.clear();
        self.conflicts.clear();
        self.vim = false;
        let Some(path) = &self.path else {
            return;
        };
        self.stamp = std::fs::metadata(path)
            .ok()
            .and_then(|metadata| metadata.modified().ok());
        let Ok(text) = std::fs::read_to_string(path) else {
            return;
        };
        let Ok(file) = serde_json::from_str::<BindingsFile>(&text) else {
            return;
        };
        self.vim = file.vim;
        let mut seen: BTreeMap<String, String> = BTreeMap::new();
        for binding in file.bindings {
            let context = binding.context.trim().to_ascii_lowercase();
            if context.is_empty() || binding.keys.trim().is_empty() {
                continue;
            }
            let action_name = binding.action.trim().to_string();
            let Some(action) = action_from_name(&action_name) else {
                continue;
            };
            let keys = binding
                .keys
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let key = format!("{context}:{keys}");
            if let Some(previous) = seen.get(&key) {
                if previous != &action_name {
                    self.conflicts
                        .push(format!("{key}: {previous} and {action_name}"));
                }
            } else {
                seen.insert(key.clone(), action_name);
            }
            self.bindings.insert(key, action);
        }
    }

    /// User bindings that assign the same context and keys to different
    /// actions. The last entry wins, matching the loader.
    #[must_use]
    pub fn conflicts(&self) -> &[String] {
        &self.conflicts
    }

    #[must_use]
    pub fn resolve(&self, context: Context, key: KeyEvent, pending: Option<&str>) -> Resolved {
        let key = key_name(key);
        let sequence = pending.map_or_else(|| key.clone(), |pending| format!("{pending} {key}"));
        let context = context.name();
        if let Some(action) = self
            .bindings
            .get(&format!("{context}:{sequence}"))
            .or_else(|| {
                pending
                    .is_none()
                    .then(|| self.bindings.get(&format!("global:{sequence}")))
                    .flatten()
            })
        {
            return Resolved::Action(action.clone());
        }
        let prefix = format!("{context}:{sequence} ");
        if self
            .bindings
            .keys()
            .any(|binding| binding.starts_with(&prefix))
        {
            return Resolved::Pending(sequence);
        }
        if pending.is_some() {
            return Resolved::None;
        }
        Resolved::None
    }
}

fn default_path() -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)?;
    Some(home.join(".config").join("aox").join("keybindings.json"))
}

#[must_use]
pub fn key_name(key: KeyEvent) -> String {
    let mut parts = Vec::new();
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        parts.push("ctrl");
    }
    if key.modifiers.contains(KeyModifiers::ALT) {
        parts.push("alt");
    }
    if key.modifiers.contains(KeyModifiers::SHIFT) {
        parts.push("shift");
    }
    let code = match key.code {
        KeyCode::Char(character) if character.is_ascii_alphanumeric() => {
            character.to_ascii_lowercase().to_string()
        }
        KeyCode::Char(character) => format!("char:{character}"),
        KeyCode::Enter => "enter".to_string(),
        KeyCode::Esc => "esc".to_string(),
        KeyCode::Tab => "tab".to_string(),
        KeyCode::BackTab => "backtab".to_string(),
        KeyCode::Backspace => "backspace".to_string(),
        KeyCode::Delete => "delete".to_string(),
        KeyCode::Up => "up".to_string(),
        KeyCode::Down => "down".to_string(),
        KeyCode::Left => "left".to_string(),
        KeyCode::Right => "right".to_string(),
        KeyCode::Home => "home".to_string(),
        KeyCode::End => "end".to_string(),
        KeyCode::PageUp => "pageup".to_string(),
        KeyCode::PageDown => "pagedown".to_string(),
        KeyCode::F(number) => format!("f{number}"),
        _ => return String::new(),
    };
    parts.push(&code);
    parts.join("+")
}

#[must_use]
pub fn action_from_name(name: &str) -> Option<Action> {
    Some(match name {
        "quit" => Action::Quit,
        "help" => Action::ToggleHelp,
        "close" => Action::Escape,
        "submit" => Action::Submit,
        "submit_now" => Action::SubmitNow,
        "submit_later" => Action::SubmitLater,
        "cancel" => Action::Cancel,
        "palette" => Action::PaletteOpen,
        "sessions" => Action::OpenSessions,
        "model_picker" => Action::OpenModelPicker,
        "settings" => Action::SettingsOpen,
        "diagnostics" => Action::DiagnosticsOpen,
        "tasks" => Action::TasksOpen,
        "jobs" => Action::JobsOpen,
        "schedules" => Action::ScheduleOpen,
        "queue" => Action::QueueOpen,
        "timeline" => Action::TimelineOpen,
        "tab_next" => Action::TabNext,
        "tab_prev" => Action::TabPrev,
        "notifications" => Action::OpenNotifications,
        "compact" => Action::CompactSession,
        "diff" => Action::ToggleDiff,
        "error_details" => Action::ErrorDetails,
        "search" => Action::SearchOpen,
        "newline" => Action::Newline,
        "history_prev" => Action::HistoryPrev,
        "history_next" => Action::HistoryNext,
        "kill_line" => Action::KillLine,
        "yank" => Action::Yank,
        "history_search" => Action::HistorySearch,
        "up" => Action::Up,
        "down" => Action::Down,
        value if value.starts_with("command:") => {
            Action::RunCommand(value["command:".len()..].to_string())
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    #[test]
    fn conflicting_bindings_are_reported_and_the_last_wins() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("keybindings.json");
        std::fs::write(
            &path,
            r#"{"bindings": [
                {"context": "global", "keys": "f9", "action": "model_picker"},
                {"context": "global", "keys": "f9", "action": "compact"}
            ]}"#,
        )
        .unwrap();
        let bindings = KeyBindings::load(&path);
        assert_eq!(bindings.conflicts().len(), 1);
        assert!(bindings.conflicts()[0].contains("model_picker"));
        assert!(bindings.conflicts()[0].contains("compact"));
        assert_eq!(
            bindings.resolve(
                Context::Global,
                key(KeyCode::F(9), KeyModifiers::NONE),
                None
            ),
            Resolved::Action(Action::CompactSession)
        );
    }

    #[test]
    fn bindings_resolve_by_context_and_fall_through() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("keybindings.json");
        std::fs::write(
            &path,
            r#"{"vim": true, "bindings": [
                {"context": "composer", "keys": "ctrl+x", "action": "cancel"},
                {"context": "global", "keys": "f9", "action": "compact"}
            ]}"#,
        )
        .unwrap();
        let bindings = KeyBindings::load(&path);
        assert!(bindings.vim);
        assert_eq!(
            bindings.resolve(
                Context::Composer,
                key(KeyCode::Char('x'), KeyModifiers::CONTROL),
                None
            ),
            Resolved::Action(Action::Cancel)
        );
        assert_eq!(
            bindings.resolve(
                Context::Transcript,
                key(KeyCode::F(9), KeyModifiers::NONE),
                None
            ),
            Resolved::Action(Action::CompactSession)
        );
        assert_eq!(
            bindings.resolve(
                Context::Composer,
                key(KeyCode::Char('z'), KeyModifiers::CONTROL),
                None
            ),
            Resolved::None
        );
    }

    #[test]
    fn chords_wait_for_the_second_key() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("keybindings.json");
        std::fs::write(
            &path,
            r#"{"bindings": [{"context": "composer", "keys": "g g", "action": "history_prev"}]}"#,
        )
        .unwrap();
        let bindings = KeyBindings::load(&path);
        let first = bindings.resolve(
            Context::Composer,
            key(KeyCode::Char('g'), KeyModifiers::NONE),
            None,
        );
        assert_eq!(first, Resolved::Pending("g".to_string()));
        let second = bindings.resolve(
            Context::Composer,
            key(KeyCode::Char('g'), KeyModifiers::NONE),
            Some("g"),
        );
        assert_eq!(second, Resolved::Action(Action::HistoryPrev));
    }

    #[test]
    fn hot_reload_reads_a_changed_file() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("keybindings.json");
        std::fs::write(&path, r#"{"bindings": []}"#).unwrap();
        let mut bindings = KeyBindings::load(&path);
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(
            &path,
            r#"{"bindings": [{"context": "global", "keys": "f9", "action": "help"}]}"#,
        )
        .unwrap();
        bindings.reload_if_changed();
        assert_eq!(
            bindings.resolve(
                Context::Global,
                key(KeyCode::F(9), KeyModifiers::NONE),
                None
            ),
            Resolved::Action(Action::ToggleHelp)
        );
    }

    #[test]
    fn key_names_are_stable() {
        assert_eq!(
            key_name(key(KeyCode::Char('k'), KeyModifiers::CONTROL)),
            "ctrl+k"
        );
        assert_eq!(
            key_name(key(KeyCode::Enter, KeyModifiers::ALT)),
            "alt+enter"
        );
    }
}
