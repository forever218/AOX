//! SDK automation server binary.
#![forbid(unsafe_code)]

use std::path::PathBuf;

use aox_sdk::{run, Options};
use lexopt::prelude::*;

fn main() -> anyhow::Result<()> {
    let mut config = None;
    let mut trust_project = false;
    let mut parser = lexopt::Parser::from_env();
    while let Some(argument) = parser.next()? {
        match argument {
            Short('V') | Long("version") => {
                println!("aox-sdk {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            Short('h') | Long("help") => {
                println!("Usage: aox-sdk [--config PATH] [--trust-project]");
                println!("  --config PATH      load a specific config.toml");
                println!("  --trust-project    trust the launch directory for this process");
                return Ok(());
            }
            Long("config") => {
                config = Some(PathBuf::from(parser.value()?));
            }
            Long("trust-project") => {
                trust_project = true;
            }
            other => return Err(other.unexpected().into()),
        }
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    if let Err(error) = runtime.block_on(run(Options {
        config,
        trust_project,
    })) {
        eprintln!("aox-sdk: {error:#}");
        std::process::exit(1);
    }
    // The SDK can stop while stdin is still open; tokio's stdin reader owns a
    // blocking thread that runtime shutdown would otherwise wait on.
    std::process::exit(0);
}
