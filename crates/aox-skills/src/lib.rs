//! Discovery, watching, conditional activation, and execution of `SKILL.md`
//! packages.
//!
//! A skill is a directory containing a `SKILL.md` file with frontmatter. Only
//! the bounded catalog enters the prompt; the body is loaded on invocation.
//! Skills that declare `paths` stay out of the catalog until a file operation
//! touches a matching path. Skill directories are re-scanned when their
//! modification stamps change, so edits are picked up before the next request
//! without restarting the session.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::RwLock;
use std::time::SystemTime;

use aox_tools::{Tool, ToolCapabilities, ToolContext, ToolError, ToolSpec};
use aox_types::{display_path, ErrorCode, ToolResult, ToolSchema};
use futures_util::future::BoxFuture;
use serde_json::json;
use tokio_util::sync::CancellationToken;

pub const MAX_SKILLS: usize = 64;
pub const MAX_NAME_CHARS: usize = 64;
pub const MAX_DESCRIPTION_CHARS: usize = 200;
pub const MAX_CATALOG_BYTES: usize = 8_000;
pub const MAX_BODY_BYTES: usize = 32_000;
pub const MAX_ALLOWED_TOOLS: usize = 32;
pub const MAX_SKILL_PATHS: usize = 32;

/// Where a skill body runs. `Fork` executes in a child session through the
/// host subagent provider; the child's report becomes the tool result.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SkillContext {
    #[default]
    Inline,
    Fork,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
    /// Permission rule texts pre-approved while an inline invocation runs.
    pub allowed_tools: Vec<String>,
    /// Model override declared by the skill; `None` inherits the session.
    pub model: Option<String>,
    /// Reasoning effort override declared by the skill.
    pub effort: Option<String>,
    pub disable_model_invocation: bool,
    pub user_invocable: bool,
    pub context: SkillContext,
    /// Subagent preset name for `context: fork`.
    pub agent: Option<String>,
    /// Gitignore-style patterns that gate activation. Empty means always
    /// available.
    pub paths: Vec<String>,
}

impl Skill {
    #[must_use]
    pub fn model_invocable(&self) -> bool {
        !self.disable_model_invocation
    }

    /// Parses a `SKILL.md` document from its path and raw markdown content.
    #[must_use]
    pub fn from_markdown(path: &Path, text: &str) -> Option<Self> {
        parse_skill(path, text)
    }
}

#[derive(Default)]
struct RegistryState {
    available: BTreeMap<String, Skill>,
    conditional: BTreeMap<String, Skill>,
    /// Names activated in this session. Activation survives a directory
    /// rescan so a re-read of the same skill does not deactivate it.
    activated: BTreeSet<String>,
    stamps: Vec<FileStamp>,
}

/// A cheap snapshot of the watched roots. A changed stamp means the catalog
/// must be rebuilt.
#[derive(Clone, Debug, Eq, PartialEq)]
struct FileStamp {
    path: PathBuf,
    modified: Option<SystemTime>,
    len: u64,
}

/// Shared skill state. The prompt source, the skill tool, and the file-path
/// activator all read the same registry, so activation and edits are visible
/// everywhere within a turn.
pub struct SkillRegistry {
    workspace: PathBuf,
    include_project: bool,
    extra_roots: Vec<PathBuf>,
    selection: Option<Vec<String>>,
    state: RwLock<RegistryState>,
}

impl SkillRegistry {
    /// Discovers user skills and, when `include_project`, workspace skills.
    /// A project skill with the same name replaces the user skill.
    #[must_use]
    pub fn discover(workspace: &Path, include_project: bool) -> Self {
        Self::discover_with_roots(workspace, include_project, &[])
    }

    /// Discovers the standard roots plus plugin-provided skill directories.
    /// Plugin skills sit below user and project skills, so an installed user
    /// skill can shadow a plugin contribution with the same name.
    #[must_use]
    pub fn discover_with_roots(
        workspace: &Path,
        include_project: bool,
        extra_roots: &[PathBuf],
    ) -> Self {
        Self::build(workspace, include_project, extra_roots, None)
            .expect("an unfiltered catalog cannot fail validation")
    }

    /// Discovers the merged catalog and keeps only the selected names, in the
    /// selected order. Unknown names and an over-cap selection fail closed.
    pub fn discover_selected(
        workspace: &Path,
        include_project: bool,
        extra_roots: &[PathBuf],
        selection: Option<&[String]>,
    ) -> Result<Self, String> {
        Self::build(workspace, include_project, extra_roots, selection)
    }

    fn build(
        workspace: &Path,
        include_project: bool,
        extra_roots: &[PathBuf],
        selection: Option<&[String]>,
    ) -> Result<Self, String> {
        let mut skills = collect_with_roots(workspace, include_project, extra_roots, selection);
        if let Some(selection) = selection {
            if selection.len() > MAX_SKILLS {
                return Err(format!(
                    "a skill selection may name at most {MAX_SKILLS} skills"
                ));
            }
            let known = skills.keys().cloned().collect::<BTreeSet<_>>();
            if let Some(missing) = selection.iter().find(|name| !known.contains(*name)) {
                return Err(format!("unknown selected skill: {missing}"));
            }
            skills.retain(|name, _| selection.iter().any(|selected| selected == name));
        }
        let (available, conditional) = split_skills(skills, |_| false);
        let state = RegistryState {
            available,
            conditional,
            activated: BTreeSet::new(),
            stamps: watch_stamps_with_roots(workspace, include_project, extra_roots),
        };
        Ok(Self {
            workspace: workspace.to_path_buf(),
            include_project,
            extra_roots: extra_roots.to_vec(),
            selection: selection.map(<[String]>::to_vec),
            state: RwLock::new(state),
        })
    }

    /// Rebuilds the catalog when a watched SKILL.md or skill directory
    /// changed. Returns `true` when the catalog was rebuilt.
    pub fn refresh(&self) -> bool {
        let stamps =
            watch_stamps_with_roots(&self.workspace, self.include_project, &self.extra_roots);
        {
            let state = self
                .state
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if state.stamps == stamps {
                return false;
            }
        }
        let mut skills = collect_with_roots(
            &self.workspace,
            self.include_project,
            &self.extra_roots,
            self.selection.as_deref(),
        );
        if let Some(selection) = &self.selection {
            skills.retain(|name, _| selection.iter().any(|selected| selected == name));
        }
        let mut state = self
            .state
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let activated = state.activated.clone();
        let (available, conditional) = split_skills(skills, |name| activated.contains(name));
        state.available = available;
        state.conditional = conditional;
        state.stamps = stamps;
        true
    }

    /// Activates conditional skills whose patterns match any of `paths`.
    /// Absolute paths outside the workspace cannot match workspace-relative
    /// patterns and are ignored.
    pub fn activate_for_paths(&self, paths: &[PathBuf]) -> Vec<String> {
        let mut activated = Vec::new();
        let mut state = self
            .state
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.conditional.is_empty() {
            return activated;
        }
        let matched = state
            .conditional
            .iter()
            .filter(|(name, skill)| {
                self.selected(name) && skill_matches_paths(skill, &self.workspace, paths)
            })
            .map(|(name, _)| name.clone())
            .collect::<Vec<_>>();
        for name in matched {
            let Some(skill) = state.conditional.remove(&name) else {
                continue;
            };
            state.activated.insert(name.clone());
            state.available.insert(name.clone(), skill);
            activated.push(name);
        }
        activated.sort();
        activated
    }

    /// Skills currently in the model catalog, in profile order when a
    /// selection is present and name order otherwise.
    #[must_use]
    pub fn skills(&self) -> Vec<Skill> {
        let state = self
            .state
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        ordered_skills(&state.available, self.selection.as_deref())
    }

    /// Every discovered skill, including conditional ones not yet activated.
    #[must_use]
    pub fn known_skills(&self) -> Vec<Skill> {
        let state = self
            .state
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut known = state.available.clone();
        for (name, skill) in &state.conditional {
            known.entry(name.clone()).or_insert_with(|| skill.clone());
        }
        ordered_skills(&known, self.selection.as_deref())
    }

    #[must_use]
    pub fn selection(&self) -> Option<&[String]> {
        self.selection.as_deref()
    }

    fn selected(&self, name: &str) -> bool {
        self.selection
            .as_ref()
            .is_none_or(|selection| selection.iter().any(|selected| selected == name))
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        let state = self
            .state
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.available.is_empty() && state.conditional.is_empty()
    }

    /// The body of an available skill without its frontmatter.
    #[must_use]
    pub fn body(&self, name: &str) -> Option<String> {
        if !self.selected(name) {
            return None;
        }
        let state = self
            .state
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let skill = state.available.get(name)?;
        let text = fs::read_to_string(&skill.path).ok()?;
        let (_, body) = split_frontmatter(&text);
        Some(truncate_utf8(body.trim(), MAX_BODY_BYTES))
    }

    /// Renders the model-visible catalog or `None` when no skill is
    /// model-invocable.
    #[must_use]
    pub fn render_catalog(&self) -> Option<String> {
        let skills = self
            .skills()
            .into_iter()
            .filter(Skill::model_invocable)
            .collect::<Vec<_>>();
        if skills.is_empty() {
            return None;
        }
        let mut output = String::from(
            "Available skills. When a task matches one, call the skill tool with its name to load the full instructions before proceeding.\n",
        );
        for skill in skills {
            let line = format!("- {}: {}\n", skill.name, skill.description);
            if output.len() + line.len() > MAX_CATALOG_BYTES {
                output.push_str("[skill catalog truncated]\n");
                break;
            }
            output.push_str(&line);
        }
        Some(output)
    }
}

/// Runs a forked skill and returns the child's final report. The host wires
/// this to its subagent provider; without one, `context: fork` fails closed.
#[derive(Clone, Debug, Default)]
pub struct SkillForkRequest {
    pub skill: String,
    pub prompt: String,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub allowed_tools: Vec<String>,
    pub cancel: CancellationToken,
}

pub type SkillForkFuture<'a> = Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>>;

pub trait SkillForker: Send + Sync {
    fn run<'a>(&'a self, request: SkillForkRequest) -> SkillForkFuture<'a>;
}

pub struct SkillTool {
    registry: std::sync::Arc<SkillRegistry>,
    forker: Option<std::sync::Arc<dyn SkillForker>>,
    allowed: Option<Vec<String>>,
}

impl SkillTool {
    #[must_use]
    pub fn new(registry: std::sync::Arc<SkillRegistry>) -> Self {
        Self {
            registry,
            forker: None,
            allowed: None,
        }
    }

    #[must_use]
    pub fn with_forker(mut self, forker: std::sync::Arc<dyn SkillForker>) -> Self {
        self.forker = Some(forker);
        self
    }

    /// Restricts the tool to an explicit skill-name allowlist.
    #[must_use]
    pub fn with_allowed(mut self, names: Vec<String>) -> Self {
        self.allowed = Some(names);
        self
    }
}

impl Tool for SkillTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec::new(
            ToolSchema::new(
                "skill",
                "Load the full instructions for a catalogued skill by name. Skills with forked execution run in a subagent and return its report.",
                json!({
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "name": {"type": "string", "description": "Skill name from the catalog"},
                        "args": {"type": "string", "description": "Optional arguments for $ARGUMENTS in the skill body"}
                    },
                    "required": ["name"]
                }),
            ),
            false,
        )
        .with_capabilities(ToolCapabilities {
            read_only: true,
            concurrency_safe: false,
            destructive: false,
            open_world: false,
        })
    }

    fn execute<'a>(
        &'a self,
        input: serde_json::Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let name = input
                .get("name")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .map(|name| name.strip_prefix('/').unwrap_or(name))
                .filter(|name| !name.is_empty())
                .ok_or_else(|| {
                    ToolError::new("skill name is required").with_code(ErrorCode::InvalidArguments)
                })?;
            let args = input
                .get("args")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            if self
                .allowed
                .as_ref()
                .is_some_and(|allowed| !allowed.iter().any(|allowed| allowed == name))
            {
                return Err(
                    ToolError::new(format!("skill {name} is not available to this agent"))
                        .with_code(ErrorCode::InvalidArguments),
                );
            }
            self.registry.refresh();
            let skill = self
                .registry
                .skills()
                .into_iter()
                .find(|skill| skill.name == name)
                .ok_or_else(|| {
                    ToolError::new(format!("unknown skill: {name}"))
                        .with_code(ErrorCode::InvalidArguments)
                })?;
            if !skill.model_invocable() {
                return Err(ToolError::new(format!(
                    "skill {name} cannot be invoked by the model due to disable-model-invocation"
                ))
                .with_code(ErrorCode::InvalidArguments));
            }
            let body = self.registry.body(name).ok_or_else(|| {
                ToolError::new(format!("skill {name} has no readable body"))
                    .with_code(ErrorCode::InvalidArguments)
            })?;
            let instructions = expand_arguments(&body, &args);
            let base = display_path(skill.path.parent().unwrap_or_else(|| Path::new("")));
            let prompt = format!("Base directory for this skill: {base}\n\n{instructions}");
            if skill.context == SkillContext::Fork {
                let Some(forker) = &self.forker else {
                    return Err(ToolError::new(format!(
                        "skill {name} requires forked execution, but subagents are unavailable"
                    ))
                    .with_code(ErrorCode::ToolTaskFailed));
                };
                let report = forker
                    .run(SkillForkRequest {
                        skill: name.to_string(),
                        prompt: prompt.clone(),
                        agent: skill.agent.clone(),
                        model: skill.model.clone(),
                        effort: skill.effort.clone(),
                        allowed_tools: skill.allowed_tools.clone(),
                        cancel: context.cancel.clone(),
                    })
                    .await
                    .map_err(|message| {
                        ToolError::new(format!("forked skill {name} failed: {message}"))
                            .with_code(ErrorCode::ToolTaskFailed)
                    })?;
                let mut result = ToolResult::text(
                    context.call_id,
                    format!("Skill \"{name}\" completed (forked execution).\n\nResult:\n{report}"),
                    false,
                );
                result.meta = Some(json!({
                    "skill": {
                        "name": name,
                        "forked": true,
                        "allowed_tools": skill.allowed_tools,
                        "model": skill.model,
                        "effort": skill.effort,
                        "agent": skill.agent,
                    }
                }));
                return Ok(result);
            }
            let mut result = ToolResult::text(
                context.call_id,
                format!("Skill {name} instructions:\n\n{prompt}"),
                false,
            );
            result.meta = Some(json!({
                "skill": {
                    "name": name,
                    "forked": false,
                    "body": prompt,
                    "allowed_tools": skill.allowed_tools,
                    "model": skill.model,
                    "effort": skill.effort,
                    "agent": skill.agent,
                }
            }));
            Ok(result)
        })
    }
}

fn expand_arguments(body: &str, args: &str) -> String {
    if body.contains("$ARGUMENTS") {
        return body.replace("$ARGUMENTS", args);
    }
    if args.is_empty() {
        body.to_string()
    } else {
        format!("{body}\n\n{args}")
    }
}

fn ordered_skills(skills: &BTreeMap<String, Skill>, selection: Option<&[String]>) -> Vec<Skill> {
    selection.map_or_else(
        || skills.values().cloned().collect(),
        |selection| {
            selection
                .iter()
                .filter_map(|name| skills.get(name).cloned())
                .collect()
        },
    )
}

fn split_skills(
    skills: BTreeMap<String, Skill>,
    activated: impl Fn(&str) -> bool,
) -> (BTreeMap<String, Skill>, BTreeMap<String, Skill>) {
    let mut available = BTreeMap::new();
    let mut conditional = BTreeMap::new();
    for (name, skill) in skills {
        if skill.paths.is_empty() || activated(&name) {
            available.insert(name, skill);
        } else {
            conditional.insert(name, skill);
        }
    }
    (available, conditional)
}

fn collect_with_roots(
    workspace: &Path,
    include_project: bool,
    extra_roots: &[PathBuf],
    selection: Option<&[String]>,
) -> BTreeMap<String, Skill> {
    let mut extra_map = BTreeMap::new();
    for root in extra_roots {
        collect_root(root, &mut extra_map);
    }
    let mut user_map = BTreeMap::new();
    if let Some(root) = user_skills_root() {
        collect_root(&root, &mut user_map);
    }
    let mut project_map = BTreeMap::new();
    if include_project {
        collect_root(&workspace.join(".aox").join("skills"), &mut project_map);
    }

    // Deduplicate across tiers: project > user > extra.
    for name in project_map.keys() {
        user_map.remove(name);
        extra_map.remove(name);
    }
    for name in user_map.keys() {
        extra_map.remove(name);
    }

    let mut by_name = BTreeMap::new();
    let limit = if selection.is_none() {
        MAX_SKILLS
    } else {
        usize::MAX
    };
    for tier in [project_map, user_map, extra_map] {
        for (name, skill) in tier {
            if by_name.len() >= limit {
                return by_name;
            }
            by_name.insert(name, skill);
        }
    }
    by_name
}

fn skill_subdirectories(root: &Path) -> Vec<PathBuf> {
    let Ok(canonical_root) = fs::canonicalize(root) else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut directories = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let file_type = entry.file_type().ok()?;
            let path = entry.path();
            if file_type.is_dir() {
                return Some(path);
            }
            if file_type.is_symlink() && path.is_dir() {
                let target = fs::canonicalize(&path).ok()?;
                if target.starts_with(&canonical_root) {
                    return Some(path);
                }
            }
            None
        })
        .collect::<Vec<_>>();
    directories.sort();
    directories
}

fn collect_root(root: &Path, by_name: &mut BTreeMap<String, Skill>) {
    // A plugin contributes a direct skill directory; user and project roots
    // are catalogs whose children each hold a SKILL.md.
    let direct = root.join("SKILL.md");
    if let Ok(text) = fs::read_to_string(&direct) {
        if let Some(skill) = parse_skill(&direct, &text) {
            by_name.insert(skill.name.clone(), skill);
        }
    }
    for directory in skill_subdirectories(root) {
        let path = directory.join("SKILL.md");
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let Some(skill) = parse_skill(&path, &text) else {
            continue;
        };
        by_name.insert(skill.name.clone(), skill);
    }
}

fn parse_skill(path: &Path, text: &str) -> Option<Skill> {
    let (frontmatter, _) = split_frontmatter(text);
    let name = frontmatter_field(frontmatter, &["name"])?;
    let description = frontmatter_field(frontmatter, &["description"])?;
    let name = name.trim().to_string();
    let description = description
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if name.is_empty()
        || name.chars().count() > MAX_NAME_CHARS
        || name.chars().any(char::is_control)
        || description.is_empty()
        || description.chars().any(char::is_control)
    {
        return None;
    }
    let description = description
        .chars()
        .take(MAX_DESCRIPTION_CHARS)
        .collect::<String>();
    let allowed_tools = frontmatter_list_field(
        frontmatter,
        &["allowed-tools", "allowed_tools", "allowedTools"],
    )
    .map(|items| {
        items
            .into_iter()
            .filter(|tool| valid_tool(tool))
            .take(MAX_ALLOWED_TOOLS)
            .collect::<Vec<_>>()
    })
    .unwrap_or_default();
    let model = frontmatter_field(frontmatter, &["model"])
        .map(|model| model.trim().to_string())
        .filter(|model| !model.is_empty() && !model.eq_ignore_ascii_case("inherit"));
    let effort = frontmatter_field(frontmatter, &["effort"])
        .map(|effort| effort.trim().to_string())
        .filter(|effort| matches!(effort.as_str(), "low" | "medium" | "high" | "max"));
    let disable_model_invocation = frontmatter_field(
        frontmatter,
        &["disable-model-invocation", "disable_model_invocation"],
    )
    .is_some_and(|value| parse_bool(&value));
    let user_invocable = frontmatter_field(frontmatter, &["user-invocable", "user_invocable"])
        .is_none_or(|value| parse_bool(&value));
    let context = if frontmatter_field(frontmatter, &["context"])
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("fork"))
    {
        SkillContext::Fork
    } else {
        SkillContext::Inline
    };
    let agent = frontmatter_field(frontmatter, &["agent"])
        .map(|agent| agent.trim().to_string())
        .filter(|agent| {
            !agent.is_empty() && agent.chars().count() <= 64 && !agent.chars().any(char::is_control)
        });
    let paths = frontmatter_list_field(frontmatter, &["paths"])
        .map(parse_paths_list)
        .unwrap_or_default();
    Some(Skill {
        name,
        description,
        path: path.to_path_buf(),
        allowed_tools,
        model,
        effort,
        disable_model_invocation,
        user_invocable,
        context,
        agent,
        paths,
    })
}

fn valid_tool(tool: &str) -> bool {
    !tool.is_empty() && tool.chars().count() <= 128 && !tool.chars().any(char::is_control)
}

fn parse_paths_list(items: Vec<String>) -> Vec<String> {
    items
        .into_iter()
        .map(|pattern| {
            pattern
                .strip_suffix("/**")
                .map_or(pattern.clone(), |stripped| stripped.to_string())
        })
        .filter(|pattern| {
            !pattern.is_empty()
                && pattern != "**"
                && pattern.chars().count() <= 256
                && !pattern.chars().any(char::is_control)
        })
        .take(MAX_SKILL_PATHS)
        .collect::<Vec<_>>()
}

fn skill_matches_paths(skill: &Skill, workspace: &Path, paths: &[PathBuf]) -> bool {
    if skill.paths.is_empty() {
        return false;
    }
    let mut builder = ignore::gitignore::GitignoreBuilder::new(workspace);
    for pattern in &skill.paths {
        let _ = builder.add_line(None, pattern);
    }
    let Ok(ignore) = builder.build() else {
        return false;
    };
    paths.iter().any(|path| {
        let relative = if path.is_absolute() {
            match path.strip_prefix(workspace) {
                Ok(relative) => relative.to_path_buf(),
                Err(_) => return false,
            }
        } else {
            path.clone()
        };
        if relative
            .components()
            .any(|component| component.as_os_str() == "..")
        {
            return false;
        }
        ignore
            .matched_path_or_any_parents(&relative, false)
            .is_ignore()
    })
}

fn frontmatter_field(frontmatter: &str, keys: &[&str]) -> Option<String> {
    let lines = frontmatter.lines().collect::<Vec<_>>();
    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || line.starts_with([' ', '\t', '-']) {
            continue;
        }
        let Some((key, raw_value)) = line.split_once(':') else {
            continue;
        };
        if !keys.contains(&key.trim()) {
            continue;
        }
        let value = raw_value.trim();
        if matches!(value, "|" | "|-" | ">" | ">-") {
            let folded = value.starts_with('>');
            let mut block = Vec::new();
            for next in &lines[idx + 1..] {
                if !next.trim().is_empty() && !next.starts_with([' ', '\t']) {
                    break;
                }
                block.push(next.trim());
            }
            while block.last().is_some_and(|line| line.is_empty()) {
                block.pop();
            }
            let joined = if folded {
                block.join(" ")
            } else {
                block.join("\n")
            };
            return Some(joined);
        }
        if value.is_empty() {
            let mut items = Vec::new();
            for next in &lines[idx + 1..] {
                let next_trimmed = next.trim();
                if next_trimmed.is_empty() {
                    continue;
                }
                if !next.starts_with([' ', '\t']) && !next_trimmed.starts_with('-') {
                    break;
                }
                if let Some(item) = next_trimmed.strip_prefix('-') {
                    let item = unquote(item);
                    if !item.is_empty() {
                        items.push(item.to_string());
                    }
                } else {
                    items.push(unquote(next_trimmed).to_string());
                }
            }
            return if items.is_empty() {
                None
            } else {
                Some(items.join(", "))
            };
        }
        let mut parts = vec![unquote(value).to_string()];
        for next in &lines[idx + 1..] {
            let next_trimmed = next.trim();
            if next_trimmed.is_empty() || !next.starts_with([' ', '\t']) {
                break;
            }
            if next_trimmed.starts_with('-') {
                break;
            }
            parts.push(next_trimmed.to_string());
        }
        return Some(parts.join(" "));
    }
    None
}

fn frontmatter_list_field(frontmatter: &str, keys: &[&str]) -> Option<Vec<String>> {
    let lines = frontmatter.lines().collect::<Vec<_>>();
    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || line.starts_with([' ', '\t', '-']) {
            continue;
        }
        let Some((key, raw_value)) = line.split_once(':') else {
            continue;
        };
        if !keys.contains(&key.trim()) {
            continue;
        }
        let value = raw_value.trim();
        if value.is_empty() {
            let mut items = Vec::new();
            for next in &lines[idx + 1..] {
                let next_trimmed = next.trim();
                if next_trimmed.is_empty() {
                    continue;
                }
                if !next.starts_with([' ', '\t']) && !next_trimmed.starts_with('-') {
                    break;
                }
                if let Some(item) = next_trimmed.strip_prefix('-') {
                    let item = unquote(item);
                    if !item.is_empty() {
                        items.push(item.to_string());
                    }
                }
            }
            return Some(items);
        }
        return Some(parse_list(value));
    }
    None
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

fn parse_bool(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "true" | "yes" | "1" | "on"
    )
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

fn user_skills_root() -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)?;
    Some(home.join(".config").join("aox").join("skills"))
}

const MAX_WATCH_SKILLS: usize = 256;

fn watch_stamps_with_roots(
    workspace: &Path,
    include_project: bool,
    extra_roots: &[PathBuf],
) -> Vec<FileStamp> {
    let mut roots = Vec::new();
    if include_project {
        roots.push(workspace.join(".aox").join("skills"));
    }
    if let Some(root) = user_skills_root() {
        roots.push(root);
    }
    roots.extend(extra_roots.iter().cloned());
    let mut stamps = Vec::new();
    let mut watched_dirs = 0usize;
    for root in roots {
        stamps.push(stamp(&root));
        for directory in skill_subdirectories(&root) {
            if watched_dirs >= MAX_WATCH_SKILLS {
                break;
            }
            watched_dirs += 1;
            stamps.push(stamp(&directory.join("SKILL.md")));
        }
    }
    stamps
}

fn stamp(path: &Path) -> FileStamp {
    let metadata = fs::metadata(path).ok();
    FileStamp {
        path: path.to_path_buf(),
        modified: metadata
            .as_ref()
            .and_then(|metadata| metadata.modified().ok()),
        len: metadata.map_or(0, |metadata| metadata.len()),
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

    fn write_skill(root: &Path, directory: &str, content: &str) {
        let dir = root.join(directory);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("SKILL.md"), content).unwrap();
    }

    fn skill(name: &str, description: &str, body: &str) -> String {
        format!("---\nname: {name}\ndescription: {description}\n---\n\n{body}\n")
    }

    #[test]
    fn discovery_parses_frontmatter_and_renders_a_catalog() {
        let temp = tempfile::TempDir::new().unwrap();
        write_skill(
            &temp.path().join(".aox/skills"),
            "review",
            &skill(
                "code-review",
                "Review a diff",
                "Read the diff and report findings.",
            ),
        );
        let registry = SkillRegistry::discover(temp.path(), true);
        assert_eq!(registry.skills().len(), 1);
        let rendered = registry.render_catalog().unwrap();
        assert!(rendered.contains("code-review: Review a diff"));
        assert_eq!(
            registry.body("code-review").as_deref(),
            Some("Read the diff and report findings.")
        );
        assert!(registry.body("missing").is_none());
    }

    #[test]
    fn project_skills_require_trust_and_shadow_user_names() {
        let temp = tempfile::TempDir::new().unwrap();
        write_skill(
            &temp.path().join(".aox/skills"),
            "project",
            &skill("same", "Project version", "project body"),
        );
        let untrusted = SkillRegistry::discover(temp.path(), false);
        assert!(untrusted.is_empty());
        let trusted = SkillRegistry::discover(temp.path(), true);
        assert_eq!(trusted.skills().len(), 1);
        assert_eq!(trusted.skills()[0].description, "Project version");
    }

    #[test]
    fn a_plugin_skill_directory_is_read_directly() {
        let temp = tempfile::TempDir::new().unwrap();
        let plugin_skill = temp.path().join("plugin-skills").join("example");
        fs::create_dir_all(&plugin_skill).unwrap();
        fs::write(
            plugin_skill.join("SKILL.md"),
            skill("plugin-example", "A plugin skill", "plugin body"),
        )
        .unwrap();
        let registry = SkillRegistry::discover_with_roots(
            temp.path(),
            false,
            std::slice::from_ref(&plugin_skill),
        );
        assert_eq!(registry.skills().len(), 1);
        assert_eq!(registry.skills()[0].name, "plugin-example");
        assert_eq!(
            registry.body("plugin-example").as_deref(),
            Some("plugin body")
        );
    }

    #[test]
    fn plugin_skill_roots_join_below_user_and_project_roots() {
        let temp = tempfile::TempDir::new().unwrap();
        let plugin_root = temp.path().join("plugin-skills");
        write_skill(
            &plugin_root,
            "example",
            &skill("same", "Plugin version", "plugin body"),
        );
        write_skill(
            &temp.path().join(".aox/skills"),
            "project",
            &skill("same", "Project version", "project body"),
        );
        let registry = SkillRegistry::discover_with_roots(
            temp.path(),
            true,
            std::slice::from_ref(&plugin_root),
        );
        assert_eq!(registry.skills().len(), 1);
        assert_eq!(registry.skills()[0].description, "Project version");
    }

    #[test]
    fn invalid_skills_are_skipped() {
        let temp = tempfile::TempDir::new().unwrap();
        let dir = temp.path().join(".aox/skills/bad");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("SKILL.md"), "no frontmatter").unwrap();
        assert!(SkillRegistry::discover(temp.path(), true).is_empty());
    }

    #[test]
    fn long_bodies_are_truncated() {
        let temp = tempfile::TempDir::new().unwrap();
        write_skill(
            &temp.path().join(".aox/skills"),
            "big",
            &skill("big", "Big skill", &"x".repeat(MAX_BODY_BYTES + 100)),
        );
        let registry = SkillRegistry::discover(temp.path(), true);
        let body = registry.body("big").unwrap();
        assert!(body.ends_with("[truncated]"));
        assert!(body.len() <= MAX_BODY_BYTES + 20);
    }

    #[test]
    fn frontmatter_controls_context_tools_and_invocation_policy() {
        let temp = tempfile::TempDir::new().unwrap();
        write_skill(
            &temp.path().join(".aox/skills"),
            "deploy",
            "---\nname: deploy\ndescription: Deploy the service\n\
             allowed-tools: read_file, shell(git:*)\nmodel: claude-sonnet-5-5\n\
             effort: high\ncontext: fork\nagent: review\n\
             disable-model-invocation: true\nuser-invocable: false\n\
             ---\nShip it.\n",
        );
        let registry = SkillRegistry::discover(temp.path(), true);
        let skill = &registry.skills()[0];
        assert_eq!(skill.allowed_tools, ["read_file", "shell(git:*)"]);
        assert_eq!(skill.model.as_deref(), Some("claude-sonnet-5-5"));
        assert_eq!(skill.effort.as_deref(), Some("high"));
        assert_eq!(skill.context, SkillContext::Fork);
        assert_eq!(skill.agent.as_deref(), Some("review"));
        assert!(!skill.model_invocable());
        assert!(!skill.user_invocable);
        assert!(registry.render_catalog().is_none());
    }

    #[test]
    fn path_skills_stay_conditional_until_a_matching_file_is_touched() {
        let temp = tempfile::TempDir::new().unwrap();
        write_skill(
            &temp.path().join(".aox/skills"),
            "python",
            "---\nname: python-review\ndescription: Review Python\n\
             paths: src/**/*.py\n---\nReview Python.\n",
        );
        let registry = SkillRegistry::discover(temp.path(), true);
        assert!(registry.skills().is_empty());
        assert_eq!(registry.known_skills().len(), 1);
        assert!(registry
            .activate_for_paths(&[temp.path().join("docs/readme.md")])
            .is_empty());
        assert_eq!(
            registry.activate_for_paths(&[temp.path().join("src/app/main.py")]),
            ["python-review"]
        );
        assert_eq!(registry.skills().len(), 1);
    }

    #[test]
    fn a_rescan_picks_up_added_and_edited_skills() {
        let temp = tempfile::TempDir::new().unwrap();
        let root = temp.path().join(".aox/skills");
        fs::create_dir_all(&root).unwrap();
        let registry = SkillRegistry::discover(temp.path(), true);
        assert!(registry.is_empty());
        write_skill(
            &root,
            "later",
            &skill("later", "First description", "Do it."),
        );
        assert!(registry.refresh());
        assert_eq!(registry.skills().len(), 1);
        assert_eq!(registry.skills()[0].description, "First description");
        fs::write(
            root.join("later/SKILL.md"),
            skill("later", "Second description", "Do it."),
        )
        .unwrap();
        assert!(registry.refresh());
        assert_eq!(registry.skills()[0].description, "Second description");
    }

    #[test]
    fn model_invocation_rejects_disabled_skills_and_inline_skills_return_their_body() {
        let temp = tempfile::TempDir::new().unwrap();
        write_skill(
            &temp.path().join(".aox/skills"),
            "hello",
            &skill("hello", "Say hello", "Say hello to $ARGUMENTS."),
        );
        write_skill(
            &temp.path().join(".aox/skills"),
            "secret",
            "---\nname: secret\ndescription: Hidden\n\
             disable-model-invocation: true\n---\nHidden body.\n",
        );
        let registry = std::sync::Arc::new(SkillRegistry::discover(temp.path(), true));
        let tool = SkillTool::new(registry);
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let result = runtime.block_on(tool.execute(
            json!({"name": "hello", "args": "the user"}),
            ToolContext::new(aox_types::ToolCallId::new("call-1").unwrap(), temp.path()),
        ));
        let result = result.unwrap();
        let text = result.text_content();
        assert!(text.contains("Say hello to the user."), "{text}");
        let meta = result.meta.unwrap();
        assert_eq!(meta["skill"]["forked"], false);
        assert!(meta["skill"]["body"]
            .as_str()
            .unwrap()
            .contains("Base directory for this skill:"));

        let error = runtime
            .block_on(tool.execute(
                json!({"name": "secret"}),
                ToolContext::new(aox_types::ToolCallId::new("call-2").unwrap(), temp.path()),
            ))
            .unwrap_err();
        assert!(error.to_string().contains("disable-model-invocation"));
    }
}

#[cfg(test)]
mod selection_tests {
    use super::*;

    fn write_skill(root: &Path, directory: &str, name: &str) {
        let dir = root.join(directory);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {name} skill\n---\n\nbody\n"),
        )
        .unwrap();
    }

    #[test]
    fn selection_filters_and_orders_the_catalog() {
        let temp = tempfile::TempDir::new().unwrap();
        let plugin_root = temp.path().join("plugin-skills");
        write_skill(&plugin_root, "a", "alpha");
        write_skill(&plugin_root, "b", "beta");
        write_skill(&plugin_root, "c", "gamma");
        let selection = vec!["gamma".to_string(), "alpha".to_string()];
        let registry =
            SkillRegistry::discover_selected(temp.path(), false, &[plugin_root], Some(&selection))
                .unwrap();
        assert_eq!(
            registry
                .skills()
                .into_iter()
                .map(|skill| skill.name)
                .collect::<Vec<_>>(),
            vec!["gamma", "alpha"]
        );
        assert!(registry.body("beta").is_none());
        assert!(registry.body("alpha").is_some());
    }

    #[test]
    fn unknown_and_over_cap_selections_fail_closed() {
        let temp = tempfile::TempDir::new().unwrap();
        let plugin_root = temp.path().join("plugin-skills");
        write_skill(&plugin_root, "a", "alpha");
        let error = match SkillRegistry::discover_selected(
            temp.path(),
            false,
            std::slice::from_ref(&plugin_root),
            Some(&["missing".to_string()]),
        ) {
            Ok(_) => panic!("unknown skill must fail"),
            Err(error) => error,
        };
        assert!(error.contains("unknown selected skill"), "{error}");

        let too_many = (0..=MAX_SKILLS)
            .map(|index| format!("skill-{index}"))
            .collect::<Vec<_>>();
        let error = match SkillRegistry::discover_selected(
            temp.path(),
            false,
            &[plugin_root],
            Some(&too_many),
        ) {
            Ok(_) => panic!("over-cap selection must fail"),
            Err(error) => error,
        };
        assert!(error.contains("at most"), "{error}");
    }

    #[test]
    fn crlf_and_multiline_yaml_frontmatter_parse_cleanly() {
        let temp = tempfile::TempDir::new().unwrap();
        let dir = temp.path().join(".aox/skills/win-skill");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("SKILL.md"),
            "---\r\nname: win-skill\r\ndescription: |\r\n  First line\r\n  Second line\r\nallowed-tools:\r\n  - read_file\r\n  - grep\r\n---\r\n\r\nBody line.\r\n",
        )
        .unwrap();
        let registry = SkillRegistry::discover(temp.path(), true);
        let skills = registry.skills();
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "win-skill");
        assert_eq!(skills[0].description, "First line Second line");
        assert_eq!(skills[0].allowed_tools, ["read_file", "grep"]);
        assert_eq!(registry.body("win-skill").as_deref(), Some("Body line."));
    }

    #[test]
    fn precedence_ordered_cap_keeps_project_skills_over_excess_extra_skills() {
        let temp = tempfile::TempDir::new().unwrap();
        let extra = temp.path().join("extra-skills");
        for i in 0..(MAX_SKILLS + 10) {
            write_skill(&extra, &format!("a-{i:03}"), &format!("a-{i:03}"));
        }
        write_skill(&temp.path().join(".aox/skills"), "z-project", "z-project");
        let registry = SkillRegistry::discover_with_roots(temp.path(), true, &[extra]);
        let names = registry
            .skills()
            .into_iter()
            .map(|skill| skill.name)
            .collect::<Vec<_>>();
        assert_eq!(names.len(), MAX_SKILLS);
        assert!(names.contains(&"z-project".to_string()));
    }
}
