//! Action vocabulary shared by renderers. An action descriptor names what can
//! be activated; an action reference binds it to one target. Rendering types
//! and key codes never appear here.

use std::fmt;

use aox_types::{ApprovalId, JobId, ScheduleId, SessionId, ToolCallId};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub struct ActionId(String);

impl ActionId {
    #[must_use]
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for ActionId {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl fmt::Display for ActionId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ActionDescriptor {
    pub id: ActionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Stable i18n key; renderers resolve it in their locale.
    pub label_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut: Option<String>,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled_reason: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ActionPayload {
    #[default]
    None,
    Approval {
        id: ApprovalId,
    },
    Question {
        call: ToolCallId,
    },
    Session {
        id: SessionId,
    },
    Model {
        provider: String,
        model: String,
    },
    Job {
        id: JobId,
    },
    Schedule {
        id: ScheduleId,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ActionRef {
    pub id: ActionId,
    #[serde(default)]
    pub payload: ActionPayload,
}

impl ActionRef {
    #[must_use]
    pub fn new(id: impl Into<ActionId>) -> Self {
        Self {
            id: id.into(),
            payload: ActionPayload::None,
        }
    }

    #[must_use]
    pub fn with_payload(id: impl Into<ActionId>, payload: ActionPayload) -> Self {
        Self {
            id: id.into(),
            payload,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_refs_round_trip_with_a_bound_target() {
        let reference = ActionRef::with_payload(
            "model.select",
            ActionPayload::Model {
                provider: "work".to_string(),
                model: "sonnet".to_string(),
            },
        );
        let encoded = serde_json::to_string(&reference).unwrap();
        let decoded: ActionRef = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, reference);
    }

    #[test]
    fn descriptors_carry_availability_reasons() {
        let descriptor = ActionDescriptor {
            id: ActionId::new("model.select"),
            group: Some("model".to_string()),
            label_key: "action-model-picker".to_string(),
            shortcut: Some("Alt+M".to_string()),
            enabled: false,
            disabled_reason: Some("no models".to_string()),
        };
        assert_eq!(descriptor.id.as_str(), "model.select");
        assert!(!descriptor.enabled);
    }
}
