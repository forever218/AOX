use std::sync::Arc;

use aox_sandbox::{SandboxMode, WindowsSandbox};
use aox_tools::{Tool, ToolContext};
use aox_tools_builtin::ShellTool;
use aox_types::ToolCallId;

#[cfg(windows)]
#[test]
fn shell_tool_uses_the_windows_restricted_token() {
    let temp = tempfile::tempdir().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let sandbox = WindowsSandbox::discover();
    let tool = ShellTool::new(Arc::new(sandbox));
    let context = ToolContext::new(ToolCallId::new("call-1").unwrap(), workspace.clone())
        .with_workspace(workspace.clone())
        .with_sandbox_mode(SandboxMode::WorkspaceWrite);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let result = runtime
        .block_on(tool.execute(
            serde_json::json!({"command": "Set-Content inside.txt ok; Get-Content inside.txt"}),
            context,
        ))
        .unwrap();
    assert!(!result.is_error, "{}", result.text_content());
    assert!(result.text_content().contains("ok"));
    assert!(workspace.join("inside.txt").is_file());
    let meta = result.meta.unwrap();
    assert_eq!(meta["sandbox"], "windows-restricted-token");
    assert_eq!(meta["enforcement"], "Partial");
}
