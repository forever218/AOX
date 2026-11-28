//! Prompt sections and deterministic assembly.
#![forbid(unsafe_code)]

mod context;

pub use context::{
    unix_now, ClockProvider, ContextFailure, ContextInput, ContextItem, ContextOutcome,
    ContextProvider, ContextRegistry, GitStatusProvider, ModelProvider, TodoProvider,
    WorkspaceProvider,
};

use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CacheScope {
    /// Included in the cached stable prefix.
    #[default]
    Stable,
    /// Rendered after the cache boundary.
    Dynamic,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PromptSection {
    pub name: String,
    pub order: u32,
    pub text: String,
    pub cache_scope: CacheScope,
}

impl PromptSection {
    #[must_use]
    pub fn new(name: impl Into<String>, order: u32, text: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            order,
            text: text.into(),
            cache_scope: CacheScope::Stable,
        }
    }

    #[must_use]
    pub fn dynamic(name: impl Into<String>, order: u32, text: impl Into<String>) -> Self {
        Self {
            cache_scope: CacheScope::Dynamic,
            ..Self::new(name, order, text)
        }
    }

    #[must_use]
    pub fn with_cache_scope(mut self, cache_scope: CacheScope) -> Self {
        self.cache_scope = cache_scope;
        self
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Prompt {
    pub sections: Vec<PromptSection>,
    pub text: String,
    /// Byte offset where the stable prefix ends, when a dynamic section follows.
    pub cache_boundary: Option<usize>,
}

#[derive(Clone, Debug, Default)]
pub struct PromptBuilder {
    sections: BTreeMap<String, PromptSection>,
}

impl PromptBuilder {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_section(mut self, section: PromptSection) -> Self {
        self.sections.insert(section.name.clone(), section);
        self
    }

    #[must_use]
    pub fn build(&self) -> Prompt {
        let mut sections = self.sections.values().cloned().collect::<Vec<_>>();
        sections.sort_by(|left, right| {
            left.order
                .cmp(&right.order)
                .then_with(|| left.name.cmp(&right.name))
        });
        let texts = sections
            .iter()
            .map(|section| (section.cache_scope, section.text.trim()))
            .filter(|(_, text)| !text.is_empty())
            .collect::<Vec<_>>();
        let text = texts
            .iter()
            .map(|(_, text)| *text)
            .collect::<Vec<_>>()
            .join("\n\n");
        let cache_boundary = texts
            .iter()
            .position(|(scope, _)| *scope == CacheScope::Dynamic)
            .map(|index| {
                let prefix = texts[..index]
                    .iter()
                    .map(|(_, text)| *text)
                    .collect::<Vec<_>>()
                    .join("\n\n");
                prefix.len() + usize::from(!prefix.is_empty()) * 2
            })
            .filter(|boundary| *boundary > 0 && *boundary < text.len());
        Prompt {
            sections,
            text,
            cache_boundary,
        }
    }
}

/// Runtime facts used by the standard prompt. A configured override replaces
/// the whole presentation, matching DSH's complete-section behavior.
#[derive(Clone, Copy, Debug)]
pub struct PromptFacts<'a> {
    pub workspace: &'a str,
    pub platform: &'a str,
    pub arch: &'a str,
    pub shell: &'a str,
    pub provider: &'a str,
    pub model: &'a str,
    pub tool_names: &'a [String],
    pub override_prompt: Option<&'a str>,
    pub append_prompt: Option<&'a str>,
    /// Absolute memory directory when capture is enabled.
    pub memory_dir: Option<&'a str>,
    /// Pre-rendered skill catalog from `aox-skills`.
    pub skill_catalog: Option<&'a str>,
}

pub const ORDER_IDENTITY: u32 = 0;
pub const ORDER_OPERATING: u32 = 100;
pub const ORDER_TOOLS: u32 = 200;
pub const ORDER_TASKS: u32 = 300;
pub const ORDER_SKILLS: u32 = 350;
pub const ORDER_SAFETY: u32 = 400;
pub const ORDER_MEMORY: u32 = 420;
pub const ORDER_ENVIRONMENT: u32 = 500;
pub const ORDER_CONSTRAINTS: u32 = 450;

/// Builds the sectioned default prompt, or the configured complete override.
#[must_use]
pub fn system_prompt(facts: &PromptFacts<'_>) -> Prompt {
    if let Some(text) = facts.override_prompt {
        return PromptBuilder::new()
            .with_section(PromptSection::new("custom", ORDER_IDENTITY, text))
            .build();
    }
    let tools = facts
        .tool_names
        .iter()
        .map(String::as_str)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>()
        .join(", ");
    let tools = if tools.is_empty() {
        "No tools are available in this turn.".to_string()
    } else {
        format!("Available tools: {tools}.")
    };
    let mut builder = PromptBuilder::new()
        .with_section(PromptSection::new(
            "identity",
            ORDER_IDENTITY,
            "You are AOX, a coding agent that works directly in the user's workspace. You plan, edit files, run commands, and verify results; you do not just describe what to do.",
        ))
        .with_section(PromptSection::new(
            "operating",
            ORDER_OPERATING,
            "Work in small, verifiable steps. Read a file before editing it, follow the repository's existing patterns, and run the relevant tests or commands after a change. Keep user-facing text concise and factual: lead with the result, include the evidence you actually observed, and never claim a command or test succeeded unless it did. Ask a question only when a decision cannot be derived from the repository or the request.",
        ))
        .with_section(PromptSection::new(
            "tools",
            ORDER_TOOLS,
            format!(
                "Use the provided tools for filesystem, search, shell, and task work. Tool schemas are authoritative: do not invent tools or arguments. A tool result marked as an error is a failure; do not present it as success. File edits require a prior read of the file, and an approval may be required before a tool runs. Follow the permission decision; never try to bypass a denial. {tools}"
            ),
        ))
        .with_section(PromptSection::new(
            "tasks",
            ORDER_TASKS,
            "For multi-step work, keep the todo list current with todo_write: one item in_progress, mark items completed as soon as they finish, and keep it until the work is done.",
        ))
        .with_section(PromptSection::new(
            "safety",
            ORDER_SAFETY,
            "The session log is the source of truth and stores model-visible conversation content in clear text. Keep credentials out of diagnostics, tool inputs, and messages. The Windows sandbox restricts writes, not reads or network access; treat unconfined access as untrusted. Destructive or open-world operations require the policy's approval.",
        ))
        .with_section(PromptSection::dynamic(
            "environment",
            ORDER_ENVIRONMENT,
            format!(
                "Workspace: {}\nPlatform: {} ({})\nShell: {}\nModel: {}/{}",
                facts.workspace, facts.platform, facts.arch, facts.shell, facts.provider, facts.model
            ),
        ));
    if let Some(catalog) = facts.skill_catalog.filter(|text| !text.trim().is_empty()) {
        builder = builder.with_section(PromptSection::new("skills", ORDER_SKILLS, catalog.trim()));
    }
    if let Some(memory_dir) = facts.memory_dir.filter(|dir| !dir.trim().is_empty()) {
        builder = builder.with_section(PromptSection::new(
            "memory",
            ORDER_MEMORY,
            format!(
                "Durable project memory is stored under {memory_dir}. When the user asks you to remember something or a lasting preference, decision, or project fact emerges, call memory_write with a short name, a one-line description, one of the types user, feedback, project, or reference, and the fact itself. Check the injected memory index first and reuse an existing file name instead of creating a duplicate. Never store credentials or secrets; memory_write rejects them. Do not save transient task state or facts the repository already records."
            ),
        ));
    }
    if let Some(append) = facts.append_prompt.filter(|text| !text.trim().is_empty()) {
        builder =
            builder.with_section(PromptSection::new("constraints", ORDER_CONSTRAINTS, append));
    }
    builder.build()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts<'a>(tools: &'a [String], prompt: Option<&'a str>) -> PromptFacts<'a> {
        PromptFacts {
            workspace: "E:/work",
            platform: "windows",
            arch: "x86_64",
            shell: "PowerShell",
            provider: "anthropic",
            model: "claude-sonnet-5-5",
            tool_names: tools,
            override_prompt: prompt,
            append_prompt: None,
            memory_dir: None,
            skill_catalog: None,
        }
    }

    #[test]
    fn default_prompt_is_sectioned_and_deterministic() {
        let tools = [
            "shell".to_string(),
            "read_file".to_string(),
            "shell".to_string(),
        ];
        let prompt = system_prompt(&facts(&tools, None));
        assert_eq!(
            prompt
                .sections
                .iter()
                .map(|section| section.name.as_str())
                .collect::<Vec<_>>(),
            [
                "identity",
                "operating",
                "tools",
                "tasks",
                "safety",
                "environment"
            ]
        );
        assert!(prompt.text.contains("You are AOX"));
        assert!(prompt.text.contains("Available tools: read_file, shell."));
        assert!(prompt.text.contains("Workspace: E:/work"));
        assert!(prompt.text.contains("Model: anthropic/claude-sonnet-5-5"));
        let expected = [
            "You are AOX, a coding agent that works directly in the user's workspace. You plan, edit files, run commands, and verify results; you do not just describe what to do.",
            "Work in small, verifiable steps. Read a file before editing it, follow the repository's existing patterns, and run the relevant tests or commands after a change. Keep user-facing text concise and factual: lead with the result, include the evidence you actually observed, and never claim a command or test succeeded unless it did. Ask a question only when a decision cannot be derived from the repository or the request.",
            "Use the provided tools for filesystem, search, shell, and task work. Tool schemas are authoritative: do not invent tools or arguments. A tool result marked as an error is a failure; do not present it as success. File edits require a prior read of the file, and an approval may be required before a tool runs. Follow the permission decision; never try to bypass a denial. Available tools: read_file, shell.",
            "For multi-step work, keep the todo list current with todo_write: one item in_progress, mark items completed as soon as they finish, and keep it until the work is done.",
            "The session log is the source of truth and stores model-visible conversation content in clear text. Keep credentials out of diagnostics, tool inputs, and messages. The Windows sandbox restricts writes, not reads or network access; treat unconfined access as untrusted. Destructive or open-world operations require the policy's approval.",
            "Workspace: E:/work
Platform: windows (x86_64)
Shell: PowerShell
Model: anthropic/claude-sonnet-5-5",
        ]
        .join("

");
        assert_eq!(prompt.text, expected);
    }

    #[test]
    fn a_skill_catalog_becomes_a_stable_section() {
        let mut enabled = facts(&[], None);
        enabled.skill_catalog = Some(
            "Available skills.
- review: Review a diff
",
        );
        let prompt = system_prompt(&enabled);
        let skills = prompt
            .sections
            .iter()
            .find(|section| section.name == "skills")
            .expect("skills section");
        assert!(skills.text.contains("review: Review a diff"));
        assert_eq!(skills.cache_scope, CacheScope::Stable);
        assert!(!system_prompt(&facts(&[], None))
            .sections
            .iter()
            .any(|section| section.name == "skills"));
    }

    #[test]
    fn memory_capture_is_advertised_when_enabled() {
        let mut enabled = facts(&[], None);
        enabled.memory_dir = Some("E:/work/.aox/memory");
        let prompt = system_prompt(&enabled);
        let names = prompt
            .sections
            .iter()
            .map(|section| section.name.as_str())
            .collect::<Vec<_>>();
        assert!(names.contains(&"memory"));
        let memory = prompt
            .sections
            .iter()
            .find(|section| section.name == "memory")
            .unwrap();
        assert!(memory.text.contains("memory_write"));
        assert!(memory.text.contains("E:/work/.aox/memory"));
        assert_eq!(memory.cache_scope, CacheScope::Stable);
        assert!(!system_prompt(&facts(&[], None))
            .sections
            .iter()
            .any(|section| section.name == "memory"));
    }

    #[test]
    fn an_append_prompt_lands_before_environment() {
        let mut facts = facts(&[], None);
        facts.append_prompt = Some("You are a read-only subagent.");
        let prompt = system_prompt(&facts);
        assert_eq!(
            prompt
                .sections
                .iter()
                .map(|section| section.name.as_str())
                .collect::<Vec<_>>(),
            [
                "identity",
                "operating",
                "tools",
                "tasks",
                "safety",
                "constraints",
                "environment"
            ]
        );
        assert!(prompt.text.contains("You are a read-only subagent."));
    }

    #[test]
    fn the_environment_is_after_the_stable_cache_boundary() {
        let prompt = system_prompt(&facts(&[], None));
        let boundary = prompt.cache_boundary.expect("environment is dynamic");
        assert!(boundary > 0 && boundary < prompt.text.len());
        assert!(prompt.text[boundary..].starts_with("Workspace: E:/work"));
        assert_eq!(prompt, system_prompt(&facts(&[], None)));
        assert_eq!(
            system_prompt(&facts(&[], Some("custom"))).cache_boundary,
            None
        );
    }

    #[test]
    fn an_override_replaces_every_section() {
        let prompt = system_prompt(&facts(&[], Some("Custom deployment prompt.")));
        assert_eq!(prompt.sections.len(), 1);
        assert_eq!(prompt.sections[0].name, "custom");
        assert_eq!(prompt.text, "Custom deployment prompt.");
    }
}
