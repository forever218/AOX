//! ACP v1 automation server over JSON-RPC stdio.
#![forbid(unsafe_code)]

mod server;

pub use server::{run, Options};
