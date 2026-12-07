use std::collections::BTreeMap;
use std::sync::Arc;

use aox_agent::Inbox;
use aox_api::AcpSubagentProvider;
use aox_config::{AcpPermission, AcpSettings};
use aox_session::SessionHeader;
use aox_subagent::{
    AgentCatalog, Delivery, SubagentContinueRequest, SubagentProvider, SubagentProviderRegistry,
    SubagentStartRequest, SubagentStopReason, TaskTool,
};
use aox_tools::{Tool, ToolContext};
use aox_types::ToolCallId;
use serde_json::json;
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

fn settings(permission: AcpPermission) -> AcpSettings {
    AcpSettings {
        command: env!("CARGO_BIN_EXE_aox-acp-fixture").to_string(),
        args: Vec::new(),
        env: BTreeMap::new(),
        permission,
    }
}

fn provider(permission: AcpPermission, cwd: &TempDir) -> Arc<AcpSubagentProvider> {
    Arc::new(AcpSubagentProvider::new(
        settings(permission),
        SessionHeader::new(cwd.path().to_string_lossy()),
        Arc::new(std::sync::Mutex::new(Inbox::new())),
    ))
}

async fn start(
    provider: &dyn SubagentProvider,
    prompt: &str,
    cwd: Option<std::path::PathBuf>,
) -> SubagentRunResult {
    let run = provider
        .start(SubagentStartRequest {
            prompt: prompt.to_string(),
            name: None,
            preset: None,
            delivery: Delivery::Caller,
            cancel: CancellationToken::new(),
            cwd,
            model: None,
            isolation: None,
            output_schema: None,
            max_depth: None,
        })
        .await
        .expect("start");
    let result = run.result.await.expect("result");
    SubagentRunResult {
        child_id: run.child_id,
        name: run.name,
        result,
    }
}

struct SubagentRunResult {
    child_id: aox_types::SessionId,
    name: String,
    result: aox_subagent::SubagentResult,
}

#[tokio::test]
async fn acp_children_run_in_their_cwd_and_resume() {
    let temp = TempDir::new().unwrap();
    let provider = provider(AcpPermission::Reject, &temp);
    let first = start(provider.as_ref(), "hello", None).await;
    assert_eq!(first.result.stop_reason, SubagentStopReason::Completed);
    assert!(first.name.starts_with("acp-"));
    assert!(
        first.result.output.contains("child answer: hello"),
        "{}",
        first.result.output
    );
    assert!(
        first
            .result
            .output
            .contains(temp.path().file_name().unwrap().to_string_lossy().as_ref()),
        "{}",
        first.result.output
    );

    let resumed = provider
        .continue_session(SubagentContinueRequest {
            child_id: first.child_id,
            prompt: "second".to_string(),
            fork: false,
            delivery: Delivery::Caller,
            cancel: CancellationToken::new(),
        })
        .await
        .expect("continue");
    let result = resumed.result.await.expect("resumed result");
    assert_eq!(result.child_id, first.child_id);
    assert_eq!(result.stop_reason, SubagentStopReason::Completed);
    assert!(
        result.output.contains("resumed child answer: second"),
        "{}",
        result.output
    );
}

#[tokio::test]
async fn acp_permission_prompts_follow_the_configured_policy() {
    let temp = TempDir::new().unwrap();
    let rejecting = provider(AcpPermission::Reject, &temp);
    let denied = start(rejecting.as_ref(), "permission check", None).await;
    assert_eq!(
        denied.result.output.trim(),
        "permission denied",
        "{}",
        denied.result.output
    );

    let allowing = provider(AcpPermission::Allow, &temp);
    let allowed = start(allowing.as_ref(), "permission check", None).await;
    assert_eq!(
        allowed.result.output.trim(),
        "permission allowed",
        "{}",
        allowed.result.output
    );
}

#[tokio::test]
async fn acp_provider_capabilities_reject_unsupported_options() {
    let temp = TempDir::new().unwrap();
    let provider = provider(AcpPermission::Reject, &temp);
    let error = match provider
        .start(SubagentStartRequest {
            prompt: "hello".to_string(),
            name: None,
            preset: None,
            delivery: Delivery::Caller,
            cancel: CancellationToken::new(),
            cwd: None,
            model: None,
            isolation: None,
            output_schema: Some(json!({"type": "object"})),
            max_depth: None,
        })
        .await
    {
        Ok(_) => panic!("an output schema must be rejected"),
        Err(error) => error,
    };
    assert!(error.to_string().contains("output schema"));
}

#[tokio::test]
async fn the_task_tool_reaches_the_acp_provider_through_the_registry() {
    let temp = TempDir::new().unwrap();
    let provider = provider(AcpPermission::Reject, &temp);
    let registry = SubagentProviderRegistry::new("acp", provider);
    let tool = TaskTool::with_registry(Arc::new(registry), Arc::new(AgentCatalog::builtins()));
    let result = tool
        .execute(
            json!({"prompt": "registry"}),
            ToolContext::new(ToolCallId::new("call-acp").unwrap(), temp.path()),
        )
        .await
        .unwrap();
    assert!(!result.is_error, "{}", result.text_content());
    assert!(result.text_content().contains("child answer: registry"));
    assert_eq!(result.meta.unwrap()["subagent"]["status"], "completed");
}

#[tokio::test]
async fn acp_failures_and_limits_map_to_stop_reasons() {
    let temp = TempDir::new().unwrap();
    let provider = provider(AcpPermission::Reject, &temp);
    let failed = start(provider.as_ref(), "fail please", None).await;
    assert!(matches!(
        failed.result.stop_reason,
        SubagentStopReason::Error { .. }
    ));
    let limited = start(provider.as_ref(), "max_tokens please", None).await;
    assert_eq!(limited.result.stop_reason, SubagentStopReason::MaxTokens);
}
