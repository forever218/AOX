//! Opt-in browser MCP presets.
//!
//! The preset starts a Node-based browser server through `npx`. It is a
//! per-session stdio server, so each session owns one browser client and
//! shutdown ends it with the manager. Sandboxing is off because the launcher
//! is a batch file on Windows and the browser process must escape the
//! workspace; tool policy still treats every browser tool as open-world.

use std::time::Duration;

use aox_types::BrowserPreset;

use crate::config::ServerConfig;

pub const BROWSER_SERVER_NAME: &str = "browser";
const BROWSER_STARTUP_TIMEOUT: Duration = Duration::from_secs(60);
const BROWSER_TOOL_TIMEOUT: Duration = Duration::from_secs(120);

#[must_use]
pub fn browser_server(preset: BrowserPreset) -> ServerConfig {
    let args = match preset {
        BrowserPreset::Playwright => vec![
            "-y".to_string(),
            "@playwright/mcp@0.0.80".to_string(),
            "--isolated".to_string(),
        ],
        BrowserPreset::ChromeDevTools => vec![
            "-y".to_string(),
            "chrome-devtools-mcp@1.9.0".to_string(),
            "--no-usage-statistics".to_string(),
            "--isolated".to_string(),
        ],
    };
    let mut config = ServerConfig::new(BROWSER_SERVER_NAME, "npx")
        .with_args(args)
        .with_fail_on_startup(false)
        .with_startup_timeout(BROWSER_STARTUP_TIMEOUT)
        .with_tool_timeout(BROWSER_TOOL_TIMEOUT);
    config.requires_approval = true;
    config
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_name_the_launcher_and_package() {
        let playwright = browser_server(BrowserPreset::Playwright);
        assert_eq!(playwright.name, BROWSER_SERVER_NAME);
        assert_eq!(playwright.command, "npx");
        assert!(playwright
            .args
            .iter()
            .any(|arg| arg.contains("@playwright/mcp@")));
        assert!(playwright.args.iter().any(|arg| arg == "--isolated"));
        assert!(playwright.sandbox.is_none());
        assert!(playwright.requires_approval);

        let chrome = browser_server(BrowserPreset::ChromeDevTools);
        assert!(chrome
            .args
            .iter()
            .any(|arg| arg.contains("chrome-devtools-mcp@")));
        assert!(chrome.args.iter().any(|arg| arg == "--no-usage-statistics"));
    }
}
