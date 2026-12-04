use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use aox_types::{redact_secrets, PermissionBehavior, PermissionDecision, PermissionMode};
use serde_json::Value;

use crate::classifier::{RiskAction, RiskClassifier, RiskRequest};
use crate::path::PathPolicy;
use crate::rules::{content_matches, PermissionRule, PermissionRuleSource, RuleSet};
use crate::shell::ShellPolicy;
use crate::{AutoAudit, Policy, PolicyRequest, SafetyVerdict};

pub const AUTO_MAX_CONSECUTIVE_DENIALS: u32 = 3;
pub const AUTO_MAX_TOTAL_DENIALS: u32 = 20;

#[derive(Debug, Default)]
struct AutoState {
    consecutive_denials: u32,
    total_denials: u32,
    fallback: bool,
}

impl AutoState {
    fn allow(&mut self) {
        self.consecutive_denials = 0;
    }

    fn deny(&mut self) {
        self.consecutive_denials = self.consecutive_denials.saturating_add(1);
        self.total_denials = self.total_denials.saturating_add(1);
        if self.consecutive_denials >= AUTO_MAX_CONSECUTIVE_DENIALS
            || self.total_denials >= AUTO_MAX_TOTAL_DENIALS
        {
            self.fallback = true;
        }
    }
}

#[derive(Clone, Debug)]
pub struct PolicyEngine {
    mode: Arc<RwLock<PermissionMode>>,
    rules: Arc<RwLock<RuleSet>>,
    path: PathPolicy,
    shell: ShellPolicy,
    auto: Arc<Mutex<AutoState>>,
    last_audit: Arc<Mutex<Option<AutoAudit>>>,
}

impl Default for PolicyEngine {
    fn default() -> Self {
        Self::new(PermissionMode::Auto, RuleSet::default(), ".")
    }
}

impl PolicyEngine {
    #[must_use]
    pub fn new(mode: PermissionMode, rules: RuleSet, workspace: impl Into<PathBuf>) -> Self {
        Self {
            mode: Arc::new(RwLock::new(mode)),
            rules: Arc::new(RwLock::new(rules)),
            path: PathPolicy::new(workspace),
            shell: ShellPolicy,
            auto: Arc::new(Mutex::new(AutoState::default())),
            last_audit: Arc::new(Mutex::new(None)),
        }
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
                let command = request.content.as_deref().unwrap_or_default();
                let workspace = self.path.workspace();
                let roots = self.path.roots();
                self.shell
                    .check_with_roots(command, cwd, &workspace, &roots)
            }
            "read_file" | "list_dir" => {
                let Some(path) = path_argument(&request.input) else {
                    return SafetyVerdict::Deny("read tool requires a path".to_string());
                };
                self.path.check_read(Path::new(path), cwd)
            }
            "glob" | "grep" => {
                let path = path_argument(&request.input).unwrap_or(".");
                self.path.check_read(Path::new(path), cwd)
            }
            "write_file" | "edit_file" => {
                let Some(path) = path_argument(&request.input) else {
                    return SafetyVerdict::Deny("write tool requires a path".to_string());
                };
                self.path.check_write(Path::new(path), cwd)
            }
            _ => SafetyVerdict::Allow,
        }
    }

    fn matching_rules<'a>(
        &self,
        rules: &'a RuleSet,
        request: &PolicyRequest,
    ) -> Vec<&'a PermissionRule> {
        if is_path_tool(&request.tool_name) {
            if let Some(content) = request.content.as_deref() {
                let workspace = absolute_workspace(&self.path.workspace(), &request.cwd);
                let values = path_values(&request.cwd, &workspace, content);
                return rules
                    .rules()
                    .iter()
                    .filter(|rule| {
                        if rule.tool != request.tool_name {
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
    fn evaluate(&self, request: &PolicyRequest) -> (PermissionDecision, Option<AutoAudit>) {
        *self
            .last_audit
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
        let decision = self.decide(request);
        let audit = self
            .last_audit
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
            .or_else(|| {
                Some(AutoAudit {
                    behavior: decision.behavior(),
                    signals: vec![format!("mode:{}", self.mode().as_str())],
                    fallback: false,
                    rule: decision_reason(&decision),
                })
            });
        (decision, audit)
    }

    fn decide(&self, request: &PolicyRequest) -> PermissionDecision {
        let mode = self.mode();
        let content = request.content.as_deref();
        let rules = self
            .rules
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let matching = self.matching_rules(&rules, request);
        let restricted = if request.tool_name == "shell" {
            self.restricted_shell_rules(&rules, content.unwrap_or_default())
        } else {
            Vec::new()
        };

        if matching
            .iter()
            .chain(restricted.iter())
            .any(|rule| rule.behavior == PermissionBehavior::Deny)
        {
            return PermissionDecision::deny("denied by rule");
        }

        let write_tool = matches!(request.tool_name.as_str(), "write_file" | "edit_file");
        if mode == PermissionMode::Plan
            && (write_tool
                || request.tool_name == "memory_write"
                || request.tool_name == "shell"
                || request.capabilities.destructive
                || request.capabilities.open_world)
        {
            return PermissionDecision::deny("plan mode blocks mutations");
        }

        let tool_ask = matching
            .iter()
            .chain(restricted.iter())
            .any(|rule| rule.behavior == PermissionBehavior::Ask && rule.content.is_none());
        let managed_tool_ask = matching.iter().chain(restricted.iter()).any(|rule| {
            rule.behavior == PermissionBehavior::Ask
                && rule.content.is_none()
                && rule.source == PermissionRuleSource::Policy
        });
        if tool_ask && (mode != PermissionMode::BypassPermissions || managed_tool_ask) {
            return self.finalize(PermissionDecision::ask("tool requires approval"));
        }

        match &request.self_check {
            PermissionDecision::Deny { reason } => {
                return PermissionDecision::deny(reason.clone());
            }
            PermissionDecision::Ask { reason } => {
                return self.finalize(PermissionDecision::ask(reason.clone()));
            }
            PermissionDecision::Allow { .. } | PermissionDecision::Passthrough => {}
        }

        if request.requires_interaction {
            return self.finalize(PermissionDecision::ask("tool requires interaction"));
        }

        let content_ask = matching
            .iter()
            .chain(restricted.iter())
            .any(|rule| rule.behavior == PermissionBehavior::Ask && rule.content.is_some());
        if content_ask {
            return self.finalize(PermissionDecision::ask("content requires approval"));
        }

        let safety = self.safety_for(request);
        match &safety {
            SafetyVerdict::Deny(reason) => return PermissionDecision::deny(reason.clone()),
            SafetyVerdict::AskProtected(reason) => {
                return self.finalize(PermissionDecision::ask(reason.clone()));
            }
            SafetyVerdict::Ask(reason) => {
                if mode != PermissionMode::BypassPermissions {
                    return self.finalize(PermissionDecision::ask(reason.clone()));
                }
            }
            SafetyVerdict::Allow => {}
        }
        if request.tool_name == "shell" && matches!(safety, SafetyVerdict::Allow) {
            return PermissionDecision::allow();
        }

        if request.tool_name == "memory_write" || is_memory_write(request, &self.path.workspace()) {
            if memory_write_contains_secret(request) {
                return PermissionDecision::deny("memory content contains a secret");
            }
            return PermissionDecision::allow();
        }

        if mode == PermissionMode::BypassPermissions {
            return PermissionDecision::allow();
        }
        if mode == PermissionMode::AcceptEdits && write_tool {
            return PermissionDecision::allow();
        }

        if matching
            .iter()
            .any(|rule| rule.behavior == PermissionBehavior::Allow)
        {
            return PermissionDecision::allow();
        }

        if mode == PermissionMode::Auto {
            if request.capabilities.open_world {
                return self.finalize(PermissionDecision::ask("open-world tool requires approval"));
            }
            if request.capabilities.destructive
                && !matches!(
                    request.tool_name.as_str(),
                    "write_file" | "edit_file" | "shell"
                )
            {
                return self.finalize(PermissionDecision::ask(
                    "destructive tool requires approval",
                ));
            }
            return self.auto_decision(request);
        }

        self.finalize(PermissionDecision::ask("no rule allows this tool"))
    }

    /// The Auto gray zone: deny-first rules and the safety policy already
    /// passed, so the classifier only escalates signals those checks could
    /// not see. Baseline signals (`tool.process`, `tool.workspace_mutation`,
    /// `path.in_workspace`) never force a prompt.
    fn auto_decision(&self, request: &PolicyRequest) -> PermissionDecision {
        let mut state = self
            .auto
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.fallback {
            drop(state);
            self.store_audit(PermissionBehavior::Ask, Vec::new(), true);
            return PermissionDecision::ask(
                "auto mode is prompting after repeated classifier denials",
            );
        }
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
        let decision = if critical || assessment.action == RiskAction::Deny {
            state.deny();
            PermissionDecision::deny("auto mode: the classifier rated this call critical")
        } else if auto_needs_review(&signals) {
            PermissionDecision::ask("auto mode: this call needs human review")
        } else {
            state.allow();
            PermissionDecision::allow()
        };
        let behavior = decision.behavior();
        drop(state);
        self.store_audit(behavior, signals, false);
        decision
    }

    fn store_audit(&self, behavior: PermissionBehavior, signals: Vec<String>, fallback: bool) {
        *self
            .last_audit
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(AutoAudit {
            behavior,
            signals,
            fallback,
            rule: None,
        });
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
        "shell.requires_approval",
        "shell.destructive",
        "shell.privilege",
        "shell.encoded",
        "shell.network",
        "shell.package_install",
        "shell.remote_git",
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
    if !matches!(request.tool_name.as_str(), "write_file" | "edit_file") {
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
        "read_file" | "write_file" | "edit_file" | "list_dir" | "glob" | "grep"
    )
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
    }
    let full = collapse_shell(command);
    if !full.is_empty() {
        collect_shell_candidates(&full, 0, &mut candidates);
    }
    candidates.sort();
    candidates.dedup();
    candidates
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
        let split = matches!(character, ';' | '|' | '&' | '\n');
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
}
