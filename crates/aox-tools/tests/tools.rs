use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aox_tools::{
    digest_bytes, ContentReplacementState, FileState, Tool, ToolCapabilities, ToolContext,
    ToolError, ToolInvocation, ToolPipeline, ToolProgress, ToolRegistry, ToolResultSpiller,
    ToolScheduler, ToolSpec,
};
use aox_types::{ContentBlock, ToolCallId, ToolResult, ToolSchema};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::sync::Barrier;
use tokio_util::sync::CancellationToken;

struct Probe {
    spec: ToolSpec,
    barrier: Option<Arc<Barrier>>,
    calls: Arc<AtomicUsize>,
}

impl Tool for Probe {
    fn spec(&self) -> ToolSpec {
        self.spec.clone()
    }

    fn execute<'a>(
        &'a self,
        _input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if let Some(barrier) = &self.barrier {
                barrier.wait().await;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
            Ok(ToolResult::text(context.call_id, "ok", false))
        })
    }
}

fn context(id: &str) -> ToolContext {
    ToolContext::new(ToolCallId::new(id).unwrap(), std::env::temp_dir())
}

#[test]
fn schema_validation_rejects_unknown_and_missing_fields() {
    let spec = ToolSpec::new(
        ToolSchema::new(
            "probe",
            "probe",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {"text": {"type": "string"}},
                "required": ["text"]
            }),
        ),
        true,
    );
    assert!(ToolPipeline::validate_input(&spec, &json!({"text": "ok"})).is_ok());
    assert_eq!(
        ToolPipeline::validate_input(&spec, &json!({"text": 1}))
            .unwrap_err()
            .code,
        aox_types::ErrorCode::InvalidArguments
    );
    assert_eq!(
        ToolPipeline::validate_input(&spec, &json!({}))
            .unwrap_err()
            .code,
        aox_types::ErrorCode::InvalidArguments
    );
    assert_eq!(
        ToolPipeline::validate_input(&spec, &json!({"text": "ok", "extra": 1}))
            .unwrap_err()
            .code,
        aox_types::ErrorCode::InvalidArguments
    );
}

#[tokio::test]
async fn scheduler_overlaps_safe_calls_and_preserves_order() {
    let barrier = Arc::new(Barrier::new(2));
    let calls = Arc::new(AtomicUsize::new(0));
    let make = || {
        Arc::new(Probe {
            spec: ToolSpec::new(
                ToolSchema::new("probe", "probe", json!({"type": "object"})),
                true,
            )
            .with_capabilities(ToolCapabilities {
                read_only: true,
                concurrency_safe: true,
                destructive: false,
                open_world: false,
            }),
            barrier: Some(barrier.clone()),
            calls: calls.clone(),
        }) as Arc<dyn Tool>
    };
    let invocations = vec![
        ToolInvocation::new(make(), json!({}), context("call-1")),
        ToolInvocation::new(make(), json!({}), context("call-2")),
    ];
    let results = tokio::time::timeout(
        Duration::from_secs(2),
        ToolScheduler::default().run(invocations, CancellationToken::new()),
    )
    .await
    .expect("safe tools did not overlap");
    assert!(results.iter().all(Result::is_ok));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn scheduler_aborts_unstarted_calls() {
    let calls = Arc::new(AtomicUsize::new(0));
    let tool: Arc<dyn Tool> = Arc::new(Probe {
        spec: ToolSpec::new(
            ToolSchema::new("probe", "probe", json!({"type": "object"})),
            false,
        )
        .with_capabilities(ToolCapabilities::default()),
        barrier: None,
        calls: calls.clone(),
    });
    let cancel = CancellationToken::new();
    let invocations = vec![
        ToolInvocation::new(tool.clone(), json!({}), context("call-1")),
        ToolInvocation::new(tool, json!({}), context("call-2")),
    ];
    cancel.cancel();
    let results = ToolScheduler::default().run(invocations, cancel).await;
    assert!(results.iter().all(Result::is_ok));
    assert!(results
        .iter()
        .all(|result| result.as_ref().unwrap().is_error));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn file_state_requires_read_before_write() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("a.txt");
    std::fs::write(&path, "hello").unwrap();
    let mut state = FileState::new();
    let hello = digest_bytes(b"hello");
    assert!(state.check_write(&path, Some(&hello)).is_err());
    state.record_read(&path, hello.clone(), 5);
    assert!(state.check_write(&path, Some(&hello)).is_ok());
    std::fs::write(&path, "changed").unwrap();
    let changed = digest_bytes(b"changed");
    assert!(state.check_write(&path, Some(&changed)).is_err());
    state.record_read(&path, changed.clone(), 7);
    assert!(state.check_write(&path, Some(&changed)).is_ok());
}

#[test]
fn spill_rejects_traversal_and_keeps_content_on_failure() {
    let dir = TempDir::new().unwrap();
    let spiller = ToolResultSpiller::with_defaults(dir.path());
    let mut result = ToolResult::text(
        ToolCallId::new("../escape").unwrap(),
        "x".repeat(60_000),
        false,
    );
    assert!(!spiller.govern(&mut result));
    assert!(result.meta.is_none());
    assert_eq!(result.text_content().chars().count(), 60_000);
}

#[test]
fn spill_writes_large_result_and_merges_meta() {
    let dir = TempDir::new().unwrap();
    let spiller = ToolResultSpiller::with_defaults(dir.path());
    let mut result = ToolResult::text(
        ToolCallId::new("call-1").unwrap(),
        "x".repeat(60_000),
        false,
    );
    result.meta = Some(json!({"keep": true}));
    assert!(spiller.govern(&mut result));
    let meta = result.meta.unwrap();
    assert_eq!(meta["keep"], true);
    assert!(meta["spilled"].as_bool().unwrap());
    let locator = meta["locator"].as_str().unwrap();
    assert_eq!(std::fs::read_to_string(locator).unwrap().len(), 60_000);
}

#[test]
fn spill_keeps_tool_result_images() {
    let dir = TempDir::new().unwrap();
    let spiller = ToolResultSpiller::with_defaults(dir.path());
    let mut result = ToolResult::text(
        ToolCallId::new("call-image").unwrap(),
        "x".repeat(60_000),
        false,
    );
    result.content.push(ContentBlock::Image {
        source: "AA==".to_string(),
        media_type: "image/png".to_string(),
    });
    assert!(spiller.govern(&mut result));
    assert!(result.content[0]
        .as_text()
        .unwrap()
        .contains("[full result:"));
    assert!(result
        .content
        .iter()
        .any(|block| matches!(block, ContentBlock::Image { .. })));
}

#[test]
fn registry_restrict_rejects_empty_allow_and_unknown_names() {
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(aox_tools::EchoTool));
    assert!(registry
        .restrict(Some(&["echo"]), &[])
        .unwrap()
        .get("echo")
        .is_some());
    assert!(registry
        .restrict(Some(&[]), &[])
        .unwrap()
        .get("echo")
        .is_none());
    assert!(registry.restrict(None, &["missing"]).is_err());
    registry.register_scoped(Arc::new(aox_tools::EchoTool));
    assert!(registry
        .restrict(Some(&[]), &[])
        .unwrap()
        .get("echo")
        .is_none());
    assert!(registry
        .restrict(None, &["echo"])
        .unwrap()
        .get("echo")
        .is_none());
}

#[test]
fn echo_tool_executes() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let result = runtime
        .block_on(aox_tools::EchoTool.execute(json!({"text": "hello"}), context("call-1")))
        .unwrap();
    assert_eq!(result.text_content(), "hello");
}

#[test]
fn output_schema_validation_freezes_canonical_meta() {
    let schema =
        ToolSchema::new("writer", "writer", json!({"type": "object"})).with_output(json!({
            "type": "object",
            "required": ["text"],
            "properties": {"text": {"type": "string"}}
        }));
    let spec = ToolSpec::new(schema, false);
    let call_id = ToolCallId::new("call-1").unwrap();
    let ok = ToolResult::text(call_id.clone(), "hello", false);
    let ok = ToolPipeline::finalize_output(&spec, ok).unwrap();
    assert!(
        ok.canonical.is_none(),
        "synthesized values are not duplicated"
    );

    let mut bad = ToolResult::text(call_id.clone(), "hello", false);
    bad.meta = Some(json!({"text": 1}));
    let error = ToolPipeline::finalize_output(&spec, bad).unwrap_err();
    assert_eq!(error.code, aox_types::ErrorCode::ToolResultBlocked);

    let mut structured = ToolResult::text(call_id, "hello", false);
    structured.meta = Some(json!({"text": "hello"}));
    let frozen = ToolPipeline::finalize_output(&spec, structured).unwrap();
    assert_eq!(frozen.canonical, Some(json!({"text": "hello"})));
}

#[test]
fn a_declared_result_maximum_spills_below_the_global_threshold() {
    let temp = TempDir::new().unwrap();
    let spiller = ToolResultSpiller::new(
        temp.path(),
        aox_tools::SpillPolicy {
            threshold_chars: 1_000,
            preview_bytes: 20,
            tail_bytes: 5,
            aggregate_chars: 1_000,
        },
    );
    let mut result = ToolResult::text(ToolCallId::new("call-1").unwrap(), "x".repeat(100), false);
    assert!(spiller.govern_limit(&mut result, 10));
    assert_eq!(
        result.meta.as_ref().and_then(|meta| meta.get("spilled")),
        Some(&json!(true))
    );
    assert!(result.text_content().contains("[full result:"));
}

struct CancelCheckProbe {
    spec: ToolSpec,
}

impl Tool for CancelCheckProbe {
    fn spec(&self) -> ToolSpec {
        self.spec.clone()
    }

    fn execute<'a>(
        &'a self,
        _input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            if context.cancel.is_cancelled() {
                return Err(ToolError::new("cancelled")
                    .with_code(aox_types::ErrorCode::AbortedBeforeDispatch));
            }
            Ok(ToolResult::text(context.call_id, "finished", false))
        })
    }
}

#[tokio::test]
async fn a_wait_tool_finishes_after_interrupt() {
    let spec = ToolSpec::new(
        ToolSchema::new("wait", "wait", json!({"type": "object"})),
        false,
    )
    .with_interrupt_behavior(aox_tools::InterruptBehavior::Wait);
    let tool: Arc<dyn Tool> = Arc::new(CancelCheckProbe { spec });
    let cancel = CancellationToken::new();
    cancel.cancel();
    let results = ToolScheduler::default()
        .run(
            vec![ToolInvocation::new(tool, json!({}), context("call-wait"))],
            cancel,
        )
        .await;
    let result = results.into_iter().next().unwrap().unwrap();
    assert!(!result.is_error);
    assert_eq!(result.text_content(), "finished");
}

#[tokio::test]
async fn a_cancel_tool_is_aborted_before_dispatch() {
    let spec = ToolSpec::new(
        ToolSchema::new("cancel", "cancel", json!({"type": "object"})),
        false,
    );
    let tool: Arc<dyn Tool> = Arc::new(CancelCheckProbe { spec });
    let cancel = CancellationToken::new();
    cancel.cancel();
    let results = ToolScheduler::default()
        .run(
            vec![ToolInvocation::new(tool, json!({}), context("call-cancel"))],
            cancel,
        )
        .await;
    let result = results.into_iter().next().unwrap().unwrap();
    assert!(result.is_error);
    assert_eq!(
        result.error.as_ref().map(|error| error.code.as_str()),
        Some("ABORTED_BEFORE_DISPATCH")
    );
}

#[tokio::test]
async fn a_deferred_tool_appears_only_after_search() {
    use aox_tools::{ToolAdmission, ToolScopeContext, ToolSearchTool};

    let deferred = ToolSpec::new(
        ToolSchema::new(
            "database_query",
            "Query the billing database",
            json!({"type": "object"}),
        ),
        false,
    )
    .deferred()
    .with_search_hint("billing database sql");
    let normal = ToolSpec::new(
        ToolSchema::new("echo", "Echo text", json!({"type": "object"})),
        true,
    );
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(Probe {
        spec: deferred,
        barrier: None,
        calls: Arc::new(AtomicUsize::new(0)),
    }));
    registry.register(Arc::new(Probe {
        spec: normal,
        barrier: None,
        calls: Arc::new(AtomicUsize::new(0)),
    }));
    let admission = Arc::new(ToolAdmission::new());
    let scope = ToolScopeContext::new(std::env::temp_dir());
    let initial = registry.specs_for_admitted(&scope, &admission);
    assert_eq!(initial.len(), 1);
    assert_eq!(initial[0].name, "echo");
    assert!(registry
        .get_admitted_for("database_query", &scope, &admission)
        .is_none());

    let search = ToolSearchTool::new(registry.all_specs(), admission.clone());
    let result = search
        .execute(json!({"query": "billing"}), context("call-search"))
        .await
        .unwrap();
    assert_eq!(result.meta, Some(json!({"tools": ["database_query"]})));
    assert!(admission.is_admitted("database_query"));
    let admitted = registry.specs_for_admitted(&scope, &admission);
    assert_eq!(admitted.len(), 2);
    assert!(registry
        .get_admitted_for("database_query", &scope, &admission)
        .is_some());
}

#[test]
fn a_registry_deferred_register_marks_its_specs() {
    use aox_tools::{ToolAdmission, ToolScopeContext};

    let spec = ToolSpec::new(
        ToolSchema::new("hidden", "Hidden tool", json!({"type": "object"})),
        false,
    );
    let mut registry = ToolRegistry::new();
    registry.register_deferred(Arc::new(Probe {
        spec,
        barrier: None,
        calls: Arc::new(AtomicUsize::new(0)),
    }));
    let admission = ToolAdmission::new();
    let scope = ToolScopeContext::new(std::env::temp_dir());
    assert!(registry.all_specs()[0].deferred);
    assert!(registry.specs_for_admitted(&scope, &admission).is_empty());
    assert!(registry
        .get_admitted_for("hidden", &scope, &admission)
        .is_none());
}

#[test]
fn aggregate_plan_replaces_the_largest_results() {
    let temp = TempDir::new().unwrap();
    let spiller = ToolResultSpiller::new(
        temp.path(),
        aox_tools::SpillPolicy {
            threshold_chars: 1_000,
            preview_bytes: 10,
            tail_bytes: 5,
            aggregate_chars: 300,
        },
    );
    let first = ToolResult::text(ToolCallId::new("call-a").unwrap(), "a".repeat(400), false);
    let second = ToolResult::text(ToolCallId::new("call-b").unwrap(), "b".repeat(100), false);
    let results = vec![first, second];
    let replacements = spiller.plan_batch(&results);
    assert_eq!(replacements.len(), 1, "only the largest result was needed");
    assert_eq!(replacements[0].0, 0, "the planner must pick the largest");
    let mut total: usize = results
        .iter()
        .map(|result| result.text_content().chars().count())
        .sum();
    for (index, replacement) in &replacements {
        total = total
            .saturating_sub(results[*index].text_content().chars().count())
            .saturating_add(replacement.text_content().chars().count());
        assert!(replacement.text_content().contains("bytes) omitted"));
        assert!(replacement.text_content().contains("[full result:"));
    }
    assert!(total <= 300, "aggregate budget still exceeded: {total}");
}

#[test]
fn aggregate_plan_skips_frozen_results() {
    let temp = TempDir::new().unwrap();
    let spiller = ToolResultSpiller::new(
        temp.path(),
        aox_tools::SpillPolicy {
            threshold_chars: 1_000,
            preview_bytes: 10,
            tail_bytes: 5,
            aggregate_chars: 300,
        },
    );
    let first = ToolResult::text(ToolCallId::new("call-a").unwrap(), "a".repeat(400), false);
    let second = ToolResult::text(ToolCallId::new("call-b").unwrap(), "b".repeat(400), false);
    let mut state = ContentReplacementState::default();
    state.freeze(ToolCallId::new("call-a").unwrap());
    let results = vec![first, second];
    let replacements = spiller.plan_batch_with_state(&results, &state);
    assert_eq!(replacements.len(), 1);
    assert_eq!(
        replacements[0].0, 1,
        "the frozen result must not be rewritten"
    );
}

#[test]
fn aggregate_plan_bounds_medium_and_multibyte_results() {
    let temp = TempDir::new().unwrap();
    let spiller = ToolResultSpiller::new(temp.path(), aox_tools::SpillPolicy::default());
    let apply = |results: &[ToolResult]| {
        let mut total: usize = results
            .iter()
            .map(|result| result.text_content().chars().count())
            .sum();
        let replacements = spiller.plan_batch(results);
        assert!(!replacements.is_empty(), "medium batch had no plan");
        for (index, replacement) in &replacements {
            total = total
                .saturating_sub(results[*index].text_content().chars().count())
                .saturating_add(replacement.text_content().chars().count());
        }
        assert!(total <= 200_000, "aggregate budget still exceeded: {total}");
    };

    let medium = (0..90)
        .map(|index| {
            ToolResult::text(
                ToolCallId::new(format!("medium-{index}")).unwrap(),
                "x".repeat(2_500),
                false,
            )
        })
        .collect::<Vec<_>>();
    apply(&medium);

    let three_thousand = (0..100)
        .map(|index| {
            ToolResult::text(
                ToolCallId::new(format!("three-k-{index}")).unwrap(),
                "z".repeat(3_000),
                false,
            )
        })
        .collect::<Vec<_>>();
    apply(&three_thousand);

    let multibyte = (0..84)
        .map(|index| {
            ToolResult::text(
                ToolCallId::new(format!("wide-{index}")).unwrap(),
                "中".repeat(2_400),
                false,
            )
        })
        .collect::<Vec<_>>();
    apply(&multibyte);
}

#[test]
fn a_pruned_result_shrinks_in_place_without_a_locator() {
    let temp = TempDir::new().unwrap();
    let spiller = ToolResultSpiller::new(
        temp.path(),
        aox_tools::SpillPolicy {
            threshold_chars: 100_000,
            preview_bytes: 200,
            tail_bytes: 50,
            aggregate_chars: 1_000,
        },
    );
    let mut pruned = ToolResult::text(
        ToolCallId::new("pruned-call").unwrap(),
        "p".repeat(5_000),
        false,
    );
    pruned.meta = Some(json!({"pruned": true}));
    let results = vec![pruned];
    let replacements = spiller.plan_batch(&results);
    assert_eq!(replacements.len(), 1);
    let replacement = &replacements[0].1;
    assert!(replacement.text_content().contains("omitted"));
    assert!(!replacement.text_content().contains("[full result:"));
    assert_eq!(
        replacement
            .meta
            .as_ref()
            .and_then(|meta| meta.get("aggregate")),
        Some(&json!(true))
    );
    assert!(
        std::fs::read_dir(temp.path()).unwrap().next().is_none(),
        "an in-place replacement must not write an artifact"
    );
}

#[test]
fn tool_progress_carries_identity_and_is_redacted() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = {
        let seen = seen.clone();
        Arc::new(move |progress: ToolProgress| {
            seen.lock().unwrap().push(progress);
        })
    };
    let context = ToolContext::new(ToolCallId::new("call-1").unwrap(), ".")
        .with_tool_name("shell")
        .with_progress(sink);
    context.report_progress("authorization: Bearer sk-test-secret-value");
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].call_id.as_str(), "call-1");
    assert_eq!(seen[0].tool, "shell");
    assert!(!seen[0].message.contains("sk-test-secret-value"));
}

#[test]
fn a_context_without_a_progress_observer_ignores_reports() {
    let context = ToolContext::new(ToolCallId::new("call-1").unwrap(), ".").with_tool_name("shell");
    context.report_progress("no observer");
}
