#![cfg_attr(not(windows), allow(unused_imports, dead_code))]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use aox_mcp::{McpManager, ServerConfig};
#[cfg(windows)]
use aox_sandbox::{discover_helper, WindowsSandbox};
use aox_sandbox::{SandboxMode, UnavailableSandbox};
use aox_tools::{Tool, ToolContext};
use aox_types::ToolCallId;
use serde_json::{json, Value};
use tempfile::TempDir;

fn fixture() -> ServerConfig {
    ServerConfig::new("fixture", env!("CARGO_BIN_EXE_aox-mcp-fixture"))
        .with_tool_timeout(Duration::from_secs(10))
        .with_startup_timeout(Duration::from_secs(10))
        .with_fail_on_startup(false)
}

fn tool(manager: &McpManager, name: &str) -> Arc<dyn Tool> {
    manager
        .tools()
        .into_iter()
        .find(|tool| tool.spec().schema.name == name)
        .unwrap_or_else(|| panic!("tool {name} not found"))
}

async fn run(
    manager: &McpManager,
    workspace: &Path,
    name: &str,
    input: Value,
) -> Result<aox_types::ToolResult, aox_tools::ToolError> {
    tool(manager, name)
        .execute(
            input,
            ToolContext::new(ToolCallId::new("call-1").unwrap(), workspace.to_path_buf()),
        )
        .await
}

#[cfg(windows)]
fn require_helper() -> std::path::PathBuf {
    if let Some(path) = discover_helper().filter(|path| path.is_file()) {
        return path;
    }
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1).take(3) {
            let candidate = ancestor.join("aox-sandbox-win.exe");
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    panic!("aox-sandbox-win.exe not found; run cargo build -p aox-sandbox-win first");
}

#[cfg(windows)]
#[tokio::test]
async fn sandboxed_manager_roundtrip_and_workspace_write() {
    let helper = require_helper();
    let workspace = TempDir::new().unwrap();
    let config = fixture().with_sandbox(SandboxMode::WorkspaceWrite);
    let manager = McpManager::start_with_sandbox(
        &[config],
        workspace.path(),
        Arc::new(WindowsSandbox::new(helper)),
    )
    .unwrap();
    assert_eq!(
        manager.statuses()[0].sandbox,
        Some(SandboxMode::WorkspaceWrite)
    );
    assert!(manager.statuses()[0].connected, "{:?}", manager.errors());
    let echoed = run(
        &manager,
        workspace.path(),
        "mcp__fixture__echo",
        json!({"text": "sandbox"}),
    )
    .await
    .unwrap();
    assert_eq!(echoed.text_content(), "echo: sandbox");
    let cwd = run(&manager, workspace.path(), "mcp__fixture__cwd", json!({}))
        .await
        .unwrap();
    assert_eq!(
        std::path::PathBuf::from(cwd.text_content())
            .canonicalize()
            .unwrap(),
        workspace.path().canonicalize().unwrap()
    );
    let inside = workspace.path().join("inside.txt");
    let wrote = run(
        &manager,
        workspace.path(),
        "mcp__fixture__write_file",
        json!({"path": inside, "text": "ok"}),
    )
    .await
    .unwrap();
    assert!(!wrote.is_error, "{}", wrote.text_content());
    assert_eq!(std::fs::read_to_string(inside).unwrap(), "ok");
    manager.shutdown();
}

#[cfg(windows)]
#[tokio::test]
async fn sandboxed_read_only_denies_workspace_writes_but_allows_temp() {
    let helper = require_helper();
    let workspace = TempDir::new().unwrap();
    let config = fixture().with_sandbox(SandboxMode::ReadOnly);
    let manager = McpManager::start_with_sandbox(
        &[config],
        workspace.path(),
        Arc::new(WindowsSandbox::new(helper)),
    )
    .unwrap();
    let inside = workspace.path().join("denied.txt");
    let denied = run(
        &manager,
        workspace.path(),
        "mcp__fixture__write_file",
        json!({"path": inside, "text": "no"}),
    )
    .await
    .unwrap();
    assert!(denied.is_error, "{}", denied.text_content());
    assert!(!inside.exists());
    let temp = run(&manager, workspace.path(), "mcp__fixture__temp", json!({}))
        .await
        .unwrap()
        .text_content();
    let temp_file = Path::new(&temp).join("allowed.txt");
    let allowed = run(
        &manager,
        workspace.path(),
        "mcp__fixture__write_file",
        json!({"path": temp_file, "text": "yes"}),
    )
    .await
    .unwrap();
    assert!(!allowed.is_error, "{}", allowed.text_content());
    assert_eq!(std::fs::read_to_string(temp_file).unwrap(), "yes");
    manager.shutdown();
}

#[tokio::test]
async fn unavailable_sandbox_never_falls_back() {
    let workspace = TempDir::new().unwrap();
    let config = fixture()
        .with_sandbox(SandboxMode::WorkspaceWrite)
        .with_args(["--never-run"]);
    let manager =
        McpManager::start_with_sandbox(&[config], workspace.path(), Arc::new(UnavailableSandbox))
            .unwrap();
    assert!(manager.tools().is_empty());
    let status = &manager.statuses()[0];
    assert!(!status.connected);
    assert_eq!(
        status.error_code.as_deref(),
        Some("MCP_SANDBOX_UNAVAILABLE")
    );
    assert!(status
        .error
        .as_deref()
        .unwrap_or("")
        .contains("unavailable"));
    manager.shutdown();
}

#[cfg(windows)]
#[tokio::test]
async fn batch_launchers_cannot_be_sandboxed() {
    let helper = require_helper();
    let workspace = TempDir::new().unwrap();
    let launcher = workspace.path().join("launch.cmd");
    std::fs::write(&launcher, "@echo off\r\n").unwrap();
    let config = ServerConfig::new("batch", launcher.to_string_lossy())
        .with_sandbox(SandboxMode::WorkspaceWrite);
    let manager = McpManager::start_with_sandbox(
        &[config],
        workspace.path(),
        Arc::new(WindowsSandbox::new(helper)),
    )
    .unwrap();
    assert!(manager.tools().is_empty());
    assert_eq!(
        manager.statuses()[0].error_code.as_deref(),
        Some("MCP_SANDBOX_UNAVAILABLE")
    );
    manager.shutdown();
}
