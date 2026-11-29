use std::path::{Path, PathBuf};

use crate::path::{PathAccess, PathPolicy};
use crate::SafetyVerdict;

const READ_ONLY_COMMANDS: &[&str] = &["ls", "pwd", "cat", "head", "tail", "wc", "rg", "grep"];

const UNSAFE_FLAGS: &[&str] = &[
    "--pre",
    "--pre-glob",
    "--search-zip",
    "--hostname-bin",
    "--config",
    "--ext-diff",
    "--textconv",
    "--output",
    "--exec",
    "--no-index",
    "-c",
    "-o",
];

#[derive(Clone, Copy, Debug, Default)]
pub struct ShellPolicy;

impl ShellPolicy {
    #[must_use]
    pub fn check(&self, command: &str, cwd: &Path, workspace: &Path) -> SafetyVerdict {
        self.check_with_roots(command, cwd, workspace, &[])
    }

    /// Checks a command with additional directory roots granted the same
    /// read access as the workspace.
    #[must_use]
    pub fn check_with_roots(
        &self,
        command: &str,
        cwd: &Path,
        workspace: &Path,
        additional_roots: &[PathBuf],
    ) -> SafetyVerdict {
        let command = command.trim();
        if command.is_empty() {
            return SafetyVerdict::Deny("command is empty".to_string());
        }
        if command.contains('\0') {
            return SafetyVerdict::Deny("command contains NUL".to_string());
        }

        let (normalized, had_env) = strip_env_prefix(command);
        let lower = normalized.to_ascii_lowercase();
        if dangerous_pattern(&lower) {
            return SafetyVerdict::Deny("command matches a dangerous pattern".to_string());
        }
        if had_env {
            return SafetyVerdict::Ask("environment overrides require approval".to_string());
        }
        if is_compound(&normalized) {
            return SafetyVerdict::Ask("compound commands require approval".to_string());
        }
        if normalized.contains('$') || normalized.contains('`') {
            return SafetyVerdict::Ask("shell expansion requires approval".to_string());
        }

        let Some(tokens) = split_words(&normalized) else {
            return SafetyVerdict::Ask("command cannot be parsed safely".to_string());
        };
        let Some(program) = tokens.first() else {
            return SafetyVerdict::Deny("command is empty".to_string());
        };
        let program = program.to_ascii_lowercase();
        if !READ_ONLY_COMMANDS.contains(&program.as_str()) {
            return SafetyVerdict::Ask("command requires approval".to_string());
        }

        if tokens.iter().any(|token| {
            UNSAFE_FLAGS
                .iter()
                .any(|flag| token == flag || token.starts_with(&format!("{flag}=")))
        }) {
            return SafetyVerdict::Deny("read-only command uses an unsafe flag".to_string());
        }

        let path_policy = PathPolicy::new(workspace).with_roots(additional_roots.to_vec());
        let mut verdict = SafetyVerdict::Allow;
        for token in tokens
            .iter()
            .skip(1)
            .filter(|token| !token.starts_with('-'))
        {
            let path = Path::new(token);
            let checked = if is_path_like(token) || program != "rg" && program != "grep" {
                path_policy.check(path, cwd, PathAccess::Read)
            } else {
                SafetyVerdict::Allow
            };
            match checked {
                SafetyVerdict::Deny(reason) => return SafetyVerdict::Deny(reason),
                SafetyVerdict::AskProtected(reason) => {
                    verdict = SafetyVerdict::AskProtected(reason);
                }
                SafetyVerdict::Ask(reason) => {
                    if matches!(verdict, SafetyVerdict::Allow) {
                        verdict = SafetyVerdict::Ask(reason);
                    }
                }
                SafetyVerdict::Allow => {}
            }
        }
        verdict
    }

    #[must_use]
    pub fn content_for_rules(command: &str) -> String {
        strip_env_prefix(command).0
    }
}

fn strip_env_prefix(command: &str) -> (String, bool) {
    let mut rest = command.trim();
    let mut had_env = false;
    loop {
        let Some(token) = rest.split_whitespace().next() else {
            break;
        };
        if !is_env_assignment(token) {
            break;
        }
        had_env = true;
        rest = rest[token.len()..].trim_start();
    }
    (rest.to_string(), had_env)
}

fn is_env_assignment(token: &str) -> bool {
    let Some((name, _value)) = token.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '_')
}

fn is_compound(command: &str) -> bool {
    ["&&", "||", ";", "|", "&", "\n", ">", "<", "`", "$("]
        .iter()
        .any(|marker| command.contains(marker))
}

fn is_path_like(token: &str) -> bool {
    token.contains('/') || token.contains('\\') || token.starts_with('.') || token.starts_with('~')
}

fn dangerous_pattern(command: &str) -> bool {
    if cfg!(windows) && windows_destructive_removal(command) {
        return true;
    }
    if (command.contains("curl ") || command.contains("wget "))
        && ["| sh", "| bash", "| zsh", "|sh", "|bash", "|zsh"]
            .iter()
            .any(|suffix| command.contains(suffix))
    {
        return true;
    }
    const PATTERNS: &[&str] = &[
        "rm -rf /",
        "rm -fr /",
        "rm --no-preserve-root",
        "mkfs",
        "dd if=",
        ":(){",
        "/dev/tcp/",
        "nc -e",
        "ncat -e",
        "bash -i",
        "sh -i",
        "chmod 777 /",
        "curl | sh",
        "curl|sh",
        "wget | sh",
        "wget|sh",
    ];
    PATTERNS.iter().any(|pattern| command.contains(pattern))
}

fn windows_destructive_removal(command: &str) -> bool {
    let removal = ["remove-item", "rm ", "ri ", "del ", "rd ", "rmdir", "erase"];
    let targets_root = command.contains(" c:\\")
        || command.contains(" c:/")
        || command.contains(" /")
        || command.contains(" \\")
        || command.contains(" ~")
        || command.contains("$home")
        || command.contains("$env:userprofile")
        || command.contains(" *")
        || command.contains(r"\*")
        || command.contains("/*")
        || command.contains(r".\*");
    let protected_root = [
        r"c:\windows",
        "c:/windows",
        r"c:\users",
        "c:/users",
        r"c:\program files",
        "c:/program files",
        r"c:\programdata",
        "c:/programdata",
    ]
    .iter()
    .any(|path| command.contains(path));
    removal.iter().any(|word| command.contains(word)) && (targets_root || protected_root)
}

pub(crate) fn split_words(command: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for character in command.chars() {
        if escaped {
            current.push(character);
            escaped = false;
            continue;
        }
        // AOX runs PowerShell on Windows; both quote styles group words there.
        if character == '\\' && !cfg!(windows) && quote != Some('\'') {
            escaped = true;
            continue;
        }
        if character == '^' && cfg!(windows) && quote.is_none() {
            escaped = true;
            continue;
        }
        if let Some(active) = quote {
            if character == active {
                quote = None;
            } else {
                current.push(character);
            }
            continue;
        }
        if character == '"' || character == '\'' {
            quote = Some(character);
        } else if character.is_whitespace() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
        } else {
            current.push(character);
        }
    }
    if quote.is_some() || escaped {
        return None;
    }
    if !current.is_empty() {
        words.push(current);
    }
    Some(words)
}
