use std::sync::Arc;

use aox_types::{ErrorCode, ToolResult};
use serde_json::Value;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::{InterruptBehavior, Tool, ToolContext, ToolError};

const DEFAULT_PARALLELISM: usize = 8;

fn is_shell(invocation: &ToolInvocation) -> bool {
    invocation.tool.spec().schema.name == "shell"
}

fn result_is_failure(outcome: &Result<ToolResult, ToolError>) -> bool {
    match outcome {
        Ok(result) => result.is_error,
        Err(_) => true,
    }
}

pub struct ToolInvocation {
    pub tool: Arc<dyn Tool>,
    pub input: Value,
    pub context: ToolContext,
}

impl ToolInvocation {
    #[must_use]
    pub fn new(tool: Arc<dyn Tool>, input: Value, context: ToolContext) -> Self {
        Self {
            tool,
            input,
            context,
        }
    }

    fn waits_for_interrupt(&self) -> bool {
        self.tool.spec().interrupt_behavior == InterruptBehavior::Wait
    }

    fn dispatch_context(&self) -> ToolContext {
        let mut context = self.context.clone();
        if self.waits_for_interrupt() {
            // A wait tool finishes even after the turn was interrupted.
            context.cancel = CancellationToken::new();
        }
        context
    }

    fn aborted(&self) -> ToolResult {
        ToolResult::error(
            self.context.call_id.clone(),
            ErrorCode::AbortedBeforeDispatch,
            "Tool call was cancelled before dispatch",
        )
    }
}

pub struct ToolScheduler {
    parallelism: usize,
}

impl Default for ToolScheduler {
    fn default() -> Self {
        Self::new(DEFAULT_PARALLELISM)
    }
}

impl ToolScheduler {
    #[must_use]
    pub fn new(parallelism: usize) -> Self {
        Self {
            parallelism: parallelism.max(1),
        }
    }

    /// A permit pool shared with tool calls started before the batch exists.
    #[must_use]
    pub fn shared_limit(&self) -> Arc<Semaphore> {
        Arc::new(Semaphore::new(self.parallelism))
    }

    pub async fn run(
        &self,
        invocations: Vec<ToolInvocation>,
        cancel: CancellationToken,
    ) -> Vec<Result<ToolResult, ToolError>> {
        self.run_with_limit(invocations, cancel, self.shared_limit())
            .await
    }

    pub async fn run_with_limit(
        &self,
        invocations: Vec<ToolInvocation>,
        cancel: CancellationToken,
        limit: Arc<Semaphore>,
    ) -> Vec<Result<ToolResult, ToolError>> {
        let mut results: Vec<Option<Result<ToolResult, ToolError>>> =
            invocations.iter().map(|_| None).collect();
        let mut index = 0;
        // A shell failure cancels later shell calls only; other tools still run.
        let mut shell_failed = false;
        while index < invocations.len() {
            if cancel.is_cancelled() {
                for (slot, invocation) in invocations.iter().enumerate().skip(index) {
                    results[slot] = Some(if invocation.waits_for_interrupt() {
                        invocation
                            .tool
                            .execute(invocation.input.clone(), invocation.dispatch_context())
                            .await
                    } else {
                        Ok(invocation.aborted())
                    });
                }
                break;
            }
            if invocations[index]
                .tool
                .is_concurrency_safe(&invocations[index].input)
            {
                let start = index;
                while index < invocations.len()
                    && invocations[index]
                        .tool
                        .is_concurrency_safe(&invocations[index].input)
                {
                    index += 1;
                }
                self.run_concurrent(
                    &invocations[start..index],
                    start,
                    &mut results,
                    &cancel,
                    limit.clone(),
                )
                .await;
                if invocations[start..index]
                    .iter()
                    .enumerate()
                    .any(|(offset, invocation)| {
                        is_shell(invocation)
                            && results[start + offset]
                                .as_ref()
                                .is_some_and(result_is_failure)
                    })
                {
                    shell_failed = true;
                }
            } else {
                let invocation = &invocations[index];
                if shell_failed && is_shell(invocation) {
                    results[index] = Some(Ok(ToolResult::error(
                        invocation.context.call_id.clone(),
                        ErrorCode::AbortedBeforeDispatch,
                        "skipped after a sibling shell command failed",
                    )));
                } else if cancel.is_cancelled() && !invocation.waits_for_interrupt() {
                    results[index] = Some(Ok(invocation.aborted()));
                } else {
                    let outcome = invocation
                        .tool
                        .execute(invocation.input.clone(), invocation.dispatch_context())
                        .await;
                    if is_shell(invocation) && result_is_failure(&outcome) {
                        shell_failed = true;
                    }
                    results[index] = Some(outcome);
                }
                index += 1;
            }
        }
        results
            .into_iter()
            .enumerate()
            .map(|(index, result)| {
                result.unwrap_or_else(|| {
                    Err(
                        ToolError::new(format!("tool call {} did not return a result", index))
                            .with_code(ErrorCode::ToolTaskFailed),
                    )
                })
            })
            .collect()
    }

    async fn run_concurrent(
        &self,
        group: &[ToolInvocation],
        base: usize,
        results: &mut [Option<Result<ToolResult, ToolError>>],
        cancel: &CancellationToken,
        semaphore: Arc<Semaphore>,
    ) {
        let mut tasks = JoinSet::new();
        for (offset, invocation) in group.iter().enumerate() {
            if cancel.is_cancelled() && !invocation.waits_for_interrupt() {
                results[base + offset] = Some(Ok(invocation.aborted()));
                continue;
            }
            let permit = semaphore
                .clone()
                .acquire_owned()
                .await
                .expect("tool semaphore is never closed");
            let tool = invocation.tool.clone();
            let input = invocation.input.clone();
            let context = invocation.dispatch_context();
            tasks.spawn(async move {
                let _permit = permit;
                (offset, tool.execute(input, context).await)
            });
        }
        while let Some(joined) = tasks.join_next().await {
            if let Ok((offset, result)) = joined {
                results[base + offset] = Some(result);
            }
        }
        for slot in &mut results[base..base + group.len()] {
            if slot.is_none() {
                *slot = Some(Err(
                    ToolError::new("tool task failed").with_code(ErrorCode::ToolTaskFailed)
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;
    use std::time::Duration;

    use aox_types::ToolSchema;
    use futures_util::future::BoxFuture;
    use serde_json::json;

    use super::*;
    use crate::{Tool, ToolSpec};

    struct ProbeTool {
        name: &'static str,
        safe: bool,
        fail: bool,
        hard: bool,
        delay: Duration,
        events: Arc<Mutex<Vec<String>>>,
        active: Arc<AtomicUsize>,
        max_active: Arc<AtomicUsize>,
    }

    impl Tool for ProbeTool {
        fn spec(&self) -> ToolSpec {
            ToolSpec::new(
                ToolSchema::new(self.name, "probe", json!({"type": "object"})),
                self.safe,
            )
        }

        fn execute<'a>(
            &'a self,
            _input: Value,
            context: ToolContext,
        ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
            Box::pin(async move {
                let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
                self.max_active.fetch_max(active, Ordering::SeqCst);
                self.events
                    .lock()
                    .unwrap()
                    .push(format!("start:{}", self.name));
                if !self.delay.is_zero() {
                    tokio::time::sleep(self.delay).await;
                }
                self.events
                    .lock()
                    .unwrap()
                    .push(format!("end:{}", self.name));
                self.active.fetch_sub(1, Ordering::SeqCst);
                if self.fail && self.hard {
                    Err(ToolError::new("boom").with_code(ErrorCode::ToolTaskFailed))
                } else if self.fail {
                    Ok(ToolResult::error(
                        context.call_id,
                        ErrorCode::ToolTaskFailed,
                        "boom",
                    ))
                } else {
                    Ok(ToolResult::text(context.call_id, self.name, false))
                }
            })
        }
    }

    struct Probe {
        events: Arc<Mutex<Vec<String>>>,
        active: Arc<AtomicUsize>,
        max_active: Arc<AtomicUsize>,
    }

    impl Probe {
        fn new() -> Self {
            Self {
                events: Arc::new(Mutex::new(Vec::new())),
                active: Arc::new(AtomicUsize::new(0)),
                max_active: Arc::new(AtomicUsize::new(0)),
            }
        }

        fn invocation(
            &self,
            name: &'static str,
            safe: bool,
            fail: bool,
            delay_ms: u64,
        ) -> ToolInvocation {
            ToolInvocation::new(
                Arc::new(ProbeTool {
                    name,
                    safe,
                    fail,
                    hard: false,
                    delay: Duration::from_millis(delay_ms),
                    events: self.events.clone(),
                    active: self.active.clone(),
                    max_active: self.max_active.clone(),
                }),
                json!({}),
                ToolContext::new(
                    aox_types::ToolCallId::new(format!("call-{name}-{delay_ms}")).unwrap(),
                    ".",
                ),
            )
        }

        fn hard_shell(&self, delay_ms: u64) -> ToolInvocation {
            ToolInvocation::new(
                Arc::new(ProbeTool {
                    name: "shell",
                    safe: false,
                    fail: true,
                    hard: true,
                    delay: Duration::from_millis(delay_ms),
                    events: self.events.clone(),
                    active: self.active.clone(),
                    max_active: self.max_active.clone(),
                }),
                json!({}),
                ToolContext::new(
                    aox_types::ToolCallId::new(format!("call-hard-shell-{delay_ms}")).unwrap(),
                    ".",
                ),
            )
        }

        fn events(&self) -> Vec<String> {
            self.events.lock().unwrap().clone()
        }
    }

    #[tokio::test]
    async fn a_shell_failure_skips_later_shell_calls_only() {
        let probe = Probe::new();
        let results = ToolScheduler::default()
            .run(
                vec![
                    probe.invocation("shell", false, true, 0),
                    probe.invocation("shell", false, false, 0),
                    probe.invocation("write_file", false, false, 0),
                    probe.invocation("shell", false, false, 0),
                ],
                CancellationToken::new(),
            )
            .await;
        assert!(results[0].as_ref().unwrap().is_error);
        let skipped = results[1].as_ref().unwrap();
        assert!(skipped.is_error);
        assert!(skipped
            .text_content()
            .contains("skipped after a sibling shell command failed"));
        assert!(!results[2].as_ref().unwrap().is_error);
        assert!(results[3].as_ref().unwrap().is_error);
        let events = probe.events();
        assert_eq!(
            events
                .iter()
                .filter(|event| event.starts_with("start:shell"))
                .count(),
            1
        );
        assert!(events.contains(&"start:write_file".to_string()));
    }

    #[tokio::test]
    async fn a_non_shell_failure_does_not_skip_later_shell_calls() {
        let probe = Probe::new();
        let results = ToolScheduler::default()
            .run(
                vec![
                    probe.invocation("write_file", false, true, 0),
                    probe.invocation("shell", false, false, 0),
                ],
                CancellationToken::new(),
            )
            .await;
        assert!(results[0].as_ref().unwrap().is_error);
        assert!(!results[1].as_ref().unwrap().is_error);
        assert!(probe.events().contains(&"start:shell".to_string()));
    }

    #[tokio::test]
    async fn a_hard_shell_error_skips_later_shell_calls() {
        let probe = Probe::new();
        let results = ToolScheduler::default()
            .run(
                vec![
                    probe.hard_shell(0),
                    probe.invocation("shell", false, false, 0),
                ],
                CancellationToken::new(),
            )
            .await;
        assert!(results[0].is_err());
        assert!(results[1]
            .as_ref()
            .unwrap()
            .text_content()
            .contains("skipped after a sibling shell command failed"));
        assert_eq!(
            probe
                .events()
                .iter()
                .filter(|event| event.starts_with("start:shell"))
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn a_failed_safe_shell_skips_the_next_shell_group() {
        let probe = Probe::new();
        let results = ToolScheduler::default()
            .run(
                vec![
                    probe.invocation("shell", true, true, 0),
                    probe.invocation("shell", false, false, 0),
                ],
                CancellationToken::new(),
            )
            .await;
        assert!(results[0].as_ref().unwrap().is_error);
        assert!(results[1]
            .as_ref()
            .unwrap()
            .text_content()
            .contains("skipped after a sibling shell command failed"));
    }

    #[tokio::test]
    async fn concurrency_safe_calls_share_the_batch_limit() {
        let probe = Probe::new();
        let scheduler = ToolScheduler::new(2);
        let limit = scheduler.shared_limit();
        let invocations = ["read_a", "read_b", "read_c", "read_d"]
            .into_iter()
            .map(|name| probe.invocation(name, true, false, 20))
            .collect();
        let results = scheduler
            .run_with_limit(invocations, CancellationToken::new(), limit)
            .await;
        assert!(results
            .iter()
            .all(|result| !result.as_ref().unwrap().is_error));
        assert!(
            probe.max_active.load(Ordering::SeqCst) <= 2,
            "limit exceeded: {}",
            probe.max_active.load(Ordering::SeqCst)
        );
        assert!(probe.max_active.load(Ordering::SeqCst) > 1);
    }

    #[tokio::test]
    async fn an_exclusive_call_waits_for_earlier_safe_calls() {
        let probe = Probe::new();
        let results = ToolScheduler::default()
            .run(
                vec![
                    probe.invocation("read_slow", true, false, 30),
                    probe.invocation("write_file", false, false, 0),
                ],
                CancellationToken::new(),
            )
            .await;
        assert!(results
            .iter()
            .all(|result| !result.as_ref().unwrap().is_error));
        let events = probe.events();
        let slow_end = events.iter().position(|event| event == "end:read_slow");
        let write_start = events.iter().position(|event| event == "start:write_file");
        assert!(
            slow_end < write_start,
            "exclusive call crossed the barrier: {events:?}"
        );
    }
}
