use std::path::PathBuf;

use lexopt::{Arg, Parser, ValueExt};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LaunchArgs {
    pub version: bool,
    pub help: bool,
    pub resume: bool,
    pub session: Option<String>,
    pub config: Option<PathBuf>,
    pub locale: Option<String>,
    pub trust_project: bool,
    pub read_only: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum LaunchError {
    #[error("invalid launch arguments: {0}")]
    Parse(String),
    #[error("unknown option: {0}")]
    Unknown(String),
    #[error("this product has no subcommands")]
    Subcommand,
}

impl LaunchError {
    #[must_use]
    pub fn notice(&self) -> aox_api::Notice {
        aox_api::Notice::new(aox_api::ErrorCode::InvalidInput, self.to_string())
    }
}

impl LaunchArgs {
    pub fn parse<I>(args: I) -> Result<Self, LaunchError>
    where
        I: IntoIterator<Item = String>,
    {
        let mut parser = Parser::from_iter(std::iter::once("aox".to_string()).chain(args));
        let mut parsed = Self::default();
        while let Some(arg) = parser
            .next()
            .map_err(|error| LaunchError::Parse(error.to_string()))?
        {
            match arg {
                Arg::Long("version") => parsed.version = true,
                Arg::Long("help") => parsed.help = true,
                Arg::Long("resume") => parsed.resume = true,
                Arg::Long("trust-project") => parsed.trust_project = true,
                Arg::Long("read-only") => parsed.read_only = true,
                Arg::Long("session") => {
                    parsed.session = Some(
                        parser
                            .value()
                            .map_err(|error| LaunchError::Parse(error.to_string()))?
                            .string()
                            .map_err(|error| LaunchError::Parse(error.to_string()))?,
                    );
                }
                Arg::Long("config") => {
                    parsed.config = Some(PathBuf::from(
                        parser
                            .value()
                            .map_err(|error| LaunchError::Parse(error.to_string()))?
                            .string()
                            .map_err(|error| LaunchError::Parse(error.to_string()))?,
                    ));
                }
                Arg::Long("locale") => {
                    parsed.locale = Some(
                        parser
                            .value()
                            .map_err(|error| LaunchError::Parse(error.to_string()))?
                            .string()
                            .map_err(|error| LaunchError::Parse(error.to_string()))?,
                    );
                }
                Arg::Long(name) => return Err(LaunchError::Unknown(format!("--{name}"))),
                Arg::Short(name) => return Err(LaunchError::Unknown(format!("-{name}"))),
                Arg::Value(_) => return Err(LaunchError::Subcommand),
            }
        }
        Ok(parsed)
    }
}

#[must_use]
pub fn version_text() -> String {
    format!(
        "aox {} {} {} commit={}",
        env!("CARGO_PKG_VERSION"),
        env!("AOX_BUILD_TARGET"),
        env!("AOX_BUILD_PROFILE"),
        env!("AOX_BUILD_COMMIT")
    )
}

#[must_use]
pub fn help_text() -> &'static str {
    "aox - AOX terminal agent\n\nUsage: aox [options]\n\nOptions:\n  --version          Print version\n  --help             Print help\n  --resume           Open the session picker\n  --session <id>     Resume a session\n  --config <path>    Read a config file\n  --locale <locale>  en-US or zh-CN\n  --trust-project    Trust and remember the current workspace\n  --read-only        Open an existing session without a write lock\n"
}
