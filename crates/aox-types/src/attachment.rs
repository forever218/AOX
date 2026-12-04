use std::fmt;

use serde::{Deserialize, Serialize};

use crate::error::ErrorCode;

/// Largest verbatim file accepted by the attachment store.
pub const MAX_ATTACHMENT_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// Most host-provided context attachments rendered into one request.
pub const MAX_CONTEXT_ATTACHMENTS: usize = 16;
/// Byte budget for rendered host-provided context attachments.
pub const MAX_CONTEXT_ATTACHMENT_BYTES: usize = 32 * 1024;

/// Where a host-provided context attachment came from. The reference exposes
/// these as distinct request inputs; AOX renders them as bounded text blocks.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentSource {
    MentionedFile,
    IdeSelection,
    Diagnostics,
    ChangedFile,
    TaskStatus,
}

impl AttachmentSource {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::MentionedFile => "mentioned file",
            Self::IdeSelection => "IDE selection",
            Self::Diagnostics => "diagnostics",
            Self::ChangedFile => "changed file",
            Self::TaskStatus => "task status",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContextAttachment {
    pub source: AttachmentSource,
    pub label: String,
    pub text: String,
}

/// Renders attachments in source order under one budget, dropping whole
/// entries rather than cutting a file in the middle.
#[must_use]
pub fn render_context_attachments(attachments: &[ContextAttachment]) -> String {
    let mut output = String::new();
    for attachment in attachments.iter().take(MAX_CONTEXT_ATTACHMENTS) {
        let header = format!(
            "\n[{}] {}\n",
            attachment.source.label(),
            attachment.label.trim()
        );
        if attachment.text.trim().is_empty() {
            continue;
        }
        if output.len() + header.len() + attachment.text.len() > MAX_CONTEXT_ATTACHMENT_BYTES {
            output.push_str("\n[context attachments truncated]\n");
            break;
        }
        output.push_str(&header);
        output.push_str(attachment.text.trim_end());
        output.push('\n');
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_attachment_source_renders_its_label() {
        let attachments = [
            AttachmentSource::MentionedFile,
            AttachmentSource::IdeSelection,
            AttachmentSource::Diagnostics,
            AttachmentSource::ChangedFile,
            AttachmentSource::TaskStatus,
        ]
        .into_iter()
        .map(|source| ContextAttachment {
            source,
            label: "item".to_string(),
            text: "body".to_string(),
        })
        .collect::<Vec<_>>();
        let rendered = render_context_attachments(&attachments);
        for source in attachments.iter() {
            assert!(
                rendered.contains(&format!("[{}] item", source.source.label())),
                "missing {}",
                source.source.label()
            );
        }
    }

    #[test]
    fn the_renderer_is_bounded_and_keeps_whole_entries() {
        let attachment = ContextAttachment {
            source: AttachmentSource::MentionedFile,
            label: "large".to_string(),
            text: "x".repeat(MAX_CONTEXT_ATTACHMENT_BYTES),
        };
        let rendered = render_context_attachments(&[attachment]);
        assert!(rendered.len() <= MAX_CONTEXT_ATTACHMENT_BYTES + 64);
        assert!(rendered.contains("context attachments truncated"));
    }
}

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
