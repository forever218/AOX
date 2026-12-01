//! Shared fuzz entry points for libFuzzer targets and the stable runner.
#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use aox_policy::{PathPolicy, Policy, PolicyEngine, PolicyRequest, RuleSet, ShellPolicy};
use aox_types::PermissionMode;

// These parsers are crate-private in their owning crates. Compiling the exact
// source files here keeps the targets on production parsing without widening
// those crates' public APIs; `fuzz/README.md` records the coupling.
#[allow(dead_code)]
#[path = "../../crates/aox-lsp/src/protocol.rs"]
mod lsp_protocol;
#[allow(dead_code)]
#[path = "../../crates/aox-mcp/src/protocol.rs"]
mod mcp_protocol;
#[allow(dead_code)]
#[path = "../../crates/aox-session-jsonl/src/recovery.rs"]
mod session_recovery;

pub fn parse_event(data: &[u8]) {
    let _ = serde_json::from_slice::<aox_session::SessionEvent>(data);
}

pub fn parse_rule(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    let _ = aox_policy::PermissionRule::parse(
        aox_policy::PermissionRuleSource::User,
        aox_policy::PermissionBehavior::Allow,
        &text,
    );
}

pub fn evaluate_policy(data: &[u8]) {
    let input = serde_json::from_slice::<serde_json::Value>(data)
        .unwrap_or_else(|_| serde_json::Value::String(String::from_utf8_lossy(data).into_owned()));
    let engine = PolicyEngine::new(PermissionMode::Auto, RuleSet::default(), ".");
    for tool in [
        "shell",
        "write_file",
        "edit_file",
        "read_file",
        "mcp__example",
    ] {
        let request = PolicyRequest::new(tool, input.clone(), ".");
        let _ = engine.decision_with_audit(&request);
    }
}

pub fn recover_session(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    let events = text
        .lines()
        .filter_map(|line| serde_json::from_str::<aox_session::SessionEvent>(line).ok())
        .collect::<Vec<_>>();
    let _ = session_recovery::recovery_events(&events);
    let _ = session_recovery::fork_closers(&events);
}

pub fn parse_plugin_manifest(data: &[u8]) {
    if let Ok(manifest) = serde_json::from_slice::<aox_plugin::PluginManifest>(data) {
        let _ = serde_json::to_vec(&manifest);
    }
}

pub fn parse_mcp_message(data: &[u8]) {
    let _ = mcp_protocol::parse_incoming_bytes(data);
}

pub fn parse_lsp_frame(data: &[u8]) {
    let mut reader = std::io::Cursor::new(data);
    let _ = lsp_protocol::read_message(&mut reader);
}

pub fn check_shell_policy(data: &[u8]) {
    let command = String::from_utf8_lossy(data);
    let workspace = shared_workspace();
    let _ = ShellPolicy.check(&command, workspace.as_path(), workspace.as_path());
}

pub fn check_cwd_path(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    let workspace = shared_workspace();
    let policy = PathPolicy::new(workspace.clone()).with_roots(vec![workspace.join("extra")]);
    let path = Path::new(&*text);
    let _ = policy.check_read(path, workspace.as_path());
    let _ = policy.check_write(path, workspace.as_path());
}

pub fn render_markdown(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    let _ = aox_tui::markdown::lines(&text, Default::default());
}

fn shared_workspace() -> &'static PathBuf {
    static WORKSPACE: OnceLock<PathBuf> = OnceLock::new();
    WORKSPACE.get_or_init(std::env::temp_dir)
}
