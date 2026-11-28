#![cfg(unix)]

use std::time::Duration;

use aox_mcp::{McpManager, ServerConfig};

/// Opt-in smoke against a real external MCP package. CI runs this on Linux;
/// it is ignored in the ordinary suite and never exposed to a workspace.
#[test]
#[ignore = "downloads and runs the external @modelcontextprotocol/server-filesystem"]
fn third_party_filesystem_server_lists_read_only_tools() {
    if std::env::var("AOX_THIRD_PARTY_MCP").ok().as_deref() != Some("1") {
        return;
    }
    let root = tempfile::TempDir::new().unwrap();
    std::fs::write(root.path().join("hello.txt"), "third-party MCP").unwrap();
    let root_arg = root.path().to_string_lossy().to_string();
    let config = ServerConfig::new("third-party", "npx")
        .with_args([
            "-y",
            "@modelcontextprotocol/server-filesystem",
            root_arg.as_str(),
        ])
        .with_startup_timeout(Duration::from_secs(120))
        .with_tool_timeout(Duration::from_secs(30));
    let manager = McpManager::start(&[config], root.path()).unwrap();
    let names = manager
        .tools()
        .iter()
        .map(|tool| tool.spec().schema.name.clone())
        .collect::<Vec<_>>();
    assert!(
        names
            .iter()
            .any(|name| name.contains("read") || name.contains("list")),
        "external server exposed no read/list tools: {names:?}"
    );
    manager.shutdown();
}
