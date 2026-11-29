use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::id::{ApprovalId, ToolCallId};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    /// Auto-approves ordinary, workspace-bounded calls. This is the V2 default.
    Auto,
    /// Manual mode: unlisted tools ask. Kept as an explicit opt-in.
    Default,
    AcceptEdits,
    Plan,
    BypassPermissions,
    DontAsk,
}

impl PermissionMode {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Default => "default",
            Self::AcceptEdits => "accept_edits",
            Self::Plan => "plan",
            Self::BypassPermissions => "bypass_permissions",
            Self::DontAsk => "dont_ask",
        }
    }

    /// Parses the snake_case name or its common camelCase spelling.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        let normalized = value.trim().to_ascii_lowercase().replace('-', "_");
        match normalized.as_str() {
            "auto" => Some(Self::Auto),
            "default" | "manual" | "ask" => Some(Self::Default),
            "accept_edits" | "acceptedits" => Some(Self::AcceptEdits),
            "plan" => Some(Self::Plan),
            "bypass_permissions" | "bypasspermissions" => Some(Self::BypassPermissions),
            "dont_ask" | "dontask" => Some(Self::DontAsk),
            _ => None,
        }
    }

    /// Higher values are more restrictive; embedded agents may only tighten
    /// the mode they inherit.
    #[must_use]
    pub fn strictness(self) -> u8 {
        match self {
            Self::BypassPermissions => 1,
            Self::Auto => 2,
            Self::AcceptEdits => 3,
            Self::Default => 4,
            Self::DontAsk => 5,
            Self::Plan => 6,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionBehavior {
    Allow,
    Ask,
    Deny,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PermissionDecision {
    Allow {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        updated_input: Option<Value>,
    },
    Ask {
        reason: String,
    },
    Deny {
        reason: String,
    },
    Passthrough,
}

impl PermissionDecision {
    #[must_use]
    pub fn allow() -> Self {
        Self::Allow {
            updated_input: None,
        }
    }

    #[must_use]
    pub fn ask(reason: impl Into<String>) -> Self {
        Self::Ask {
            reason: reason.into(),
        }
    }

    #[must_use]
    pub fn deny(reason: impl Into<String>) -> Self {
        Self::Deny {
            reason: reason.into(),
        }
    }

    #[must_use]
    pub fn behavior(&self) -> PermissionBehavior {
        match self {
            Self::Allow { .. } => PermissionBehavior::Allow,
            Self::Ask { .. } => PermissionBehavior::Ask,
            Self::Deny { .. } => PermissionBehavior::Deny,
            Self::Passthrough => PermissionBehavior::Allow,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub id: ApprovalId,
    pub call_id: ToolCallId,
    pub tool_name: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_preview: Option<Value>,
}

impl ApprovalRequest {
    #[must_use]
    pub fn new(
        call_id: ToolCallId,
        tool_name: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            id: ApprovalId::new(),
            call_id,
            tool_name: tool_name.into(),
            reason: reason.into(),
            input_preview: None,
        }
    }

    #[must_use]
    pub fn with_preview(mut self, input_preview: Value) -> Self {
        self.input_preview = Some(input_preview);
        self
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalOutcome {
    AllowedOnce,
    AllowedAlways,
    Rejected,
    Cancelled,
    Unavailable,
}

impl ApprovalOutcome {
    #[must_use]
    pub fn is_allowed(self) -> bool {
        matches!(self, Self::AllowedOnce | Self::AllowedAlways)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AbortReason {
    UserCancel,
    Interrupt,
    SiblingError,
    StreamingFallback,
    Disposed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiErrorClass {
    Retryable,
    Fallback,
    Fatal,
    Abort,
}
