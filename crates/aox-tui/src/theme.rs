//! Terminal color policy and semantic tokens.
//!
//! Widgets paint semantic token constants. Themes are applied once at the
//! buffer boundary so every widget honors the user's preference; a plain or
//! monochrome terminal loses color but keeps markers and modifiers.

use ratatui::buffer::Buffer;
use ratatui::style::Color;

/// Semantic colors used by widgets. Widgets never name raw ANSI colors.
pub mod token {
    use ratatui::style::Color;

    pub const TEXT: Color = Color::White;
    pub const SUBTLE: Color = Color::Gray;
    pub const MUTED: Color = Color::DarkGray;
    pub const ACCENT: Color = Color::Cyan;
    pub const ACCENT_BRIGHT: Color = Color::LightCyan;
    pub const SUCCESS: Color = Color::Green;
    pub const SUCCESS_BRIGHT: Color = Color::LightGreen;
    pub const WARNING: Color = Color::Yellow;
    pub const WARNING_BRIGHT: Color = Color::LightYellow;
    pub const DANGER: Color = Color::Red;
    pub const DANGER_BRIGHT: Color = Color::LightRed;
    pub const INFO: Color = Color::Magenta;
    pub const INFO_BRIGHT: Color = Color::LightMagenta;
    pub const SELECTION: Color = Color::Blue;
    pub const INVERSE: Color = Color::Black;
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Theme {
    #[default]
    Dark,
    Light,
    Mono,
    HighContrast,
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
            Some("contrast" | "high-contrast") => Self::HighContrast,
            Some("auto") => Self::from_colorfgbg(std::env::var("COLORFGBG").ok().as_deref()),
            _ => Self::Dark,
        }
    }

    /// Resolves the configured theme, falling back to the environment for
    /// `auto`. Plain mode always wins over a color theme.
    #[must_use]
    pub fn from_setting(theme: aox_config::UiTheme, plain: bool) -> Self {
        if plain {
            return Self::Mono;
        }
        match theme {
            aox_config::UiTheme::Auto => Self::from_env(),
            aox_config::UiTheme::Dark => Self::Dark,
            aox_config::UiTheme::Light => Self::Light,
            aox_config::UiTheme::Mono => Self::Mono,
            aox_config::UiTheme::HighContrast => Self::HighContrast,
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
            Self::HighContrast => match color {
                Color::DarkGray => Color::Gray,
                Color::Gray => Color::White,
                Color::Cyan => Color::LightCyan,
                Color::Green => Color::LightGreen,
                Color::Yellow => Color::LightYellow,
                Color::Red => Color::LightRed,
                Color::Magenta => Color::LightMagenta,
                Color::Blue => Color::LightBlue,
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

    #[test]
    fn high_contrast_brightens_low_contrast_roles() {
        assert_eq!(Theme::HighContrast.map(token::MUTED), Color::Gray);
        assert_eq!(Theme::HighContrast.map(token::SUBTLE), Color::White);
        assert_eq!(Theme::HighContrast.map(token::ACCENT), Color::LightCyan);
        assert_eq!(Theme::HighContrast.map(token::TEXT), Color::White);
    }

    #[test]
    fn plain_mode_overrides_a_configured_color_theme() {
        assert_eq!(
            Theme::from_setting(aox_config::UiTheme::HighContrast, true),
            Theme::Mono
        );
        assert_eq!(
            Theme::from_setting(aox_config::UiTheme::Light, false),
            Theme::Light
        );
    }
}
