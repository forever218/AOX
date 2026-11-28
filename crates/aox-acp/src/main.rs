//! ACP v1 automation server binary.
#![forbid(unsafe_code)]

use std::path::PathBuf;

use aox_acp::{run, Options};
use lexopt::prelude::*;

fn main() -> anyhow::Result<()> {
    let mut config = None;
    let mut trust_project = false;
    let mut parser = lexopt::Parser::from_env();
    while let Some(argument) = parser.next()? {
        match argument {
            Short('V') | Long("version") => {
                println!("aox-acp {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            Short('h') | Long("help") => {
                println!("Usage: aox-acp [--config PATH] [--trust-project]");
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
    runtime.block_on(run(Options {
        config,
        trust_project,
    }))
}
