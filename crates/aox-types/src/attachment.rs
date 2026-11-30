use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::ErrorCode;

/// Largest verbatim file accepted by the attachment store.
pub const MAX_ATTACHMENT_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// Content-addressed identity of one immutable stored object:
/// `sha256:<64 lowercase hex>`.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AttachmentId(String);

impl AttachmentId {
    #[must_use]
    pub fn from_digest_hex(hex: &str) -> Self {
        Self(format!("sha256:{}", hex.to_ascii_lowercase()))
    }

    /// Parses a canonical id. Anything but the exact `sha256:` prefix and 64
    /// lowercase hex digits is rejected.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        let hex = value.strip_prefix("sha256:")?;
        if hex.len() == 64
            && hex
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            Some(Self(value.to_string()))
        } else {
            None
        }
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn digest_hex(&self) -> &str {
        self.0.get("sha256:".len()..).unwrap_or_default()
    }

    #[must_use]
    pub fn is_valid(&self) -> bool {
        Self::parse(&self.0).is_some()
    }
}

impl fmt::Display for AttachmentId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct OriginalDimensions {
    pub width: u32,
    pub height: u32,
}

/// Durable reference to one normalized image. The identity is the digest of
/// the stored normalized bytes, never a filesystem path.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ImageAttachmentRef {
    pub attachment_id: AttachmentId,
    pub media_type: String,
    pub bytes: u64,
    pub width: u32,
    pub height: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_dimensions: Option<OriginalDimensions>,
}

/// Durable reference to one verbatim stored file.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FileAttachmentRef {
    pub attachment_id: AttachmentId,
    pub name: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AttachmentError {
    pub code: ErrorCode,
    pub message: String,
}

impl AttachmentError {
    #[must_use]
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for AttachmentError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.message)
    }
}

impl std::error::Error for AttachmentError {}
