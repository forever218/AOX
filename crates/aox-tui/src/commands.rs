//! Slash-command registry: built-ins plus user/project prompt files.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const MAX_COMMANDS: usize = 64;
pub const MAX_DESCRIPTION_CHARS: usize = 200;
pub const MAX_BODY_BYTES: usize = 32_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Builtin {
    New,
    Cd,
    AddDir,
    Sessions,
    Settings,
    Model,
    Permissions,
    Plan,
    Goal,
    Diagnostics,
    Plugin,
    Mcp,
    Discover,
    Compact,
    Help,
    Cancel,
    Quit,
}

impl Builtin {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Cd => "cd",
            Self::AddDir => "add-dir",
            Self::Sessions => "sessions",
            Self::Settings => "settings",
            Self::Model => "model",
            Self::Permissions => "permissions",
            Self::Plan => "plan",
            Self::Goal => "goal",
            Self::Diagnostics => "diagnostics",
            Self::Plugin => "plugin",
            Self::Mcp => "mcp",
            Self::Discover => "discover",
            Self::Compact => "compact",
            Self::Help => "help",
            Self::Cancel => "cancel",
            Self::Quit => "quit",
        }
    }

    #[must_use]
    pub fn description(self) -> &'static str {
        match self {
            Self::New => "Start a new session",
            Self::Cd => "Change the working directory",
            Self::AddDir => "Add a directory granted workspace access",
            Self::Sessions => "Open the session picker",
            Self::Settings => "Open settings",
            Self::Model => "Show the provider and model settings",
            Self::Permissions => "Show the permission mode",
            Self::Plan => "Enter plan mode; /plan off leaves it",
            Self::Goal => "Set or view the goal for a long-running task",
            Self::Diagnostics => "Open diagnostics",
            Self::Plugin => "Show plugin and MCP diagnostics",
            Self::Mcp => "Manage MCP servers, OAuth, and probes",
            Self::Discover => "Search and install plugins from the market",
            Self::Compact => "Compact the current session",
            Self::Help => "Show keyboard help",
            Self::Cancel => "Cancel the running turn",
            Self::Quit => "Quit AOX",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CommandAction {
    Builtin(Builtin),
    Prompt {
        body: String,
    },
    /// A user-invocable `SKILL.md` package. The body is read when the command
    /// runs so edits made during the session are picked up.
    Skill {
        path: PathBuf,
        allowed_tools: Vec<String>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommandSpec {
    pub name: String,
    pub description: String,
    pub action: CommandAction,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CommandRegistry {
    commands: Vec<CommandSpec>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ParsedCommand {
    Builtin(Builtin),
    Cd(String),
    AddDir(String),
    Plan(String),
    Goal(String),
    Prompt(String),
    Skill {
        name: String,
        text: String,
        allowed_tools: Vec<String>,
    },
    Unknown(String),
    None,
}

impl CommandRegistry {
    #[must_use]
    pub fn builtins() -> Self {
        let commands = [
            Builtin::New,
            Builtin::Cd,
            Builtin::AddDir,
            Builtin::Sessions,
            Builtin::Settings,
            Builtin::Model,
            Builtin::Permissions,
            Builtin::Plan,
            Builtin::Goal,
            Builtin::Diagnostics,
            Builtin::Plugin,
            Builtin::Mcp,
            Builtin::Discover,
            Builtin::Compact,
            Builtin::Help,
            Builtin::Cancel,
            Builtin::Quit,
        ]
        .into_iter()
        .map(|builtin| CommandSpec {
            name: builtin.name().to_string(),
            description: builtin.description().to_string(),
            action: CommandAction::Builtin(builtin),
        })
        .collect::<Vec<_>>();
        let mut registry = Self { commands };
        for command in prompt_builtins() {
            registry.push(command);
        }
        registry
    }

    /// Discovers user prompt commands, workspace prompt commands, and
    /// user-invocable skills. Built-ins always take precedence.
    #[must_use]
    pub fn discover(workspace: &Path, include_project: bool) -> Self {
        let mut prompt: BTreeMap<String, CommandSpec> = BTreeMap::new();
        if let Some(root) = user_commands_root() {
            collect(&root, &mut prompt);
        }
        if include_project {
            collect(&workspace.join(".aox").join("commands"), &mut prompt);
        }
        let mut registry = Self::builtins();
        for (_, command) in prompt {
            registry.push(command);
        }
        for skill in aox_skills::SkillRegistry::discover(workspace, include_project).skills() {
            if !skill.user_invocable {
                continue;
            }
            registry.push(CommandSpec {
                name: skill.name.clone(),
                description: skill.description.clone(),
                action: CommandAction::Skill {
                    path: skill.path.clone(),
                    allowed_tools: skill.allowed_tools.clone(),
                },
            });
        }
        registry.commands.truncate(MAX_COMMANDS);
        registry
    }

    #[must_use]
    pub fn commands(&self) -> &[CommandSpec] {
        &self.commands
    }

    /// Adds a command contributed by a plugin or MCP server. The first
    /// registration of a name wins, so built-ins cannot be replaced.
    pub fn push(&mut self, spec: CommandSpec) {
        if self.commands.len() >= MAX_COMMANDS
            || self
                .commands
                .iter()
                .any(|command| command.name.eq_ignore_ascii_case(&spec.name))
        {
            return;
        }
        self.commands.push(spec);
    }

    #[must_use]
    pub fn parse(&self, input: &str) -> ParsedCommand {
        let input = input.trim_start();
        let Some(rest) = input.strip_prefix('/') else {
            return ParsedCommand::None;
        };
        let name = rest.split_whitespace().next().unwrap_or_default();
        if name.is_empty() {
            return ParsedCommand::None;
        }
        let args = rest[name.len()..].trim();
        if name.eq_ignore_ascii_case("cd") {
            return ParsedCommand::Cd(args.to_string());
        }
        if name.eq_ignore_ascii_case("add-dir") {
            return ParsedCommand::AddDir(args.to_string());
        }
        if name.eq_ignore_ascii_case("plan") {
            return ParsedCommand::Plan(args.to_string());
        }
        if name.eq_ignore_ascii_case("goal") {
            return ParsedCommand::Goal(args.to_string());
        }
        let Some(command) = self
            .commands
            .iter()
            .find(|command| command.name.eq_ignore_ascii_case(name))
        else {
            return ParsedCommand::Unknown(name.to_string());
        };
        match &command.action {
            CommandAction::Builtin(builtin) => ParsedCommand::Builtin(*builtin),
            CommandAction::Prompt { body } => ParsedCommand::Prompt(expand(body, args)),
            CommandAction::Skill {
                path,
                allowed_tools,
            } => {
                let Ok(text) = fs::read_to_string(path) else {
                    return ParsedCommand::Unknown(command.name.clone());
                };
                let (_, body) = split_frontmatter(&text);
                if body.trim().is_empty() {
                    return ParsedCommand::Unknown(command.name.clone());
                }
                ParsedCommand::Skill {
                    name: command.name.clone(),
                    text: expand(truncate_utf8(body.trim(), MAX_BODY_BYTES).as_str(), args),
                    allowed_tools: allowed_tools.clone(),
                }
            }
        }
    }
}

fn prompt_builtins() -> Vec<CommandSpec> {
    const COMMANDS: &[(&str, &str, &str)] = &[
        (
            "init",
            "Analyze the repository and update AGENTS.md",
            r#"Analyze this repository and create or update AGENTS.md at the project root.

Cover the languages, crates or packages, and entry points; the exact build, format, lint, test, and documentation commands; architecture boundaries and generated or read-only directories; and conventions that are not obvious from the code.

Read the existing AGENTS.md first when present and preserve correct user content. Keep the file concise and factual. Do not invent commands; verify them from the repository configuration.

$ARGUMENTS"#,
        ),
        (
            "review",
            "Review the current change for concrete defects",
            r#"Review the current change for concrete defects.

Use `git status` and `git diff` (against HEAD, or against the named base) to identify the change, then trace the affected call sites. Report confirmed problems with file paths and line numbers, ordered by severity, and separate speculation from confirmed defects. Do not modify files.

$ARGUMENTS"#,
        ),
        (
            "security-review",
            "Review the current change for security problems",
            r#"Run a security review of the pending change.

Read the diff, then check for injection and command construction flaws, path traversal, secret or credential exposure, unsafe or privileged operations, permissive network access, and dependency or supply-chain risks. Report each finding with its file, line, impact, and a concrete fix. Do not modify files.

$ARGUMENTS"#,
        ),
        (
            "commit",
            "Create a git commit for the current work",
            r#"Create a git commit for the current work.

1. Run `git status` and `git diff` (staged and unstaged) and inspect recent commit messages for style.
2. Stage the files that belong to this change; never stage secrets such as .env or credential files.
3. Write a concise message that explains what changed and why.
4. Commit. Do not push, amend, rebase, or change branches unless the user asked.

If hooks fail, fix the cause and create a new commit rather than bypassing them.

$ARGUMENTS"#,
        ),
        (
            "simplify",
            "Review changed code for reuse and simplification",
            r#"Review the changed code for reuse, simplification, and efficiency, then apply safe improvements.

Look for duplicated logic that an existing helper covers, dead or redundant branches, unnecessary allocations or copies, and error handling that can be expressed more directly. Preserve behavior and public interfaces. Run the project's format, lint, and test gates after editing.

$ARGUMENTS"#,
        ),
    ];
    COMMANDS
        .iter()
        .map(|(name, description, body)| CommandSpec {
            name: (*name).to_string(),
            description: (*description).to_string(),
            action: CommandAction::Prompt {
                body: (*body).to_string(),
            },
        })
        .collect()
}

fn expand(body: &str, args: &str) -> String {
    if body.contains("$ARGUMENTS") {
        return body.replace("$ARGUMENTS", args);
    }
    if args.is_empty() {
        body.to_string()
    } else {
        format!("{body}\n\n{args}")
    }
}

fn collect(root: &Path, commands: &mut BTreeMap<String, CommandSpec>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut files = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
        })
        .collect::<Vec<_>>();
    files.sort();
    for path in files {
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let Some(spec) = parse_command(&path, &text) else {
            continue;
        };
        commands.insert(spec.name.clone(), spec);
    }
}

fn parse_command(path: &Path, text: &str) -> Option<CommandSpec> {
    let name = path.file_stem()?.to_string_lossy().to_ascii_lowercase();
    if name.is_empty()
        || name.chars().count() > 64
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        return None;
    }
    let (frontmatter, body) = split_frontmatter(text);
    let description = frontmatter
        .lines()
        .find_map(|line| line.strip_prefix("description:"))
        .map(|value| {
            value
                .trim()
                .trim_matches(|character| character == '"' || character == '\'')
                .to_string()
        })
        .or_else(|| {
            body.lines()
                .find(|line| !line.trim().is_empty())
                .map(|line| line.trim().to_string())
        })?;
    let body = truncate_utf8(body.trim(), MAX_BODY_BYTES);
    if body.is_empty() {
        return None;
    }
    Some(CommandSpec {
        name,
        description: description.chars().take(MAX_DESCRIPTION_CHARS).collect(),
        action: CommandAction::Prompt { body },
    })
}

fn split_frontmatter(text: &str) -> (&str, &str) {
    let Some(rest) = text.strip_prefix("---\n") else {
        return ("", text);
    };
    let Some(end) = rest.find("\n---") else {
        return ("", text);
    };
    (&rest[..end], rest[end + 4..].trim_start_matches('\n'))
}

fn user_commands_root() -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)?;
    Some(home.join(".config").join("aox").join("commands"))
}

fn truncate_utf8(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let mut end = 0;
    for (index, character) in text.char_indices() {
        if index + character.len_utf8() > limit {
            break;
        }
        end = index + character.len_utf8();
    }
    format!("{}\n[truncated]", &text[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_parse_and_unknown_commands_are_reported() {
        let registry = CommandRegistry::builtins();
        assert_eq!(
            registry.parse("/compact"),
            ParsedCommand::Builtin(Builtin::Compact)
        );
        assert_eq!(
            registry.parse("  /model claude-opus-5-5"),
            ParsedCommand::Builtin(Builtin::Model)
        );
        assert_eq!(
            registry.parse("/nope"),
            ParsedCommand::Unknown("nope".to_string())
        );
        assert_eq!(registry.parse("/plan"), ParsedCommand::Plan(String::new()));
        assert_eq!(
            registry.parse("/plan off"),
            ParsedCommand::Plan("off".to_string())
        );
        assert_eq!(
            registry.parse("/plan design the migration"),
            ParsedCommand::Plan("design the migration".to_string())
        );
        assert_eq!(registry.parse("/goal"), ParsedCommand::Goal(String::new()));
        assert_eq!(
            registry.parse("/goal edit ship it"),
            ParsedCommand::Goal("edit ship it".to_string())
        );
        assert_eq!(registry.parse("hello"), ParsedCommand::None);
    }

    #[test]
    fn prompt_commands_expand_arguments_and_shadow_by_trust() {
        let temp = tempfile::TempDir::new().unwrap();
        let dir = temp.path().join(".aox/commands");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("audit.md"),
            "---\ndescription: Audit a change\n---\nAudit $ARGUMENTS carefully.\n",
        )
        .unwrap();
        let untrusted = CommandRegistry::discover(temp.path(), false);
        assert!(!untrusted
            .commands()
            .iter()
            .any(|command| command.name == "audit"));
        let trusted = CommandRegistry::discover(temp.path(), true);
        assert_eq!(
            trusted.parse("/audit the diff"),
            ParsedCommand::Prompt("Audit the diff carefully.".to_string())
        );
        assert_eq!(
            trusted.parse("/audit"),
            ParsedCommand::Prompt("Audit  carefully.".to_string())
        );
    }

    #[test]
    fn builtin_prompt_commands_expand() {
        let registry = CommandRegistry::builtins();
        for name in ["init", "review", "security-review", "commit", "simplify"] {
            let ParsedCommand::Prompt(text) = registry.parse(&format!("/{name}")) else {
                panic!("/{name} must be a prompt command");
            };
            assert!(!text.trim().is_empty(), "/{name} body is empty");
        }
        let ParsedCommand::Prompt(text) = registry.parse("/commit fix the bug") else {
            panic!("commit must expand arguments");
        };
        assert!(text.contains("fix the bug"), "{text}");
    }

    #[test]
    fn user_invocable_skills_become_prompt_commands() {
        let temp = tempfile::TempDir::new().unwrap();
        let dir = temp.path().join(".aox/skills/auditor");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            "---\nname: audit-skill\ndescription: Audit a change\n\
             allowed-tools: read_file, shell(git:*)\n---\nAudit $ARGUMENTS.\n",
        )
        .unwrap();
        let hidden = temp.path().join(".aox/skills/hidden");
        std::fs::create_dir_all(&hidden).unwrap();
        std::fs::write(
            hidden.join("SKILL.md"),
            "---\nname: hidden-skill\ndescription: Hidden\nuser-invocable: false\n---\nHidden.\n",
        )
        .unwrap();
        let registry = CommandRegistry::discover(temp.path(), true);
        assert!(registry
            .commands()
            .iter()
            .any(|command| command.name == "audit-skill"));
        assert!(!registry
            .commands()
            .iter()
            .any(|command| command.name == "hidden-skill"));
        assert_eq!(
            registry.parse("/audit-skill the patch"),
            ParsedCommand::Skill {
                name: "audit-skill".to_string(),
                text: "Audit the patch.".to_string(),
                allowed_tools: vec!["read_file".to_string(), "shell(git:*)".to_string()],
            }
        );
    }

    #[test]
    fn prompt_arguments_append_when_no_placeholder_exists() {
        let temp = tempfile::TempDir::new().unwrap();
        let dir = temp.path().join(".aox/commands");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("plan-work.md"), "Plan the work.\n").unwrap();
        let registry = CommandRegistry::discover(temp.path(), true);
        assert_eq!(
            registry.parse("/plan-work auth"),
            ParsedCommand::Prompt("Plan the work.\n\nauth".to_string())
        );
    }

    #[test]
    fn contributed_commands_never_replace_a_builtin() {
        let mut registry = CommandRegistry::builtins();
        registry.push(CommandSpec {
            name: "compact".to_string(),
            description: "shadow".to_string(),
            action: CommandAction::Prompt {
                body: "shadow".to_string(),
            },
        });
        assert_eq!(registry.commands().len(), 22);
        registry.push(CommandSpec {
            name: "deploy".to_string(),
            description: "Deploy the service".to_string(),
            action: CommandAction::Prompt {
                body: "Deploy $ARGUMENTS".to_string(),
            },
        });
        assert_eq!(
            registry.parse("/deploy staging"),
            ParsedCommand::Prompt("Deploy staging".to_string())
        );
    }

    #[test]
    fn cd_keeps_its_argument() {
        assert_eq!(
            CommandRegistry::builtins().parse("/cd nested"),
            ParsedCommand::Cd("nested".to_string())
        );
        assert_eq!(
            CommandRegistry::builtins().parse("/add-dir --trust nested"),
            ParsedCommand::AddDir("--trust nested".to_string())
        );
    }

    #[test]
    fn the_palette_uses_the_registry() {
        let registry = CommandRegistry::builtins();
        assert!(registry
            .commands()
            .iter()
            .any(|command| command.name == "compact"));
        assert!(registry
            .commands()
            .iter()
            .any(|command| command.name == "model"));
        assert!(registry
            .commands()
            .iter()
            .any(|command| command.name == "permissions"));
        assert!(registry
            .commands()
            .iter()
            .any(|command| command.name == "plan"));
        assert!(registry
            .commands()
            .iter()
            .any(|command| command.name == "goal"));
        assert!(registry
            .commands()
            .iter()
            .any(|command| command.name == "plugin"));
    }
}
