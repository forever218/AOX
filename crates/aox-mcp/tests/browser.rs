use std::time::Duration;

use aox_mcp::{browser_server, McpManager, BROWSER_SERVER_NAME};
use aox_types::BrowserPreset;
use tempfile::TempDir;

#[test]
fn a_browser_preset_runs_one_namespaced_client_per_session() {
    let workspace = TempDir::new().unwrap();
    let mut config = browser_server(BrowserPreset::Playwright);
    config.command = env!("CARGO_BIN_EXE_aox-mcp-fixture").to_string();
    config.args.clear();
    config.requires_approval = false;
    config.fail_on_startup = true;
    config.startup_timeout = Duration::from_secs(10);

    let first = McpManager::start(&[config.clone()], workspace.path()).unwrap();
    let second = McpManager::start(&[config], workspace.path()).unwrap();
    for manager in [&first, &second] {
        let names = manager
            .tools()
            .iter()
            .map(|tool| tool.spec().schema.name)
            .collect::<Vec<_>>();
        assert!(!names.is_empty());
        assert!(names
            .iter()
            .all(|name| name.starts_with(&format!("mcp__{BROWSER_SERVER_NAME}__"))));
        assert!(manager
            .tools()
            .iter()
            .all(|tool| tool.spec().capabilities.open_world));
    }
    first.shutdown();
    second.shutdown();
}
