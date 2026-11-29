//! Dynamic runtime context providers.
//!
//! Providers are refreshed before a turn. A provider that fails or exceeds the
//! registry timeout contributes a failure note instead of failing the turn.

use std::panic::AssertUnwindSafe;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
    pub text: String,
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
    /// The model-facing context snapshot, or `None` when no provider produced
    /// text and no provider failed.
    #[must_use]
    pub fn text(&self) -> Option<String> {
        if self.items.is_empty() && self.failures.is_empty() {
            return None;
        }
        let mut lines = self
            .items
            .iter()
            .map(|item| item.text.trim())
            .filter(|text| !text.is_empty())
            .map(ToOwned::to_owned)
            .collect::<Vec<_>>();
        if !self.failures.is_empty() {
            let failures = self
                .failures
                .iter()
                .map(|failure| format!("{} ({})", failure.provider, failure.message))
                .collect::<Vec<_>>()
                .join("; ");
            lines.push(format!("Unavailable context: {failures}."));
        }
        (!lines.is_empty()).then(|| format!("Runtime context:\n{}", lines.join("\n")))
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
                    outcome.items.push(ContextItem { name, order, text });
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
        assert_eq!(
            outcome.text().as_deref(),
            Some("Runtime context:\nearlier text\nlater text")
        );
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
        assert!(outcome.text().unwrap().contains("Unavailable context"));
    }

    #[test]
    fn default_environment_renders_deterministic_values() {
        let registry = ContextRegistry::new(vec![
            Arc::new(ClockProvider),
            Arc::new(WorkspaceProvider),
            Arc::new(ModelProvider),
            Arc::new(TodoProvider),
        ]);
        let text = registry.collect(&input()).text().unwrap();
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

    #[test]
    fn missing_git_directory_is_not_a_failure() {
        let mut input = input();
        input.workspace = format!("E:/aox-not-a-repo-{}", std::process::id());
        assert!(GitStatusProvider.collect(&input).unwrap().is_none());
    }
}
