use std::sync::Arc;

use aox_types::{ErrorCode, ToolResult};
use serde_json::Value;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::{InterruptBehavior, Tool, ToolContext, ToolError};

const DEFAULT_PARALLELISM: usize = 8;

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

    pub async fn run(
        &self,
        invocations: Vec<ToolInvocation>,
        cancel: CancellationToken,
    ) -> Vec<Result<ToolResult, ToolError>> {
        let mut results: Vec<Option<Result<ToolResult, ToolError>>> =
            invocations.iter().map(|_| None).collect();
        let mut index = 0;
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
                self.run_concurrent(&invocations[start..index], start, &mut results, &cancel)
                    .await;
            } else {
                let invocation = &invocations[index];
                if cancel.is_cancelled() && !invocation.waits_for_interrupt() {
                    results[index] = Some(Ok(invocation.aborted()));
                } else {
                    results[index] = Some(
                        invocation
                            .tool
                            .execute(invocation.input.clone(), invocation.dispatch_context())
                            .await,
                    );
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
    ) {
        let semaphore = Arc::new(Semaphore::new(self.parallelism));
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
