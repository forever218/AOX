//! Opt-in browser MCP presets.

use serde::{Deserialize, Serialize};

/// A browser automation backend launched through an MCP server.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BrowserPreset {
    Playwright,
    ChromeDevTools,
}

impl BrowserPreset {
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "playwright" => Some(Self::Playwright),
            "chrome-devtools" | "chrome_devtools" | "chrome" => Some(Self::ChromeDevTools),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Playwright => "playwright",
            Self::ChromeDevTools => "chrome-devtools",
        }
    }
}
