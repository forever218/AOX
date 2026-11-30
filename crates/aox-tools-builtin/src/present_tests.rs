use std::fs;

use aox_tools::{Tool, ToolContext};
use aox_types::{display_path, ErrorCode, PresentedFile, ToolCallId, ToolResult, TurnId};
use serde_json::json;

use super::PresentTool;

fn context(cwd: &std::path::Path, turn: Option<TurnId>) -> ToolContext {
    let context = ToolContext::new(ToolCallId::new("call-present").unwrap(), cwd);
    match turn {
        Some(turn) => context.with_turn(turn),
        None => context,
    }
}

fn error_code(result: &ToolResult) -> Option<ErrorCode> {
    result.error.as_ref().and_then(|error| error.error_code())
}

#[tokio::test]
async fn present_returns_durable_file_references() {
    assert!(!PresentTool.is_concurrency_safe(&json!({})));
    let temp = tempfile::TempDir::new().unwrap();
    let file = temp.path().join("report.md");
    fs::write(&file, "result").unwrap();
    let result = PresentTool
        .execute(
            json!({"files": [{"path": "report.md", "description": "  final report  "}]}),
            context(temp.path(), Some(TurnId::new(1))),
        )
        .await
        .unwrap();
    assert!(!result.is_error);
    let expected = display_path(&file.canonicalize().unwrap());
    assert_eq!(
        result.text_content().trim(),
        format!("Presented {expected}")
    );
    let files: Vec<PresentedFile> =
        serde_json::from_value(result.meta.unwrap()["presented_files"].clone()).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, expected);
    assert_eq!(files[0].description.as_deref(), Some("final report"));
}

#[tokio::test]
async fn present_requires_an_open_turn() {
    let temp = tempfile::TempDir::new().unwrap();
    fs::write(temp.path().join("report.md"), "result").unwrap();
    let result = PresentTool
        .execute(
            json!({"files": [{"path": "report.md"}]}),
            context(temp.path(), None),
        )
        .await
        .unwrap();
    assert!(result.is_error);
    assert_eq!(error_code(&result), Some(ErrorCode::InvalidInput));
}

#[tokio::test]
async fn present_rejects_missing_non_file_and_out_of_range_inputs() {
    let temp = tempfile::TempDir::new().unwrap();
    let directory = temp.path().join("dir");
    fs::create_dir(&directory).unwrap();
    let turn = Some(TurnId::new(1));

    let missing = PresentTool
        .execute(
            json!({"files": [{"path": "missing.txt"}]}),
            context(temp.path(), turn),
        )
        .await
        .unwrap();
    assert!(missing.is_error);
    assert_eq!(error_code(&missing), Some(ErrorCode::ToolError));

    let not_file = PresentTool
        .execute(
            json!({"files": [{"path": "dir"}]}),
            context(temp.path(), turn),
        )
        .await
        .unwrap();
    assert!(not_file.is_error);
    assert_eq!(error_code(&not_file), Some(ErrorCode::ToolError));

    let empty = PresentTool
        .execute(json!({"files": []}), context(temp.path(), turn))
        .await
        .unwrap();
    assert!(empty.is_error);
    assert_eq!(error_code(&empty), Some(ErrorCode::InvalidArguments));

    let mut too_many = Vec::new();
    for index in 0..=aox_types::MAX_PRESENTED_FILES {
        too_many.push(json!({"path": format!("file-{index}.txt")}));
    }
    let overflow = PresentTool
        .execute(json!({"files": too_many}), context(temp.path(), turn))
        .await
        .unwrap();
    assert!(overflow.is_error);
    assert_eq!(error_code(&overflow), Some(ErrorCode::InvalidArguments));
}
