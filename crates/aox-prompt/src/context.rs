//! Dynamic runtime context providers.
//!
//! Providers are refreshed before a turn. A provider that fails or exceeds the
//! registry timeout contributes a failure note instead of failing the turn.

use std::collections::BTreeMap;
use std::panic::AssertUnwindSafe;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aox_session::{text_digest, ContextItemKind, ContextItemRecord};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(2);
const GIT_TIMEOUT: Duration = Duration::from_millis(1_000);
const GIT_MAX_CHARS: usize = 2_000;

#[derive(Clone, Debug, Default)]
pub struct ContextInput {
    pub workspace: String,
    /// Additional roots granted workspace access, shown so the model knows
    /// they are writable.
    pub additional_directories: Vec<String>,
    pub provider: String,
    pub model: String,
    /// Pre-rendered todo summary; empty when no todos are active.
    pub todo: String,
    /// Unix seconds, supplied by the caller for deterministic tests.
    pub now: i64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContextItem {
    pub name: String,
    pub order: u32,
    pub kind: ContextItemKind,
    pub text: String,
}

impl ContextItem {
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        order: u32,
        kind: ContextItemKind,
        text: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            order,
            kind,
            text: text.into(),
        }
    }

    #[must_use]
    pub fn fact(name: impl Into<String>, order: u32, text: impl Into<String>) -> Self {
        Self::new(name, order, ContextItemKind::Fact, text)
    }
}

/// A host-owned source of static or disk-backed context items, such as project
/// instructions, skills, and MCP server instructions.
pub trait ContextSource: Send + Sync {
    fn items(&self, input: &ContextInput) -> Vec<ContextItem>;
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContextFailure {
    pub provider: String,
    pub message: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ContextOutcome {
    pub items: Vec<ContextItem>,
    pub failures: Vec<ContextFailure>,
}

impl ContextOutcome {
    /// A fact item describing providers that failed this turn, if any.
    #[must_use]
    pub fn failure_item(&self) -> Option<ContextItem> {
        if self.failures.is_empty() {
            return None;
        }
        let failures = self
            .failures
            .iter()
            .map(|failure| format!("{} ({})", failure.provider, failure.message))
            .collect::<Vec<_>>()
            .join("; ");
        Some(ContextItem::fact(
            "unavailable",
            90,
            format!("Unavailable context: {failures}."),
        ))
    }
}

pub trait ContextProvider: Send + Sync {
    fn name(&self) -> &str;
    fn order(&self) -> u32;
    /// Returns `None` when the provider has nothing to say for this input.
    fn collect(&self, input: &ContextInput) -> Result<Option<String>, String>;
}

/// Runs providers with a wall-clock timeout and converts panics to failures.
pub struct ContextRegistry {
    providers: Vec<Arc<dyn ContextProvider>>,
    timeout: Duration,
}

impl ContextRegistry {
    #[must_use]
    pub fn new(providers: Vec<Arc<dyn ContextProvider>>) -> Self {
        Self {
            providers,
            timeout: DEFAULT_TIMEOUT,
        }
    }

    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    #[must_use]
    pub fn providers(&self) -> &[Arc<dyn ContextProvider>] {
        &self.providers
    }

    #[must_use]
    pub fn default_environment() -> Self {
        Self::new(vec![
            Arc::new(ClockProvider),
            Arc::new(WorkspaceProvider),
            Arc::new(ModelProvider),
            Arc::new(GitStatusProvider),
            Arc::new(TodoProvider),
        ])
    }

    #[must_use]
    pub fn collect(&self, input: &ContextInput) -> ContextOutcome {
        let mut outcome = ContextOutcome::default();
        for provider in &self.providers {
            let name = provider.name().to_string();
            let order = provider.order();
            let provider = provider.clone();
            let input = input.clone();
            let (sender, receiver) = mpsc::channel();
            std::thread::spawn(move || {
                let result =
                    std::panic::catch_unwind(AssertUnwindSafe(|| provider.collect(&input)));
                let _ = sender.send(result);
            });
            match receiver.recv_timeout(self.timeout) {
                Ok(Ok(Ok(Some(text)))) if !text.trim().is_empty() => {
                    outcome.items.push(ContextItem {
                        name,
                        order,
                        kind: ContextItemKind::Fact,
                        text,
                    });
                }
                Ok(Ok(Ok(_))) => {}
                Ok(Ok(Err(message))) => outcome.failures.push(ContextFailure {
                    provider: name,
                    message,
                }),
                Ok(Err(_)) => outcome.failures.push(ContextFailure {
                    provider: name,
                    message: "provider panicked".to_string(),
                }),
                Err(_) => outcome.failures.push(ContextFailure {
                    provider: name,
                    message: "timed out".to_string(),
                }),
            }
        }
        outcome.items.sort_by(|left, right| {
            left.order
                .cmp(&right.order)
                .then_with(|| left.name.cmp(&right.name))
        });
        outcome
            .failures
            .sort_by(|left, right| left.provider.cmp(&right.provider));
        outcome
    }
}

impl Default for ContextRegistry {
    fn default() -> Self {
        Self::default_environment()
    }
}

pub struct ClockProvider;

impl ContextProvider for ClockProvider {
    fn name(&self) -> &str {
        "time"
    }

    fn order(&self) -> u32 {
        10
    }

    fn collect(&self, input: &ContextInput) -> Result<Option<String>, String> {
        let (year, month, day) = civil_from_days(input.now.div_euclid(86_400));
        Ok(Some(format!(
            "Current date (UTC): {year:04}-{month:02}-{day:02}"
        )))
    }
}

pub struct WorkspaceProvider;

impl ContextProvider for WorkspaceProvider {
    fn name(&self) -> &str {
        "cwd"
    }

    fn order(&self) -> u32 {
        20
    }

    fn collect(&self, input: &ContextInput) -> Result<Option<String>, String> {
        let mut text = format!("Working directory: {}", input.workspace);
        if !input.additional_directories.is_empty() {
            text.push_str(&format!(
                "
Additional working directories: {}",
                input.additional_directories.join(", ")
            ));
        }
        Ok(Some(text))
    }
}

pub struct ModelProvider;

impl ContextProvider for ModelProvider {
    fn name(&self) -> &str {
        "model"
    }

    fn order(&self) -> u32 {
        30
    }

    fn collect(&self, input: &ContextInput) -> Result<Option<String>, String> {
        Ok(Some(format!("Model: {}/{}", input.provider, input.model)))
    }
}

pub struct TodoProvider;

impl ContextProvider for TodoProvider {
    fn name(&self) -> &str {
        "todos"
    }

    fn order(&self) -> u32 {
        40
    }

    fn collect(&self, input: &ContextInput) -> Result<Option<String>, String> {
        Ok((!input.todo.trim().is_empty()).then(|| format!("Todos: {}", input.todo.trim())))
    }
}

pub struct GitStatusProvider;

impl ContextProvider for GitStatusProvider {
    fn name(&self) -> &str {
        "git"
    }

    fn order(&self) -> u32 {
        35
    }

    fn collect(&self, input: &ContextInput) -> Result<Option<String>, String> {
        if !input.workspace.is_empty()
            && !std::path::Path::new(&input.workspace).join(".git").exists()
        {
            return Ok(None);
        }
        let output = git_status(&input.workspace, GIT_TIMEOUT)?;
        Ok(Some(render_git_status(&output)))
    }
}

fn git_status(workspace: &str, timeout: Duration) -> Result<String, String> {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(workspace)
        .args(["status", "--porcelain=v1", "--branch"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("git unavailable: {error}"))?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let output = child
                    .wait_with_output()
                    .map_err(|error| format!("git output failed: {error}"))?;
                if !status.success() {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    return Err(format!(
                        "git status failed: {}",
                        stderr.lines().next().unwrap_or("unknown error")
                    ));
                }
                return Ok(String::from_utf8_lossy(&output.stdout).to_string());
            }
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("git status timed out".to_string());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(error) => return Err(format!("git status failed: {error}")),
        }
    }
}

fn render_git_status(output: &str) -> String {
    let mut lines = output.lines().filter(|line| !line.trim().is_empty());
    let branch = lines
        .next()
        .unwrap_or_default()
        .trim_start_matches("## ")
        .trim()
        .to_string();
    let changed = lines.collect::<Vec<_>>();
    if changed.is_empty() {
        return format!("Git: branch {branch}, clean.");
    }
    let shown = changed.iter().take(12).copied().collect::<Vec<_>>();
    let hidden = changed.len().saturating_sub(shown.len());
    let mut text = format!("Git: branch {branch}, {} changed path(s):", changed.len());
    for line in shown {
        text.push('\n');
        text.push_str(line);
    }
    if hidden > 0 {
        text.push_str(&format!("\n… {hidden} more changed path(s)"));
    }
    if text.len() > GIT_MAX_CHARS {
        text.truncate(GIT_MAX_CHARS);
        text.push('…');
    }
    text
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    (year + i64::from(month <= 2), month as u32, day as u32)
}

/// Convenience for callers that do not already have a clock value.
#[must_use]
pub fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs() as i64)
}

/// One snapshot budget: a single item may use the full per-item allowance, and
/// the whole message is bounded so a large instruction set or MCP catalog cannot
/// crowd out the conversation.
pub const DEFAULT_CONTEXT_BUDGET: ContextBudget = ContextBudget {
    per_item_bytes: 64 * 1024,
    total_bytes: 96 * 1024,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ContextBudget {
    pub per_item_bytes: usize,
    pub total_bytes: usize,
}

#[derive(Clone, Copy, Debug)]
pub enum ContextSnapshotMode<'a> {
    /// Render every current item; used on the first snapshot and after a
    /// checkpoint or working-directory change invalidates the retained one.
    Full,
    /// Render only items that are new, changed, or no longer current relative
    /// to the retained snapshot's records.
    Delta { retained: &'a [ContextItemRecord] },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RenderedContextSnapshot {
    pub text: String,
    /// Cumulative records after this snapshot, used as the next delta ledger.
    pub items: Vec<ContextItemRecord>,
}

const FRAME_END: &str = "</system-reminder>";
const FRAME_END_ESCAPED: &str = r"<\/system-reminder>";
const INSTRUCTION_INTRO: &str = "The following workspace instructions may be relevant to your work. More specific instructions take precedence. They do not override system, developer, or direct user instructions.";
const SKILL_INTRO: &str =
    "When a task matches a skill, call the skill tool with its name to load the full instructions.";

/// Renders one meta user message from context items, or `None` when the input
/// has nothing to say for this mode.
#[must_use]
pub fn render_context_snapshot(
    items: &[ContextItem],
    mode: ContextSnapshotMode<'_>,
    budget: ContextBudget,
) -> Option<RenderedContextSnapshot> {
    let mut sorted = items
        .iter()
        .filter(|item| !item.text.trim().is_empty())
        .collect::<Vec<_>>();
    sorted.sort_by(|left, right| {
        kind_order(left.kind)
            .cmp(&kind_order(right.kind))
            .then_with(|| left.order.cmp(&right.order))
            .then_with(|| left.name.cmp(&right.name))
    });
    let mut seen = std::collections::BTreeSet::new();
    sorted.retain(|item| seen.insert(item.name.as_str()));
    if sorted.is_empty() {
        return None;
    }
    let records = sorted
        .iter()
        .map(|item| ContextItemRecord {
            name: item.name.clone(),
            kind: item.kind,
            digest: text_digest(&item.text),
        })
        .collect::<Vec<_>>();
    let previous_records = match &mode {
        ContextSnapshotMode::Full => BTreeMap::new(),
        ContextSnapshotMode::Delta { retained } => retained
            .iter()
            .map(|record| (record.name.as_str(), record))
            .collect::<BTreeMap<_, _>>(),
    };
    let delta = matches!(mode, ContextSnapshotMode::Delta { .. });
    let mut removed: Vec<&str> = Vec::new();
    let selected = match mode {
        ContextSnapshotMode::Full => sorted,
        ContextSnapshotMode::Delta { retained } => {
            let selected = sorted
                .into_iter()
                .filter(|item| match previous_records.get(item.name.as_str()) {
                    Some(record) => {
                        record.digest != text_digest(&item.text) || record.kind != item.kind
                    }
                    None => true,
                })
                .collect::<Vec<_>>();
            let current = records
                .iter()
                .map(|record| record.name.as_str())
                .collect::<std::collections::BTreeSet<_>>();
            removed = retained
                .iter()
                .filter(|record| !current.contains(record.name.as_str()))
                .map(|record| record.name.as_str())
                .collect();
            if selected.is_empty() && removed.is_empty() {
                return None;
            }
            selected
        }
    };

    let mut groups: Vec<(ContextItemKind, Vec<String>)> = Vec::new();
    let mut omitted: Vec<&str> = Vec::new();
    let mut total = 0usize;
    for item in &selected {
        let mut text = escape_frame(item.text.trim());
        if text.len() > budget.per_item_bytes {
            let original = text.len();
            text = truncate_utf8(&text, budget.per_item_bytes);
            text.push_str(&format!("\n… [{} bytes omitted]", original - text.len()));
        }
        if total.saturating_add(text.len()) > budget.total_bytes {
            omitted.push(item.name.as_str());
            continue;
        }
        total = total.saturating_add(text.len());
        match groups.last_mut() {
            Some((kind, entries)) if *kind == item.kind => entries.push(text),
            _ => groups.push((item.kind, vec![text])),
        }
    }

    // Do not record undelivered digests for omitted items so future delta
    // snapshots retry delivering them once budget allows.
    let omitted_set = omitted
        .iter()
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    let delivered_records = records
        .into_iter()
        .filter_map(|record| {
            if !omitted_set.contains(record.name.as_str()) {
                Some(record)
            } else {
                previous_records
                    .get(record.name.as_str())
                    .map(|prior| (*prior).clone())
            }
        })
        .collect::<Vec<_>>();

    let intro = if delta {
        "The following information updates your current session context. It replaces the earlier value of each item it mentions."
    } else {
        "The following information describes your current session. It supersedes earlier context snapshots."
    };
    let mut parts = groups
        .into_iter()
        .map(|(kind, entries)| {
            let mut group = format!("## {}", kind_heading(kind, delta));
            match kind {
                ContextItemKind::Instruction => {
                    group.push('\n');
                    group.push_str(INSTRUCTION_INTRO);
                }
                ContextItemKind::Skill => {
                    group.push('\n');
                    group.push_str(SKILL_INTRO);
                }
                ContextItemKind::Fact | ContextItemKind::Tool | ContextItemKind::McpServer => {}
            }
            group.push('\n');
            group.push_str(&entries.join("\n"));
            group
        })
        .collect::<Vec<_>>();
    if !removed.is_empty() {
        parts.push(format!("No longer current: {}.", removed.join(", ")));
    }
    if !omitted.is_empty() {
        parts.push(format!(
            "Context items omitted by the snapshot budget: {}.",
            omitted.join(", ")
        ));
    }
    if parts.is_empty() {
        return None;
    }
    let text = format!(
        "<system-reminder>\n{intro}\n\n{}\n</system-reminder>",
        parts.join("\n\n")
    );
    Some(RenderedContextSnapshot {
        text,
        items: delivered_records,
    })
}

fn kind_order(kind: ContextItemKind) -> u8 {
    match kind {
        ContextItemKind::Instruction => 0,
        ContextItemKind::Fact => 1,
        ContextItemKind::Tool => 2,
        ContextItemKind::Skill => 3,
        ContextItemKind::McpServer => 4,
    }
}

fn kind_heading(kind: ContextItemKind, delta: bool) -> &'static str {
    match kind {
        ContextItemKind::Instruction => "Project instructions",
        ContextItemKind::Fact => "Session",
        ContextItemKind::Tool if delta => "Newly available tools",
        ContextItemKind::Tool => "Available tools",
        ContextItemKind::Skill if delta => "Newly available skills",
        ContextItemKind::Skill => "Available skills",
        ContextItemKind::McpServer => "MCP server instructions",
    }
}

fn escape_frame(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while let Some(offset) = lower[index..].find(FRAME_END) {
        let start = index.saturating_add(offset);
        out.push_str(&text[index..start]);
        out.push_str(FRAME_END_ESCAPED);
        index = start.saturating_add(FRAME_END.len());
    }
    out.push_str(&text[index..]);
    out
}

fn truncate_utf8(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed {
        name: &'static str,
        order: u32,
        text: Option<&'static str>,
    }

    impl ContextProvider for Fixed {
        fn name(&self) -> &str {
            self.name
        }

        fn order(&self) -> u32 {
            self.order
        }

        fn collect(&self, _input: &ContextInput) -> Result<Option<String>, String> {
            Ok(self.text.map(ToOwned::to_owned))
        }
    }

    struct Slow;

    impl ContextProvider for Slow {
        fn name(&self) -> &str {
            "slow"
        }

        fn order(&self) -> u32 {
            99
        }

        fn collect(&self, _input: &ContextInput) -> Result<Option<String>, String> {
            std::thread::sleep(Duration::from_millis(200));
            Ok(Some("late".to_string()))
        }
    }

    fn input() -> ContextInput {
        ContextInput {
            workspace: "E:/work".to_string(),
            additional_directories: Vec::new(),
            provider: "anthropic".to_string(),
            model: "claude-sonnet-5-5".to_string(),
            todo: "1 in_progress, 2 pending".to_string(),
            now: 1_700_000_000,
        }
    }

    #[test]
    fn providers_are_ordered_and_replaceable() {
        let registry = ContextRegistry::new(vec![
            Arc::new(Fixed {
                name: "later",
                order: 20,
                text: Some("later text"),
            }),
            Arc::new(Fixed {
                name: "earlier",
                order: 10,
                text: Some("earlier text"),
            }),
        ]);
        let outcome = registry.collect(&input());
        assert_eq!(
            outcome
                .items
                .iter()
                .map(|item| item.name.as_str())
                .collect::<Vec<_>>(),
            ["earlier", "later"]
        );
        let text = render_context_snapshot(
            &outcome.items,
            ContextSnapshotMode::Full,
            DEFAULT_CONTEXT_BUDGET,
        )
        .unwrap()
        .text;
        assert!(text.starts_with("<system-reminder>"));
        assert!(text.contains("## Session\nearlier text\nlater text"));
    }

    #[test]
    fn a_slow_provider_fails_open() {
        let registry =
            ContextRegistry::new(vec![Arc::new(Slow)]).with_timeout(Duration::from_millis(20));
        let outcome = registry.collect(&input());
        assert!(outcome.items.is_empty());
        assert_eq!(outcome.failures.len(), 1);
        assert_eq!(outcome.failures[0].provider, "slow");
        assert!(outcome.failures[0].message.contains("timed out"));
        let mut items = outcome.items.clone();
        items.extend(outcome.failure_item());
        let text =
            render_context_snapshot(&items, ContextSnapshotMode::Full, DEFAULT_CONTEXT_BUDGET)
                .unwrap()
                .text;
        assert!(text.contains("Unavailable context"));
    }

    #[test]
    fn default_environment_renders_deterministic_values() {
        let registry = ContextRegistry::new(vec![
            Arc::new(ClockProvider),
            Arc::new(WorkspaceProvider),
            Arc::new(ModelProvider),
            Arc::new(TodoProvider),
        ]);
        let outcome = registry.collect(&input());
        let text = render_context_snapshot(
            &outcome.items,
            ContextSnapshotMode::Full,
            DEFAULT_CONTEXT_BUDGET,
        )
        .unwrap()
        .text;
        assert!(text.contains("Current date (UTC): 2023-11-14"));
        assert!(text.contains("Working directory: E:/work"));
        assert!(text.contains("Model: anthropic/claude-sonnet-5-5"));
        assert!(text.contains("Todos: 1 in_progress, 2 pending"));
    }

    #[test]
    fn git_status_is_compact_and_truncated() {
        assert_eq!(
            render_git_status("## main...origin/main\n"),
            "Git: branch main...origin/main, clean."
        );
        let text = render_git_status("## main\n M a.rs\n?? b.txt\n");
        assert!(text.contains("2 changed path(s)"));
        assert!(text.contains("M a.rs"));
        assert!(text.contains("?? b.txt"));
        let many = format!(
            "## main\n{}",
            (0..20)
                .map(|index| format!(" M file{index}\n"))
                .collect::<String>()
        );
        let text = render_git_status(&many);
        assert!(text.contains("20 changed path(s)"));
        assert!(text.contains("8 more changed path(s)"));
    }

    fn context_item(
        name: &str,
        kind: aox_session::ContextItemKind,
        order: u32,
        text: &str,
    ) -> ContextItem {
        ContextItem {
            name: name.to_string(),
            order,
            kind,
            text: text.to_string(),
        }
    }

    fn sample_items() -> Vec<ContextItem> {
        vec![
            context_item(
                "instructions",
                aox_session::ContextItemKind::Instruction,
                0,
                "Always run the gates.",
            ),
            context_item(
                "time",
                aox_session::ContextItemKind::Fact,
                10,
                "Current date (UTC): 2026-11-30",
            ),
            context_item(
                "tool:shell",
                aox_session::ContextItemKind::Tool,
                200,
                "- shell",
            ),
            context_item(
                "skill:review",
                aox_session::ContextItemKind::Skill,
                210,
                "- review: Review a diff",
            ),
            context_item(
                "mcp:docs",
                aox_session::ContextItemKind::McpServer,
                220,
                "<mcp-instructions server=\"docs\">read the docs</mcp-instructions>",
            ),
        ]
    }

    #[test]
    fn a_full_snapshot_groups_items_in_kind_order_and_records_them() {
        let rendered = render_context_snapshot(
            &sample_items(),
            ContextSnapshotMode::Full,
            DEFAULT_CONTEXT_BUDGET,
        )
        .expect("full snapshot");
        let text = &rendered.text;
        assert!(text.starts_with("<system-reminder>"));
        assert!(text.contains("supersedes earlier context snapshots"));
        let positions = [
            "## Project instructions",
            "## Session",
            "## Available tools",
            "## Available skills",
            "## MCP server instructions",
        ]
        .map(|heading| {
            text.find(heading)
                .unwrap_or_else(|| panic!("missing {heading}"))
        });
        assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(text.contains("Always run the gates."));
        assert!(text.contains("- shell"));
        assert!(text.contains("- review: Review a diff"));
        assert_eq!(rendered.items.len(), 5);
        assert!(rendered
            .items
            .iter()
            .any(|record| record.name == "tool:shell"));
    }

    #[test]
    fn a_delta_renders_only_new_changed_and_removed_items() {
        let retained = render_context_snapshot(
            &sample_items(),
            ContextSnapshotMode::Full,
            DEFAULT_CONTEXT_BUDGET,
        )
        .unwrap()
        .items;
        let mut items = sample_items();
        items.retain(|item| item.name != "skill:review");
        items.push(context_item(
            "tool:echo",
            aox_session::ContextItemKind::Tool,
            200,
            "- echo",
        ));
        for item in &mut items {
            if item.name == "time" {
                item.text = "Current date (UTC): 2026-12-01".to_string();
            }
        }
        let rendered = render_context_snapshot(
            &items,
            ContextSnapshotMode::Delta {
                retained: &retained,
            },
            DEFAULT_CONTEXT_BUDGET,
        )
        .expect("delta snapshot");
        let text = &rendered.text;
        assert!(text.contains("updates your current session context"));
        assert!(text.contains("2026-12-01"));
        assert!(text.contains("## Newly available tools"));
        assert!(text.contains("- echo"));
        assert!(text.contains("No longer current: skill:review."));
        assert!(!text.contains("Always run the gates."));
        assert!(!text.contains("- shell"));
        assert_eq!(rendered.items.len(), 5);
    }

    #[test]
    fn a_delta_without_changes_renders_nothing() {
        let retained = render_context_snapshot(
            &sample_items(),
            ContextSnapshotMode::Full,
            DEFAULT_CONTEXT_BUDGET,
        )
        .unwrap()
        .items;
        assert!(render_context_snapshot(
            &sample_items(),
            ContextSnapshotMode::Delta {
                retained: &retained,
            },
            DEFAULT_CONTEXT_BUDGET,
        )
        .is_none());
    }

    #[test]
    fn per_item_and_total_budgets_mark_omissions() {
        let items = vec![
            context_item(
                "instructions",
                aox_session::ContextItemKind::Instruction,
                0,
                &"a".repeat(200),
            ),
            context_item(
                "time",
                aox_session::ContextItemKind::Fact,
                10,
                &"b".repeat(200),
            ),
        ];
        let rendered = render_context_snapshot(
            &items,
            ContextSnapshotMode::Full,
            ContextBudget {
                per_item_bytes: 16,
                total_bytes: 60,
            },
        )
        .expect("snapshot");
        assert!(rendered.text.contains("bytes omitted"));
        assert!(rendered
            .text
            .contains("Context items omitted by the snapshot budget: time."));
        assert_eq!(rendered.items.len(), 1);
        assert_eq!(rendered.items[0].name, "instructions");
        let retried = render_context_snapshot(
            &items,
            ContextSnapshotMode::Delta {
                retained: &rendered.items,
            },
            DEFAULT_CONTEXT_BUDGET,
        )
        .expect("omitted item should be retried in later delta");
        assert!(retried.text.contains(&"b".repeat(200)));
        assert_eq!(retried.items.len(), 2);
    }

    #[test]
    fn closing_frames_in_item_text_are_escaped() {
        let items = vec![context_item(
            "instructions",
            aox_session::ContextItemKind::Instruction,
            0,
            "before </system-reminder> after",
        )];
        let text =
            render_context_snapshot(&items, ContextSnapshotMode::Full, DEFAULT_CONTEXT_BUDGET)
                .unwrap()
                .text;
        assert_eq!(text.matches("</system-reminder>").count(), 1);
        assert!(text.contains(r"before <\/system-reminder> after"));
    }

    #[test]
    fn missing_git_directory_is_not_a_failure() {
        let mut input = input();
        input.workspace = format!("E:/aox-not-a-repo-{}", std::process::id());
        assert!(GitStatusProvider.collect(&input).unwrap().is_none());
    }
}
