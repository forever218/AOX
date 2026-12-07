//! Suggested session rules for "always allow" approvals.

use aox_types::PermissionBehavior;
use serde_json::Value;

use crate::rules::{contains_compound_separator, PermissionRule, PermissionRuleSource};

/// Build a session rule that covers the current call but stays narrow.
#[must_use]
pub fn suggest_rule(tool: &str, input: &Value) -> String {
    let Some(content) = content_for(tool, input) else {
        return escape_component(tool);
    };
    let pattern = if tool == "shell" {
        shell_pattern(content)
    } else {
        content.to_string()
    };
    if pattern.is_empty() {
        return escape_component(tool);
    }
    format!("{}({})", escape_component(tool), escape_component(&pattern))
}

/// Parse a suggested rule as a session allow rule.
pub fn session_rule(rule: &str) -> Result<PermissionRule, crate::RuleParseError> {
    PermissionRule::parse(
        PermissionRuleSource::Session,
        PermissionBehavior::Allow,
        rule,
    )
}

/// Parse a turn-scoped skill allow rule removed when the current turn ends.
pub fn turn_rule(rule: &str) -> Result<PermissionRule, crate::RuleParseError> {
    PermissionRule::parse(
        PermissionRuleSource::SkillTurn,
        PermissionBehavior::Allow,
        rule,
    )
}

fn content_for<'a>(tool: &str, input: &'a Value) -> Option<&'a str> {
    match tool {
        "shell" => input.get("command").and_then(Value::as_str),
        "read_file" | "write_file" | "edit_file" | "delete_file" | "read_pdf" | "read_notebook"
        | "edit_notebook" | "list_dir" | "glob" | "grep" | "lsp" => input
            .get("file_path")
            .or_else(|| input.get("path"))
            .and_then(Value::as_str),
        _ => None,
    }
}

fn shell_pattern(command: &str) -> String {
    let trimmed = command.trim();
    if trimmed.is_empty() || contains_compound_separator(trimmed) {
        return trimmed.to_string();
    }
    let mut tokens = trimmed.split_whitespace();
    let first = match tokens.next() {
        Some(token) => token,
        None => return String::new(),
    };
    if first.contains('=') && !first.starts_with('-') {
        return trimmed.to_string();
    }
    match tokens.next() {
        Some(second) if !second.starts_with('-') => format!("{first} {second}:*"),
        _ => trimmed.to_string(),
    }
}

fn escape_component(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        if matches!(character, '\\' | '(' | ')') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shell_prefix_rules_keep_two_tokens() {
        assert_eq!(
            suggest_rule("shell", &json!({"command": "git status --short"})),
            "shell(git status:*)"
        );
        assert_eq!(
            suggest_rule("shell", &json!({"command": "pwd"})),
            "shell(pwd)"
        );
        assert_eq!(
            suggest_rule("shell", &json!({"command": "cargo test -q"})),
            "shell(cargo test:*)"
        );
    }

    #[test]
    fn flag_led_commands_use_an_exact_rule() {
        assert_eq!(
            suggest_rule("shell", &json!({"command": "rm -rf build"})),
            "shell(rm -rf build)"
        );
        assert_eq!(
            suggest_rule("shell", &json!({"command": "git --version"})),
            "shell(git --version)"
        );
    }

    #[test]
    fn compound_commands_are_exact() {
        assert_eq!(
            suggest_rule("shell", &json!({"command": "echo a && echo b"})),
            "shell(echo a && echo b)"
        );
    }

    #[test]
    fn file_rules_use_the_path() {
        assert_eq!(
            suggest_rule("edit_file", &json!({"file_path": "src/foo.rs"})),
            "edit_file(src/foo.rs)"
        );
        assert_eq!(suggest_rule("grep", &json!({"path": "."})), "grep(.)");
    }

    #[test]
    fn tools_without_content_use_a_tool_rule() {
        assert_eq!(suggest_rule("todo_write", &json!({})), "todo_write");
    }

    #[test]
    fn suggested_rules_parse_and_match() {
        let rule = session_rule(&suggest_rule(
            "shell",
            &json!({"command": "git status --short"}),
        ))
        .unwrap();
        assert!(rule.matches("shell", Some("git status --short")));
        assert!(rule.matches("shell", Some("git status")));
        assert!(!rule.matches("shell", Some("git push")));
    }
}
