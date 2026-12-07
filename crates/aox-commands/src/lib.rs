//! Slash-command registry: typed prompt, local, and panel commands.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const MAX_COMMANDS: usize = 96;
pub const MAX_DESCRIPTION_CHARS: usize = 200;
pub const MAX_BODY_BYTES: usize = 32_000;
pub const MAX_ALIASES: usize = 4;
pub const MAX_ALLOWED_TOOLS: usize = 32;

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
    Providers,
    Plugin,
    Mcp,
    Discover,
    Compact,
    Rewind,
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
            Self::Providers => "providers",
            Self::Plugin => "plugin",
            Self::Mcp => "mcp",
            Self::Discover => "discover",
            Self::Compact => "compact",
            Self::Rewind => "rewind",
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
            Self::Model => "Open the model picker",
            Self::Permissions => "Show the permission mode",
            Self::Plan => "Enter plan mode; /plan off leaves it",
            Self::Goal => "Set or view the goal for a long-running task",
            Self::Diagnostics => "Open diagnostics",
            Self::Providers => "Manage providers and credentials",
            Self::Plugin => "Show plugin and MCP diagnostics",
            Self::Mcp => "Manage MCP servers, OAuth, and probes",
            Self::Discover => "Search and install plugins from the market",
            Self::Compact => "Compact the current session",
            Self::Rewind => "Restore files changed in the last turn",
            Self::Help => "Show keyboard help",
            Self::Cancel => "Cancel the running turn",
            Self::Quit => "Quit AOX",
        }
    }
}

/// A command that opens a host panel. Panels execute immediately even while a
/// turn is running because they never mutate the conversation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Panel {
    Context,
    Cost,
    Diff,
    Export,
    Theme,
    Keybindings,
    Doctor,
}

impl Panel {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Context => "context",
            Self::Cost => "cost",
            Self::Diff => "diff",
            Self::Export => "export",
            Self::Theme => "theme",
            Self::Keybindings => "keybindings",
            Self::Doctor => "doctor",
        }
    }

    #[must_use]
    pub fn description(self) -> &'static str {
        match self {
            Self::Context => "Show the current context and session facts",
            Self::Cost => "Show token usage and activity counters",
            Self::Diff => "Show files changed during the last turn",
            Self::Export => "Export the transcript to the session directory",
            Self::Theme => "Show or switch the color theme",
            Self::Keybindings => "Show the keyboard map",
            Self::Doctor => "Open diagnostics",
        }
    }

    const ALL: [Panel; 7] = [
        Self::Context,
        Self::Cost,
        Self::Diff,
        Self::Export,
        Self::Theme,
        Self::Keybindings,
        Self::Doctor,
    ];
}

/// When a command may run. Idle-only commands change session identity or the
/// working directory and are hidden from the palette while a turn runs.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Availability {
    #[default]
    Always,
    Idle,
}

impl Availability {
    #[must_use]
    pub fn allows(self, running: bool) -> bool {
        self == Self::Always || !running
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PromptCommand {
    pub body: String,
    pub allowed_tools: Vec<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// `context: fork`: the body should run in a subagent.
    pub fork: bool,
    pub argument_hint: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LocalCommand {
    Builtin(Builtin),
    /// A user-invocable `SKILL.md` package. The body is read when the command
    /// runs so edits made during the session are picked up.
    Skill {
        path: PathBuf,
        allowed_tools: Vec<String>,
        model: Option<String>,
        effort: Option<String>,
        fork: bool,
        agent: Option<String>,
    },
    /// An MCP prompt exposed as a slash command.
    McpPrompt {
        server: String,
        name: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CommandAction {
    Prompt(PromptCommand),
    Local(LocalCommand),
    Panel(Panel),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommandSpec {
    pub name: String,
    pub description: String,
    pub aliases: Vec<String>,
    pub hidden: bool,
    pub availability: Availability,
    pub action: CommandAction,
}

impl CommandSpec {
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        action: CommandAction,
    ) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            aliases: Vec::new(),
            hidden: false,
            availability: Availability::Always,
            action,
        }
    }

    #[must_use]
    pub fn with_aliases(mut self, aliases: &[&str]) -> Self {
        self.aliases = aliases
            .iter()
            .map(|alias| alias.to_string())
            .take(MAX_ALIASES)
            .collect();
        self
    }

    #[must_use]
    pub fn idle_only(mut self) -> Self {
        self.availability = Availability::Idle;
        self
    }

    #[must_use]
    pub fn with_hidden(mut self, hidden: bool) -> Self {
        self.hidden = hidden;
        self
    }

    #[must_use]
    pub fn hint(&self) -> Option<&str> {
        match &self.action {
            CommandAction::Prompt(prompt) => prompt.argument_hint.as_deref(),
            CommandAction::Local(LocalCommand::Skill { .. }) => Some("$ARGUMENTS"),
            CommandAction::Local(LocalCommand::McpPrompt { .. }) => Some("[arguments]"),
            CommandAction::Local(LocalCommand::Builtin(_)) | CommandAction::Panel(_) => None,
        }
    }

    #[must_use]
    pub fn visible(&self, running: bool) -> bool {
        !self.hidden && self.availability.allows(running)
    }

    fn matches(&self, name: &str) -> bool {
        self.name.eq_ignore_ascii_case(name)
            || self
                .aliases
                .iter()
                .any(|alias| alias.eq_ignore_ascii_case(name))
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CommandRegistry {
    commands: Vec<CommandSpec>,
}

/// Prompt metadata an MCP server advertised at connect time.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct McpPromptCommand {
    pub server: String,
    pub name: String,
    pub description: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PromptInvocation {
    pub text: String,
    pub allowed_tools: Vec<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub fork: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ParsedCommand {
    Builtin {
        builtin: Builtin,
        args: String,
    },
    Cd(String),
    AddDir(String),
    Plan(String),
    Goal(String),
    Prompt(PromptInvocation),
    Skill {
        name: String,
        text: String,
        allowed_tools: Vec<String>,
        model: Option<String>,
        effort: Option<String>,
        fork: bool,
        agent: Option<String>,
    },
    McpPrompt {
        server: String,
        name: String,
        arguments: String,
    },
    Panel {
        panel: Panel,
        args: String,
    },
    Unknown(String),
    None,
}

impl CommandRegistry {
    #[must_use]
    pub fn builtins() -> Self {
        let mut commands = Vec::new();
        for builtin in [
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
            Builtin::Providers,
            Builtin::Plugin,
            Builtin::Mcp,
            Builtin::Discover,
            Builtin::Compact,
            Builtin::Rewind,
            Builtin::Help,
            Builtin::Cancel,
            Builtin::Quit,
        ] {
            let mut spec = CommandSpec::new(
                builtin.name(),
                builtin.description(),
                CommandAction::Local(LocalCommand::Builtin(builtin)),
            );
            spec = match builtin {
                Builtin::New => spec.with_aliases(&["clear"]),
                Builtin::Sessions => spec.with_aliases(&["resume"]),
                Builtin::Permissions => spec.with_aliases(&["mode"]),
                Builtin::Diagnostics => spec.with_aliases(&["info"]),
                Builtin::Help => spec.with_aliases(&["keys"]),
                _ => spec,
            };
            if matches!(
                builtin,
                Builtin::New | Builtin::Cd | Builtin::AddDir | Builtin::Sessions | Builtin::Rewind
            ) {
                spec = spec.idle_only();
            }
            commands.push(spec);
        }
        let mut registry = Self { commands };
        for command in prompt_builtins() {
            registry.push(command);
        }
        for panel in Panel::ALL {
            let spec = match panel {
                Panel::Context => CommandSpec::new(
                    panel.name(),
                    panel.description(),
                    CommandAction::Panel(panel),
                )
                .with_aliases(&["ctx"]),
                Panel::Cost => CommandSpec::new(
                    panel.name(),
                    panel.description(),
                    CommandAction::Panel(panel),
                )
                .with_aliases(&["usage"]),
                Panel::Diff => CommandSpec::new(
                    panel.name(),
                    panel.description(),
                    CommandAction::Panel(panel),
                )
                .with_aliases(&["changes"]),
                Panel::Export => CommandSpec::new(
                    panel.name(),
                    panel.description(),
                    CommandAction::Panel(panel),
                )
                .with_aliases(&["save"]),
                Panel::Theme => CommandSpec::new(
                    panel.name(),
                    panel.description(),
                    CommandAction::Panel(panel),
                )
                .with_aliases(&["colors"]),
                Panel::Keybindings => CommandSpec::new(
                    panel.name(),
                    panel.description(),
                    CommandAction::Panel(panel),
                )
                .with_aliases(&["keymap"]),
                Panel::Doctor => CommandSpec::new(
                    panel.name(),
                    panel.description(),
                    CommandAction::Panel(panel),
                )
                .with_aliases(&["health"]),
            };
            registry.push(spec);
        }
        registry
    }

    /// Discovers user prompt commands, workspace prompt commands, and
    /// user-invocable skills. Built-ins always take precedence.
    #[must_use]
    pub fn discover(workspace: &Path, include_project: bool) -> Self {
        Self::discover_with_contributions(workspace, include_project, &[], &[])
    }

    /// Discovers standard roots plus plugin command files and skill roots.
    /// Plugin commands are lower precedence than user and project commands.
    #[must_use]
    pub fn discover_with_contributions(
        workspace: &Path,
        include_project: bool,
        command_files: &[PathBuf],
        skill_roots: &[PathBuf],
    ) -> Self {
        Self::discover_with_mcp_prompts(workspace, include_project, command_files, skill_roots, &[])
    }

    /// Discovers standard roots plus plugin contributions and MCP prompts.
    /// MCP prompts are appended after skills and use `server:prompt` names.
    #[must_use]
    pub fn discover_with_mcp_prompts(
        workspace: &Path,
        include_project: bool,
        command_files: &[PathBuf],
        skill_roots: &[PathBuf],
        mcp_prompts: &[McpPromptCommand],
    ) -> Self {
        Self::discover_with_mcp_prompts_selected(
            workspace,
            include_project,
            command_files,
            skill_roots,
            mcp_prompts,
            None,
        )
    }

    /// Discovers commands with an ordered skill selection. The runtime has
    /// already validated the selection; a missing name is skipped here.
    #[must_use]
    pub fn discover_with_mcp_prompts_selected(
        workspace: &Path,
        include_project: bool,
        command_files: &[PathBuf],
        skill_roots: &[PathBuf],
        mcp_prompts: &[McpPromptCommand],
        skill_selection: Option<&[String]>,
    ) -> Self {
        let mut prompt: BTreeMap<String, CommandSpec> = BTreeMap::new();
        for path in command_files {
            collect_file(path, &mut prompt);
        }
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
        let skill_registry = aox_skills::SkillRegistry::discover_selected(
            workspace,
            include_project,
            skill_roots,
            skill_selection,
        )
        .unwrap_or_else(|_| {
            aox_skills::SkillRegistry::discover_with_roots(workspace, include_project, skill_roots)
        });
        let mut skills = skill_registry.skills();
        if let Some(selection) = skill_selection {
            skills = selection
                .iter()
                .filter_map(|name| skills.iter().find(|skill| skill.name == *name).cloned())
                .collect();
        }
        for skill in skills {
            if !skill.user_invocable {
                continue;
            }
            registry.push(CommandSpec::new(
                skill.name.clone(),
                skill.description.clone(),
                CommandAction::Local(LocalCommand::Skill {
                    path: skill.path.clone(),
                    allowed_tools: skill.allowed_tools.clone(),
                    model: skill.model.clone(),
                    effort: skill.effort.clone(),
                    fork: skill.context == aox_skills::SkillContext::Fork,
                    agent: skill.agent.clone(),
                }),
            ));
        }
        for prompt in mcp_prompts {
            let name = format!(
                "{}:{}",
                command_component(&prompt.server),
                command_component(&prompt.name)
            );
            let description = prompt
                .description
                .clone()
                .filter(|description| !description.trim().is_empty())
                .unwrap_or_else(|| format!("MCP prompt {} from {}", prompt.name, prompt.server));
            registry.push(CommandSpec::new(
                name,
                description,
                CommandAction::Local(LocalCommand::McpPrompt {
                    server: prompt.server.clone(),
                    name: prompt.name.clone(),
                }),
            ));
        }
        registry.commands.truncate(MAX_COMMANDS);
        registry
    }

    #[must_use]
    pub fn commands(&self) -> &[CommandSpec] {
        &self.commands
    }

    /// Resolves a command name or alias, case-insensitively.
    #[must_use]
    pub fn command(&self, name: &str) -> Option<&CommandSpec> {
        self.commands.iter().find(|command| command.matches(name))
    }

    /// Palette entries for the current agent state. Hidden commands and
    /// idle-only commands stay out while a turn runs.
    #[must_use]
    pub fn visible_commands(&self, running: bool) -> Vec<&CommandSpec> {
        self.commands
            .iter()
            .filter(|command| command.visible(running))
            .collect()
    }

    /// Adds a command contributed by a plugin or MCP server. A command whose
    /// primary name collides with an existing entry is dropped; colliding
    /// aliases are stripped while keeping the command.
    pub fn push(&mut self, mut spec: CommandSpec) {
        if self.commands.len() >= MAX_COMMANDS || self.command(&spec.name).is_some() {
            return;
        }
        let mut seen = Vec::new();
        let name = spec.name.clone();
        spec.aliases.retain(|alias| {
            if alias.eq_ignore_ascii_case(&name)
                || self.command(alias).is_some()
                || seen
                    .iter()
                    .any(|existing: &String| existing.eq_ignore_ascii_case(alias))
            {
                return false;
            }
            seen.push(alias.clone());
            true
        });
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
        let Some(command) = self.command(name) else {
            return ParsedCommand::Unknown(name.to_string());
        };
        match &command.action {
            CommandAction::Local(LocalCommand::Builtin(builtin)) => ParsedCommand::Builtin {
                builtin: *builtin,
                args: args.to_string(),
            },
            CommandAction::Prompt(prompt) => ParsedCommand::Prompt(PromptInvocation {
                text: expand(&prompt.body, args),
                allowed_tools: prompt.allowed_tools.clone(),
                model: prompt.model.clone(),
                effort: prompt.effort.clone(),
                fork: prompt.fork,
            }),
            CommandAction::Panel(panel) => ParsedCommand::Panel {
                panel: *panel,
                args: args.to_string(),
            },
            CommandAction::Local(LocalCommand::Skill {
                path,
                allowed_tools,
                model,
                effort,
                fork,
                agent,
            }) => {
                let Ok(text) = fs::read_to_string(path) else {
                    return ParsedCommand::Unknown(command.name.clone());
                };
                let (_, body) = split_frontmatter(&text);
                if body.trim().is_empty() {
                    return ParsedCommand::Unknown(command.name.clone());
                }
                if let Some(fresh) = aox_skills::Skill::from_markdown(path, &text) {
                    if !fresh.user_invocable {
                        return ParsedCommand::Unknown(command.name.clone());
                    }
                    return ParsedCommand::Skill {
                        name: command.name.clone(),
                        text: expand(truncate_utf8(body.trim(), MAX_BODY_BYTES).as_str(), args),
                        allowed_tools: fresh.allowed_tools,
                        model: fresh.model,
                        effort: fresh.effort,
                        fork: fresh.context == aox_skills::SkillContext::Fork,
                        agent: fresh.agent,
                    };
                }
                ParsedCommand::Skill {
                    name: command.name.clone(),
                    text: expand(truncate_utf8(body.trim(), MAX_BODY_BYTES).as_str(), args),
                    allowed_tools: allowed_tools.clone(),
                    model: model.clone(),
                    effort: effort.clone(),
                    fork: *fork,
                    agent: agent.clone(),
                }
            }
            CommandAction::Local(LocalCommand::McpPrompt { server, name }) => {
                ParsedCommand::McpPrompt {
                    server: server.clone(),
                    name: name.clone(),
                    arguments: args.to_string(),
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
        .map(|(name, description, body)| {
            CommandSpec::new(
                *name,
                *description,
                CommandAction::Prompt(PromptCommand {
                    body: (*body).to_string(),
                    ..PromptCommand::default()
                }),
            )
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
        collect_file(&path, commands);
    }
}

fn collect_file(path: &Path, commands: &mut BTreeMap<String, CommandSpec>) {
    let Ok(text) = fs::read_to_string(path) else {
        return;
    };
    let Some(spec) = parse_command(path, &text) else {
        return;
    };
    commands.insert(spec.name.clone(), spec);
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
    let field = |keys: &[&str]| frontmatter_value(frontmatter, keys);
    let description = field(&["description"])
        .map(ToString::to_string)
        .or_else(|| {
            body.lines()
                .find(|line| !line.trim().is_empty())
                .map(|line| line.trim().to_string())
        })?;
    let body = truncate_utf8(body.trim(), MAX_BODY_BYTES);
    if body.is_empty() {
        return None;
    }
    let aliases = field(&["aliases", "alias"])
        .map(parse_list)
        .unwrap_or_default()
        .into_iter()
        .filter(|alias| {
            !alias.is_empty()
                && alias.chars().count() <= 64
                && alias
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        })
        .take(MAX_ALIASES)
        .collect::<Vec<_>>();
    let allowed_tools = field(&["allowed-tools", "allowed_tools"])
        .map(|value| {
            parse_list(value)
                .into_iter()
                .filter(|tool| !tool.is_empty() && !tool.chars().any(char::is_control))
                .take(MAX_ALLOWED_TOOLS)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let model = field(&["model"])
        .map(str::trim)
        .filter(|model| !model.is_empty() && !model.eq_ignore_ascii_case("inherit"))
        .map(ToString::to_string);
    let effort = field(&["effort"])
        .map(str::trim)
        .filter(|effort| !effort.is_empty())
        .map(ToString::to_string);
    let fork = field(&["context"]).is_some_and(|value| value.trim().eq_ignore_ascii_case("fork"));
    let argument_hint = field(&["argument-hint", "argument_hint"]).map(ToString::to_string);
    let hidden = field(&["hidden"]).is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "true" | "yes" | "1"
        )
    });
    let mut spec = CommandSpec::new(
        name,
        description
            .chars()
            .take(MAX_DESCRIPTION_CHARS)
            .collect::<String>(),
        CommandAction::Prompt(PromptCommand {
            body,
            allowed_tools,
            model,
            effort,
            fork,
            argument_hint,
        }),
    )
    .with_aliases(&aliases.iter().map(String::as_str).collect::<Vec<_>>())
    .with_hidden(hidden);
    if field(&["user-invocable", "user_invocable"]).is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "false" | "no" | "0"
        )
    }) {
        spec = spec.with_hidden(true);
    }
    Some(spec)
}

fn frontmatter_value<'a>(frontmatter: &'a str, keys: &[&str]) -> Option<&'a str> {
    frontmatter.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        keys.contains(&key.trim()).then(|| unquote(value))
    })
}

fn unquote(value: &str) -> &str {
    let value = value.trim();
    let bytes = value.as_bytes();
    if bytes.len() >= 2
        && (bytes[0] == b'"' || bytes[0] == b'\'')
        && bytes[bytes.len() - 1] == bytes[0]
    {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

fn parse_list(value: &str) -> Vec<String> {
    let value = value.trim();
    let value = value
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(value);
    value
        .split(',')
        .map(str::trim)
        .map(unquote)
        .filter(|item| !item.is_empty())
        .map(ToString::to_string)
        .collect()
}

fn split_frontmatter(text: &str) -> (&str, &str) {
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let rest = if let Some(rest) = text.strip_prefix("---\r\n") {
        rest
    } else if let Some(rest) = text.strip_prefix("---\n") {
        rest
    } else {
        return ("", text);
    };
    if let Some(after) = strip_closing_fence(rest) {
        return ("", after);
    }
    let mut offset = 0;
    while let Some(pos) = rest[offset..].find("\n---") {
        let fence_start = offset + pos + 1;
        if let Some(after) = strip_closing_fence(&rest[fence_start..]) {
            let fm = rest[..offset + pos].trim_end_matches('\r');
            return (fm, after);
        }
        offset = fence_start + 3;
    }
    ("", text)
}

fn strip_closing_fence(rest: &str) -> Option<&str> {
    let after_dashes = rest.strip_prefix("---")?;
    let trimmed = after_dashes.trim_start_matches([' ', '\t']);
    if trimmed.is_empty() {
        return Some("");
    }
    if let Some(body) = trimmed.strip_prefix("\r\n") {
        return Some(body.trim_start_matches(['\r', '\n']));
    }
    if let Some(body) = trimmed.strip_prefix('\n') {
        return Some(body.trim_start_matches(['\r', '\n']));
    }
    None
}

fn user_commands_root() -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)?;
    Some(home.join(".config").join("aox").join("commands"))
}

fn command_component(value: &str) -> String {
    let mut output = String::new();
    for character in value.chars() {
        if character.is_ascii_alphanumeric() || matches!(character, '-' | '_') {
            output.push(character.to_ascii_lowercase());
        } else if !output.ends_with('-') {
            output.push('-');
        }
    }
    let output = output.trim_matches('-').to_string();
    if output.is_empty() {
        "mcp".to_string()
    } else {
        output
    }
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
            ParsedCommand::Builtin {
                builtin: Builtin::Compact,
                args: String::new(),
            }
        );
        assert_eq!(
            registry.parse("/compact focus on tests"),
            ParsedCommand::Builtin {
                builtin: Builtin::Compact,
                args: "focus on tests".to_string(),
            }
        );
        assert_eq!(
            registry.parse("/rewind"),
            ParsedCommand::Builtin {
                builtin: Builtin::Rewind,
                args: String::new(),
            }
        );
        assert_eq!(
            registry.parse("  /model claude-opus-5-5"),
            ParsedCommand::Builtin {
                builtin: Builtin::Model,
                args: "claude-opus-5-5".to_string(),
            }
        );
        assert_eq!(
            registry.parse("/permissions auto"),
            ParsedCommand::Builtin {
                builtin: Builtin::Permissions,
                args: "auto".to_string(),
            }
        );
        assert_eq!(
            registry.parse("/mode plan"),
            ParsedCommand::Builtin {
                builtin: Builtin::Permissions,
                args: "plan".to_string(),
            }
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
    fn aliases_resolve_and_availability_filters_the_palette() {
        let registry = CommandRegistry::builtins();
        assert_eq!(
            registry.parse("/clear"),
            ParsedCommand::Builtin {
                builtin: Builtin::New,
                args: String::new(),
            }
        );
        assert_eq!(
            registry.parse("/usage"),
            ParsedCommand::Panel {
                panel: Panel::Cost,
                args: String::new()
            }
        );
        let idle = registry.visible_commands(false);
        assert!(idle.iter().any(|command| command.name == "new"));
        let running = registry.visible_commands(true);
        assert!(!running.iter().any(|command| command.name == "new"));
        assert!(!running.iter().any(|command| command.name == "rewind"));
        assert!(running.iter().any(|command| command.name == "cost"));
        assert!(registry
            .command("cost")
            .and_then(CommandSpec::hint)
            .is_none());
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
            ParsedCommand::Prompt(PromptInvocation {
                text: "Audit the diff carefully.".to_string(),
                allowed_tools: Vec::new(),
                model: None,
                effort: None,
                fork: false,
            })
        );
        assert_eq!(
            trusted.parse("/audit"),
            ParsedCommand::Prompt(PromptInvocation {
                text: "Audit  carefully.".to_string(),
                allowed_tools: Vec::new(),
                model: None,
                effort: None,
                fork: false,
            })
        );
    }

    #[test]
    fn prompt_frontmatter_carries_tools_model_effort_and_hints() {
        let temp = tempfile::TempDir::new().unwrap();
        let dir = temp.path().join(".aox/commands");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("deploy.md"),
            "---\ndescription: Deploy\naliases: ship, release\n\
             allowed-tools: read_file, shell(git:*)\nmodel: claude-sonnet-5-5\n\
             effort: high\ncontext: fork\nargument-hint: <environment>\n---\nDeploy $ARGUMENTS.\n",
        )
        .unwrap();
        let registry = CommandRegistry::discover(temp.path(), true);
        let ParsedCommand::Prompt(invocation) = registry.parse("/ship staging") else {
            panic!("alias should resolve to the prompt command");
        };
        assert_eq!(invocation.text, "Deploy staging.");
        assert_eq!(invocation.allowed_tools, ["read_file", "shell(git:*)"]);
        assert_eq!(invocation.model.as_deref(), Some("claude-sonnet-5-5"));
        assert_eq!(invocation.effort.as_deref(), Some("high"));
        assert!(invocation.fork);
        assert_eq!(
            registry.command("deploy").and_then(CommandSpec::hint),
            Some("<environment>")
        );
    }

    #[test]
    fn builtin_prompt_commands_expand() {
        let registry = CommandRegistry::builtins();
        for name in ["init", "review", "security-review", "commit", "simplify"] {
            let ParsedCommand::Prompt(prompt) = registry.parse(&format!("/{name}")) else {
                panic!("/{name} must be a prompt command");
            };
            assert!(!prompt.text.trim().is_empty(), "/{name} body is empty");
        }
        let ParsedCommand::Prompt(prompt) = registry.parse("/commit fix the bug") else {
            panic!("commit must expand arguments");
        };
        assert!(prompt.text.contains("fix the bug"), "{}", prompt.text);
    }

    #[test]
    fn plugin_commands_and_skill_roots_join_with_lower_precedence() {
        let temp = tempfile::TempDir::new().unwrap();
        let plugin_command = temp.path().join("plugin/commands/custom.md");
        std::fs::create_dir_all(plugin_command.parent().unwrap()).unwrap();
        std::fs::write(
            &plugin_command,
            "---\ndescription: Plugin custom\n---\nPlugin custom body.",
        )
        .unwrap();
        let plugin_only = temp.path().join("plugin/commands/extra.md");
        std::fs::write(
            &plugin_only,
            "---\ndescription: Plugin extra\n---\nExtra body.",
        )
        .unwrap();
        let project = temp.path().join(".aox/commands");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join("custom.md"),
            "---\ndescription: Project custom\n---\nProject custom body.",
        )
        .unwrap();
        let skill_root = temp.path().join("plugin-skills");
        let skill = skill_root.join("auditor");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: plugin-audit\ndescription: Plugin audit skill\n---\nAudit.",
        )
        .unwrap();
        let registry = CommandRegistry::discover_with_contributions(
            temp.path(),
            true,
            &[plugin_command, plugin_only],
            std::slice::from_ref(&skill_root),
        );
        assert_eq!(
            registry.command("custom").unwrap().description,
            "Project custom"
        );
        assert!(registry.command("extra").is_some());
        assert!(registry.command("plugin-audit").is_some());
    }

    #[test]
    fn user_invocable_skills_become_prompt_commands() {
        let temp = tempfile::TempDir::new().unwrap();
        let dir = temp.path().join(".aox/skills/auditor");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            "---\nname: audit-skill\ndescription: Audit a change\n\
             allowed-tools: read_file, shell(git:*)\nmodel: model-x\n\
             effort: high\ncontext: fork\nagent: reviewer\n---\nAudit $ARGUMENTS.\n",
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
                model: Some("model-x".to_string()),
                effort: Some("high".to_string()),
                fork: true,
                agent: Some("reviewer".to_string()),
            }
        );
    }

    #[test]
    fn mcp_prompts_become_slash_commands() {
        let temp = tempfile::TempDir::new().unwrap();
        let registry = CommandRegistry::discover_with_mcp_prompts(
            temp.path(),
            false,
            &[],
            &[],
            &[McpPromptCommand {
                server: "github".to_string(),
                name: "review".to_string(),
                description: Some("Review a pull request".to_string()),
            }],
        );
        assert!(registry.command("github:review").is_some());
        assert_eq!(
            registry.parse("/github:review pr=42"),
            ParsedCommand::McpPrompt {
                server: "github".to_string(),
                name: "review".to_string(),
                arguments: "pr=42".to_string(),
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
        let ParsedCommand::Prompt(prompt) = registry.parse("/plan-work auth") else {
            panic!("prompt command");
        };
        assert_eq!(prompt.text, "Plan the work.\n\nauth");
    }

    #[test]
    fn contributed_commands_never_replace_a_builtin() {
        let mut registry = CommandRegistry::builtins();
        let before = registry.commands().len();
        registry.push(CommandSpec::new(
            "compact",
            "shadow",
            CommandAction::Prompt(PromptCommand {
                body: "shadow".to_string(),
                ..PromptCommand::default()
            }),
        ));
        assert_eq!(registry.commands().len(), before);
        registry.push(CommandSpec::new(
            "deploy",
            "Deploy the service",
            CommandAction::Prompt(PromptCommand {
                body: "Deploy $ARGUMENTS".to_string(),
                ..PromptCommand::default()
            }),
        ));
        let ParsedCommand::Prompt(prompt) = registry.parse("/deploy staging") else {
            panic!("prompt command");
        };
        assert_eq!(prompt.text, "Deploy staging");
    }

    #[test]
    fn hidden_commands_parse_but_stay_out_of_the_palette() {
        let mut registry = CommandRegistry::builtins();
        registry.push(
            CommandSpec::new(
                "internal",
                "Internal helper",
                CommandAction::Prompt(PromptCommand {
                    body: "Internal.".to_string(),
                    ..PromptCommand::default()
                }),
            )
            .with_hidden(true),
        );
        assert!(matches!(
            registry.parse("/internal"),
            ParsedCommand::Prompt(_)
        ));
        assert!(!registry
            .visible_commands(false)
            .iter()
            .any(|command| command.name == "internal"));
    }

    #[test]
    fn panels_parse_with_arguments() {
        let registry = CommandRegistry::builtins();
        assert_eq!(
            registry.parse("/theme light"),
            ParsedCommand::Panel {
                panel: Panel::Theme,
                args: "light".to_string()
            }
        );
        assert_eq!(
            registry.parse("/doctor"),
            ParsedCommand::Panel {
                panel: Panel::Doctor,
                args: String::new()
            }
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
}

#[cfg(test)]
mod selection_tests {
    use super::*;

    fn write_skill(root: &Path, directory: &str, name: &str) {
        let dir = root.join(directory);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {name} skill\n---\nBody\n"),
        )
        .unwrap();
    }

    #[test]
    fn skill_selection_filters_and_orders_commands() {
        let temp = tempfile::TempDir::new().unwrap();
        let roots = temp.path().join("skills");
        write_skill(&roots, "alpha", "alpha");
        write_skill(&roots, "beta", "beta");
        let selection = vec!["beta".to_string(), "alpha".to_string()];
        let registry = CommandRegistry::discover_with_mcp_prompts_selected(
            temp.path(),
            false,
            &[],
            &[roots],
            &[],
            Some(&selection),
        );
        let names = registry
            .commands()
            .iter()
            .filter(|command| matches!(command.name.as_str(), "alpha" | "beta"))
            .map(|command| command.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, vec!["beta", "alpha"]);
    }

    #[test]
    fn crlf_frontmatter_skill_reload_and_alias_collision_work() {
        let temp = tempfile::TempDir::new().unwrap();
        let cmd_dir = temp.path().join(".aox/commands");
        std::fs::create_dir_all(&cmd_dir).unwrap();
        std::fs::write(
            cmd_dir.join("win-cmd.md"),
            "---\r\ndescription: Windows CRLF command\r\naliases: clear, win-alias\r\n---\r\nRun $ARGUMENTS.\r\n",
        )
        .unwrap();

        let skill_dir = temp.path().join(".aox/skills/live");
        std::fs::create_dir_all(&skill_dir).unwrap();
        let skill_path = skill_dir.join("SKILL.md");
        std::fs::write(
            &skill_path,
            "---\r\nname: live-skill\r\ndescription: Live\r\nmodel: model-a\r\n---\r\nOld body.\r\n",
        )
        .unwrap();

        let registry = CommandRegistry::discover(temp.path(), true);
        // Command kept even though `clear` alias collided with builtin `new`.
        assert!(registry.command("win-cmd").is_some());
        assert!(registry.command("win-alias").is_some());
        assert_eq!(
            registry.parse("/clear"),
            ParsedCommand::Builtin {
                builtin: Builtin::New,
                args: String::new(),
            }
        );

        // Edit SKILL.md on disk after discovery; parse() must reflect updated metadata.
        std::fs::write(
            &skill_path,
            "---\r\nname: live-skill\r\ndescription: Live\r\nmodel: model-b\r\neffort: high\r\ncontext: fork\r\nagent: explorer\r\nallowed-tools: read_file\r\n---\r\nNew body $ARGUMENTS.\r\n",
        )
        .unwrap();
        assert_eq!(
            registry.parse("/live-skill target"),
            ParsedCommand::Skill {
                name: "live-skill".to_string(),
                text: "New body target.".to_string(),
                allowed_tools: vec!["read_file".to_string()],
                model: Some("model-b".to_string()),
                effort: Some("high".to_string()),
                fork: true,
                agent: Some("explorer".to_string()),
            }
        );
    }
}
