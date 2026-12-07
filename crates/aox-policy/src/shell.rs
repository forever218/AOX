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
        if let Some(reason) = dangerous_pattern_reason(&lower) {
            return SafetyVerdict::Deny(reason.to_string());
        }
        let path_policy = PathPolicy::new(workspace).with_roots(additional_roots.to_vec());
        if had_env {
            if touches_protected_path(&normalized, cwd, &path_policy) {
                return SafetyVerdict::AskProtected("command touches a protected path".to_string());
            }
            return SafetyVerdict::Ask("environment overrides require approval".to_string());
        }
        if is_compound(&normalized) {
            if touches_protected_path(&normalized, cwd, &path_policy) {
                return SafetyVerdict::AskProtected("command touches a protected path".to_string());
            }
            return SafetyVerdict::Ask("compound commands require approval".to_string());
        }
        if normalized.contains('$') || normalized.contains('`') {
            if touches_protected_path(&normalized, cwd, &path_policy) {
                return SafetyVerdict::AskProtected("command touches a protected path".to_string());
            }
            return SafetyVerdict::Ask("shell expansion requires approval".to_string());
        }

        let Some(tokens) = split_words(&normalized) else {
            if touches_protected_path(&normalized, cwd, &path_policy) {
                return SafetyVerdict::AskProtected("command touches a protected path".to_string());
            }
            return SafetyVerdict::Ask("command cannot be parsed safely".to_string());
        };
        let Some(program) = tokens.first() else {
            return SafetyVerdict::Deny("command is empty".to_string());
        };
        let program = program.to_ascii_lowercase();
        if !READ_ONLY_COMMANDS.contains(&program.as_str()) {
            if touches_protected_path(&normalized, cwd, &path_policy) {
                return SafetyVerdict::AskProtected("command touches a protected path".to_string());
            }
            return SafetyVerdict::Ask("command requires approval".to_string());
        }

        if tokens.iter().any(|token| {
            UNSAFE_FLAGS
                .iter()
                .any(|flag| token == flag || token.starts_with(&format!("{flag}=")))
        }) {
            return SafetyVerdict::Deny("read-only command uses an unsafe flag".to_string());
        }

        let mut verdict = SafetyVerdict::Allow;
        for token in tokens
            .iter()
            .skip(1)
            .filter(|token| !token.starts_with('-'))
        {
            let path = Path::new(token);
            let checked = if is_path_like(token) || (program != "rg" && program != "grep") {
                path_policy.check(path, cwd, PathAccess::Read)
            } else if path_policy.is_protected_path(path, cwd) {
                SafetyVerdict::AskProtected("protected path requires approval".to_string())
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

    pub(crate) fn is_read_only_command(&self, command: &str) -> bool {
        let command = command.trim();
        if command.is_empty() || command.contains('\0') {
            return false;
        }
        let (normalized, had_env) = strip_env_prefix(command);
        if had_env
            || dangerous_pattern_reason(&normalized.to_ascii_lowercase()).is_some()
            || is_compound(&normalized)
            || normalized.contains('$')
            || normalized.contains('`')
        {
            return false;
        }
        let Some(tokens) = split_words(&normalized) else {
            return false;
        };
        let Some(program) = tokens.first() else {
            return false;
        };
        let program = program.to_ascii_lowercase();
        READ_ONLY_COMMANDS.contains(&program.as_str())
            && !tokens.iter().any(|token| {
                UNSAFE_FLAGS
                    .iter()
                    .any(|flag| token == flag || token.starts_with(&format!("{flag}=")))
            })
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
    // PowerShell treats CR as a statement terminator just like LF; omitting
    // it would let two statements masquerade as one read-only command.
    ["&&", "||", ";", "|", "&", "\n", "\r", ">", "<", "`", "$("]
        .iter()
        .any(|marker| command.contains(marker))
}

fn is_path_like(token: &str) -> bool {
    token.contains('/') || token.contains('\\') || token.starts_with('.') || token.starts_with('~')
}

fn dangerous_pattern_reason(command: &str) -> Option<&'static str> {
    if let Some(reason) = dangerous_pattern_raw(command) {
        return Some(reason);
    }
    let normalized = normalize_for_danger(command);
    if normalized != command {
        return dangerous_pattern_raw(&normalized);
    }
    None
}

fn normalize_for_danger(command: &str) -> String {
    let mut unquoted = String::with_capacity(command.len());
    for character in command.chars() {
        if character == '"' || character == '\'' {
            continue;
        }
        if cfg!(windows) && (character == '^' || character == '`') {
            continue;
        }
        if !cfg!(windows) && character == '\\' {
            continue;
        }
        unquoted.push(character);
    }
    unquoted.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn dangerous_pattern_raw(command: &str) -> Option<&'static str> {
    if cfg!(windows) && windows_destructive_removal(command) {
        return Some(
            "command matches a dangerous pattern: recursive/wildcard deletion of root, system, or wildcard targets is blocked; list exact files and remove workspace paths individually with Remove-Item -LiteralPath",
        );
    }
    if (command.contains("curl ") || command.contains("wget "))
        && ["| sh", "| bash", "| zsh", "|sh", "|bash", "|zsh"]
            .iter()
            .any(|suffix| command.contains(suffix))
    {
        return Some("command matches a dangerous pattern");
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
    if PATTERNS.iter().any(|pattern| command.contains(pattern)) {
        Some("command matches a dangerous pattern")
    } else {
        None
    }
}

fn touches_protected_path(command: &str, cwd: &Path, path_policy: &PathPolicy) -> bool {
    touches_protected_path_depth(command, cwd, path_policy, 0)
}

fn touches_protected_path_depth(
    command: &str,
    cwd: &Path,
    path_policy: &PathPolicy,
    depth: usize,
) -> bool {
    if depth > 4 || command.trim().is_empty() {
        return false;
    }
    for segment in split_unquoted_operators(command) {
        let trimmed = segment.trim();
        if trimmed.is_empty() {
            continue;
        }
        let words = split_words(trimmed).unwrap_or_else(|| {
            trimmed
                .split_whitespace()
                .map(|part| part.trim_matches(|ch| ch == '"' || ch == '\'').to_string())
                .collect()
        });
        if let Some(program) = words.first() {
            let lower = program.to_ascii_lowercase();
            match lower.as_str() {
                "sh" | "bash" | "zsh" | "dash" | "ksh" => {
                    if words.get(1).is_some_and(|arg| arg == "-c")
                        && words.len() > 2
                        && touches_protected_path_depth(
                            &words[2..].join(" "),
                            cwd,
                            path_policy,
                            depth + 1,
                        )
                    {
                        return true;
                    }
                }
                "cmd" | "cmd.exe" => {
                    if let Some(index) = words.iter().position(|arg| {
                        arg.eq_ignore_ascii_case("/c") || arg.eq_ignore_ascii_case("/k")
                    }) {
                        if touches_protected_path_depth(
                            &words[index + 1..].join(" "),
                            cwd,
                            path_policy,
                            depth + 1,
                        ) {
                            return true;
                        }
                    }
                }
                "powershell" | "powershell.exe" | "pwsh" | "pwsh.exe" => {
                    if let Some(index) = words.iter().position(|arg| {
                        arg.eq_ignore_ascii_case("-command") || arg.eq_ignore_ascii_case("-c")
                    }) {
                        if touches_protected_path_depth(
                            &words[index + 1..].join(" "),
                            cwd,
                            path_policy,
                            depth + 1,
                        ) {
                            return true;
                        }
                    }
                }
                _ => {}
            }
        }
        for token in words {
            if token.is_empty() || token.starts_with('-') {
                continue;
            }
            if path_policy.is_protected_path(Path::new(&token), cwd) {
                return true;
            }
        }
    }
    false
}

fn split_unquoted_operators(command: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for character in command.chars() {
        if escaped {
            current.push(character);
            escaped = false;
            continue;
        }
        if character == '\\' && !cfg!(windows) && quote != Some('\'') {
            escaped = true;
            current.push(character);
            continue;
        }
        if let Some(active) = quote {
            if character == active {
                quote = None;
            }
            current.push(character);
            continue;
        }
        if character == '"' || character == '\'' {
            quote = Some(character);
            current.push(character);
        } else if matches!(character, ';' | '|' | '&' | '>' | '<' | '\n' | '\r') {
            if !current.trim().is_empty() {
                segments.push(std::mem::take(&mut current));
            } else {
                current.clear();
            }
        } else {
            current.push(character);
        }
    }
    if !current.trim().is_empty() {
        segments.push(current);
    }
    segments
}

fn windows_destructive_removal(command: &str) -> bool {
    const VERBS: &[&str] = &[
        "remove-item",
        "rm",
        "ri",
        "del",
        "rd",
        "rmdir",
        "erase",
        "remove-item.exe",
        "rm.exe",
        "del.exe",
        "rmdir.exe",
    ];
    for segment in split_unquoted_operators(command) {
        let trimmed = segment.trim();
        if trimmed.is_empty() {
            continue;
        }
        let words = split_words(trimmed).unwrap_or_else(|| {
            trimmed
                .split_whitespace()
                .map(|part| part.trim_matches(|ch| ch == '"' || ch == '\'').to_string())
                .collect()
        });
        let Some(first) = words.first() else {
            continue;
        };
        let program = first
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(first)
            .to_ascii_lowercase();
        if !VERBS.contains(&program.as_str()) {
            continue;
        }
        if words
            .iter()
            .skip(1)
            .filter(|arg| !arg.starts_with('-') && !arg.starts_with('/'))
            .flat_map(|arg| arg.split(','))
            .any(is_windows_destructive_target)
        {
            return true;
        }
    }
    false
}

fn is_windows_destructive_target(arg: &str) -> bool {
    let trimmed = arg.trim_matches(|ch| ch == '"' || ch == '\'').trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.replace('/', "\\").to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "c:" | "c:\\"
            | "\\"
            | "~"
            | "$home"
            | "$env:userprofile"
            | "*"
            | "\\*"
            | ".\\*"
            | "."
            | ".."
    ) || (lower.len() == 3 && lower.as_bytes()[1] == b':' && lower.as_bytes()[2] == b'\\')
        || lower.ends_with("\\*")
        || lower.starts_with("$home\\")
        || lower.starts_with("$env:userprofile\\")
        || lower.starts_with("~\\")
    {
        return true;
    }
    [
        r"c:\windows",
        r"c:\users",
        r"c:\program files",
        r"c:\program files (x86)",
        r"c:\programdata",
    ]
    .iter()
    .any(|root| {
        lower == *root
            || lower
                .strip_prefix(root)
                .is_some_and(|rest| rest.starts_with('\\'))
    })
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
