use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use aox_mcp::{McpManager, ServerConfig};
use aox_tools::{Tool, ToolContext};
use aox_types::{ErrorCode, ToolCallId};
use serde::Deserialize;
use serde_json::{json, Value};
use tempfile::TempDir;

#[derive(Debug, Deserialize)]
struct Corpus {
    version: u32,
    cases: Vec<Case>,
}

#[derive(Debug, Deserialize)]
struct Case {
    id: String,
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    expect_error: String,
}

fn adversary() -> &'static str {
    env!("CARGO_BIN_EXE_aox-mcp-adversary")
}

fn fixture() -> &'static str {
    env!("CARGO_BIN_EXE_aox-mcp-fixture")
}

fn adversary_config(case: &Case) -> ServerConfig {
    ServerConfig::new("adversary", adversary())
        .with_args(case.args.clone())
        .with_env(case.env.clone())
        .with_tool_timeout(Duration::from_secs(10))
        .with_startup_timeout(Duration::from_secs(10))
}

fn fixture_config() -> ServerConfig {
    ServerConfig::new("fixture", fixture())
        .with_tool_timeout(Duration::from_secs(10))
        .with_startup_timeout(Duration::from_secs(10))
        .with_fail_on_startup(true)
}

fn tool(manager: &McpManager, name: &str) -> Arc<dyn Tool> {
    manager
        .tools()
        .into_iter()
        .find(|tool| tool.spec().schema.name == name)
        .unwrap_or_else(|| panic!("tool {name} not found"))
}

async fn call(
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

fn corpus() -> Corpus {
    let text = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/p8-05-v1.json"),
    )
    .unwrap();
    serde_json::from_str(&text).unwrap()
}

#[test]
fn corpus_is_versioned_offline_and_has_unique_ids() {
    let text = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/p8-05-v1.json"),
    )
    .unwrap();
    assert!(!text.contains("http://"));
    assert!(!text.contains("https://"));
    let corpus: Corpus = serde_json::from_str(&text).unwrap();
    assert_eq!(corpus.version, 1);
    let mut ids = BTreeSet::new();
    for case in &corpus.cases {
        assert!(ids.insert(&case.id), "duplicate corpus id {}", case.id);
        assert!(matches!(
            case.expect_error.as_str(),
            "MCP_PROTOCOL" | "MCP_CLOSED" | "MCP_TIMEOUT" | "MCP_SANDBOX_UNAVAILABLE"
        ));
    }
}

#[test]
fn corpus_startup_failures_have_exact_error_codes() {
    for case in corpus().cases {
        let workspace = TempDir::new().unwrap();
        let manager = McpManager::start(&[adversary_config(&case)], workspace.path()).unwrap();
        let status = &manager.statuses()[0];
        assert_eq!(
            status.error_code.as_deref(),
            Some(case.expect_error.as_str()),
            "case {}: {:?}",
            case.id,
            status.error
        );
        if matches!(case.id.as_str(), "stderr-secret" | "stderr-flood") {
            let error = status.error.as_deref().unwrap_or_default();
            assert!(error.contains("[redacted]"), "{error}");
            assert!(!error.contains("abcdefgh"), "{error}");
            if case.id == "stderr-flood" {
                assert!(error.len() < 70_000, "stderr tail was not bounded");
                assert!(
                    error.lines().count() <= 202,
                    "stderr lines were not bounded"
                );
            }
        }
        manager.shutdown();
    }
}

#[test]
fn server_names_cannot_cross_policy_scopes() {
    for name in ["a__b", "_a", "a_"] {
        let config = ServerConfig::new(name, "aox-mcp-fixture.exe");
        assert!(config.validate().is_err(), "{name}");
    }
    assert!(ServerConfig::new("a-b_c", "aox-mcp-fixture.exe")
        .validate()
        .is_ok());
}

#[test]
fn annotated_tools_map_only_safe_capability_widening() {
    let workspace = TempDir::new().unwrap();
    let manager = McpManager::start(&[fixture_config()], workspace.path()).unwrap();
    let tool = tool(&manager, "mcp__fixture__annotated");
    let capabilities = tool.spec().capabilities;
    // readOnlyHint may widen a tool to read-only; destructive/openWorld hints
    // never lower the conservative defaults, and idempotence is absent.
    assert!(capabilities.read_only);
    assert!(!capabilities.concurrency_safe);
    assert!(!capabilities.destructive);
    assert!(capabilities.open_world);
    assert!(tool.spec().schema.description.contains("[unsandboxed]"));
    manager.shutdown();
}

#[test]
fn duplicate_tools_and_oversized_schemas_are_rejected_per_server() {
    let workspace = TempDir::new().unwrap();
    let duplicate = Case {
        id: "duplicate-tools".to_string(),
        args: vec!["--case".to_string(), "duplicate-tools".to_string()],
        env: BTreeMap::new(),
        expect_error: "MCP_PROTOCOL".to_string(),
    };
    let manager = McpManager::start(&[adversary_config(&duplicate)], workspace.path()).unwrap();
    assert_eq!(manager.statuses()[0].tools, 1);
    assert!(manager
        .errors()
        .iter()
        .any(|error| error.contains("duplicate raw tool name")));
    manager.shutdown();

    let workspace = TempDir::new().unwrap();
    let huge = Case {
        id: "huge-schema".to_string(),
        args: vec!["--case".to_string(), "huge-schema".to_string()],
        env: BTreeMap::new(),
        expect_error: "MCP_PROTOCOL".to_string(),
    };
    let manager = McpManager::start(&[adversary_config(&huge)], workspace.path()).unwrap();
    assert_eq!(manager.statuses()[0].tools, 1);
    assert!(manager
        .errors()
        .iter()
        .any(|error| error.contains("input schema exceeds")));
    manager.shutdown();
}

#[test]
fn null_resources_register_no_resource_tools() {
    let workspace = TempDir::new().unwrap();
    let case = Case {
        id: "null-resources".to_string(),
        args: vec!["--case".to_string(), "null-resources".to_string()],
        env: BTreeMap::new(),
        expect_error: "MCP_PROTOCOL".to_string(),
    };
    let manager = McpManager::start(&[adversary_config(&case)], workspace.path()).unwrap();
    let names = manager
        .tools()
        .iter()
        .map(|tool| tool.spec().schema.name)
        .collect::<Vec<_>>();
    assert!(!names.iter().any(|name| name.contains("list_resources")));
    manager.shutdown();
}

#[tokio::test]
async fn server_requests_get_32601_without_breaking_the_call() {
    let workspace = TempDir::new().unwrap();
    let case = Case {
        id: "server-request".to_string(),
        args: vec!["--case".to_string(), "server-request".to_string()],
        env: BTreeMap::new(),
        expect_error: "MCP_PROTOCOL".to_string(),
    };
    let manager = McpManager::start(&[adversary_config(&case)], workspace.path()).unwrap();
    let result = call(
        &manager,
        workspace.path(),
        "mcp__adversary__echo",
        json!({"text": "hello"}),
    )
    .await
    .unwrap();
    assert_eq!(result.text_content(), "adversary ok");
    manager.shutdown();
}

#[tokio::test]
async fn crash_mid_call_is_a_closed_connection() {
    let workspace = TempDir::new().unwrap();
    let case = Case {
        id: "crash-mid-call".to_string(),
        args: vec!["--case".to_string(), "crash-mid-call".to_string()],
        env: BTreeMap::new(),
        expect_error: "MCP_CLOSED".to_string(),
    };
    let manager = McpManager::start(&[adversary_config(&case)], workspace.path()).unwrap();
    let error = call(
        &manager,
        workspace.path(),
        "mcp__adversary__echo",
        json!({"text": "hello"}),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::McpClosed);
    manager.shutdown();
}
