//! Discovery and progressive disclosure for `SKILL.md` packages.
//!
//! A skill is a directory containing a `SKILL.md` file with `name` and
//! `description` frontmatter. Only the bounded catalog is injected into the
//! prompt; the full body is loaded by the `skill` tool on demand.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use aox_tools::{Tool, ToolCapabilities, ToolContext, ToolError, ToolSpec};
use aox_types::{ErrorCode, ToolResult, ToolSchema};
use futures_util::future::BoxFuture;

pub const MAX_SKILLS: usize = 64;
pub const MAX_NAME_CHARS: usize = 64;
pub const MAX_DESCRIPTION_CHARS: usize = 200;
pub const MAX_CATALOG_BYTES: usize = 8_000;
pub const MAX_BODY_BYTES: usize = 32_000;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SkillCatalog {
    skills: Vec<Skill>,
}

impl SkillCatalog {
    /// Discovers user skills and, when `include_project`, workspace skills.
    /// A project skill with the same name replaces the user skill.
    #[must_use]
    pub fn discover(workspace: &Path, include_project: bool) -> Self {
        let mut by_name: BTreeMap<String, Skill> = BTreeMap::new();
        if let Some(root) = user_skills_root() {
            collect(&root, &mut by_name);
        }
        if include_project {
            collect(&workspace.join(".aox").join("skills"), &mut by_name);
        }
        let mut skills = by_name.into_values().collect::<Vec<_>>();
        skills.truncate(MAX_SKILLS);
        Self { skills }
    }

    #[must_use]
    pub fn skills(&self) -> &[Skill] {
        &self.skills
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.skills.is_empty()
    }

    /// Renders the prompt catalog, or `None` when no skill is available.
    #[must_use]
    pub fn render_catalog(&self) -> Option<String> {
        if self.skills.is_empty() {
            return None;
        }
        let mut output = String::from(
            "Available skills. When a task matches one, call the skill tool with its name to load the full instructions before proceeding.\n",
        );
        for skill in &self.skills {
            let line = format!("- {}: {}\n", skill.name, skill.description);
            if output.len() + line.len() > MAX_CATALOG_BYTES {
                output.push_str("[skill catalog truncated]\n");
                break;
            }
            output.push_str(&line);
        }
        Some(output)
    }

    /// Loads the body of a catalogued skill without its frontmatter.
    #[must_use]
    pub fn body(&self, name: &str) -> Option<String> {
        let skill = self.skills.iter().find(|skill| skill.name == name)?;
        let text = fs::read_to_string(&skill.path).ok()?;
        let (_, body) = split_frontmatter(&text);
        Some(truncate_utf8(body.trim(), MAX_BODY_BYTES))
    }
}

fn collect(root: &Path, by_name: &mut BTreeMap<String, Skill>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut directories = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .collect::<Vec<_>>();
    directories.sort();
    for directory in directories {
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
    let mut name = None;
    let mut description = None;
    for line in frontmatter.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value
            .trim()
            .trim_matches(|character| character == '"' || character == '\'');
        match key.trim() {
            "name" => name = Some(value.to_string()),
            "description" => description = Some(value.to_string()),
            _ => {}
        }
    }
    let name = name?.trim().to_string();
    let description = description?.trim().to_string();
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
    Some(Skill {
        name,
        description,
        path: path.to_path_buf(),
    })
}

fn split_frontmatter(text: &str) -> (&str, &str) {
    let Some(rest) = text.strip_prefix("---\n") else {
        return ("", text);
    };
    let Some(end) = rest.find("\n---") else {
        return ("", text);
    };
    let frontmatter = &rest[..end];
    let body = rest[end + 4..].trim_start_matches('\n');
    (frontmatter, body)
}

fn user_skills_root() -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)?;
    Some(home.join(".config").join("aox").join("skills"))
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

pub struct SkillTool {
    workspace: PathBuf,
    include_project: bool,
}

impl SkillTool {
    #[must_use]
    pub fn new(workspace: impl Into<PathBuf>, include_project: bool) -> Self {
        Self {
            workspace: workspace.into(),
            include_project,
        }
    }
}

impl Tool for SkillTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec::new(
            ToolSchema::new(
                "skill",
                "Load the full instructions for a catalogued skill by name.",
                serde_json::json!({
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "name": {"type": "string", "description": "Skill name from the catalog"}
                    },
                    "required": ["name"]
                }),
            ),
            true,
        )
        .with_capabilities(ToolCapabilities {
            read_only: true,
            concurrency_safe: true,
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
                .filter(|name| !name.is_empty())
                .ok_or_else(|| {
                    ToolError::new("skill name is required").with_code(ErrorCode::InvalidArguments)
                })?;
            let catalog = SkillCatalog::discover(&self.workspace, self.include_project);
            let Some(body) = catalog.body(name) else {
                return Err(ToolError::new(format!("unknown skill: {name}"))
                    .with_code(ErrorCode::InvalidArguments));
            };
            Ok(ToolResult::text(
                context.call_id,
                format!("Skill {name} instructions:\n\n{body}"),
                false,
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_skill(root: &Path, directory: &str, name: &str, description: &str, body: &str) {
        let dir = root.join(directory);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {description}\n---\n\n{body}\n"),
        )
        .unwrap();
    }

    #[test]
    fn discovery_parses_frontmatter_and_renders_a_catalog() {
        let temp = tempfile::TempDir::new().unwrap();
        write_skill(
            &temp.path().join(".aox/skills"),
            "review",
            "code-review",
            "Review a diff",
            "Read the diff and report findings.",
        );
        let catalog = SkillCatalog::discover(temp.path(), true);
        assert_eq!(catalog.skills().len(), 1);
        let rendered = catalog.render_catalog().unwrap();
        assert!(rendered.contains("code-review: Review a diff"));
        assert_eq!(
            catalog.body("code-review").as_deref(),
            Some("Read the diff and report findings.")
        );
        assert!(catalog.body("missing").is_none());
    }

    #[test]
    fn project_skills_require_trust_and_shadow_user_names() {
        let temp = tempfile::TempDir::new().unwrap();
        write_skill(
            &temp.path().join(".aox/skills"),
            "project",
            "same",
            "Project version",
            "project body",
        );
        let untrusted = SkillCatalog::discover(temp.path(), false);
        assert!(untrusted.is_empty());
        let trusted = SkillCatalog::discover(temp.path(), true);
        assert_eq!(trusted.skills().len(), 1);
        assert_eq!(trusted.skills()[0].description, "Project version");
    }

    #[test]
    fn invalid_skills_are_skipped() {
        let temp = tempfile::TempDir::new().unwrap();
        let dir = temp.path().join(".aox/skills/bad");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("SKILL.md"), "no frontmatter").unwrap();
        assert!(SkillCatalog::discover(temp.path(), true).is_empty());
    }

    #[test]
    fn long_bodies_are_truncated() {
        let temp = tempfile::TempDir::new().unwrap();
        write_skill(
            &temp.path().join(".aox/skills"),
            "big",
            "big",
            "Big skill",
            &"x".repeat(MAX_BODY_BYTES + 100),
        );
        let catalog = SkillCatalog::discover(temp.path(), true);
        let body = catalog.body("big").unwrap();
        assert!(body.ends_with("[truncated]"));
        assert!(body.len() <= MAX_BODY_BYTES + 20);
    }
}
