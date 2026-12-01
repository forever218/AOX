//! Terminal color policy.
//!
//! The app paints semantic colors directly; this module applies the user's
//! terminal preference once at the buffer boundary so every widget honors it.

use ratatui::buffer::Buffer;
use ratatui::style::Color;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Theme {
    #[default]
    Dark,
    Light,
    Mono,
}

impl Theme {
    #[must_use]
    pub fn from_env() -> Self {
        if std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty()) {
            return Self::Mono;
        }
        match std::env::var("AOX_THEME").ok().as_deref() {
            Some("light") => Self::Light,
            Some("mono") => Self::Mono,
            Some("auto") => Self::from_colorfgbg(std::env::var("COLORFGBG").ok().as_deref()),
            _ => Self::Dark,
        }
    }

    /// Chooses light or dark from the terminal's `COLORFGBG` hint. A light
    /// background uses an ANSI index of 7 or above; anything else is dark.
    #[must_use]
    pub fn from_colorfgbg(value: Option<&str>) -> Self {
        let Some(value) = value else {
            return Self::Dark;
        };
        let background = value
            .split(';')
            .next_back()
            .and_then(|value| value.trim().parse::<u8>().ok());
        match background {
            Some(index) if index >= 7 => Self::Light,
            _ => Self::Dark,
        }
    }

    #[must_use]
    pub fn map(self, color: Color) -> Color {
        match self {
            Self::Dark => color,
            Self::Mono => Color::Reset,
            Self::Light => match color {
                Color::White => Color::Black,
                Color::Gray => Color::DarkGray,
                Color::DarkGray => Color::Gray,
                Color::Cyan => Color::Blue,
                Color::LightCyan => Color::Blue,
                Color::Green => Color::Green,
                Color::LightGreen => Color::Green,
                Color::LightYellow => Color::Yellow,
                Color::LightMagenta => Color::Magenta,
                Color::LightRed => Color::Red,
                other => other,
            },
        }
    }
}

pub fn apply(theme: Theme, buffer: &mut Buffer) {
    if theme == Theme::Dark {
        return;
    }
    for cell in &mut buffer.content {
        cell.fg = theme.map(cell.fg);
        cell.bg = theme.map(cell.bg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mono_removes_colors_and_light_maps_contrast() {
        let mut buffer = Buffer::empty(ratatui::layout::Rect::new(0, 0, 1, 1));
        buffer.content[0].fg = Color::White;
        apply(Theme::Mono, &mut buffer);
        assert_eq!(buffer.content[0].fg, Color::Reset);
        assert_eq!(Theme::Light.map(Color::White), Color::Black);
        assert_eq!(Theme::Light.map(Color::LightYellow), Color::Yellow);
        assert_eq!(Theme::Dark.map(Color::White), Color::White);
    }

    #[test]
    fn colorfgbg_selects_light_or_dark() {
        assert_eq!(Theme::from_colorfgbg(Some("0;15")), Theme::Light);
        assert_eq!(Theme::from_colorfgbg(Some("15;0")), Theme::Dark);
        assert_eq!(Theme::from_colorfgbg(Some("7;7")), Theme::Light);
        assert_eq!(Theme::from_colorfgbg(None), Theme::Dark);
    }
}
