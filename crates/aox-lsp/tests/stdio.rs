use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use aox_lsp::{LspManager, LspOperation, LspProvider, LspQuery, LspServerConfig, LspTool};
use aox_tools::{Tool, ToolContext};
use aox_types::{ErrorCode, ToolCallId};
use serde_json::json;
use tempfile::TempDir;

fn workspace() -> (TempDir, PathBuf) {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(workspace.join("src")).unwrap();
    std::fs::write(
        workspace.join("src/main.rs"),
        "fn main() {\n    answer();\n}\n",
    )
    .unwrap();
    (temp, workspace)
}

fn config(workspace: &std::path::Path) -> LspServerConfig {
    let mut config = LspServerConfig::new("fixture", env!("CARGO_BIN_EXE_aox-lsp-fixture"))
        .with_extension(".rs", "rust");
    config.root = Some(workspace.to_path_buf());
    config.request_timeout_ms = 5_000;
    config
}

#[test]
fn stdio_provider_answers_navigation_queries_read_only() {
    let (_temp, workspace) = workspace();
    let manager = LspManager::new(vec![config(&workspace)], workspace.clone()).unwrap();
    let answer = manager
        .query(LspQuery {
            operation: LspOperation::GoToDefinition,
            file: workspace.join("src/main.rs"),
            line: 2,
            character: 5,
        })
        .unwrap();
    assert_eq!(answer.result_count, 1);
    assert_eq!(answer.file_count, 1);
    assert_eq!(answer.text, "src/main.rs:4:3");

    let references = manager
        .query(LspQuery {
            operation: LspOperation::FindReferences,
            file: workspace.join("src/main.rs"),
            line: 2,
            character: 5,
        })
        .unwrap();
    assert_eq!(references.result_count, 2);
    assert_eq!(references.file_count, 1);
    assert!(references.text.contains("src/main.rs:2:2"));
    assert!(references.text.contains("src/main.rs:4:3"));

    let implementation = manager
        .query(LspQuery {
            operation: LspOperation::GoToImplementation,
            file: workspace.join("src/main.rs"),
            line: 2,
            character: 5,
        })
        .unwrap();
    assert_eq!(implementation.result_count, 1);
    assert!(implementation.text.contains("src/main.rs:6:1"));

    let hover = manager
        .query(LspQuery {
            operation: LspOperation::Hover,
            file: workspace.join("src/main.rs"),
            line: 2,
            character: 5,
        })
        .unwrap();
    assert_eq!(hover.text, "Fixture hover.");
    assert_eq!(hover.result_count, 1);
    assert_eq!(
        std::fs::read_to_string(workspace.join("src/main.rs")).unwrap(),
        "fn main() {\n    answer();\n}\n"
    );
}

#[tokio::test]
async fn tool_returns_metadata_and_reports_unavailable_servers() {
    let (_temp, workspace) = workspace();
    let manager = Arc::new(LspManager::new(vec![config(&workspace)], workspace.clone()).unwrap());
    let tool = LspTool::new(manager);
    let context = ToolContext::new(ToolCallId::new("call-1").unwrap(), workspace.clone());
    let result = tool
        .execute(
            json!({
                "operation": "goToDefinition",
                "file_path": "src/main.rs",
                "line": 2,
                "character": 5
            }),
            context,
        )
        .await
        .unwrap();
    assert!(!result.is_error);
    assert!(result
        .content
        .iter()
        .filter_map(aox_types::ContentBlock::as_text)
        .any(|text| text == "src/main.rs:4:3"));
    assert_eq!(result.meta.as_ref().unwrap()["lsp"]["result_count"], 1);

    let context = ToolContext::new(ToolCallId::new("call-2").unwrap(), workspace.clone());
    let result = tool
        .execute(
            json!({
                "operation": "hover",
                "file_path": "notes.txt",
                "line": 1,
                "character": 1
            }),
            context,
        )
        .await
        .unwrap();
    assert!(result.is_error);
    assert!(result
        .content
        .iter()
        .filter_map(aox_types::ContentBlock::as_text)
        .any(|text| text.contains("no LSP server is configured")));
}

#[test]
fn invalid_positions_and_missing_files_are_errors() {
    let (_temp, workspace) = workspace();
    let manager = LspManager::new(vec![config(&workspace)], workspace.clone()).unwrap();
    let error = manager
        .query(LspQuery {
            operation: LspOperation::Hover,
            file: workspace.join("src/main.rs"),
            line: 99,
            character: 1,
        })
        .unwrap_err();
    assert_eq!(error.error_code(), ErrorCode::InvalidArguments);
    let error = manager
        .query(LspQuery {
            operation: LspOperation::Hover,
            file: workspace.join("src/missing.rs"),
            line: 1,
            character: 1,
        })
        .unwrap_err();
    assert!(error.to_string().contains("does not exist"));
    let _ = Duration::from_secs(1);
}
