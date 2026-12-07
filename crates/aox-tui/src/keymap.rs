use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Action {
    Quit,
    ToggleHelp,
    ToggleDiff,
    CloseHelp,
    Up,
    Down,
    Submit,
    SubmitNow,
    SubmitLater,
    Cancel,
    Backspace,
    Delete,
    CursorLeft,
    CursorRight,
    CursorHome,
    CursorEnd,
    HistoryPrev,
    HistoryNext,
    HistorySearch,
    KillLine,
    Yank,
    SearchOpen,
    Newline,
    Paste(String),
    Char(char),
    ApprovalPrev,
    ApprovalNext,
    ApprovalConfirm,
    ApprovalDeny,
    ApprovalAllowOnce,
    ApprovalAllowAlways,
    QuestionSelect(usize),
    QuestionInput(char),
    QuestionBackspace,
    QuestionNext,
    QuestionSkip,
    QuestionCancel,
    QuestionScroll(i32),
    OpenModelPicker,
    OpenSessions,
    SessionNew,
    SessionFork,
    SessionPrune,
    PaletteOpen,
    SettingsOpen,
    DiagnosticsOpen,
    TasksOpen,
    JobsOpen,
    ScheduleOpen,
    QueueOpen,
    TimelineOpen,
    TabNext,
    TabPrev,
    OpenNotifications,
    ErrorDetails,
    CompactSession,
    RunCommand(String),
    Escape,
    None,
}

#[must_use]
pub fn map_key(key: KeyEvent, help_open: bool, approval_open: bool, picker_open: bool) -> Action {
    map_key_with_question(key, help_open, approval_open, picker_open, false)
}

#[must_use]
pub fn map_key_with_question(
    key: KeyEvent,
    help_open: bool,
    approval_open: bool,
    picker_open: bool,
    question_open: bool,
) -> Action {
    map_key_with_question_mode(
        key,
        help_open,
        approval_open,
        picker_open,
        question_open,
        false,
    )
}

pub fn map_key_with_question_mode(
    key: KeyEvent,
    help_open: bool,
    approval_open: bool,
    picker_open: bool,
    question_open: bool,
    question_free_text: bool,
) -> Action {
    if key.kind == KeyEventKind::Release {
        return Action::None;
    }
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    if approval_open {
        if key.kind == KeyEventKind::Repeat
            && matches!(
                key.code,
                KeyCode::Enter | KeyCode::Char('y' | 'Y' | 'a' | 'A')
            )
        {
            return Action::None;
        }
        return match key.code {
            KeyCode::Char('q') if ctrl && !alt => Action::Quit,
            KeyCode::Char('c') if ctrl && !alt => Action::Cancel,
            KeyCode::Up | KeyCode::Left | KeyCode::BackTab => Action::ApprovalPrev,
            KeyCode::Down | KeyCode::Right | KeyCode::Tab => Action::ApprovalNext,
            KeyCode::Enter => Action::ApprovalConfirm,
            KeyCode::Esc => Action::ApprovalDeny,
            KeyCode::Char('y') | KeyCode::Char('Y') if !ctrl && !alt => Action::ApprovalAllowOnce,
            KeyCode::Char('a') | KeyCode::Char('A') if !ctrl && !alt => Action::ApprovalAllowAlways,
            KeyCode::Char('n') | KeyCode::Char('N') if !ctrl && !alt => Action::ApprovalDeny,
            _ => Action::None,
        };
    }
    if question_open {
        if question_free_text {
            return match key.code {
                KeyCode::Char('q') if ctrl && !alt => Action::Quit,
                KeyCode::Char('c') if ctrl && !alt => Action::Cancel,
                KeyCode::Esc => Action::QuestionCancel,
                KeyCode::Enter => Action::QuestionNext,
                KeyCode::Up => Action::QuestionScroll(-1),
                KeyCode::Down => Action::QuestionScroll(1),
                KeyCode::PageUp => Action::QuestionScroll(-8),
                KeyCode::PageDown => Action::QuestionScroll(8),
                KeyCode::Backspace => Action::QuestionBackspace,
                KeyCode::Char(character) if inserts_text(ctrl, alt) => {
                    Action::QuestionInput(character)
                }
                _ => Action::None,
            };
        }
        return match key.code {
            KeyCode::Char('q') if ctrl && !alt => Action::Quit,
            KeyCode::Char('c') if ctrl && !alt => Action::Cancel,
            KeyCode::Esc => Action::QuestionCancel,
            KeyCode::Enter => Action::QuestionNext,
            KeyCode::Up => Action::QuestionScroll(-1),
            KeyCode::Down => Action::QuestionScroll(1),
            KeyCode::PageUp => Action::QuestionScroll(-8),
            KeyCode::PageDown => Action::QuestionScroll(8),
            KeyCode::Char('s') | KeyCode::Char('S') if !ctrl && !alt => Action::QuestionSkip,
            KeyCode::Char(character @ '1'..='4') if !ctrl && !alt => {
                Action::QuestionSelect(character as usize - '1' as usize)
            }
            _ => Action::None,
        };
    }
    if picker_open {
        return match key.code {
            KeyCode::Char('q') if ctrl && !alt => Action::Quit,
            KeyCode::Char('c') if ctrl && !alt => Action::Cancel,
            KeyCode::Esc => Action::Escape,
            KeyCode::Up => Action::Up,
            KeyCode::Down => Action::Down,
            KeyCode::Enter => Action::Submit,
            KeyCode::Backspace => Action::Backspace,
            KeyCode::Char('d') if ctrl && !alt => Action::SessionPrune,
            KeyCode::Char('f') if ctrl && !alt => Action::SessionFork,
            KeyCode::Char('n') if ctrl && !alt => Action::SessionNew,
            KeyCode::Char(character) if inserts_text(ctrl, alt) => Action::Char(character),
            _ => Action::None,
        };
    }
    if alt && matches!(key.code, KeyCode::Char('m') | KeyCode::Char('M')) {
        return Action::OpenModelPicker;
    }
    match key.code {
        KeyCode::F(9) => Action::OpenModelPicker,
        KeyCode::F(2) => Action::OpenSessions,
        KeyCode::F(3) => Action::DiagnosticsOpen,
        KeyCode::F(4) => Action::SettingsOpen,
        KeyCode::F(5) => Action::TasksOpen,
        KeyCode::Char('b') if ctrl && !alt => Action::JobsOpen,
        KeyCode::F(7) => Action::ScheduleOpen,
        KeyCode::Char('u') if ctrl && !alt => Action::QueueOpen,
        KeyCode::F(8) => Action::SubmitLater,
        KeyCode::F(6) => Action::ErrorDetails,
        KeyCode::Char('e') if ctrl && !alt => Action::ToggleDiff,
        KeyCode::Char('k') if ctrl && !alt => Action::PaletteOpen,
        KeyCode::Char('q') if ctrl && !alt => Action::Quit,
        KeyCode::F(1) => Action::ToggleHelp,
        KeyCode::Esc if help_open => Action::CloseHelp,
        KeyCode::Esc => Action::Escape,
        KeyCode::Char('c') if ctrl && !alt => Action::Cancel,
        KeyCode::Char('j') if ctrl && !alt && !help_open => Action::Newline,
        KeyCode::Char('p') if ctrl && !alt && !help_open => Action::HistoryPrev,
        KeyCode::Char('n') if ctrl && !alt && !help_open => Action::HistoryNext,
        KeyCode::Char('r') if ctrl && !alt && !help_open => Action::HistorySearch,
        KeyCode::Char('y') if ctrl && !alt && !help_open => Action::Yank,
        KeyCode::Char('u') if ctrl && !alt && !help_open => Action::KillLine,
        KeyCode::Char('f') if ctrl && !alt && !help_open => Action::SearchOpen,
        KeyCode::Enter if !help_open && (key.modifiers.contains(KeyModifiers::SHIFT) || alt) => {
            Action::Newline
        }
        KeyCode::Up => Action::Up,
        KeyCode::Down => Action::Down,
        KeyCode::Tab => Action::TabNext,
        KeyCode::BackTab => Action::TabPrev,
        KeyCode::PageUp => Action::Up,
        KeyCode::PageDown => Action::Down,
        KeyCode::Backspace => Action::Backspace,
        KeyCode::Delete if !help_open => Action::Delete,
        KeyCode::Left if !help_open => Action::CursorLeft,
        KeyCode::Right if !help_open => Action::CursorRight,
        KeyCode::Home if !help_open => Action::CursorHome,
        KeyCode::End if !help_open => Action::CursorEnd,
        KeyCode::Enter if ctrl && !alt && !help_open => Action::SubmitNow,
        KeyCode::Enter if help_open => Action::Submit,
        KeyCode::Enter if !help_open => Action::Submit,
        KeyCode::Char(character) if inserts_text(ctrl, alt) => Action::Char(character),
        _ => Action::None,
    }
}

fn inserts_text(ctrl: bool, alt: bool) -> bool {
    // AltGr arrives as Ctrl+Alt on Windows; pure Alt is also treated as text.
    !ctrl || alt
}
