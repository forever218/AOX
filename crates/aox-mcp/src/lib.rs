//! Minimal Model Context Protocol client with stdio transport.
#![forbid(unsafe_code)]

mod approval;
mod client;
mod config;
mod credentials;
mod http;
mod manager;
mod oauth;
mod preset;
mod protocol;
mod tool;
mod transport;
mod ws;

pub use approval::{default_approval_store, server_digest, ApprovalError, McpApprovalStore};
pub use client::{
    ElicitationAction, ElicitationHandler, ElicitationResult, McpCallResult, McpClient,
    PromptArgumentInfo, PromptInfo, ResourceInfo, ResourceTemplateInfo, SamplingHandler,
};
pub use config::{OAuthConfig, ServerConfig, DEFAULT_OAUTH_REQUEST_TIMEOUT, DEFAULT_OAUTH_TIMEOUT};
pub use manager::{McpManager, McpProbeView, McpServerState, McpServerStatus};
pub use oauth::{
    challenge_scopes, default_oauth_store, validate_oauth_url, OAuthAttempt, OAuthAttemptView,
    OAuthError, OAuthPhase, OAuthStore,
};
pub use preset::{browser_server, BROWSER_SERVER_NAME};
pub use tool::{McpResourceTool, McpTool};
