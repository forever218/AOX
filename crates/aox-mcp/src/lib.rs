//! Minimal Model Context Protocol client with stdio transport.
#![forbid(unsafe_code)]

mod approval;
mod client;
mod config;
mod http;
mod manager;
mod protocol;
mod tool;
mod transport;
mod ws;

pub use approval::{default_approval_store, server_digest, ApprovalError, McpApprovalStore};
pub use client::{
    McpCallResult, McpClient, PromptArgumentInfo, PromptInfo, ResourceInfo, ResourceTemplateInfo,
};
pub use config::ServerConfig;
pub use manager::{McpManager, McpServerStatus};
pub use tool::{McpResourceTool, McpTool};
