//! Permission rules, safety checks, and approval contracts.
#![forbid(unsafe_code)]

mod approval;
mod classifier;
mod engine;
mod path;
mod rules;
mod shell;
mod suggest;

pub use aox_types::PermissionBehavior;
pub use approval::{Answerer, ApprovalPolicy, ApprovalService, AutoAnswerer};
pub use classifier::{
    RiskAction, RiskAssessment, RiskCategory, RiskClassifier, RiskLevel, RiskRequest, RiskSignal,
    ASK_THRESHOLD, DENY_THRESHOLD, RISK_CONTRACT_VERSION,
};
pub use engine::{
    PolicyEngine, AUTO_FALLBACK_RECOVERY_WINDOW, AUTO_MAX_CONSECUTIVE_DENIALS,
    AUTO_MAX_TOTAL_DENIALS,
};
pub use path::{PathAccess, PathPolicy};
pub use rules::{content_matches, PermissionRule, PermissionRuleSource, RuleParseError, RuleSet};
pub use shell::ShellPolicy;
pub use suggest::{session_rule, suggest_rule, turn_rule};

use aox_types::{PermissionDecision, PermissionMode};
use serde_json::Value;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SafetyVerdict {
    Allow,
    Ask(String),
    AskProtected(String),
    Deny(String),
}

/// A decision made by the permission engine or Auto classifier. `signals` are
/// stable `code:weight` or mode/rule tags; `source` identifies the deciding
/// mechanism (`rule:*`, `plan`, `self_check`, `interaction`, `safety`,
/// `auto_classifier`, `auto_fallback`, `mode:*`), and `fallback` marks a
/// prompt caused by repeated classifier denials rather than this request's
/// own signals.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AutoAudit {
    pub behavior: PermissionBehavior,
    pub signals: Vec<String>,
    pub fallback: bool,
    /// The matched rule or decision reason, when one exists.
    pub rule: Option<String>,
    /// The policy source (`rule:<layer>`, `plan`, `self_check`, `auto_classifier`, ...).
    pub source: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PolicyToolCapabilities {
    pub read_only: bool,
    pub destructive: bool,
    pub open_world: bool,
}

impl Default for PolicyToolCapabilities {
    fn default() -> Self {
        Self {
            read_only: false,
            destructive: true,
            open_world: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PolicyRequest {
    pub tool_name: String,
    pub input: Value,
    pub cwd: String,
    pub content: Option<String>,
    pub self_check: PermissionDecision,
    pub requires_interaction: bool,
    pub safety: Option<SafetyVerdict>,
    pub capabilities: PolicyToolCapabilities,
}

impl PolicyRequest {
    #[must_use]
    pub fn new(tool_name: impl Into<String>, input: Value, cwd: impl Into<String>) -> Self {
        Self {
            tool_name: tool_name.into(),
            input,
            cwd: cwd.into(),
            content: None,
            self_check: PermissionDecision::Passthrough,
            requires_interaction: false,
            safety: None,
            capabilities: PolicyToolCapabilities::default(),
        }
    }

    #[must_use]
    pub fn with_tool_capabilities(mut self, capabilities: PolicyToolCapabilities) -> Self {
        self.capabilities = capabilities;
        self
    }

    #[must_use]
    pub fn with_content(mut self, content: impl Into<String>) -> Self {
        self.content = Some(content.into());
        self
    }

    #[must_use]
    pub fn with_self_check(mut self, decision: PermissionDecision) -> Self {
        self.self_check = decision;
        self
    }

    #[must_use]
    pub fn requires_interaction(mut self) -> Self {
        self.requires_interaction = true;
        self
    }

    #[must_use]
    pub fn with_safety(mut self, safety: SafetyVerdict) -> Self {
        self.safety = Some(safety);
        self
    }
}

pub trait Policy: Send + Sync {
    fn check(&self, request: &PolicyRequest) -> PermissionDecision;

    /// Returns the decision together with an Auto audit when the engine made
    /// a gray-zone decision itself.
    fn decision_with_audit(
        &self,
        request: &PolicyRequest,
    ) -> (PermissionDecision, Option<AutoAudit>) {
        (self.check(request), None)
    }

    fn add_rule(&self, _rule: PermissionRule) {}

    fn shared_rules(&self) -> Option<std::sync::Arc<std::sync::RwLock<RuleSet>>> {
        None
    }

    fn clear_turn_rules(&self) {}

    fn replace_policy_rules(&self, _rules: Vec<PermissionRule>) {}

    fn set_mode(&self, _mode: PermissionMode) {}

    /// The mode this policy enforces, when it exposes one.
    fn mode(&self) -> Option<PermissionMode> {
        None
    }

    fn set_working_directory(&self, _workspace: &std::path::Path) {}

    /// Replaces the additional directories granted workspace access.
    fn set_additional_directories(&self, _roots: &[std::path::PathBuf]) {}

    fn additional_directories(&self) -> Vec<std::path::PathBuf> {
        Vec::new()
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct AllowAllPolicy;

impl Policy for AllowAllPolicy {
    fn check(&self, _request: &PolicyRequest) -> PermissionDecision {
        PermissionDecision::allow()
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct DenyAllPolicy;

impl Policy for DenyAllPolicy {
    fn check(&self, _request: &PolicyRequest) -> PermissionDecision {
        PermissionDecision::deny("denied by test policy")
    }
}
