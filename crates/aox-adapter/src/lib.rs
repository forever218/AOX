//! Shared configuration and JSON-RPC framing for AOX automation adapters.
#![forbid(unsafe_code)]

pub mod config;
pub mod protocol;

pub use config::{apply_mcp_servers, Loader};
pub use protocol::{
    error, notification, parse_line, request, result, Incoming, RpcError, INTERNAL_ERROR,
    INVALID_PARAMS, METHOD_NOT_FOUND,
};
