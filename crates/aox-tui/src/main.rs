use std::io::IsTerminal;

use anyhow::{bail, Result};

use aox_tui::launch::{help_text, version_text, LaunchArgs};

fn main() -> Result<()> {
    let args = LaunchArgs::parse(std::env::args().skip(1))
        .map_err(|error| anyhow::anyhow!("{}", error.notice().text()))?;
    if args.version {
        println!("{}", version_text());
        return Ok(());
    }
    if args.help {
        print!("{}", help_text());
        return Ok(());
    }
    if !std::io::stdout().is_terminal() {
        bail!(
            "{}",
            aox_api::Notice::plain(aox_api::ErrorCode::TerminalUnavailable).text()
        );
    }
    aox_tui::run(args).map_err(coded)
}

/// Fatal startup failures keep a stable code and redacted detail on stderr.
fn coded(error: anyhow::Error) -> anyhow::Error {
    for cause in error.chain() {
        if let Some(core) = cause.downcast_ref::<aox_api::CoreError>() {
            return anyhow::anyhow!("{}", core.notice().text());
        }
    }
    error
}
