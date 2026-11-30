//! Canonical digests recorded in request headers.

use aox_types::ToolSchema;
use sha2::{Digest, Sha256};

/// SHA-256 hex of the cached system-prompt prefix. The agent passes the text
/// up to the cache boundary, or the whole text when no dynamic section follows.
#[must_use]
pub fn system_digest(text: &str) -> String {
    digest_bytes(text.as_bytes())
}

/// SHA-256 hex of the compact JSON encoding of the full tool schemas in
/// request order. The header persists the same schemas, so a verifier can
/// recompute this from the log.
#[must_use]
pub fn tools_digest(tools: &[ToolSchema]) -> String {
    serde_json::to_vec(tools).map_or_else(|_| String::new(), |bytes| digest_bytes(&bytes))
}

/// SHA-256 hex of arbitrary text. Context snapshots use it as the item digest
/// so a delta compares content without storing the text twice.
#[must_use]
pub fn text_digest(text: &str) -> String {
    digest_bytes(text.as_bytes())
}

fn digest_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}
