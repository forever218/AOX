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

#[test]
fn lsp_supports_all_nine_operations_and_recovers_after_timeout_or_crash() {
    let (_temp, workspace) = workspace();
    let mut many_lines = String::from("fn main() {\n    answer();\n}\n");
    for index in 4..=105 {
        many_lines.push_str(&format!("// line {index}\n"));
    }
    std::fs::write(workspace.join("src/main.rs"), many_lines).unwrap();

    let mut cfg = config(&workspace);
    cfg.request_timeout_ms = 1_000;
    let manager = Arc::new(
        LspManager::new(vec![cfg], workspace.clone())
            .unwrap()
            .with_cooldown(Duration::from_millis(50)),
    );

    let doc_sym = manager
        .query(LspQuery {
            operation: LspOperation::DocumentSymbol,
            file: workspace.join("src/main.rs"),
            line: 1,
            character: 1,
        })
        .unwrap();
    assert!(doc_sym.text.contains("main (Function)"));

    let ws_sym = manager
        .query(LspQuery {
            operation: LspOperation::WorkspaceSymbol,
            file: workspace.join("src/main.rs"),
            line: 1,
            character: 1,
        })
        .unwrap();
    assert!(ws_sym.text.contains("answer (Function)"));

    let prep = manager
        .query(LspQuery {
            operation: LspOperation::PrepareCallHierarchy,
            file: workspace.join("src/main.rs"),
            line: 2,
            character: 5,
        })
        .unwrap();
    assert!(prep.text.contains("answer (Function)"));

    let incoming = manager
        .query(LspQuery {
            operation: LspOperation::IncomingCalls,
            file: workspace.join("src/main.rs"),
            line: 2,
            character: 5,
        })
        .unwrap();
    assert!(incoming.text.contains("main (Function)"));

    let outgoing = manager
        .query(LspQuery {
            operation: LspOperation::OutgoingCalls,
            file: workspace.join("src/main.rs"),
            line: 2,
            character: 5,
        })
        .unwrap();
    assert!(outgoing.text.contains("compute (Function)"));

    // Trigger a 2s slow response on line 100 (0-based 99) -> times out at 1000ms.
    let timeout_err = manager
        .query(LspQuery {
            operation: LspOperation::Hover,
            file: workspace.join("src/main.rs"),
            line: 100,
            character: 1,
        })
        .unwrap_err();
    assert!(matches!(timeout_err, aox_lsp::LspError::Timeout(_)));

    // Slot must NOT be permanently bricked after timeout.
    let recovered = manager
        .query(LspQuery {
            operation: LspOperation::Hover,
            file: workspace.join("src/main.rs"),
            line: 2,
            character: 5,
        })
        .unwrap();
    assert_eq!(recovered.text, "Fixture hover.");

    // Trigger a crash on line 99 (0-based 98) with stderr output, then recover after cooldown.
    let crash_err = manager
        .query(LspQuery {
            operation: LspOperation::Hover,
            file: workspace.join("src/main.rs"),
            line: 99,
            character: 1,
        })
        .unwrap_err();
    assert!(matches!(crash_err, aox_lsp::LspError::Server(_)));
    std::thread::sleep(Duration::from_millis(80));
    let restarted = manager
        .query(LspQuery {
            operation: LspOperation::Hover,
            file: workspace.join("src/main.rs"),
            line: 2,
            character: 5,
        })
        .unwrap();
    assert_eq!(restarted.text, "Fixture hover.");

    let deferred_tool = LspTool::new(manager).deferred();
    assert!(deferred_tool.spec().deferred);
}

#[test]
fn lsp_manager_allows_concurrent_queries_without_serializing_on_slot_mutex() {
    let (_temp, workspace) = workspace();
    let mut many_lines = String::from("fn main() {\n    answer();\n}\n");
    for index in 4..=105 {
        many_lines.push_str(&format!("// line {index}\n"));
    }
    std::fs::write(workspace.join("src/main.rs"), many_lines).unwrap();
    let mut cfg = config(&workspace);
    cfg.request_timeout_ms = 5_000;
    let manager = Arc::new(LspManager::new(vec![cfg], workspace.clone()).unwrap());
    // Warm up server before starting the slow request.
    assert!(manager
        .query(LspQuery {
            operation: LspOperation::Hover,
            file: workspace.join("src/main.rs"),
            line: 2,
            character: 5,
        })
        .is_ok());

    let slow_manager = manager.clone();
    let slow_file = workspace.join("src/main.rs");
    let slow = std::thread::spawn(move || {
        slow_manager.query(LspQuery {
            operation: LspOperation::Hover,
            file: slow_file,
            line: 100,
            character: 1,
        })
    });

    std::thread::sleep(Duration::from_millis(100));
    let started = std::time::Instant::now();
    let fast = manager
        .query(LspQuery {
            operation: LspOperation::GoToDefinition,
            file: workspace.join("src/main.rs"),
            line: 2,
            character: 5,
        })
        .unwrap();
    assert_eq!(fast.text, "src/main.rs:4:3");
    assert!(
        started.elapsed() < Duration::from_millis(1_000),
        "fast query waited behind slow query: {:?}",
        started.elapsed()
    );
    assert!(slow.join().unwrap().is_ok());
}
