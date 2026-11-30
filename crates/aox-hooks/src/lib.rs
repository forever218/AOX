//! Declarative lifecycle hooks.
//!
//! Hooks are trusted user configuration. A hook may deny or ask; it can never
//! override a policy deny or an existing approval requirement. Failed,
//! malformed, or timed-out hooks are advisory warnings, not decisions.
#![forbid(unsafe_code)]

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const MAX_STDOUT_BYTES: u64 = 64 * 1024;
const MAX_STDERR_BYTES: u64 = 8 * 1024;
pub const DEFAULT_TIMEOUT_MS: u64 = 10_000;
pub const MAX_TIMEOUT_MS: u64 = 60_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    PreToolUse,
    PostToolUse,
    Elicitation,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HookConfig {
    pub event: HookEvent,
    /// Tool name, a `prefix*` pattern, or `*`; unset matches every tool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matcher: Option<String>,
    /// PowerShell command on Windows (`sh -c` elsewhere).
    pub command: String,
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
}

fn default_timeout_ms() -> u64 {
    DEFAULT_TIMEOUT_MS
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HookDecisionKind {
    Allow,
    Ask,
    Deny,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct HookRun {
    pub hook: usize,
    pub decision: Option<HookDecisionKind>,
    pub reason: Option<String>,
    pub warning: Option<String>,
    pub elapsed_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct HookReport {
    /// Strongest deny/ask decision; an allow is recorded but has no effect.
    pub decision: Option<HookDecisionKind>,
    pub reason: Option<String>,
    /// Programmatic result a hook returned under `output` (or `elicitation`).
    /// Only servicing code that understands the event consumes it.
    pub output: Option<Value>,
    pub runs: Vec<HookRun>,
}

impl HookReport {
    #[must_use]
    pub fn is_deny(&self) -> bool {
        self.decision == Some(HookDecisionKind::Deny)
    }

    #[must_use]
    pub fn ask_reason(&self) -> Option<&str> {
        (self.decision == Some(HookDecisionKind::Ask))
            .then_some(self.reason.as_deref())
            .flatten()
    }
}

#[derive(Clone, Debug, Default)]
pub struct HookRegistry {
    hooks: Vec<HookConfig>,
}

impl HookRegistry {
    #[must_use]
    pub fn new(hooks: Vec<HookConfig>) -> Self {
        Self { hooks }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.hooks.is_empty()
    }

    #[must_use]
    pub fn run(&self, event: HookEvent, tool_name: Option<&str>, payload: &Value) -> HookReport {
        let mut report = HookReport::default();
        let mut deny_reason = None;
        let mut ask_reason = None;
        let mut output = None;
        for (index, hook) in self.hooks.iter().enumerate() {
            if hook.event != event || !matcher_matches(hook.matcher.as_deref(), tool_name) {
                continue;
            }
            let started = Instant::now();
            let outcome = execute(index, hook, event, payload);
            let elapsed_ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
            match outcome {
                Ok(result) => {
                    report.runs.push(HookRun {
                        hook: index,
                        decision: result.decision,
                        reason: result.reason.clone(),
                        warning: None,
                        elapsed_ms,
                    });
                    if result.output.is_some() {
                        output = result.output;
                    }
                    match result.decision {
                        Some(HookDecisionKind::Deny) => {
                            deny_reason = result.reason.or(deny_reason);
                        }
                        Some(HookDecisionKind::Ask) => {
                            ask_reason = result.reason.or(ask_reason);
                        }
                        Some(HookDecisionKind::Allow) | None => {}
                    }
                }
                Err(warning) => report.runs.push(HookRun {
                    hook: index,
                    decision: None,
                    reason: None,
                    warning: Some(warning),
                    elapsed_ms,
                }),
            }
        }
        if deny_reason.is_some()
            || report
                .runs
                .iter()
                .any(|run| run.decision == Some(HookDecisionKind::Deny))
        {
            report.decision = Some(HookDecisionKind::Deny);
            report.reason = deny_reason;
        } else if ask_reason.is_some()
            || report
                .runs
                .iter()
                .any(|run| run.decision == Some(HookDecisionKind::Ask))
        {
            report.decision = Some(HookDecisionKind::Ask);
            report.reason = ask_reason;
        }
        report.output = output;
        report
    }
}

struct HookOutcome {
    decision: Option<HookDecisionKind>,
    reason: Option<String>,
    output: Option<Value>,
}

fn matcher_matches(matcher: Option<&str>, tool_name: Option<&str>) -> bool {
    let Some(matcher) = matcher.map(str::trim).filter(|matcher| !matcher.is_empty()) else {
        return true;
    };
    if matcher == "*" {
        return true;
    }
    let Some(tool_name) = tool_name else {
        return false;
    };
    match matcher.strip_suffix('*') {
        Some(prefix) => tool_name.starts_with(prefix),
        None => matcher == tool_name,
    }
}

fn execute(
    index: usize,
    hook: &HookConfig,
    event: HookEvent,
    payload: &Value,
) -> Result<HookOutcome, String> {
    let timeout = Duration::from_millis(hook.timeout_ms.clamp(1, MAX_TIMEOUT_MS));
    let mut command = shell_command(&hook.command);
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| format!("hook {index} failed to start: {error}"))?;
    let mut stdin_payload = serde_json::to_vec(&serde_json::json!({
        "event": event,
        "hook": index,
        "payload": payload,
    }))
    .unwrap_or_default();
    stdin_payload.push(b'\n');
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(&stdin_payload);
    }
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        if let Some(reader) = stdout {
            let _ = reader.take(MAX_STDOUT_BYTES).read_to_end(&mut out);
        }
        let mut err = Vec::new();
        if let Some(reader) = stderr {
            let _ = reader.take(MAX_STDERR_BYTES).read_to_end(&mut err);
        }
        let _ = sender.send((out, err));
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("hook timed out after {} ms", hook.timeout_ms));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("hook wait failed: {error}"));
            }
        }
    };
    let (stdout, stderr) = receiver
        .recv_timeout(Duration::from_secs(2))
        .unwrap_or_default();
    let stdout = String::from_utf8_lossy(&stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&stderr).trim().to_string();
    if !stdout.is_empty() {
        if let Ok(value) = serde_json::from_str::<Value>(&stdout) {
            let decision = value
                .get("decision")
                .and_then(Value::as_str)
                .and_then(|decision| match decision {
                    "allow" => Some(HookDecisionKind::Allow),
                    "ask" => Some(HookDecisionKind::Ask),
                    "deny" => Some(HookDecisionKind::Deny),
                    _ => None,
                });
            let reason = value
                .get("reason")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let output = value
                .get("output")
                .or_else(|| value.get("elicitation"))
                .cloned();
            return Ok(HookOutcome {
                decision,
                reason,
                output,
            });
        }
    }
    if status.code() == Some(2) {
        return Ok(HookOutcome {
            decision: Some(HookDecisionKind::Deny),
            reason: (!stderr.is_empty()).then_some(stderr),
            output: None,
        });
    }
    if !status.success() {
        return Err(format!(
            "hook exited with {}: {}",
            status
                .code()
                .map_or_else(|| "signal".to_string(), |code| code.to_string()),
            if stderr.is_empty() {
                "no stderr"
            } else {
                &stderr
            }
        ));
    }
    Ok(HookOutcome {
        decision: None,
        reason: None,
        output: None,
    })
}

#[cfg(windows)]
fn shell_command(command: &str) -> Command {
    let mut shell = Command::new("powershell");
    shell.args(["-NoProfile", "-NonInteractive", "-Command", command]);
    shell
}

#[cfg(not(windows))]
fn shell_command(command: &str) -> Command {
    let mut shell = Command::new("sh");
    shell.args(["-c", command]);
    shell
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn json_command(json: &str) -> String {
        if cfg!(windows) {
            format!("Write-Output '{json}'")
        } else {
            format!("printf '%s\n' '{json}'")
        }
    }

    #[test]
    fn a_hook_output_resolves_an_elicitation() {
        let registry = HookRegistry::new(vec![HookConfig {
            event: HookEvent::Elicitation,
            matcher: Some("fixture".to_string()),
            command: json_command(
                r#"{"decision":"allow","output":{"action":"accept","content":{"answer":"yes"}}}"#,
            ),
            timeout_ms: 10_000,
        }]);
        let report = registry.run(
            HookEvent::Elicitation,
            Some("fixture"),
            &json!({"message": "need a value"}),
        );
        assert_eq!(report.runs[0].decision, Some(HookDecisionKind::Allow));
        assert_eq!(
            report.output,
            Some(json!({"action": "accept", "content": {"answer": "yes"}}))
        );
    }

    fn sleep_command() -> &'static str {
        if cfg!(windows) {
            "Start-Sleep -Seconds 5"
        } else {
            "sleep 5"
        }
    }

    fn hook(command: &str, matcher: Option<&str>, timeout_ms: u64) -> HookConfig {
        HookConfig {
            event: HookEvent::PreToolUse,
            matcher: matcher.map(ToOwned::to_owned),
            command: command.to_string(),
            timeout_ms,
        }
    }

    #[test]
    fn deny_and_ask_decisions_are_reported() {
        let deny = json_command(r#"{"decision":"deny","reason":"blocked"}"#);
        let ask = json_command(r#"{"decision":"ask","reason":"check"}"#);
        let registry = HookRegistry::new(vec![hook(&deny, None, 10_000), hook(&ask, None, 10_000)]);
        let report = registry.run(HookEvent::PreToolUse, Some("shell"), &json!({}));
        assert_eq!(report.decision, Some(HookDecisionKind::Deny));
        assert_eq!(report.reason.as_deref(), Some("blocked"));
    }

    #[test]
    fn matchers_limit_which_hooks_run() {
        let deny = json_command(r#"{"decision":"deny"}"#);
        let registry = HookRegistry::new(vec![hook(&deny, Some("mcp__*"), 10_000)]);
        let report = registry.run(HookEvent::PreToolUse, Some("shell"), &json!({}));
        assert!(report.runs.is_empty());
        let report = registry.run(
            HookEvent::PreToolUse,
            Some("mcp__github__issue"),
            &json!({}),
        );
        assert_eq!(report.decision, Some(HookDecisionKind::Deny));
    }

    #[test]
    fn a_timeout_is_an_advisory_warning() {
        let registry = HookRegistry::new(vec![hook(sleep_command(), None, 100)]);
        let report = registry.run(HookEvent::PreToolUse, Some("shell"), &json!({}));
        assert_eq!(report.decision, None);
        assert_eq!(report.runs.len(), 1);
        assert!(report.runs[0]
            .warning
            .as_deref()
            .unwrap()
            .contains("timed out"));
    }

    #[test]
    fn exit_two_denies_and_exit_one_is_advisory() {
        let deny = HookRegistry::new(vec![hook("exit 2", None, 10_000)]);
        assert!(deny
            .run(HookEvent::PreToolUse, Some("shell"), &json!({}))
            .is_deny());
        let advisory = HookRegistry::new(vec![hook("exit 1", None, 10_000)]);
        let report = advisory.run(HookEvent::PreToolUse, Some("shell"), &json!({}));
        assert_eq!(report.decision, None);
        assert!(report.runs[0].warning.is_some());
    }
}
