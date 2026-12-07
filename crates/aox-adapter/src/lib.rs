//! Shared configuration and JSON-RPC framing for AOX automation adapters.
#![forbid(unsafe_code)]

pub mod config;
pub mod protocol;

pub use config::{apply_mcp_servers, Loader};
pub use protocol::{
    error, notification, parse_line, read_limited, request, resolve_workspace_path, result,
    Incoming, InflightRequests, RequestGuard, RpcError, INTERNAL_ERROR, INVALID_PARAMS,
    MAX_LINE_BYTES, METHOD_NOT_FOUND, REQUEST_CANCELLED,
};
