use serde::{Deserialize, Serialize};

use crate::attachment::{FileAttachmentRef, ImageAttachmentRef};
use crate::id::ToolCallId;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum ContentBlock {
    Text {
        text: String,
    },
    Reasoning {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
    },
    Image {
        source: String,
        media_type: String,
    },
    File {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        media_type: Option<String>,
    },
    /// A durable, normalized image stored by content address.
    ImageRef {
        attachment: ImageAttachmentRef,
    },
    /// A durable, verbatim file stored by content address.
    FileRef {
        attachment: FileAttachmentRef,
    },
    /// An inline base64-encoded document (e.g., PDF) for native document models.
    Document {
        data: String,
        media_type: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    ToolCall {
        id: ToolCallId,
        name: String,
        arguments: String,
    },
}

impl ContentBlock {
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }

    #[must_use]
    pub fn reasoning(text: impl Into<String>) -> Self {
        Self::Reasoning {
            text: text.into(),
            signature: None,
        }
    }

    #[must_use]
    pub fn is_text(&self) -> bool {
        matches!(self, Self::Text { .. })
    }

    /// Whether this block carries an image, inline or content-addressed.
    #[must_use]
    pub fn is_image(&self) -> bool {
        matches!(self, Self::Image { .. } | Self::ImageRef { .. })
    }

    /// Whether this block carries a file, path-based or content-addressed.
    #[must_use]
    pub fn is_file(&self) -> bool {
        matches!(self, Self::File { .. } | Self::FileRef { .. })
    }

    /// Whether this block carries an inline document payload.
    #[must_use]
    pub fn is_document(&self) -> bool {
        matches!(self, Self::Document { .. })
    }

    #[must_use]
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text { text } => Some(text),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ToolErrorInfo {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub code: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message: String,
    #[serde(default)]
    pub retryable: bool,
}

impl ToolErrorInfo {
    #[must_use]
    pub fn new(code: crate::ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code: code.as_str().to_string(),
            message: message.into(),
            retryable: false,
        }
    }

    /// Decodes a persisted code. Logs written by another build may carry a
    /// code this build does not know, so the wire stays a string.
    #[must_use]
    pub fn error_code(&self) -> Option<crate::ErrorCode> {
        crate::ErrorCode::parse(&self.code)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolResult {
    pub call_id: ToolCallId,
    pub content: Vec<ContentBlock>,
    pub is_error: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meta: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ToolErrorInfo>,
    /// Frozen structured value validated against the tool's output schema.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical: Option<serde_json::Value>,
}

impl ToolResult {
    #[must_use]
    pub fn text(call_id: ToolCallId, text: impl Into<String>, is_error: bool) -> Self {
        Self {
            call_id,
            content: vec![ContentBlock::text(text)],
            is_error,
            meta: None,
            error: None,
            canonical: None,
        }
    }

    #[must_use]
    pub fn error(call_id: ToolCallId, code: crate::ErrorCode, message: impl Into<String>) -> Self {
        let message = message.into();
        Self {
            call_id,
            content: vec![ContentBlock::text(message.clone())],
            is_error: true,
            meta: None,
            error: Some(ToolErrorInfo::new(code, message)),
            canonical: None,
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.content.is_empty()
    }

    #[must_use]
    pub fn text_content(&self) -> String {
        self.content
            .iter()
            .filter_map(ContentBlock::as_text)
            .collect::<Vec<_>>()
            .join("")
    }
}
