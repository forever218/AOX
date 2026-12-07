use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::path::PathPolicy;
use crate::shell::ShellPolicy;
use crate::SafetyVerdict;

pub const RISK_CONTRACT_VERSION: u32 = 1;
pub const ASK_THRESHOLD: u8 = 40;
pub const DENY_THRESHOLD: u8 = 80;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskLevel {
    Low,
    Medium,
    High,
    Critical,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskAction {
    Allow,
    Ask,
    Deny,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskCategory {
    ReadOnly,
    WorkspaceMutation,
    Process,
    OpenWorld,
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RiskSignal {
    pub code: String,
    pub weight: u8,
    pub detail: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RiskAssessment {
    pub contract_version: u32,
    pub level: RiskLevel,
    pub score: u8,
    pub action: RiskAction,
    pub category: RiskCategory,
    pub signals: Vec<RiskSignal>,
}

#[derive(Clone, Debug)]
pub struct RiskRequest<'a> {
    pub tool_name: &'a str,
    pub input: &'a Value,
    pub cwd: &'a Path,
    pub workspace: &'a Path,
    pub additional_roots: &'a [PathBuf],
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RiskClassifier;

impl RiskClassifier {
    #[must_use]
    pub fn classify(&self, request: &RiskRequest<'_>) -> RiskAssessment {
        let mut signals = Vec::new();
        let path_policy =
            PathPolicy::new(request.workspace).with_roots(request.additional_roots.to_vec());
        let category = match request.tool_name {
            "read_file" | "read_pdf" | "read_notebook" | "list_dir" | "glob" | "grep" | "lsp"
            | "todo_write" | "present" | "memory_recall" => {
                add(&mut signals, "tool.read_only", 5, "read-only built-in");
                if let Some(path) = path_argument(request) {
                    match path_policy.check_read(Path::new(path), request.cwd) {
                        SafetyVerdict::Deny(reason) => {
                            add(&mut signals, "path.denied", 100, reason);
                        }
                        SafetyVerdict::AskProtected(reason) => {
                            add(&mut signals, "path.protected", 60, reason);
                        }
                        SafetyVerdict::Ask(reason) => {
                            add(&mut signals, "path.outside_workspace", 35, reason);
                        }
                        SafetyVerdict::Allow => {}
                    }
                }
                RiskCategory::ReadOnly
            }
            "task" | "list_agents" | "wait_agent" | "interrupt_agent" | "send_message" | "team" => {
                add(
                    &mut signals,
                    "tool.orchestration",
                    5,
                    "agent orchestration built-in",
                );
                RiskCategory::ReadOnly
            }
            "write_file" | "edit_file" | "edit_notebook" | "delete_file" => {
                add(
                    &mut signals,
                    "tool.workspace_mutation",
                    35,
                    "writes workspace content",
                );
                let Some(path) = path_argument(request) else {
                    add(
                        &mut signals,
                        "path.missing",
                        60,
                        "write tool has no path argument",
                    );
                    return assessment(signals, RiskCategory::WorkspaceMutation);
                };
                match path_policy.check_write(Path::new(path), request.cwd) {
                    SafetyVerdict::Deny(reason) => {
                        add(&mut signals, "path.denied", 100, reason);
                    }
                    SafetyVerdict::AskProtected(reason) => {
                        add(&mut signals, "path.protected", 80, reason);
                    }
                    SafetyVerdict::Ask(reason) => {
                        add(&mut signals, "path.outside_workspace", 70, reason);
                    }
                    SafetyVerdict::Allow => {
                        add(
                            &mut signals,
                            "path.in_workspace",
                            10,
                            "write inside workspace",
                        );
                    }
                }
                RiskCategory::WorkspaceMutation
            }
            "shell" => {
                add(&mut signals, "tool.process", 40, "spawns a process");
                let command = request
                    .input
                    .get("command")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                match ShellPolicy.check_with_roots(
                    command,
                    request.cwd,
                    request.workspace,
                    request.additional_roots,
                ) {
                    SafetyVerdict::Deny(reason) => {
                        add(&mut signals, "shell.denied", 100, reason);
                    }
                    SafetyVerdict::AskProtected(reason) => {
                        add(&mut signals, "shell.protected", 60, reason);
                    }
                    SafetyVerdict::Ask(reason) => {
                        if reason == "path is outside the workspace" {
                            add(&mut signals, "shell.outside_workspace", 35, reason);
                        } else {
                            add(&mut signals, "shell.requires_approval", 35, reason);
                        }
                    }
                    SafetyVerdict::Allow => {
                        add(&mut signals, "shell.read_only", 5, "read-only command");
                    }
                }
                add_command_signals(&mut signals, command);
                if request
                    .input
                    .get("dangerously_disable_sandbox")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    add(
                        &mut signals,
                        "shell.disable_sandbox",
                        60,
                        "command requests running outside the sandbox",
                    );
                }
                RiskCategory::Process
            }
            name if name.starts_with("mcp__") => {
                add(
                    &mut signals,
                    "mcp.open_world",
                    45,
                    "external MCP tool is open-world",
                );
                add(
                    &mut signals,
                    "tool.annotations_ignored",
                    15,
                    "server annotations do not grant trust",
                );
                RiskCategory::OpenWorld
            }
            _ => {
                add(&mut signals, "tool.unknown", 50, "unknown tool");
                RiskCategory::Unknown
            }
        };
        assessment(signals, category)
    }
}

fn path_argument<'a>(request: &'a RiskRequest<'_>) -> Option<&'a str> {
    request
        .input
        .get("file_path")
        .or_else(|| request.input.get("path"))
        .and_then(Value::as_str)
}

fn add(signals: &mut Vec<RiskSignal>, code: &str, weight: u8, detail: impl Into<String>) {
    signals.push(RiskSignal {
        code: code.to_string(),
        weight,
        detail: detail.into(),
    });
}

fn add_command_signals(signals: &mut Vec<RiskSignal>, command: &str) {
    let lower = command.to_ascii_lowercase();
    let env_only_removal = remove_item_targets_only_environment(&lower);
    for (needle, code, weight, detail) in [
        ("curl ", "shell.network", 35, "network-capable command"),
        ("curl.exe ", "shell.network", 35, "network-capable command"),
        ("wget ", "shell.network", 35, "network-capable command"),
        (
            "invoke-webrequest",
            "shell.network",
            35,
            "network-capable command",
        ),
        ("iwr ", "shell.network", 35, "network-capable command"),
        (
            "npm install",
            "shell.package_install",
            30,
            "package installation",
        ),
        (
            "pip install",
            "shell.package_install",
            30,
            "package installation",
        ),
        (
            "cargo install",
            "shell.package_install",
            30,
            "package installation",
        ),
        ("git push", "shell.remote_git", 40, "remote git mutation"),
        (
            "remove-item",
            "shell.destructive",
            50,
            "destructive command",
        ),
        ("rm ", "shell.destructive", 50, "destructive command"),
        ("ri ", "shell.destructive", 50, "destructive command"),
        ("del ", "shell.destructive", 50, "destructive command"),
        ("rd ", "shell.destructive", 50, "destructive command"),
        ("rmdir ", "shell.destructive", 50, "destructive command"),
        ("erase ", "shell.destructive", 50, "destructive command"),
        ("-encodedcommand", "shell.encoded", 70, "encoded PowerShell"),
        ("-enc ", "shell.encoded", 70, "encoded PowerShell"),
        ("sudo ", "shell.privilege", 70, "privilege escalation"),
        ("runas ", "shell.privilege", 70, "privilege escalation"),
    ] {
        // `Remove-Item Env:TMP` clears a process variable; it does not delete
        // files. Treating it as a destructive filesystem command makes an
        // otherwise safe cleanup command look critical.
        if (needle == "remove-item" || needle == "ri ") && env_only_removal {
            continue;
        }
        if has_command_signal(&lower, needle) {
            add(signals, code, weight, detail);
        }
    }
}

fn remove_item_targets_only_environment(command: &str) -> bool {
    let mut saw_removal = false;
    for segment in command.split([';', '|', '&', '\n']) {
        let after_verb = if let Some(index) = segment.find("remove-item") {
            &segment[index + "remove-item".len()..]
        } else {
            let trimmed = segment.trim_start();
            if let Some(rest) = trimmed.strip_prefix("ri ") {
                rest
            } else {
                continue;
            }
        };
        saw_removal = true;
        let mut expect_value = false;
        let mut environment = false;
        let mut filesystem = false;
        for token in after_verb.split_whitespace() {
            if expect_value {
                if is_environment_target(token) {
                    environment = true;
                } else if looks_like_filesystem_target(token) {
                    filesystem = true;
                }
                expect_value = false;
                continue;
            }
            if token.starts_with('-') {
                if matches!(
                    token,
                    "-path"
                        | "-literalpath"
                        | "-lp"
                        | "-erroraction"
                        | "-ea"
                        | "-erroractionpreference"
                        | "-credential"
                        | "-filter"
                        | "-include"
                        | "-exclude"
                ) {
                    expect_value = true;
                }
                continue;
            }
            if is_environment_target(token) {
                environment = true;
            } else {
                filesystem = true;
            }
        }
        if filesystem || !environment {
            return false;
        }
    }
    saw_removal
}

fn looks_like_filesystem_target(token: &str) -> bool {
    let token = token.trim_matches(|ch| matches!(ch, '"' | '\''));
    !token.is_empty()
        && (token.contains('\\')
            || token.contains('/')
            || token.contains('.')
            || token.starts_with('~')
            || token.starts_with('$'))
}

fn is_environment_target(token: &str) -> bool {
    let token = token.trim_matches(|ch| matches!(ch, '"' | '\''));
    !token.is_empty()
        && token.split(',').all(|part| {
            let part = part
                .trim_matches(|ch| matches!(ch, '"' | '\'' | ','))
                .to_ascii_lowercase();
            part.starts_with("env:") || part.starts_with("variable:")
        })
}

fn has_command_signal(lower: &str, needle: &str) -> bool {
    let mut start = 0;
    while let Some(offset) = lower[start..].find(needle) {
        let index = start + offset;
        let boundary = index == 0
            || lower[..index].chars().next_back().is_some_and(|ch| {
                ch.is_whitespace() || matches!(ch, ';' | '|' | '&' | '(' | '"' | '\'' | '`')
            });
        if boundary {
            return true;
        }
        start = index + needle.len();
    }
    false
}

fn assessment(signals: Vec<RiskSignal>, category: RiskCategory) -> RiskAssessment {
    let score = signals
        .iter()
        .map(|signal| signal.weight)
        .fold(0u8, u8::saturating_add);
    let forced_deny = signals.iter().any(|signal| signal.weight >= 100);
    let action = if forced_deny || score >= DENY_THRESHOLD {
        RiskAction::Deny
    } else if score >= ASK_THRESHOLD {
        RiskAction::Ask
    } else {
        RiskAction::Allow
    };
    let level = if forced_deny || score >= DENY_THRESHOLD {
        RiskLevel::Critical
    } else if score >= ASK_THRESHOLD {
        RiskLevel::High
    } else if score >= 20 {
        RiskLevel::Medium
    } else {
        RiskLevel::Low
    };
    RiskAssessment {
        contract_version: RISK_CONTRACT_VERSION,
        level,
        score,
        action,
        category,
        signals,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn classify(command: &str) -> RiskAssessment {
        RiskClassifier.classify(&RiskRequest {
            tool_name: "shell",
            input: &serde_json::json!({ "command": command }),
            cwd: Path::new("."),
            workspace: Path::new("."),
            additional_roots: &[],
        })
    }

    fn has_signal(assessment: &RiskAssessment, code: &str) -> bool {
        assessment.signals.iter().any(|signal| signal.code == code)
    }

    #[test]
    fn clearing_environment_variables_is_not_a_destructive_file_command() {
        let assessment =
            classify("Remove-Item Env:TMP,Env:TEMP,Env:TMPDIR -ErrorAction SilentlyContinue");
        assert!(!has_signal(&assessment, "shell.destructive"));
    }

    #[test]
    fn deleting_files_is_still_destructive() {
        let assessment = classify("Remove-Item -Recurse -Force notes.txt");
        assert!(has_signal(&assessment, "shell.destructive"));
    }
}
