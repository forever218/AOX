use std::cmp::Ordering;

use aox_types::PermissionBehavior;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionRuleSource {
    Default,
    User,
    Project,
    Local,
    Policy,
    Session,
    SkillTurn,
    Launch,
}

impl PermissionRuleSource {
    #[must_use]
    pub fn priority(self) -> u8 {
        match self {
            Self::Default => 0,
            Self::User => 1,
            Self::Project => 2,
            Self::Session | Self::SkillTurn => 3,
            Self::Local => 4,
            Self::Launch => 5,
            Self::Policy => 6,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PermissionRule {
    pub source: PermissionRuleSource,
    pub behavior: PermissionBehavior,
    pub tool: String,
    pub content: Option<String>,
    pub text: String,
}

impl PermissionRule {
    pub fn parse(
        source: PermissionRuleSource,
        behavior: PermissionBehavior,
        text: &str,
    ) -> Result<Self, RuleParseError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(RuleParseError::Empty);
        }
        let Some(open) = find_unescaped(text, '(') else {
            return Ok(Self {
                source,
                behavior,
                tool: unescape(text)?,
                content: None,
                text: text.to_string(),
            });
        };
        if !text.ends_with(')') {
            return Err(RuleParseError::UnclosedParenthesis);
        }
        let close = text.len() - 1;
        if close <= open {
            return Err(RuleParseError::EmptyContent);
        }
        let tool = unescape(&text[..open])?;
        let content = unescape(&text[open + 1..close])?;
        if tool.is_empty() || content.is_empty() {
            return Err(RuleParseError::Empty);
        }
        if tool.starts_with("mcp__") {
            return Err(RuleParseError::McpContentUnsupported);
        }
        Ok(Self {
            source,
            behavior,
            tool,
            content: Some(content),
            text: text.to_string(),
        })
    }

    #[must_use]
    pub fn matches(&self, tool: &str, content: Option<&str>) -> bool {
        if !tool_matches(&self.tool, tool) {
            return false;
        }
        match (&self.content, content) {
            (None, _) => true,
            (Some(pattern), Some(value)) => content_matches(pattern, value),
            (Some(_), None) => false,
        }
    }
}

/// Matches exact tool names, trailing `*` patterns, and the MCP
/// `mcp__<server>` server scope (which never matches a longer server prefix).
pub(crate) fn tool_matches(pattern: &str, tool: &str) -> bool {
    if pattern == tool {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix('*') {
        return tool.starts_with(prefix);
    }
    pattern.starts_with("mcp__")
        && tool.starts_with(pattern)
        && tool
            .get(pattern.len()..)
            .is_some_and(|rest| rest.starts_with("__"))
}

#[derive(Clone, Debug, Default)]
pub struct RuleSet {
    rules: Vec<PermissionRule>,
}

impl RuleSet {
    #[must_use]
    pub fn new(rules: Vec<PermissionRule>) -> Self {
        Self { rules }
    }

    pub fn add(&mut self, rule: PermissionRule) {
        self.rules.push(rule);
    }

    /// Removes rules selected by the predicate. Session rules are mutable;
    /// config/policy rules stay governed by their source.
    pub fn retain(&mut self, keep: impl FnMut(&PermissionRule) -> bool) {
        self.rules.retain(keep);
    }

    pub fn replace_source(&mut self, source: PermissionRuleSource, rules: Vec<PermissionRule>) {
        self.rules.retain(|rule| rule.source != source);
        self.rules.extend(rules);
    }

    pub fn remove_asks_covered_by(&mut self, priority: u8, tool: &str, content: Option<&str>) {
        self.rules.retain(|rule| {
            !(rule.behavior == PermissionBehavior::Ask
                && rule.source.priority() <= priority
                && tool_matches(tool, &rule.tool)
                && match (rule.content.as_deref(), content) {
                    (None, None) => true,
                    (None, Some(_)) => false,
                    (Some(_), None) => true,
                    (Some(ask_pattern), Some(allow_pattern)) => {
                        content_matches(allow_pattern, ask_pattern)
                    }
                })
        });
    }

    #[must_use]
    pub fn rules(&self) -> &[PermissionRule] {
        &self.rules
    }

    #[must_use]
    pub fn matching(&self, tool: &str, content: Option<&str>) -> Vec<&PermissionRule> {
        self.rules
            .iter()
            .filter(|rule| rule.matches(tool, content))
            .collect()
    }

    #[must_use]
    pub fn best_match(&self, tool: &str, content: Option<&str>) -> Option<&PermissionRule> {
        self.matching(tool, content)
            .into_iter()
            .max_by(|left, right| {
                match behavior_rank(left.behavior).cmp(&behavior_rank(right.behavior)) {
                    Ordering::Equal => left.source.priority().cmp(&right.source.priority()),
                    ordering => ordering,
                }
            })
    }

    #[must_use]
    pub fn has_behavior(
        &self,
        tool: &str,
        content: Option<&str>,
        behavior: PermissionBehavior,
    ) -> bool {
        self.rules
            .iter()
            .any(|rule| rule.behavior == behavior && rule.matches(tool, content))
    }
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum RuleParseError {
    #[error("rule is empty")]
    Empty,
    #[error("rule has an unclosed parenthesis")]
    UnclosedParenthesis,
    #[error("rule content is empty")]
    EmptyContent,
    #[error("rule contains a dangling escape")]
    DanglingEscape,
    #[error("MCP rules cannot use content scopes")]
    McpContentUnsupported,
}

fn behavior_rank(behavior: PermissionBehavior) -> u8 {
    match behavior {
        PermissionBehavior::Allow => 0,
        PermissionBehavior::Ask => 1,
        PermissionBehavior::Deny => 2,
    }
}

fn find_unescaped(value: &str, needle: char) -> Option<usize> {
    let mut escaped = false;
    for (index, character) in value.char_indices() {
        if escaped {
            escaped = false;
        } else if character == '\\' {
            escaped = true;
        } else if character == needle {
            return Some(index);
        }
    }
    None
}

fn unescape(value: &str) -> Result<String, RuleParseError> {
    let mut out = String::with_capacity(value.len());
    let mut escaped = false;
    for character in value.chars() {
        if escaped {
            out.push(character);
            escaped = false;
        } else if character == '\\' {
            escaped = true;
        } else {
            out.push(character);
        }
    }
    if escaped {
        return Err(RuleParseError::DanglingEscape);
    }
    Ok(out)
}

#[must_use]
pub fn content_matches(pattern: &str, value: &str) -> bool {
    if pattern == value {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix(":*") {
        return (value == prefix || value.starts_with(&format!("{prefix} ")))
            && !contains_compound_separator(value);
    }
    if pattern.contains('*') {
        return wildcard_match(pattern, value);
    }
    false
}

pub(crate) fn contains_compound_separator(value: &str) -> bool {
    ["&&", "||", ";", "|", "&", "\n", "\r", ">", "<", "`", "$("]
        .iter()
        .any(|marker| value.contains(marker))
}

fn wildcard_match(pattern: &str, value: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == value;
    }
    let starts_with_wildcard = pattern.starts_with('*');
    let ends_with_wildcard = pattern.ends_with('*');
    let mut remaining = value;
    for (index, part) in parts.iter().enumerate() {
        if part.is_empty() {
            continue;
        }
        if index == 0 && !starts_with_wildcard {
            let Some(rest) = remaining.strip_prefix(part) else {
                return false;
            };
            remaining = rest;
        } else if index == parts.len() - 1 && !ends_with_wildcard {
            return remaining.ends_with(part);
        } else if let Some(position) = remaining.find(part) {
            remaining = &remaining[position + part.len()..];
        } else {
            return false;
        }
    }
    ends_with_wildcard || remaining.is_empty()
}
