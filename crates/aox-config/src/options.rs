//! Stable metadata for runtime-adjustable core options. Values live in the
//! runtime; this module only describes how a UI may present and validate them.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingKind {
    Bool,
    Integer,
    Text,
    Enum,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingHot {
    /// Applied at the next step or turn boundary.
    Live,
    /// Requires a new session or process.
    Restart,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingDescriptor {
    pub key: &'static str,
    pub group: &'static str,
    pub label_key: &'static str,
    pub description_key: &'static str,
    pub kind: SettingKind,
    pub hot: SettingHot,
    pub choices: &'static [&'static str],
    pub min: Option<i64>,
    pub max: Option<i64>,
    pub advanced: bool,
}

pub const SETTINGS: &[SettingDescriptor] = &[
    SettingDescriptor {
        key: "agent.max_steps",
        group: "agent",
        label_key: "settings-max-steps",
        description_key: "settings-max-steps-desc",
        kind: SettingKind::Integer,
        hot: SettingHot::Live,
        choices: &[],
        min: Some(0),
        max: Some(10_000),
        advanced: false,
    },
    SettingDescriptor {
        key: "agent.max_retries",
        group: "agent",
        label_key: "settings-max-retries",
        description_key: "settings-max-retries-desc",
        kind: SettingKind::Integer,
        hot: SettingHot::Live,
        choices: &[],
        min: Some(0),
        max: Some(100),
        advanced: false,
    },
    SettingDescriptor {
        key: "agent.idle_timeout_ms",
        group: "agent",
        label_key: "settings-idle-timeout",
        description_key: "settings-idle-timeout-desc",
        kind: SettingKind::Integer,
        hot: SettingHot::Live,
        choices: &[],
        min: Some(0),
        max: None,
        advanced: true,
    },
    SettingDescriptor {
        key: "agent.system_prompt",
        group: "prompt",
        label_key: "settings-system-prompt",
        description_key: "settings-system-prompt-desc",
        kind: SettingKind::Text,
        hot: SettingHot::Live,
        choices: &[],
        min: None,
        max: None,
        advanced: true,
    },
    SettingDescriptor {
        key: "agent.sandbox_mode",
        group: "agent",
        label_key: "settings-sandbox-mode",
        description_key: "settings-sandbox-mode-desc",
        kind: SettingKind::Enum,
        hot: SettingHot::Live,
        choices: &["read_only", "workspace_write", "danger_full_access"],
        min: None,
        max: None,
        advanced: true,
    },
    SettingDescriptor {
        key: "compaction.enabled",
        group: "compaction",
        label_key: "settings-compaction-enabled",
        description_key: "settings-compaction-enabled-desc",
        kind: SettingKind::Bool,
        hot: SettingHot::Live,
        choices: &[],
        min: None,
        max: None,
        advanced: false,
    },
    SettingDescriptor {
        key: "compaction.trigger_tokens",
        group: "compaction",
        label_key: "settings-compaction-trigger",
        description_key: "settings-compaction-trigger-desc",
        kind: SettingKind::Integer,
        hot: SettingHot::Live,
        choices: &[],
        min: Some(1),
        max: None,
        advanced: true,
    },
    SettingDescriptor {
        key: "compaction.retain_percent",
        group: "compaction",
        label_key: "settings-compaction-retain",
        description_key: "settings-compaction-retain-desc",
        kind: SettingKind::Integer,
        hot: SettingHot::Live,
        choices: &[],
        min: Some(1),
        max: Some(99),
        advanced: true,
    },
    SettingDescriptor {
        key: "compaction.max_summary_tokens",
        group: "compaction",
        label_key: "settings-compaction-summary",
        description_key: "settings-compaction-summary-desc",
        kind: SettingKind::Integer,
        hot: SettingHot::Live,
        choices: &[],
        min: Some(1),
        max: None,
        advanced: true,
    },
    SettingDescriptor {
        key: "permissions.mode",
        group: "permissions",
        label_key: "settings-permission",
        description_key: "settings-permission-desc",
        kind: SettingKind::Enum,
        hot: SettingHot::Live,
        choices: &[
            "auto",
            "default",
            "accept_edits",
            "plan",
            "bypass_permissions",
            "dont_ask",
        ],
        min: None,
        max: None,
        advanced: false,
    },
    SettingDescriptor {
        key: "permissions.bypass.acknowledged",
        group: "permissions",
        label_key: "settings-bypass-acknowledged",
        description_key: "settings-bypass-acknowledged-desc",
        kind: SettingKind::Bool,
        hot: SettingHot::Live,
        choices: &[],
        min: None,
        max: None,
        advanced: true,
    },
];

#[must_use]
pub fn setting(key: &str) -> Option<&'static SettingDescriptor> {
    SETTINGS.iter().find(|descriptor| descriptor.key == key)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn option_keys_are_unique_and_typed() {
        let mut keys = BTreeSet::new();
        for descriptor in SETTINGS {
            assert!(keys.insert(descriptor.key), "duplicate {}", descriptor.key);
            assert!(!descriptor.label_key.is_empty());
            if descriptor.kind == SettingKind::Enum {
                assert!(!descriptor.choices.is_empty());
            }
            if let (Some(min), Some(max)) = (descriptor.min, descriptor.max) {
                assert!(min <= max, "{}", descriptor.key);
            }
        }
        assert_eq!(setting("agent.max_steps").unwrap().group, "agent");
        assert_eq!(setting("agent.max_steps").unwrap().min, Some(0));
        assert_eq!(setting("agent.max_steps").unwrap().max, Some(10_000));
        let sandbox = setting("agent.sandbox_mode").unwrap();
        assert_eq!(sandbox.kind, SettingKind::Enum);
        assert_eq!(sandbox.hot, SettingHot::Live);
        assert_eq!(
            sandbox.choices,
            &["read_only", "workspace_write", "danger_full_access"]
        );
        let bypass_ack = setting("permissions.bypass.acknowledged").unwrap();
        assert_eq!(bypass_ack.kind, SettingKind::Bool);
        assert_eq!(bypass_ack.hot, SettingHot::Live);
        assert!(bypass_ack.advanced);
        assert!(setting("missing").is_none());
    }
}
