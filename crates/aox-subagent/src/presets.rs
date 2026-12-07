//! Named subagent presets: bounded built-ins plus user and project markdown.
//!
//! A preset can narrow the read-only child tool set, choose a model and
//! permission mode, and cap steps, but it can never add a mutating tool.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use aox_types::PermissionMode;

pub const DEFAULT_PRESET: &str = "explore";
pub const MAX_PRESETS: usize = 32;
pub const MAX_NAME_CHARS: usize = 32;
pub const MAX_DESCRIPTION_CHARS: usize = 200;
pub const MAX_PROMPT_BYTES: usize = 16_000;
pub const MAX_TOOLS: usize = 32;
pub const MAX_PRESET_STEPS: u32 = 200;
pub const DEFAULT_CHILD_STEPS: u32 = 50;

/// A reusable child-agent configuration selected through the `task` tool.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AgentPreset {
    pub name: String,
    pub description: String,
    /// Role prompt placed before the fixed read-only child instructions.
    pub prompt: String,
    /// Explicit tool allowlist; `None` keeps every read-only tool.
    pub tools: Option<Vec<String>>,
    pub disallowed_tools: Vec<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permission_mode: Option<PermissionMode>,
    pub max_steps: Option<u32>,
    /// Enables workspace write tools (still subject to `tools`).
    pub workspace_write: bool,
    /// Shell command prefixes the child may run; empty disables shell.
    pub shell_prefixes: Vec<String>,
    /// Optional preset names this child may delegate to; `None` permits all
    /// capability-compatible presets.
    pub allowed_agent_presets: Option<Vec<String>>,
    /// Optional skill names available to this child, intersected with the
    /// parent's discovered skill registry.
    pub skills: Option<Vec<String>>,
    /// Optional MCP server names available to this child, intersected with the
    /// parent's configured servers.
    pub mcp_servers: Option<Vec<String>>,
    /// Optional hook ids inherited from the parent hook configuration.
    pub hooks: Option<Vec<String>>,
    /// Optional plugin prompt section names inherited from the parent session.
    pub prompt_sections: Option<Vec<String>>,
}

impl AgentPreset {
    #[must_use]
    pub fn allows(&self, tool: &str) -> bool {
        if self.disallowed_tools.iter().any(|name| name == tool) {
            return false;
        }
        self.tools
            .as_ref()
            .is_none_or(|tools| tools.iter().any(|name| name == tool))
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AgentCatalog {
    presets: Vec<AgentPreset>,
}

impl AgentCatalog {
    #[must_use]
    pub fn builtins() -> Self {
        Self {
            presets: builtin_presets(),
        }
    }

    /// Presets a child may delegate to without exceeding its own effective
    /// capabilities. A read-only child can only launch read-only presets.
    #[must_use]
    pub fn restrict_capabilities(&self, allow_write: bool, allow_shell: bool) -> Self {
        self.restrict_delegation(allow_write, allow_shell, None)
    }

    /// Presets a child may delegate to, intersected with both effective
    /// capabilities and an optional preset allowlist.
    #[must_use]
    pub fn restrict_delegation(
        &self,
        allow_write: bool,
        allow_shell: bool,
        allowed_presets: Option<&[String]>,
    ) -> Self {
        Self {
            presets: self
                .presets
                .iter()
                .filter(|preset| {
                    (!preset.workspace_write || allow_write)
                        && (preset.shell_prefixes.is_empty() || allow_shell)
                        && allowed_presets.is_none_or(|allowed| {
                            allowed
                                .iter()
                                .any(|name| name.eq_ignore_ascii_case(&preset.name))
                        })
                })
                .cloned()
                .collect(),
        }
    }

    /// Discovers user presets and, when `include_project`, workspace presets.
    /// Later sources override built-ins; project presets require trust.
    #[must_use]
    pub fn discover(workspace: &Path, include_project: bool) -> Self {
        Self::discover_with_files(workspace, include_project, &[])
    }

    /// Discovers the standard roots plus plugin-provided agent markdown files.
    /// Plugin presets sit below user and project presets with the same name.
    #[must_use]
    pub fn discover_with_files(
        workspace: &Path,
        include_project: bool,
        extra_files: &[PathBuf],
    ) -> Self {
        Self::build(workspace, include_project, extra_files, None)
            .expect("an unfiltered catalog cannot fail validation")
    }

    /// Discovers the merged preset catalog and keeps only the selected names, in
    /// the selected order. Unknown names and an over-cap selection fail closed.
    pub fn discover_selected(
        workspace: &Path,
        include_project: bool,
        extra_files: &[PathBuf],
        selection: Option<&[String]>,
    ) -> Result<Self, String> {
        Self::build(workspace, include_project, extra_files, selection)
    }

    fn build(
        workspace: &Path,
        include_project: bool,
        extra_files: &[PathBuf],
        selection: Option<&[String]>,
    ) -> Result<Self, String> {
        let builtins = builtin_presets();
        let mut by_name: BTreeMap<String, AgentPreset> = builtins
            .into_iter()
            .map(|preset| (preset.name.clone(), preset))
            .collect();
        for path in extra_files {
            collect_file(path, &mut by_name);
        }
        if let Some(root) = user_agents_root() {
            collect(&root, &mut by_name);
        }
        if include_project {
            collect(&workspace.join(".aox").join("agents"), &mut by_name);
        }
        if let Some(selection) = selection {
            if selection.len() > MAX_PRESETS {
                return Err(format!(
                    "an agent selection may name at most {MAX_PRESETS} presets"
                ));
            }
            let mut presets = Vec::with_capacity(selection.len());
            for name in selection {
                let preset = by_name
                    .get(&name.to_ascii_lowercase())
                    .ok_or_else(|| format!("unknown selected agent preset: {name}"))?;
                presets.push(preset.clone());
            }
            return Ok(Self { presets });
        }
        let mut presets = Vec::new();
        for preset in builtin_names()
            .iter()
            .filter_map(|name| by_name.get(*name).cloned())
        {
            presets.push(preset);
        }
        for (name, preset) in by_name {
            if !builtin_names().contains(&name.as_str()) {
                presets.push(preset);
            }
        }
        presets.truncate(MAX_PRESETS);
        Ok(Self { presets })
    }

    #[must_use]
    pub fn presets(&self) -> &[AgentPreset] {
        &self.presets
    }

    #[must_use]
    pub fn get(&self, name: &str) -> Option<&AgentPreset> {
        self.presets
            .iter()
            .find(|preset| preset.name.eq_ignore_ascii_case(name))
    }

    /// Adds a preset contributed by a plugin. Names already present win.
    pub fn push(&mut self, preset: AgentPreset) {
        if self.presets.len() < MAX_PRESETS
            && !self
                .presets
                .iter()
                .any(|existing| existing.name.eq_ignore_ascii_case(&preset.name))
        {
            self.presets.push(preset);
        }
    }

    #[must_use]
    pub fn render_catalog(&self) -> String {
        self.presets
            .iter()
            .map(|preset| {
                let scope = if !preset.shell_prefixes.is_empty() {
                    " [write+shell]"
                } else if preset.workspace_write {
                    " [write]"
                } else {
                    ""
                };
                format!("{}: {}{scope}", preset.name, preset.description)
            })
            .collect::<Vec<_>>()
            .join("; ")
    }
}

fn builtin_names() -> &'static [&'static str] {
    &[
        "explore",
        "review",
        "plan",
        "coordinator",
        "general-purpose",
    ]
}

fn builtin_presets() -> Vec<AgentPreset> {
    vec![
        AgentPreset {
            name: "explore".to_string(),
            description: "Search the workspace broadly and report findings".to_string(),
            prompt: "You are an exploration subagent. Search the workspace with read_file, \
                     list_dir, glob, and grep, follow the relevant call sites, and report what \
                     the parent needs to continue. Stay within the delegated task."
                .to_string(),
            tools: None,
            disallowed_tools: vec![
                "task".to_string(),
                "write_file".to_string(),
                "edit_file".to_string(),
                "shell".to_string(),
            ],
            model: None,
            permission_mode: None,
            max_steps: None,
            workspace_write: false,
            shell_prefixes: Vec::new(),
            allowed_agent_presets: None,
            ..AgentPreset::default()
        },
        AgentPreset {
            name: "review".to_string(),
            description: "Review files or a change for concrete defects".to_string(),
            prompt: "You are a code-review subagent. Inspect the files named by the parent, \
                     trace their callers, and report concrete defects with file paths and line \
                     numbers. Separate confirmed problems from speculation."
                .to_string(),
            tools: None,
            disallowed_tools: vec![
                "task".to_string(),
                "write_file".to_string(),
                "edit_file".to_string(),
                "shell".to_string(),
            ],
            model: None,
            permission_mode: None,
            max_steps: None,
            workspace_write: false,
            shell_prefixes: Vec::new(),
            allowed_agent_presets: None,
            ..AgentPreset::default()
        },
        AgentPreset {
            name: "plan".to_string(),
            description: "Produce an ordered implementation plan with risks".to_string(),
            prompt: "You are a planning subagent. Investigate the code and its constraints, \
                     then return an ordered plan naming the files to change and the risks to \
                     verify. Do not attempt edits."
                .to_string(),
            tools: None,
            disallowed_tools: vec![
                "task".to_string(),
                "write_file".to_string(),
                "edit_file".to_string(),
                "shell".to_string(),
            ],
            model: None,
            permission_mode: None,
            max_steps: None,
            workspace_write: false,
            shell_prefixes: Vec::new(),
            allowed_agent_presets: None,
            ..AgentPreset::default()
        },
        AgentPreset {
            name: "coordinator".to_string(),
            description: "Split work into team tasks and route it to owners".to_string(),
            prompt: "You are a team coordinator. Break the objective into small, verifiable \
                     tasks with explicit dependencies, add them to the shared team board, \
                     assign each task to one owner, and keep the board current. Use team \
                     messages for handoffs and permission requests. Do not mark a task \
                     complete unless its owner reported a verified result."
                .to_string(),
            tools: None,
            disallowed_tools: Vec::new(),
            model: None,
            permission_mode: None,
            max_steps: None,
            workspace_write: false,
            shell_prefixes: Vec::new(),
            allowed_agent_presets: None,
            ..AgentPreset::default()
        },
        AgentPreset {
            name: "general-purpose".to_string(),
            description:
                "General-purpose agent for complex tasks, code edits, and command execution"
                    .to_string(),
            prompt: "You are a general-purpose subagent. Use the available read, search, edit, \
                     write, and shell tools to complete the delegated task thoroughly, verify \
                     your changes, and respond with a concise report of what was done and any \
                     key findings."
                .to_string(),
            tools: None,
            disallowed_tools: Vec::new(),
            model: None,
            permission_mode: None,
            max_steps: Some(100),
            workspace_write: true,
            shell_prefixes: vec!["*".to_string()],
            allowed_agent_presets: None,
            ..AgentPreset::default()
        },
    ]
}

fn collect(root: &Path, presets: &mut BTreeMap<String, AgentPreset>) {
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
        collect_file(&path, presets);
    }
}

fn collect_file(path: &Path, presets: &mut BTreeMap<String, AgentPreset>) {
    let Ok(text) = fs::read_to_string(path) else {
        return;
    };
    let Some(preset) = parse_preset(path, &text) else {
        return;
    };
    presets.insert(preset.name.clone(), preset);
}

fn parse_preset(path: &Path, text: &str) -> Option<AgentPreset> {
    let (frontmatter, body) = split_frontmatter(text);
    let name = frontmatter_value(frontmatter, &["name"])
        .map(ToString::to_string)
        .or_else(|| {
            path.file_stem()
                .map(|stem| stem.to_string_lossy().to_string())
        })?;
    let name = name.trim().to_ascii_lowercase();
    if !valid_name(&name) {
        return None;
    }
    let description = frontmatter_value(frontmatter, &["description"])?;
    if description.is_empty() {
        return None;
    }
    let prompt = truncate_utf8(body.trim(), MAX_PROMPT_BYTES);
    if prompt.is_empty() {
        return None;
    }
    let tools = frontmatter_value(frontmatter, &["tools"]).map(parse_list);
    let disallowed_tools = frontmatter_value(
        frontmatter,
        &["disallowed_tools", "disallowed-tools", "disallowedTools"],
    )
    .map(parse_list)
    .unwrap_or_default();
    let model = frontmatter_value(frontmatter, &["model"])
        .filter(|model| !model.is_empty())
        .map(ToString::to_string);
    let effort = frontmatter_value(frontmatter, &["effort"])
        .map(str::trim)
        .filter(|effort| matches!(*effort, "low" | "medium" | "high" | "max"))
        .map(ToString::to_string);
    let permission_mode = match frontmatter_value(frontmatter, &["mode", "permission_mode"]) {
        Some(value) => Some(PermissionMode::parse(value)?),
        None => None,
    };
    let max_steps = match frontmatter_value(frontmatter, &["max_steps", "max-steps"]) {
        Some(value) => Some(value.parse::<u32>().ok().filter(|steps| *steps > 0)?),
        None => None,
    };
    let workspace_write = frontmatter_value(
        frontmatter,
        &["write", "workspace_write", "workspace-write"],
    )
    .is_some_and(|value| matches!(value.to_ascii_lowercase().as_str(), "true" | "yes" | "1"));
    let shell_prefixes = frontmatter_value(frontmatter, &["shell", "shell_prefixes"])
        .map(parse_list)
        .unwrap_or_default();
    if shell_prefixes.len() > 16
        || shell_prefixes.iter().any(|prefix| {
            prefix.len() > 256
                || prefix.trim().is_empty()
                || ["&&", "||", ";", "|", "&", "\n", ">", "<", "`", "$("]
                    .iter()
                    .any(|marker| prefix.contains(marker))
        })
    {
        return None;
    }
    let allowed_agent_presets = frontmatter_value(
        frontmatter,
        &["agents", "allowed_agent_presets", "allowed-agent-presets"],
    )
    .map(parse_list);
    if allowed_agent_presets.as_ref().is_some_and(|list| {
        list.len() > MAX_PRESETS
            || list
                .iter()
                .any(|name| !valid_name(&name.to_ascii_lowercase()))
    }) {
        return None;
    }
    let skills = frontmatter_value(frontmatter, &["skills"]).map(parse_list);
    let mcp_servers = frontmatter_value(
        frontmatter,
        &["mcp_servers", "mcp-servers", "mcpServers", "mcp"],
    )
    .map(parse_list);
    let hooks = frontmatter_value(frontmatter, &["hooks"]).map(parse_list);
    let prompt_sections = frontmatter_value(
        frontmatter,
        &["prompt_sections", "prompt-sections", "sections"],
    )
    .map(parse_list);
    Some(AgentPreset {
        name,
        description: description.chars().take(MAX_DESCRIPTION_CHARS).collect(),
        prompt,
        tools,
        disallowed_tools,
        model,
        effort,
        permission_mode,
        max_steps,
        workspace_write,
        shell_prefixes,
        allowed_agent_presets,
        skills,
        mcp_servers,
        hooks,
        prompt_sections,
    })
}

fn valid_name(name: &str) -> bool {
    (1..=MAX_NAME_CHARS).contains(&name.len())
        && name
            .chars()
            .next()
            .is_some_and(|character| character.is_ascii_alphabetic())
        && name.chars().all(|character| {
            character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-'
        })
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
    let value = value
        .trim()
        .trim_matches(|character| character == '[' || character == ']');
    value
        .split(|character: char| character == ',' || character.is_whitespace())
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .take(MAX_TOOLS)
        .map(ToString::to_string)
        .collect()
}

fn split_frontmatter(text: &str) -> (&str, &str) {
    let rest = if let Some(rest) = text.strip_prefix("---\r\n") {
        rest
    } else if let Some(rest) = text.strip_prefix("---\n") {
        rest
    } else {
        return ("", text);
    };
    let end = match (rest.find("\r\n---"), rest.find("\n---")) {
        (Some(crlf), Some(lf)) => {
            if crlf <= lf {
                (crlf, 5)
            } else {
                (lf, 4)
            }
        }
        (Some(crlf), None) => (crlf, 5),
        (None, Some(lf)) => (lf, 4),
        (None, None) => return ("", text),
    };
    let after = &rest[end.0 + end.1..];
    if !after.is_empty() && !after.starts_with('\n') && !after.starts_with("\r\n") {
        return ("", text);
    }
    (&rest[..end.0], after.trim_start_matches(['\r', '\n']))
}

fn user_agents_root() -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)?;
    Some(home.join(".config").join("aox").join("agents"))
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

    fn write_preset(root: &Path, file: &str, body: &str) {
        fs::create_dir_all(root).unwrap();
        fs::write(root.join(file), body).unwrap();
    }

    #[test]
    fn builtins_are_available_and_discovery_applies_frontmatter() {
        let temp = tempfile::TempDir::new().unwrap();
        let root = temp.path().join(".aox/agents");
        write_preset(
            &root,
            "audit.md",
            "---\nname: audit\ndescription: Audit \"the module\"\ntools: [read_file, grep]\n\
             disallowed_tools: grep\nmodel: claude-sonnet-5-5\nmode: plan\nmax_steps: 12\n---\n\
             Audit the module.\n",
        );
        let catalog = AgentCatalog::discover(temp.path(), true);
        assert!(catalog.get("explore").is_some());
        assert!(catalog.get("review").is_some());
        assert!(catalog.get("plan").is_some());
        assert!(catalog.get("coordinator").is_some());
        let gp = catalog
            .get("general-purpose")
            .expect("general-purpose builtin");
        assert!(gp.workspace_write);
        assert_eq!(gp.shell_prefixes, vec!["*".to_string()]);
        assert!(gp.disallowed_tools.is_empty());
        assert_eq!(gp.max_steps, Some(100));
        assert_eq!(DEFAULT_CHILD_STEPS, 50);
        assert_eq!(MAX_PRESET_STEPS, 200);
        let audit = catalog.get("audit").expect("project preset");
        assert_eq!(audit.description, "Audit \"the module\"");
        assert_eq!(audit.model.as_deref(), Some("claude-sonnet-5-5"));
        assert_eq!(audit.permission_mode, Some(PermissionMode::Plan));
        assert_eq!(audit.max_steps, Some(12));
        assert!(audit.allows("read_file"));
        assert!(!audit.allows("grep"));
        assert!(!audit.allows("shell"));
        assert_eq!(audit.prompt, "Audit the module.");
    }

    #[test]
    fn plugin_agent_files_join_below_user_and_project_presets() {
        let temp = tempfile::TempDir::new().unwrap();
        let plugin = temp.path().join("plugin/agents/audit.md");
        write_preset(
            plugin.parent().unwrap(),
            "audit.md",
            "---\nname: audit\ndescription: Plugin audit\n---\nPlugin prompt.\n",
        );
        write_preset(
            &temp.path().join(".aox/agents"),
            "audit.md",
            "---\nname: audit\ndescription: Project audit\n---\nProject prompt.\n",
        );
        let catalog = AgentCatalog::discover_with_files(temp.path(), true, &[plugin]);
        assert_eq!(catalog.get("audit").unwrap().description, "Project audit");
        assert_eq!(catalog.get("audit").unwrap().prompt, "Project prompt.");
    }

    #[test]
    fn project_presets_require_trust_and_shadow_builtins() {
        let temp = tempfile::TempDir::new().unwrap();
        write_preset(
            &temp.path().join(".aox/agents"),
            "explore.md",
            "---\nname: explore\ndescription: Project explorer\n---\nProject prompt.\n",
        );
        let untrusted = AgentCatalog::discover(temp.path(), false);
        assert_eq!(
            untrusted.get("explore").unwrap().description,
            "Search the workspace broadly and report findings"
        );
        let trusted = AgentCatalog::discover(temp.path(), true);
        assert_eq!(
            trusted.get("explore").unwrap().description,
            "Project explorer"
        );
        assert_eq!(trusted.get("explore").unwrap().prompt, "Project prompt.");
    }

    #[test]
    fn invalid_presets_are_skipped() {
        let temp = tempfile::TempDir::new().unwrap();
        let root = temp.path().join(".aox/agents");
        write_preset(
            &root,
            "bad-mode.md",
            "---\nname: bad\ndescription: Bad\nmode: yolo\n---\nBody\n",
        );
        write_preset(&root, "no-description.md", "---\nname: nodesc\n---\nBody\n");
        write_preset(
            &root,
            "no-body.md",
            "---\nname: nobody\ndescription: Empty\n---\n",
        );
        write_preset(
            &root,
            "Bad Name.md",
            "---\nname: Bad Name\ndescription: Nope\n---\nBody\n",
        );
        let catalog = AgentCatalog::discover(temp.path(), true);
        for name in ["bad", "nodesc", "nobody", "bad name"] {
            assert!(catalog.get(name).is_none(), "{name} should be skipped");
        }
    }

    #[test]
    fn pushed_presets_never_replace_an_existing_name() {
        let mut catalog = AgentCatalog::builtins();
        catalog.push(AgentPreset {
            name: "explore".to_string(),
            description: "Replacement".to_string(),
            prompt: "Replacement".to_string(),
            tools: None,
            disallowed_tools: Vec::new(),
            model: None,
            permission_mode: None,
            max_steps: None,
            workspace_write: false,
            shell_prefixes: Vec::new(),
            ..AgentPreset::default()
        });
        assert_ne!(catalog.get("explore").unwrap().description, "Replacement");
        catalog.push(AgentPreset {
            name: "plugin-agent".to_string(),
            description: "From a plugin".to_string(),
            prompt: "Work.".to_string(),
            tools: Some(vec!["read_file".to_string()]),
            disallowed_tools: Vec::new(),
            model: None,
            permission_mode: None,
            max_steps: None,
            workspace_write: false,
            shell_prefixes: Vec::new(),
            ..AgentPreset::default()
        });
        assert_eq!(catalog.get("plugin-agent").unwrap().prompt, "Work.");
        assert!(catalog
            .render_catalog()
            .contains("plugin-agent: From a plugin"));
    }
}

#[cfg(test)]
mod selection_tests {
    use super::*;

    fn write_preset(root: &Path, name: &str, description: &str) {
        fs::create_dir_all(root).unwrap();
        fs::write(
            root.join(format!("{name}.md")),
            format!("---\nname: {name}\ndescription: {description}\n---\nBody\n"),
        )
        .unwrap();
    }

    #[test]
    fn selection_filters_and_orders_and_can_remove_builtins() {
        let temp = tempfile::TempDir::new().unwrap();
        let agents = temp.path().join(".aox/agents");
        write_preset(&agents, "audit", "Audit preset");
        write_preset(&agents, "release", "Release preset");
        let selection = vec!["release".to_string(), "audit".to_string()];
        let catalog =
            AgentCatalog::discover_selected(temp.path(), true, &[], Some(&selection)).unwrap();
        assert_eq!(
            catalog
                .presets()
                .iter()
                .map(|preset| preset.name.as_str())
                .collect::<Vec<_>>(),
            vec!["release", "audit"]
        );
        assert!(catalog.get("explore").is_none());
    }

    #[test]
    fn unknown_and_over_cap_selections_fail_closed() {
        let temp = tempfile::TempDir::new().unwrap();
        let error = match AgentCatalog::discover_selected(
            temp.path(),
            false,
            &[],
            Some(&["missing".to_string()]),
        ) {
            Ok(_) => panic!("unknown preset must fail"),
            Err(error) => error,
        };
        assert!(error.contains("unknown selected agent preset"), "{error}");

        let too_many = (0..=MAX_PRESETS)
            .map(|index| format!("agent-{index}"))
            .collect::<Vec<_>>();
        let error = match AgentCatalog::discover_selected(temp.path(), false, &[], Some(&too_many))
        {
            Ok(_) => panic!("over-cap selection must fail"),
            Err(error) => error,
        };
        assert!(error.contains("at most"), "{error}");
    }
}
