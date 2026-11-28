//! Terminal attention sequences: BEL, OSC 9, and window title.

use aox_config::NotificationMode;

pub const BELL: &str = "\u{7}";

#[must_use]
pub fn escape_sequence(mode: NotificationMode, message: &str) -> Option<String> {
    if mode == NotificationMode::Off {
        return None;
    }
    let message = sanitize(message);
    let bell =
        (mode == NotificationMode::Bell || mode == NotificationMode::All).then(|| BELL.to_string());
    let osc = matches!(mode, NotificationMode::Osc | NotificationMode::All)
        .then(|| format!("\u{1b}]9;{message}\u{7}"));
    let title = matches!(mode, NotificationMode::Title | NotificationMode::All)
        .then(|| format!("\u{1b}]0;{message}\u{7}"));
    let mut output = String::new();
    for part in [bell, osc, title].into_iter().flatten() {
        output.push_str(&part);
    }
    (!output.is_empty()).then_some(output)
}

/// Strips control characters so a message cannot inject its own terminal
/// escape sequence.
#[must_use]
pub fn sanitize(message: &str) -> String {
    message
        .chars()
        .filter(|character| !character.is_control())
        .take(120)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_produce_bounded_sanitized_sequences() {
        assert_eq!(escape_sequence(NotificationMode::Off, "x"), None);
        assert_eq!(
            escape_sequence(NotificationMode::Bell, "x").as_deref(),
            Some("\u{7}")
        );
        assert_eq!(
            escape_sequence(NotificationMode::Osc, "a\u{1b}]0;bad"),
            Some("\u{1b}]9;a]0;bad\u{7}".to_string())
        );
        assert_eq!(
            escape_sequence(NotificationMode::Title, "AOX"),
            Some("\u{1b}]0;AOX\u{7}".to_string())
        );
        let all = escape_sequence(NotificationMode::All, "A").unwrap();
        assert!(all.contains('\u{7}'));
        assert!(all.contains("\u{1b}]9;A"));
        assert!(all.len() < 64);
    }
}
