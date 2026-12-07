//! Prompt sections and deterministic assembly.
#![forbid(unsafe_code)]

mod context;
mod tool_history;

pub use context::{
    render_context_snapshot, unix_now, ClockProvider, ContextBudget, ContextFailure, ContextInput,
    ContextItem, ContextOutcome, ContextProvider, ContextRegistry, ContextSnapshotMode,
    ContextSource, GitStatusProvider, ModelProvider, RenderedContextSnapshot, TodoProvider,
    WorkspaceProvider, DEFAULT_CONTEXT_BUDGET,
};
pub use tool_history::{
    tool_set_change_message, ToolHistoryProjection, ToolHistoryUpdate, ToolRoute, ToolRouteHistory,
};

use std::collections::BTreeMap;

use aox_types::PermissionMode;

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

impl Prompt {
    /// The cached prefix, or the whole text when no dynamic section follows.
    #[must_use]
    pub fn stable_prefix(&self) -> &str {
        self.cache_boundary
            .map_or(self.text.as_str(), |boundary| &self.text[..boundary])
    }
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
    pub override_prompt: Option<&'a str>,
    pub append_prompt: Option<&'a str>,
    /// Absolute memory directory when capture is enabled.
    pub memory_dir: Option<&'a str>,
    /// The permission mode the turn starts in. Plan mode adds its guidance.
    pub permission_mode: PermissionMode,
    /// Whether the plan review tool is active and answerable in this session.
    pub plan_tool: bool,
    /// Whether the goal tools are attached to this session.
    pub goal_tools: bool,
    /// Whether the background-job tools are attached to this session.
    pub job_tools: bool,
    /// Whether the durable-schedule tools are attached to this session.
    pub schedule_tools: bool,
}

/// The system prompt and dynamic context providers used for a turn. The
/// default composes the sections in this crate and the standard environment
/// probes; a host may replace either without changing request assembly.
pub trait PromptProvider: Send + Sync {
    fn system_prompt(&self, facts: &PromptFacts<'_>) -> Prompt {
        system_prompt(facts)
    }

    fn context_registry(&self) -> ContextRegistry {
        ContextRegistry::default_environment()
    }
}

/// The built-in prompt provider.
#[derive(Clone, Copy, Debug, Default)]
pub struct StandardPrompt;

impl PromptProvider for StandardPrompt {}

pub const ORDER_IDENTITY: u32 = 0;
pub const ORDER_OPERATING: u32 = 100;
pub const ORDER_PLAN: u32 = 150;
pub const ORDER_TOOLS: u32 = 200;
pub const ORDER_TASKS: u32 = 300;
pub const ORDER_GOAL: u32 = 350;
pub const ORDER_JOBS: u32 = 360;
pub const ORDER_SCHEDULE: u32 = 370;
pub const ORDER_SAFETY: u32 = 400;
pub const ORDER_MEMORY: u32 = 420;
pub const ORDER_ENVIRONMENT: u32 = 500;
pub const ORDER_CONSTRAINTS: u32 = 450;

fn goal_section() -> PromptSection {
    PromptSection::new(
        "goal",
        ORDER_GOAL,
        "A persisted goal keeps one long-running objective across automatic continuation rounds. create_goal may infer goal intent from a direct human request in any language, but do not convert routine single-turn work into a goal. Read the current goal with get_goal before updating and copy its exact id and revision. After a session resume or fork an active goal is disarmed: when a human asks to continue in any wording, use update_goal action resume. Mark complete only when the objective is actually achieved. Mark blocked only after the same blocking condition persists for at least 3 consecutive goal rounds, and report that concrete condition; difficulty, uncertainty, or useful remaining work is not blocked.",
    )
}

fn jobs_section() -> PromptSection {
    PromptSection::new(
        "jobs",
        ORDER_JOBS,
        "Shell commands started with run_in_background keep running after the tool call returns. Track every job id you start; you are notified in-session when a job finishes, so do not busy-poll or sleep on one. Keep working on independent steps and do not duplicate a running job's work. Before a final answer, collect every still-relevant job with job_output (set wait only when you are genuinely blocked on it) and job_kill jobs that stopped mattering.",
    )
}

fn schedule_section() -> PromptSection {
    PromptSection::new(
        "schedule",
        ORDER_SCHEDULE,
        "Durable schedules deliver an instruction later or repeatedly, even after a restart. Create one only when the user asks for a reminder or recurring work; never schedule routine follow-ups yourself. A target omitted from schedule_create defaults to the current session; use new_once or new only when the user asks for a separate conversation. Recurring rules need at least 60 seconds between deliveries. List tasks with schedule_list before editing and pass the exact schedule id and revision; pause or delete a task the user no longer wants instead of leaving it active.",
    )
}

fn plan_section(review_available: bool) -> PromptSection {
    let ending = if review_available {
        "When the plan is complete, call exit_plan_mode with the full plan as Markdown beginning with a level-1 heading ('# '). The user either approves it and leaves plan mode or asks you to keep planning; address that feedback and submit again. Do not ask for plan approval another way."
    } else {
        "When the plan is complete, present it in your final response; plan review is not available in this session, so plan mode remains active."
    };
    PromptSection::new(
        "plan",
        ORDER_PLAN,
        format!(
            "You are in plan mode. Investigate the code and design the implementation, but do not change the workspace: read_file, list_dir, glob, and grep are available; write_file, edit_file, delete_file, memory_write, and shell are denied by policy. Do not try to work around a denial. {ending}"
        ),
    )
}

/// Builds the sectioned default prompt, or the configured complete override.
#[must_use]
pub fn system_prompt(facts: &PromptFacts<'_>) -> Prompt {
    if let Some(text) = facts.override_prompt {
        let mut builder =
            PromptBuilder::new().with_section(PromptSection::new("custom", ORDER_IDENTITY, text));
        if facts.permission_mode == PermissionMode::Plan {
            builder = builder.with_section(plan_section(facts.plan_tool));
        }
        if facts.goal_tools {
            builder = builder.with_section(goal_section());
        }
        if facts.job_tools {
            builder = builder.with_section(jobs_section());
        }
        if facts.schedule_tools {
            builder = builder.with_section(schedule_section());
        }
        return builder.build();
    }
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
            "Use the provided tools for filesystem, search, shell, and task work. Tool schemas are authoritative: do not invent tools or arguments. A tool result marked as an error is a failure; do not present it as success. File edits require a prior read of the file, and an approval may be required before a tool runs. Follow the permission decision; never try to bypass a denial.",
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
    if facts.permission_mode == PermissionMode::Plan {
        builder = builder.with_section(plan_section(facts.plan_tool));
    }
    if facts.goal_tools {
        builder = builder.with_section(goal_section());
    }
    if facts.job_tools {
        builder = builder.with_section(jobs_section());
    }
    if facts.schedule_tools {
        builder = builder.with_section(schedule_section());
    }
    if let Some(memory_dir) = facts.memory_dir.filter(|dir| !dir.trim().is_empty()) {
        builder = builder.with_section(PromptSection::new(
            "memory",
            ORDER_MEMORY,
            format!(
                "Durable project memory is stored under {memory_dir}. When the user asks you to remember something or a lasting preference, decision, or project fact emerges, call memory_write with a short name, a one-line description, one of the types user, feedback, project, or reference, and the fact itself. Check the injected memory index first and reuse an existing file name instead of creating a duplicate. Call memory_delete to remove obsolete or temporary project memories. Never store credentials or secrets; memory_write rejects them. Do not save transient task state or facts the repository already records."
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

    fn facts(prompt: Option<&str>) -> PromptFacts<'_> {
        PromptFacts {
            workspace: "E:/work",
            platform: "windows",
            arch: "x86_64",
            shell: "PowerShell",
            provider: "anthropic",
            model: "claude-sonnet-5-5",
            override_prompt: prompt,
            append_prompt: None,
            memory_dir: None,
            permission_mode: PermissionMode::Auto,
            plan_tool: false,
            goal_tools: false,
            job_tools: false,
            schedule_tools: false,
        }
    }

    #[test]
    fn plan_mode_adds_its_guidance_even_with_a_custom_prompt() {
        let mut plan = facts(None);
        plan.permission_mode = PermissionMode::Plan;
        plan.plan_tool = true;
        let prompt = system_prompt(&plan);
        let section = prompt
            .sections
            .iter()
            .find(|section| section.name == "plan")
            .unwrap();
        assert!(section.text.contains("exit_plan_mode"));
        assert!(section.text.contains("level-1 heading"));
        assert_eq!(section.cache_scope, CacheScope::Stable);

        let mut custom = facts(Some("Custom instructions."));
        custom.permission_mode = PermissionMode::Plan;
        custom.plan_tool = true;
        let prompt = system_prompt(&custom);
        let names = prompt
            .sections
            .iter()
            .map(|section| section.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, ["custom", "plan"]);
    }

    #[test]
    fn goal_tools_add_their_policy_section() {
        let mut goal = facts(None);
        goal.goal_tools = true;
        let prompt = system_prompt(&goal);
        let section = prompt
            .sections
            .iter()
            .find(|section| section.name == "goal")
            .unwrap();
        assert!(section.text.contains("create_goal"));
        assert!(section.text.contains("update_goal"));
        assert!(section.text.contains("3 consecutive goal rounds"));

        let mut custom = facts(Some("Custom instructions."));
        custom.goal_tools = true;
        let prompt = system_prompt(&custom);
        let names = prompt
            .sections
            .iter()
            .map(|section| section.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, ["custom", "goal"]);
    }

    #[test]
    fn job_tools_add_their_policy_section() {
        let mut jobs = facts(None);
        jobs.job_tools = true;
        let prompt = system_prompt(&jobs);
        let section = prompt
            .sections
            .iter()
            .find(|section| section.name == "jobs")
            .unwrap();
        assert!(section.text.contains("run_in_background"));
        assert!(section.text.contains("job_output"));
        assert!(section.text.contains("do not busy-poll"));

        let mut custom = facts(Some("Custom instructions."));
        custom.job_tools = true;
        let prompt = system_prompt(&custom);
        let names = prompt
            .sections
            .iter()
            .map(|section| section.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, ["custom", "jobs"]);
    }

    #[test]
    fn schedule_tools_add_their_policy_section() {
        let mut schedules = facts(None);
        schedules.schedule_tools = true;
        let prompt = system_prompt(&schedules);
        let section = prompt
            .sections
            .iter()
            .find(|section| section.name == "schedule")
            .unwrap();
        assert!(section.text.contains("schedule_create"));
        assert!(section.text.contains("60 seconds"));
        assert!(section.text.contains("schedule_list"));
    }

    #[test]
    fn plan_mode_without_a_review_tool_does_not_name_one() {
        let mut plan = facts(None);
        plan.permission_mode = PermissionMode::Plan;
        let prompt = system_prompt(&plan);
        let section = prompt
            .sections
            .iter()
            .find(|section| section.name == "plan")
            .unwrap();
        assert!(!section.text.contains("exit_plan_mode"));
        assert!(section.text.contains("plan review is not available"));
    }

    #[test]
    fn default_prompt_is_sectioned_and_deterministic() {
        let prompt = system_prompt(&facts(None));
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
        assert!(!prompt.text.contains("Available tools"));
        assert!(prompt.text.contains("Workspace: E:/work"));
        assert!(prompt.text.contains("Model: anthropic/claude-sonnet-5-5"));
        let expected = [
            "You are AOX, a coding agent that works directly in the user's workspace. You plan, edit files, run commands, and verify results; you do not just describe what to do.",
            "Work in small, verifiable steps. Read a file before editing it, follow the repository's existing patterns, and run the relevant tests or commands after a change. Keep user-facing text concise and factual: lead with the result, include the evidence you actually observed, and never claim a command or test succeeded unless it did. Ask a question only when a decision cannot be derived from the repository or the request.",
            "Use the provided tools for filesystem, search, shell, and task work. Tool schemas are authoritative: do not invent tools or arguments. A tool result marked as an error is a failure; do not present it as success. File edits require a prior read of the file, and an approval may be required before a tool runs. Follow the permission decision; never try to bypass a denial.",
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
    fn the_stable_prefix_is_independent_of_runtime_facts() {
        let base = system_prompt(&facts(None));
        let mut moved = facts(None);
        moved.workspace = "E:/other";
        moved.model = "mock-1";
        let other = system_prompt(&moved);
        assert_eq!(base.stable_prefix(), other.stable_prefix());
        assert_ne!(base.text, other.text);
        assert_eq!(base.cache_boundary, other.cache_boundary);
        assert!(!base.text.contains("Available tools"));
        assert!(!base.text.contains("skills"));
    }

    #[test]
    fn memory_capture_is_advertised_when_enabled() {
        let mut enabled = facts(None);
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
        assert!(!system_prompt(&facts(None))
            .sections
            .iter()
            .any(|section| section.name == "memory"));
    }

    #[test]
    fn an_append_prompt_lands_before_environment() {
        let mut facts = facts(None);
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
        let prompt = system_prompt(&facts(None));
        let boundary = prompt.cache_boundary.expect("environment is dynamic");
        assert!(boundary > 0 && boundary < prompt.text.len());
        assert!(prompt.text[boundary..].starts_with("Workspace: E:/work"));
        assert!(!prompt.stable_prefix().contains("Workspace: E:/work"));
        assert_eq!(prompt, system_prompt(&facts(None)));
        assert_eq!(system_prompt(&facts(Some("custom"))).cache_boundary, None);
    }

    #[test]
    fn an_override_replaces_every_section() {
        let prompt = system_prompt(&facts(Some("Custom deployment prompt.")));
        assert_eq!(prompt.sections.len(), 1);
        assert_eq!(prompt.sections[0].name, "custom");
        assert_eq!(prompt.text, "Custom deployment prompt.");
    }
}
