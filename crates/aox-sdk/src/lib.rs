//! SDK JSON-RPC automation server over stdio.
#![forbid(unsafe_code)]

mod commands;
mod server;

pub use server::{run, Options};
