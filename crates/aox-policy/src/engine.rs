use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use aox_types::{redact_secrets, PermissionBehavior, PermissionDecision, PermissionMode};
use serde_json::Value;

use crate::classifier::{RiskAction, RiskClassifier, RiskRequest};
use crate::path::PathPolicy;
use crate::rules::{content_matches, tool_matches, PermissionRule, PermissionRuleSource, RuleSet};
use crate::shell::ShellPolicy;
use crate::{AutoAudit, Policy, PolicyRequest, SafetyVerdict};

pub const AUTO_MAX_CONSECUTIVE_DENIALS: u32 = 3;
pub const AUTO_MAX_TOTAL_DENIALS: u32 = 20;
pub const AUTO_FALLBACK_RECOVERY_WINDOW: u32 = 3;

#[derive(Debug)]
struct AutoState {
    consecutive_denials: u32,
    total_denials: u32,
    fallback: bool,
    recovery_allows: u32,
    recovery_window: u32,
}

impl Default for AutoState {
    fn default() -> Self {
        Self {
            consecutive_denials: 0,
            total_denials: 0,
            fallback: false,
            recovery_allows: 0,
            recovery_window: AUTO_FALLBACK_RECOVERY_WINDOW,
        }
    }
}

impl AutoState {
    fn allow(&mut self) {
        self.consecutive_denials = 0;
        if self.fallback {
            self.recovery_allows = self.recovery_allows.saturating_add(1);
            if self.recovery_allows >= self.recovery_window {
                self.fallback = false;
                self.total_denials = 0;
                self.recovery_allows = 0;
            }
        }
    }

    fn deny(&mut self) {
        self.consecutive_denials = self.consecutive_denials.saturating_add(1);
        self.total_denials = self.total_denials.saturating_add(1);
        self.recovery_allows = 0;
        if self.consecutive_denials >= AUTO_MAX_CONSECUTIVE_DENIALS
            || self.total_denials >= AUTO_MAX_TOTAL_DENIALS
        {
            self.fallback = true;
        }
    }

    fn reset(&mut self) {
        self.consecutive_denials = 0;
        self.total_denials = 0;
        self.fallback = false;
        self.recovery_allows = 0;
    }
}

#[derive(Clone, Debug)]
pub struct PolicyEngine {
    mode: Arc<RwLock<PermissionMode>>,
    rules: Arc<RwLock<RuleSet>>,
    path: PathPolicy,
    shell: ShellPolicy,
    auto: Arc<Mutex<AutoState>>,
}

impl Default for PolicyEngine {
    fn default() -> Self {
        Self::new(PermissionMode::Auto, RuleSet::default(), ".")
    }
}

impl PolicyEngine {
    #[must_use]
    pub fn new(mode: PermissionMode, rules: RuleSet, workspace: impl Into<PathBuf>) -> Self {
        Self::with_shared_rules(mode, Arc::new(RwLock::new(rules)), workspace)
    }

    #[must_use]
    pub fn with_shared_rules(
        mode: PermissionMode,
        rules: Arc<RwLock<RuleSet>>,
        workspace: impl Into<PathBuf>,
    ) -> Self {
        Self {
            mode: Arc::new(RwLock::new(mode)),
            rules,
            path: PathPolicy::new(workspace),
            shell: ShellPolicy,
            auto: Arc::new(Mutex::new(AutoState::default())),
        }
    }

    #[must_use]
    pub fn shared_rules(&self) -> Arc<RwLock<RuleSet>> {
        self.rules.clone()
    }

    #[must_use]
    pub fn with_auto_recovery_window(self, window: u32) -> Self {
        self.auto
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .recovery_window = window;
        self
    }

    #[must_use]
    pub fn mode(&self) -> PermissionMode {
        *self
            .mode
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[must_use]
    pub fn rules(&self) -> RuleSet {
        self.rules
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn add_rule(&self, rule: PermissionRule) {
        let mut rules = self
            .rules
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if rule.behavior == PermissionBehavior::Allow {
            rules.remove_asks_covered_by(
                rule.source.priority(),
                &rule.tool,
                rule.content.as_deref(),
            );
        }
        rules.add(rule);
    }

    fn safety_for(&self, request: &PolicyRequest) -> SafetyVerdict {
        if let Some(safety) = &request.safety {
            return safety.clone();
        }
        let cwd = Path::new(&request.cwd);
        match request.tool_name.as_str() {
            "shell" => {
                let command = shell_command(request).unwrap_or_default();
                let workspace = self.path.workspace();
                let roots = self.path.roots();
                self.shell
                    .check_with_roots(command, cwd, &workspace, &roots)
            }
            "read_file" | "list_dir" | "read_pdf" | "read_notebook" => {
                let Some(path) = path_argument(&request.input) else {
                    return SafetyVerdict::Deny("read tool requires a path".to_string());
                };
                self.path.check_read(Path::new(path), cwd)
            }
            "glob" | "grep" => {
                let path = path_argument(&request.input).unwrap_or(".");
                self.path.check_read(Path::new(path), cwd)
            }
            "lsp" => match path_argument(&request.input) {
                Some(path) => self.path.check_read(Path::new(path), cwd),
                None => SafetyVerdict::Allow,
            },
            "write_file" | "edit_file" | "edit_notebook" | "delete_file" => {
                let Some(path) = path_argument(&request.input) else {
                    return SafetyVerdict::Deny("write tool requires a path".to_string());
                };
                self.path.check_write(Path::new(path), cwd)
            }
            _ => SafetyVerdict::Allow,
        }
    }

    fn is_write_safety_request(&self, request: &PolicyRequest) -> bool {
        if matches!(
            request.tool_name.as_str(),
            "write_file" | "edit_file" | "edit_notebook" | "delete_file"
        ) {
            return true;
        }
        if request.tool_name == "shell" {
            let command = shell_command(request).unwrap_or_default();
            return !self.shell.is_read_only_command(command);
        }
        !matches!(
            request.tool_name.as_str(),
            "read_file" | "list_dir" | "glob" | "grep"
        ) && !request.capabilities.read_only
    }

    fn matching_rules<'a>(
        &self,
        rules: &'a RuleSet,
        request: &PolicyRequest,
    ) -> Vec<&'a PermissionRule> {
        if is_path_tool(&request.tool_name) {
            if let Some(content) = request
                .content
                .as_deref()
                .or_else(|| path_argument(&request.input))
            {
                let workspace = absolute_workspace(&self.path.workspace(), &request.cwd);
                let values = path_values(&request.cwd, &workspace, content);
                return rules
                    .rules()
                    .iter()
                    .filter(|rule| {
                        if !tool_matches(&rule.tool, &request.tool_name) {
                            return false;
                        }
                        match rule.content.as_deref() {
                            None => true,
                            Some(pattern) => {
                                let patterns = path_values(&request.cwd, &workspace, pattern);
                                patterns.iter().any(|pattern| {
                                    values.iter().any(|value| content_matches(pattern, value))
                                })
                            }
                        }
                    })
                    .collect();
            }
        }
        if request.tool_name == "shell" {
            let command = shell_command(request).map(str::trim);
            return rules
                .rules()
                .iter()
                .filter(|rule| {
                    if !tool_matches(&rule.tool, &request.tool_name) {
                        return false;
                    }
                    match (rule.content.as_deref(), command) {
                        (None, _) => true,
                        (Some(pattern), Some(value)) => {
                            if rule.behavior == PermissionBehavior::Allow
                                && pattern.contains('*')
                                && crate::rules::contains_compound_separator(value)
                            {
                                false
                            } else {
                                shell_content_matches(pattern, value)
                            }
                        }
                        (Some(_), None) => false,
                    }
                })
                .collect();
        }
        rules.matching(&request.tool_name, request.content.as_deref())
    }

    fn restricted_shell_rules<'a>(
        &self,
        rules: &'a RuleSet,
        command: &str,
    ) -> Vec<&'a PermissionRule> {
        let candidates = shell_rule_candidates(command);
        rules
            .rules()
            .iter()
            .filter(|rule| {
                rule.tool == "shell"
                    && matches!(
                        rule.behavior,
                        PermissionBehavior::Deny | PermissionBehavior::Ask
                    )
                    && match rule.content.as_deref() {
                        None => true,
                        Some(pattern) => candidates
                            .iter()
                            .any(|value| shell_content_matches(pattern, value)),
                    }
            })
            .collect()
    }

    fn finalize(&self, decision: PermissionDecision) -> PermissionDecision {
        if self.mode() == PermissionMode::DontAsk {
            if let PermissionDecision::Ask { reason } = decision {
                return PermissionDecision::deny(reason);
            }
        }
        decision
    }
}

impl PolicyEngine {
    fn finalize_decision(
        &self,
        decision: PermissionDecision,
        source: impl Into<String>,
        rule: Option<String>,
        signals: Vec<String>,
        fallback: bool,
    ) -> (PermissionDecision, AutoAudit) {
        let decision = self.finalize(decision);
        let behavior = decision.behavior();
        let rule = rule.or_else(|| decision_reason(&decision));
        (
            decision,
            AutoAudit {
                behavior,
                signals,
                fallback,
                rule,
                source: Some(source.into()),
            },
        )
    }

    fn evaluate(&self, request: &PolicyRequest) -> (PermissionDecision, Option<AutoAudit>) {
        let (mut decision, audit) = self.decide(request);
        if let PermissionDecision::Allow {
            updated_input: None,
        } = decision
        {
            if let PermissionDecision::Allow {
                updated_input: Some(updated),
            } = &request.self_check
            {
                decision = PermissionDecision::Allow {
                    updated_input: Some(updated.clone()),
                };
            }
        }
        (decision, Some(audit))
    }

    fn decide(&self, request: &PolicyRequest) -> (PermissionDecision, AutoAudit) {
        let mode = self.mode();
        let command = shell_command(request);
        let rules = self
            .rules
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let matching = self.matching_rules(&rules, request);
        let restricted = if request.tool_name == "shell" {
            self.restricted_shell_rules(&rules, command.unwrap_or_default())
        } else {
            Vec::new()
        };

        // 1. Explicit Deny rules (all sources, highest priority wins).
        if let Some(rule) = matching
            .iter()
            .chain(restricted.iter())
            .copied()
            .filter(|rule| rule.behavior == PermissionBehavior::Deny)
            .max_by_key(|rule| rule.source.priority())
        {
            return self.finalize_decision(
                PermissionDecision::deny("denied by rule"),
                format!("rule:{}", rule_source_name(rule.source)),
                Some(rule.text.clone()),
                vec!["rule.deny".to_string()],
                false,
            );
        }

        // 2. Plan mode mutation blocks.
        let write_tool = matches!(
            request.tool_name.as_str(),
            "write_file" | "edit_file" | "edit_notebook" | "delete_file"
        );
        if mode == PermissionMode::Plan
            && (write_tool
                || request.tool_name == "memory_write"
                || request.tool_name == "memory_delete"
                || request.tool_name == "shell"
                || request.capabilities.destructive
                || request.capabilities.open_world)
        {
            return self.finalize_decision(
                PermissionDecision::deny("plan mode blocks mutations"),
                "plan",
                None,
                vec!["mode:plan".to_string()],
                false,
            );
        }

        // 3. Tool-level Ask rules (bypassed in BypassPermissions unless Policy).
        // Non-Policy tool-level Ask yields to a higher-priority or content-scoped
        // explicit Allow rule of equal/higher priority so narrow session allows
        // can coexist with a broad Ask rule.
        if let Some(rule) = matching
            .iter()
            .chain(restricted.iter())
            .copied()
            .filter(|rule| rule.behavior == PermissionBehavior::Ask && rule.content.is_none())
            .filter(|rule| {
                mode != PermissionMode::BypassPermissions
                    || rule.source == PermissionRuleSource::Policy
            })
            .max_by_key(|rule| rule.source.priority())
        {
            let overridden_by_allow = rule.source != PermissionRuleSource::Policy
                && matching.iter().copied().any(|allow| {
                    allow.behavior == PermissionBehavior::Allow
                        && allow.source != PermissionRuleSource::Default
                        && (allow.source.priority() > rule.source.priority()
                            || (allow.source.priority() == rule.source.priority()
                                && allow.content.is_some()))
                });
            if !overridden_by_allow {
                return self.finalize_decision(
                    PermissionDecision::ask("tool requires approval"),
                    format!("rule:{}", rule_source_name(rule.source)),
                    Some(rule.text.clone()),
                    vec!["rule.ask".to_string()],
                    false,
                );
            }
        }

        // 4. Hard safety blocks (SafetyVerdict::Deny).
        let safety = self.safety_for(request);
        if let SafetyVerdict::Deny(reason) = &safety {
            return self.finalize_decision(
                PermissionDecision::deny(reason.clone()),
                "safety",
                None,
                vec!["safety".to_string()],
                false,
            );
        }

        // 5. self_check & requires_interaction.
        if let PermissionDecision::Deny { reason } = &request.self_check {
            return self.finalize_decision(
                PermissionDecision::deny(reason.clone()),
                "self_check",
                None,
                vec!["self_check".to_string()],
                false,
            );
        }
        if request.requires_interaction {
            return self.finalize_decision(
                PermissionDecision::ask("tool requires interaction"),
                "interaction",
                None,
                vec!["interaction".to_string()],
                false,
            );
        }
        if let PermissionDecision::Ask { reason } = &request.self_check {
            if mode != PermissionMode::BypassPermissions {
                return self.finalize_decision(
                    PermissionDecision::ask(reason.clone()),
                    "self_check",
                    None,
                    vec!["self_check".to_string()],
                    false,
                );
            }
        }

        // 6. Content-scoped Ask rules (gated on non-Bypass or Policy).
        if let Some(rule) = matching
            .iter()
            .chain(restricted.iter())
            .copied()
            .filter(|rule| rule.behavior == PermissionBehavior::Ask && rule.content.is_some())
            .filter(|rule| {
                mode != PermissionMode::BypassPermissions
                    || rule.source == PermissionRuleSource::Policy
            })
            .max_by_key(|rule| rule.source.priority())
        {
            return self.finalize_decision(
                PermissionDecision::ask("content requires approval"),
                format!("rule:{}", rule_source_name(rule.source)),
                Some(rule.text.clone()),
                vec!["rule.ask".to_string()],
                false,
            );
        }

        // 7. Write-only SafetyVerdict::AskProtected (bypass-immune).
        if self.is_write_safety_request(request) {
            if let SafetyVerdict::AskProtected(reason) = &safety {
                return self.finalize_decision(
                    PermissionDecision::ask(reason.clone()),
                    "safety",
                    None,
                    vec!["safety.protected".to_string()],
                    false,
                );
            }
        }

        // 8. memory_write / memory_delete policy.
        if request.tool_name == "memory_delete" {
            return self.finalize_decision(
                PermissionDecision::allow(),
                "memory_policy",
                None,
                vec!["memory.allow".to_string()],
                false,
            );
        }
        if request.tool_name == "memory_write" || is_memory_write(request, &self.path.workspace()) {
            if memory_write_contains_secret(request) {
                return self.finalize_decision(
                    PermissionDecision::deny("memory content contains a secret"),
                    "memory_policy",
                    None,
                    vec!["memory.secret".to_string()],
                    false,
                );
            }
            return self.finalize_decision(
                PermissionDecision::allow(),
                "memory_policy",
                None,
                vec!["memory.allow".to_string()],
                false,
            );
        }

        // 9. BypassPermissions.
        if mode == PermissionMode::BypassPermissions {
            return self.finalize_decision(
                PermissionDecision::allow(),
                "mode:bypass_permissions",
                None,
                vec!["mode:bypass_permissions".to_string()],
                false,
            );
        }

        // Explicit sandbox disable requires per-call approval in every mode except
        // Plan (denied in step 2), DontAsk (converted to Deny in finalize), and
        // BypassPermissions (allowed in step 9).
        if shell_disables_sandbox(request) {
            return self.finalize_decision(
                PermissionDecision::ask(
                    "shell command requests running outside the sandbox (dangerously_disable_sandbox)",
                ),
                "sandbox_escape",
                None,
                vec!["shell.disable_sandbox".to_string()],
                false,
            );
        }

        // 10. AcceptEdits for in-workspace writes.
        if mode == PermissionMode::AcceptEdits
            && write_tool
            && matches!(safety, SafetyVerdict::Allow)
        {
            return self.finalize_decision(
                PermissionDecision::allow(),
                "mode:accept_edits",
                None,
                vec!["mode:accept_edits".to_string()],
                false,
            );
        }

        // 11. Explicit Allow rules (evaluated before read AskProtected and generic SafetyVerdict::Ask).
        if let Some(rule) = matching
            .iter()
            .copied()
            .filter(|rule| {
                rule.behavior == PermissionBehavior::Allow
                    && rule.source != PermissionRuleSource::Default
            })
            .max_by_key(|rule| rule.source.priority())
        {
            return self.finalize_decision(
                PermissionDecision::allow(),
                format!("rule:{}", rule_source_name(rule.source)),
                Some(rule.text.clone()),
                vec!["rule.allow".to_string()],
                false,
            );
        }

        // 12. Read-only SafetyVerdict::AskProtected.
        if let SafetyVerdict::AskProtected(reason) = &safety {
            return self.finalize_decision(
                PermissionDecision::ask(reason.clone()),
                "safety",
                None,
                vec!["safety.protected".to_string()],
                false,
            );
        }

        // Default built-in allowlist and safe read-only shell commands (when safety passed).
        if matches!(safety, SafetyVerdict::Allow) {
            if let Some(rule) = matching
                .iter()
                .copied()
                .filter(|rule| {
                    rule.behavior == PermissionBehavior::Allow
                        && rule.source == PermissionRuleSource::Default
                })
                .max_by_key(|rule| rule.source.priority())
            {
                return self.finalize_decision(
                    PermissionDecision::allow(),
                    format!("rule:{}", rule_source_name(rule.source)),
                    Some(rule.text.clone()),
                    vec!["rule.allow".to_string()],
                    false,
                );
            }
            if request.tool_name == "shell" {
                return self.finalize_decision(
                    PermissionDecision::allow(),
                    "safety",
                    None,
                    vec!["shell.safe".to_string()],
                    false,
                );
            }
        }

        // 13. PermissionMode::Auto (evaluated before generic SafetyVerdict::Ask).
        if mode == PermissionMode::Auto {
            if request.capabilities.open_world {
                return self.finalize_decision(
                    PermissionDecision::ask("open-world tool requires approval"),
                    "auto_policy",
                    None,
                    vec!["auto.open_world".to_string()],
                    false,
                );
            }
            if request.capabilities.destructive
                && !matches!(
                    request.tool_name.as_str(),
                    "write_file"
                        | "edit_file"
                        | "edit_notebook"
                        | "delete_file"
                        | "shell"
                        | "task"
                        | "list_agents"
                        | "wait_agent"
                        | "interrupt_agent"
                        | "send_message"
                        | "team"
                )
            {
                return self.finalize_decision(
                    PermissionDecision::ask("destructive tool requires approval"),
                    "auto_policy",
                    None,
                    vec!["auto.destructive".to_string()],
                    false,
                );
            }
            return self.auto_decision(request);
        }

        // 14. Generic SafetyVerdict::Ask.
        if let SafetyVerdict::Ask(reason) = &safety {
            return self.finalize_decision(
                PermissionDecision::ask(reason.clone()),
                "safety",
                None,
                vec!["safety".to_string()],
                false,
            );
        }

        // 15. Fallback Ask.
        self.finalize_decision(
            PermissionDecision::ask("no rule allows this tool"),
            format!("mode:{}", mode.as_str()),
            None,
            vec![format!("mode:{}", mode.as_str())],
            false,
        )
    }

    /// The Auto gray zone: deny-first rules and the safety policy already
    /// passed, so the classifier only escalates signals those checks could
    /// not see. Baseline signals (`tool.process`, `tool.workspace_mutation`,
    /// `path.in_workspace`, `shell.requires_approval`, `tool.orchestration`)
    /// never force a prompt.
    fn auto_decision(&self, request: &PolicyRequest) -> (PermissionDecision, AutoAudit) {
        let workspace = self.path.workspace();
        let roots = self.path.roots();
        let assessment = RiskClassifier.classify(&RiskRequest {
            tool_name: &request.tool_name,
            input: &request.input,
            cwd: Path::new(&request.cwd),
            workspace: &workspace,
            additional_roots: &roots,
        });
        let signals = assessment
            .signals
            .iter()
            .map(|signal| format!("{}:{}", signal.code, signal.weight))
            .collect::<Vec<_>>();
        let critical = assessment.signals.iter().any(|signal| signal.weight >= 100);
        let mut state = self
            .auto
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.fallback {
            if critical || assessment.action == RiskAction::Deny {
                state.deny();
            } else if !auto_needs_review(&signals) {
                state.allow();
            }
            drop(state);
            return self.finalize_decision(
                PermissionDecision::ask("auto mode is prompting after repeated classifier denials"),
                "auto_fallback",
                None,
                signals,
                true,
            );
        }
        let decision = if critical || assessment.action == RiskAction::Deny {
            state.deny();
            let detail = assessment
                .signals
                .iter()
                .filter(|signal| signal.weight >= 30)
                .map(|signal| signal.detail.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let message = if detail.is_empty() {
                "auto mode: the classifier rated this call critical".to_string()
            } else {
                format!("auto mode: the classifier rated this call critical ({detail})")
            };
            PermissionDecision::deny(message)
        } else if auto_needs_review(&signals) {
            let detail = assessment
                .signals
                .iter()
                .filter(|signal| signal.weight >= 20)
                .map(|signal| signal.detail.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let message = if detail.is_empty() {
                "auto mode: this call needs human review".to_string()
            } else {
                format!("auto mode: this call needs human review ({detail})")
            };
            PermissionDecision::ask(message)
        } else {
            state.allow();
            PermissionDecision::allow()
        };
        drop(state);
        self.finalize_decision(decision, "auto_classifier", None, signals, false)
    }
}

fn rule_source_name(source: PermissionRuleSource) -> &'static str {
    match source {
        PermissionRuleSource::Default => "default",
        PermissionRuleSource::User => "user",
        PermissionRuleSource::Project => "project",
        PermissionRuleSource::Local => "local",
        PermissionRuleSource::Policy => "policy",
        PermissionRuleSource::Session => "session",
        PermissionRuleSource::SkillTurn => "skill_turn",
        PermissionRuleSource::Launch => "launch",
    }
}

fn decision_reason(decision: &PermissionDecision) -> Option<String> {
    match decision {
        PermissionDecision::Ask { reason } | PermissionDecision::Deny { reason } => {
            Some(reason.clone())
        }
        PermissionDecision::Allow { .. } | PermissionDecision::Passthrough => None,
    }
}

fn auto_needs_review(signals: &[String]) -> bool {
    const REVIEW: &[&str] = &[
        "path.denied",
        "path.protected",
        "path.outside_workspace",
        "path.missing",
        "shell.denied",
        "shell.protected",
        "shell.outside_workspace",
        "shell.destructive",
        "shell.privilege",
        "shell.encoded",
        "shell.network",
        "shell.package_install",
        "shell.remote_git",
        "shell.disable_sandbox",
        "tool.unknown",
        "mcp.open_world",
    ];
    signals.iter().any(|signal| {
        REVIEW
            .iter()
            .any(|code| signal == code || signal.starts_with(&format!("{code}:")))
    })
}

impl Policy for PolicyEngine {
    fn check(&self, request: &PolicyRequest) -> PermissionDecision {
        self.evaluate(request).0
    }

    fn decision_with_audit(
        &self,
        request: &PolicyRequest,
    ) -> (PermissionDecision, Option<AutoAudit>) {
        self.evaluate(request)
    }

    fn add_rule(&self, rule: PermissionRule) {
        PolicyEngine::add_rule(self, rule);
    }

    fn shared_rules(&self) -> Option<Arc<RwLock<RuleSet>>> {
        Some(self.rules.clone())
    }

    fn clear_turn_rules(&self) {
        self.rules
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .replace_source(crate::PermissionRuleSource::SkillTurn, Vec::new());
    }

    fn replace_policy_rules(&self, rules: Vec<PermissionRule>) {
        self.rules
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .replace_source(crate::PermissionRuleSource::Policy, rules);
    }

    fn set_mode(&self, mode: PermissionMode) {
        *self
            .mode
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = mode;
        self.auto
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .reset();
    }

    fn set_working_directory(&self, workspace: &std::path::Path) {
        self.path.set_workspace(workspace);
    }

    fn set_additional_directories(&self, roots: &[std::path::PathBuf]) {
        self.path.set_roots(roots.to_vec());
    }

    fn additional_directories(&self) -> Vec<std::path::PathBuf> {
        self.path.roots()
    }

    fn mode(&self) -> Option<PermissionMode> {
        Some(self.mode())
    }
}

fn is_memory_write(request: &PolicyRequest, workspace: &Path) -> bool {
    if !matches!(
        request.tool_name.as_str(),
        "write_file" | "edit_file" | "edit_notebook"
    ) {
        return false;
    }
    let Some(path) = path_argument(&request.input) else {
        return false;
    };
    if !path.to_ascii_lowercase().ends_with(".md") {
        return false;
    }
    let workspace = absolute_workspace(workspace, &request.cwd);
    let root = lexically_normalize(&workspace.join(".aox").join("memory"));
    let Ok(canonical_workspace) = workspace.canonicalize() else {
        return false;
    };
    let Ok(canonical_root) = root.canonicalize() else {
        return false;
    };
    if !canonical_root.starts_with(&canonical_workspace) {
        return false;
    }
    let absolute = if Path::new(path).is_absolute() {
        PathBuf::from(path)
    } else {
        Path::new(&request.cwd).join(path)
    };
    let absolute = lexically_normalize(&absolute);
    if !absolute.starts_with(&root) {
        return false;
    }
    let canonical_target = if absolute.exists() {
        absolute.canonicalize().ok()
    } else {
        absolute.parent().and_then(|parent| {
            let parent = parent.canonicalize().ok()?;
            absolute.file_name().map(|name| parent.join(name))
        })
    };
    canonical_target.is_some_and(|target| target.starts_with(&canonical_root))
}

fn memory_write_contains_secret(request: &PolicyRequest) -> bool {
    let content = request
        .input
        .get("content")
        .or_else(|| request.input.get("new_string"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let description = request
        .input
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default();
    redact_secrets(content) != content || redact_secrets(description) != description
}

fn is_path_tool(tool: &str) -> bool {
    matches!(
        tool,
        "read_file"
            | "read_pdf"
            | "read_notebook"
            | "write_file"
            | "edit_file"
            | "edit_notebook"
            | "delete_file"
            | "list_dir"
            | "glob"
            | "grep"
            | "lsp"
    )
}

fn shell_disables_sandbox(request: &PolicyRequest) -> bool {
    request.tool_name == "shell"
        && request
            .input
            .get("dangerously_disable_sandbox")
            .and_then(Value::as_bool)
            .unwrap_or(false)
}

fn shell_command(request: &PolicyRequest) -> Option<&str> {
    request
        .content
        .as_deref()
        .or_else(|| request.input.get("command").and_then(Value::as_str))
}

fn absolute_workspace(workspace: &Path, cwd: &str) -> PathBuf {
    let workspace = if workspace.is_absolute() {
        workspace.to_path_buf()
    } else {
        Path::new(cwd).join(workspace)
    };
    lexically_normalize(&workspace)
}

fn path_values(cwd: &str, workspace: &Path, value: &str) -> Vec<String> {
    let mut values = vec![value.to_string()];
    let path = Path::new(value);
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        Path::new(cwd).join(path)
    };
    let absolute = lexically_normalize(&absolute);
    values.push(absolute.to_string_lossy().into_owned());
    if let Ok(relative) = absolute.strip_prefix(workspace) {
        values.push(relative.to_string_lossy().into_owned());
    }
    if let Ok(canonical) = std::fs::canonicalize(&absolute) {
        let text = canonical.to_string_lossy().into_owned();
        values.push(text);
        if let Ok(relative) = canonical.strip_prefix(workspace) {
            values.push(relative.to_string_lossy().into_owned());
        }
    }
    if cfg!(windows) {
        let lower = values
            .iter()
            .map(|value| value.to_lowercase())
            .collect::<Vec<_>>();
        values.extend(lower);
    }
    values.sort();
    values.dedup();
    values
}

fn lexically_normalize(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut output = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !output.pop() {
                    output.push(component.as_os_str());
                }
            }
            other => output.push(other.as_os_str()),
        }
    }
    output
}

fn shell_content_matches(pattern: &str, value: &str) -> bool {
    if cfg!(windows) {
        content_matches(&pattern.to_ascii_lowercase(), &value.to_ascii_lowercase())
    } else {
        content_matches(pattern, value)
    }
}

fn shell_rule_candidates(command: &str) -> Vec<String> {
    let mut candidates = Vec::new();
    collect_shell_candidates(command, 0, &mut candidates);
    for segment in shell_segments(command) {
        collect_shell_candidates(&segment, 0, &mut candidates);
        let stripped = strip_shell_redirections(&segment);
        if stripped != segment && !stripped.is_empty() {
            collect_shell_candidates(&stripped, 0, &mut candidates);
        }
    }
    let full = collapse_shell(command);
    if !full.is_empty() {
        collect_shell_candidates(&full, 0, &mut candidates);
        let stripped = strip_shell_redirections(&full);
        if stripped != full && !stripped.is_empty() {
            collect_shell_candidates(&stripped, 0, &mut candidates);
        }
    }
    candidates.sort();
    candidates.dedup();
    candidates
}

fn strip_shell_redirections(command: &str) -> String {
    let Some(words) = crate::shell::split_words(command) else {
        return command.to_string();
    };
    let mut out = Vec::with_capacity(words.len());
    let mut skip_next = false;
    for word in words {
        if skip_next {
            skip_next = false;
            continue;
        }
        let op = word.trim_start_matches(|ch: char| ch.is_ascii_digit() || ch == '&');
        if matches!(op, ">" | ">>" | ">>>" | "<" | "<<" | ">&" | "<&" | "<>") {
            skip_next = true;
            continue;
        }
        if op.starts_with('>') || op.starts_with('<') {
            continue;
        }
        out.push(word);
    }
    out.join(" ")
}

fn collect_shell_candidates(command: &str, depth: usize, out: &mut Vec<String>) {
    if depth > 6 || command.trim().is_empty() {
        return;
    }
    let trimmed = command.trim();
    let collapsed = collapse_shell(trimmed);
    if !collapsed.is_empty() {
        out.push(collapsed);
    }
    for payload in command_substitutions(trimmed) {
        collect_shell_candidates(&payload, depth + 1, out);
    }
    let Some(tokens) = crate::shell::split_words(trimmed) else {
        return;
    };
    let mut rest = tokens.as_slice();
    while !rest.is_empty() {
        out.push(rest.join(" "));
        let program = rest[0].to_ascii_lowercase();
        let next = match program.as_str() {
            "env" => strip_env_tokens(&rest[1..]),
            "command" | "builtin" | "nohup" | "time" => strip_leading_flags(&rest[1..]),
            "exec" => strip_exec_tokens(&rest[1..]),
            "xargs" => strip_xargs_tokens(&rest[1..]),
            "sh" | "bash" | "zsh" | "dash" | "ksh" => {
                if rest.get(1).is_some_and(|arg| arg == "-c") && rest.len() > 2 {
                    collect_shell_candidates(&rest[2..].join(" "), depth + 1, out);
                }
                break;
            }
            "cmd" | "cmd.exe" => {
                if let Some(index) = rest.iter().position(|arg| {
                    arg.eq_ignore_ascii_case("/c") || arg.eq_ignore_ascii_case("/k")
                }) {
                    collect_shell_candidates(&rest[index + 1..].join(" "), depth + 1, out);
                }
                break;
            }
            "powershell" | "powershell.exe" | "pwsh" | "pwsh.exe" => {
                if let Some(index) = rest.iter().position(|arg| {
                    arg.eq_ignore_ascii_case("-command") || arg.eq_ignore_ascii_case("-c")
                }) {
                    collect_shell_candidates(&rest[index + 1..].join(" "), depth + 1, out);
                }
                break;
            }
            "eval" => {
                collect_shell_candidates(&rest[1..].join(" "), depth + 1, out);
                break;
            }
            _ => break,
        };
        if next.len() >= rest.len() {
            break;
        }
        rest = next;
    }
}

fn strip_leading_flags(args: &[String]) -> &[String] {
    let mut index = 0;
    while index < args.len() && args[index].starts_with('-') {
        index += 1;
    }
    &args[index..]
}

fn strip_exec_tokens(args: &[String]) -> &[String] {
    let mut index = 0;
    while index < args.len() && args[index].starts_with('-') {
        index = (index + if args[index] == "-a" { 2 } else { 1 }).min(args.len());
    }
    &args[index..]
}

fn strip_env_tokens(args: &[String]) -> &[String] {
    let mut index = 0;
    while index < args.len() {
        let arg = args[index].as_str();
        if arg == "--" {
            index += 1;
            continue;
        }
        if matches!(
            arg,
            "-u" | "--unset" | "-C" | "--chdir" | "-S" | "--split-string"
        ) {
            index = (index + 2).min(args.len());
            continue;
        }
        if arg.starts_with('-') || is_env_assignment_token(arg) {
            index += 1;
            continue;
        }
        break;
    }
    &args[index..]
}

fn strip_xargs_tokens(args: &[String]) -> &[String] {
    let mut index = 0;
    while index < args.len() && args[index].starts_with('-') {
        let consumes = matches!(
            args[index].as_str(),
            "-I" | "-n" | "-P" | "-L" | "-s" | "-d" | "-E" | "-a" | "-e"
        );
        index = (index + if consumes { 2 } else { 1 }).min(args.len());
    }
    &args[index..]
}

fn is_env_assignment_token(token: &str) -> bool {
    let Some((name, _value)) = token.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
}

fn command_substitutions(command: &str) -> Vec<String> {
    let mut payloads = Vec::new();
    let characters = command.chars().collect::<Vec<_>>();
    let mut index = 0;
    while index + 1 < characters.len() {
        if characters[index] == '$' && characters[index + 1] == '(' {
            let start = index + 2;
            let mut cursor = start;
            let mut depth = 1;
            while cursor < characters.len() {
                match characters[cursor] {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    '\\' => cursor += 1,
                    _ => {}
                }
                cursor += 1;
            }
            if cursor < characters.len() {
                payloads.push(characters[start..cursor].iter().collect());
                index = cursor;
            }
        }
        index += 1;
    }
    let mut parts = command.split('`');
    parts.next();
    while let Some(payload) = parts.next() {
        payloads.push(payload.to_string());
        if parts.next().is_none() {
            break;
        }
    }
    payloads
}

fn shell_segments(command: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut characters = command.chars().peekable();
    while let Some(character) = characters.next() {
        let split = matches!(character, ';' | '|' | '&' | '\n' | '\r');
        if split {
            while characters
                .peek()
                .is_some_and(|next| matches!(*next, '|' | '&'))
            {
                characters.next();
            }
            let normalized = collapse_shell(&current);
            if !normalized.is_empty() {
                segments.push(normalized);
            }
            current.clear();
        } else {
            current.push(character);
        }
    }
    let normalized = collapse_shell(&current);
    if !normalized.is_empty() {
        segments.push(normalized);
    }
    segments
}

fn collapse_shell(command: &str) -> String {
    let mut rest = command.trim().to_string();
    loop {
        let stripped = ShellPolicy::content_for_rules(&rest);
        if let Some(after) = stripped.strip_prefix("env ") {
            rest = after.trim_start().to_string();
            continue;
        }
        return stripped.split_whitespace().collect::<Vec<_>>().join(" ");
    }
}

fn path_argument(input: &Value) -> Option<&str> {
    input
        .get("file_path")
        .or_else(|| input.get("path"))
        .and_then(Value::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PolicyToolCapabilities;
    use aox_types::PermissionDecision;
    use tempfile::TempDir;

    fn setup() -> (TempDir, PathBuf, PolicyEngine) {
        let temp = tempfile::tempdir().unwrap();
        let workspace = temp.path().join("project");
        std::fs::create_dir_all(&workspace).unwrap();
        let engine = PolicyEngine::new(PermissionMode::Auto, RuleSet::default(), &workspace);
        (temp, workspace, engine)
    }

    fn request(workspace: &Path, tool: &str, input: Value) -> PolicyRequest {
        PolicyRequest::new(tool, input, workspace.to_string_lossy())
            .with_safety(SafetyVerdict::Allow)
    }

    #[test]
    fn auto_allows_a_workspace_write_with_an_audit() {
        let (_temp, workspace, engine) = setup();
        let path = workspace.join("src/lib.rs");
        let (decision, audit) = engine.decision_with_audit(&request(
            &workspace,
            "write_file",
            serde_json::json!({"file_path": path.to_string_lossy(), "content": "x"}),
        ));
        assert!(
            matches!(decision, PermissionDecision::Allow { .. }),
            "{decision:?}"
        );
        let audit = audit.expect("auto audit");
        assert_eq!(audit.behavior, PermissionBehavior::Allow);
        assert!(!audit.fallback);
        assert!(
            audit
                .signals
                .iter()
                .any(|signal| signal.starts_with("path.in_workspace")),
            "{:?}",
            audit.signals
        );
    }

    #[test]
    fn auto_allows_a_write_in_an_additional_directory() {
        let (temp, workspace, engine) = setup();
        let extra = temp.path().join("extra");
        std::fs::create_dir(&extra).unwrap();
        engine.set_additional_directories(std::slice::from_ref(&extra));
        let request = PolicyRequest::new(
            "write_file",
            serde_json::json!({"file_path": extra.join("note.md"), "content": "x"}),
            workspace.to_string_lossy(),
        );
        let (decision, audit) = engine.decision_with_audit(&request);
        assert!(
            matches!(decision, PermissionDecision::Allow { .. }),
            "{decision:?}"
        );
        let audit = audit.expect("auto audit");
        assert!(
            audit
                .signals
                .iter()
                .any(|signal| signal.starts_with("path.in_workspace")),
            "{:?}",
            audit.signals
        );
        assert!(
            !audit
                .signals
                .iter()
                .any(|signal| signal.starts_with("path.outside_workspace")),
            "{:?}",
            audit.signals
        );
    }

    #[test]
    fn auto_asks_for_an_unknown_tool() {
        let (_temp, workspace, engine) = setup();
        let request = request(&workspace, "mystery", serde_json::json!({})).with_tool_capabilities(
            PolicyToolCapabilities {
                read_only: false,
                destructive: false,
                open_world: false,
            },
        );
        let (decision, audit) = engine.decision_with_audit(&request);
        assert!(
            matches!(decision, PermissionDecision::Ask { .. }),
            "{decision:?}"
        );
        let audit = audit.expect("auto audit");
        assert_eq!(audit.behavior, PermissionBehavior::Ask);
        assert!(
            audit
                .signals
                .iter()
                .any(|signal| signal.starts_with("tool.unknown")),
            "{:?}",
            audit.signals
        );
    }

    #[test]
    fn auto_denials_switch_to_prompting() {
        let (temp, workspace, engine) = setup();
        let outside = temp.path().join("elsewhere/x.txt");
        for _ in 0..AUTO_MAX_CONSECUTIVE_DENIALS {
            let (decision, audit) = engine.decision_with_audit(&request(
                &workspace,
                "write_file",
                serde_json::json!({"file_path": outside.to_string_lossy(), "content": "x"}),
            ));
            assert!(
                matches!(decision, PermissionDecision::Deny { .. }),
                "{decision:?}"
            );
            assert_eq!(
                audit.expect("auto audit").behavior,
                PermissionBehavior::Deny
            );
        }
        let inside = workspace.join("src/lib.rs");
        let (decision, audit) = engine.decision_with_audit(&request(
            &workspace,
            "write_file",
            serde_json::json!({"file_path": inside.to_string_lossy(), "content": "x"}),
        ));
        assert!(
            matches!(decision, PermissionDecision::Ask { .. }),
            "{decision:?}"
        );
        assert!(audit.expect("auto audit").fallback);
    }

    #[test]
    fn a_successful_auto_allow_resets_the_consecutive_streak() {
        let (temp, workspace, engine) = setup();
        let outside = temp.path().join("elsewhere/x.txt");
        let inside = workspace.join("src/lib.rs");
        let outside_request = request(
            &workspace,
            "write_file",
            serde_json::json!({"file_path": outside.to_string_lossy(), "content": "x"}),
        );
        let inside_request = request(
            &workspace,
            "write_file",
            serde_json::json!({"file_path": inside.to_string_lossy(), "content": "x"}),
        );
        for _ in 0..2 {
            let _ = engine.decision_with_audit(&outside_request);
        }
        assert!(matches!(
            engine.decision_with_audit(&inside_request).0,
            PermissionDecision::Allow { .. }
        ));
        for _ in 0..2 {
            let _ = engine.decision_with_audit(&outside_request);
        }
        assert!(matches!(
            engine.decision_with_audit(&inside_request).0,
            PermissionDecision::Allow { .. }
        ));
    }

    #[test]
    fn auto_fallback_recovers_after_recovery_window() {
        let (temp, workspace, engine) = setup();
        let engine = engine.with_auto_recovery_window(2);
        let outside = temp.path().join("elsewhere/x.txt");
        let inside = workspace.join("src/lib.rs");
        let outside_request = PolicyRequest::new(
            "write_file",
            serde_json::json!({"file_path": outside.to_string_lossy(), "content": "x"}),
            workspace.to_string_lossy(),
        );
        let inside_request = PolicyRequest::new(
            "write_file",
            serde_json::json!({"file_path": inside.to_string_lossy(), "content": "x"}),
            workspace.to_string_lossy(),
        );

        for _ in 0..AUTO_MAX_CONSECUTIVE_DENIALS {
            let (decision, _) = engine.decision_with_audit(&outside_request);
            assert!(matches!(decision, PermissionDecision::Deny { .. }));
        }

        // Recovery window = 2 safe calls prompt with fallback=true, then Auto resumes.
        for _ in 0..2 {
            let (decision, audit) = engine.decision_with_audit(&inside_request);
            assert!(matches!(decision, PermissionDecision::Ask { .. }));
            assert!(audit.expect("auto audit").fallback);
        }

        let (decision, audit) = engine.decision_with_audit(&inside_request);
        assert!(
            matches!(decision, PermissionDecision::Allow { .. }),
            "{decision:?}"
        );
        assert!(!audit.expect("auto audit").fallback);
    }

    #[test]
    fn delete_file_follows_write_and_protected_path_policy() {
        let (temp, workspace, engine) = setup();
        let inside = workspace.join("src/temp.rs");
        let git_config = workspace.join(".git/config");
        let outside = temp.path().join("outside.txt");

        let del_inside = PolicyRequest::new(
            "delete_file",
            serde_json::json!({"file_path": inside.to_string_lossy()}),
            workspace.to_string_lossy(),
        );
        let del_git = PolicyRequest::new(
            "delete_file",
            serde_json::json!({"file_path": git_config.to_string_lossy()}),
            workspace.to_string_lossy(),
        );
        let del_outside = PolicyRequest::new(
            "delete_file",
            serde_json::json!({"file_path": outside.to_string_lossy()}),
            workspace.to_string_lossy(),
        );

        engine.set_mode(PermissionMode::Plan);
        assert!(matches!(
            engine.check(&del_inside),
            PermissionDecision::Deny { .. }
        ));

        engine.set_mode(PermissionMode::Default);
        assert!(matches!(
            engine.check(&del_inside),
            PermissionDecision::Ask { .. }
        ));

        engine.set_mode(PermissionMode::AcceptEdits);
        assert!(matches!(
            engine.check(&del_inside),
            PermissionDecision::Allow { .. }
        ));
        assert!(matches!(
            engine.check(&del_git),
            PermissionDecision::Deny { .. }
        ));
        assert!(matches!(
            engine.check(&del_outside),
            PermissionDecision::Ask { .. }
        ));

        engine.set_mode(PermissionMode::Auto);
        assert!(matches!(
            engine.check(&del_inside),
            PermissionDecision::Allow { .. }
        ));
        assert!(matches!(
            engine.check(&del_git),
            PermissionDecision::Deny { .. }
        ));
        assert!(matches!(
            engine.check(&del_outside),
            PermissionDecision::Deny { .. }
        ));
    }

    #[test]
    fn dangerously_disable_sandbox_requires_explicit_approval_even_with_allow_rules() {
        let (_temp, workspace, engine) = setup();
        engine.add_rule(
            PermissionRule::parse(
                PermissionRuleSource::Session,
                PermissionBehavior::Allow,
                "shell(git status)",
            )
            .unwrap(),
        );
        let req = request(
            &workspace,
            "shell",
            serde_json::json!({
                "command": "git status",
                "dangerously_disable_sandbox": true
            }),
        );

        engine.set_mode(PermissionMode::Plan);
        assert!(matches!(
            engine.check(&req),
            PermissionDecision::Deny { .. }
        ));

        engine.set_mode(PermissionMode::DontAsk);
        assert!(matches!(
            engine.check(&req),
            PermissionDecision::Deny { .. }
        ));

        for mode in [
            PermissionMode::Default,
            PermissionMode::AcceptEdits,
            PermissionMode::Auto,
        ] {
            engine.set_mode(mode);
            let decision = engine.check(&req);
            assert!(
                matches!(decision, PermissionDecision::Ask { .. }),
                "{mode:?}: {decision:?}"
            );
        }

        engine.set_mode(PermissionMode::BypassPermissions);
        assert!(matches!(
            engine.check(&req),
            PermissionDecision::Allow { .. }
        ));
    }
}
