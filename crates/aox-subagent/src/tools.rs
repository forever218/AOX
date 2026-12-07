//! Model-facing tools for the durable subagent catalog.

use std::sync::Arc;
use std::time::Duration;

use aox_tools::{Tool, ToolCapabilities, ToolContext, ToolError, ToolSpec};
use aox_types::{ErrorCode, SessionId, ToolResult, ToolSchema};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};

use crate::{
    truncate, Delivery, SubagentContinueRequest, SubagentProvider, SubagentStopReason,
    SubagentTaskStatus, SubagentTaskView, MAX_RESULT_CHARS,
};

const MAX_LIST: usize = 64;
const DEFAULT_WAIT_MS: u64 = 30_000;
const MAX_WAIT_MS: u64 = 120_000;

pub struct ListAgentsTool {
    provider: Arc<dyn SubagentProvider>,
}

impl ListAgentsTool {
    #[must_use]
    pub fn new(provider: Arc<dyn SubagentProvider>) -> Self {
        Self { provider }
    }
}

impl Tool for ListAgentsTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec::new(
            ToolSchema::new(
                "list_agents",
                "List subagents for this parent session, including durable child sessions.",
                json!({"type": "object", "additionalProperties": false, "properties": {}}),
            ),
            true,
        )
        .with_capabilities(ToolCapabilities {
            read_only: true,
            concurrency_safe: true,
            destructive: false,
            open_world: false,
        })
    }

    fn execute<'a>(
        &'a self,
        _input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let mut tasks = self.provider.tasks();
            tasks.truncate(MAX_LIST);
            let text = if tasks.is_empty() {
                "No subagents.".to_string()
            } else {
                tasks
                    .iter()
                    .map(|task| {
                        format!(
                            "{}  {}  [{}]  {} tools  {} tokens",
                            task.id,
                            task.name,
                            task.status.label(),
                            task.tool_uses,
                            task.usage.total_tokens()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            Ok(ToolResult::text(context.call_id, text, false))
        })
    }
}

pub struct WaitAgentTool {
    provider: Arc<dyn SubagentProvider>,
}

impl WaitAgentTool {
    #[must_use]
    pub fn new(provider: Arc<dyn SubagentProvider>) -> Self {
        Self { provider }
    }
}

impl Tool for WaitAgentTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec::new(
            ToolSchema::new(
                "wait_agent",
                "Wait for a subagent to finish and return its latest output.",
                json!({
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "target": {"type": "string", "description": "Subagent id or name."},
                        "timeout_ms": {"type": "integer", "minimum": 1}
                    },
                    "required": ["target"]
                }),
            ),
            true,
        )
        .with_capabilities(ToolCapabilities {
            read_only: true,
            concurrency_safe: true,
            destructive: false,
            open_world: false,
        })
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let target = required_target(&input)?;
            let timeout = input
                .get("timeout_ms")
                .and_then(Value::as_u64)
                .unwrap_or(DEFAULT_WAIT_MS)
                .min(MAX_WAIT_MS);
            let initial = resolve(self.provider.as_ref(), &target)?;
            let id = initial.id;
            let mut updates = self.provider.subscribe_updates();
            let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout);
            loop {
                if let Some(rx) = updates.as_mut() {
                    let _ = rx.borrow_and_update();
                }
                if let Some(task) = self.provider.tasks().into_iter().find(|task| task.id == id) {
                    if task.status != SubagentTaskStatus::Running {
                        return Ok(agent_result(context.call_id, &task));
                    }
                }
                tokio::select! {
                    biased;
                    _ = context.cancel.cancelled() => {
                        return Ok(ToolResult::error(
                            context.call_id,
                            ErrorCode::Aborted,
                            "wait_agent cancelled".to_string(),
                        ));
                    }
                    _ = tokio::time::sleep_until(deadline) => {
                        let task = self.provider.tasks().into_iter().find(|task| task.id == id);
                        let mut result = ToolResult::text(
                            context.call_id,
                            format!(
                                "Subagent {target} is still running in the background; its report will arrive as a notice."
                            ),
                            false,
                        );
                        if let Some(task) = task {
                            result.meta = Some(json!({
                                "subagent": {
                                    "id": task.id,
                                    "name": task.name,
                                    "status": task.status.label(),
                                    "usage": task.usage,
                                    "tool_uses": task.tool_uses,
                                    "duration_ms": task.duration_ms
                                },
                                "backgrounded": true
                            }));
                        }
                        return Ok(result);
                    }
                    changed = async {
                        match updates.as_mut() {
                            Some(rx) => rx.changed().await.is_ok(),
                            None => {
                                tokio::time::sleep(Duration::from_millis(100)).await;
                                true
                            }
                        }
                    } => {
                        if !changed {
                            updates = None;
                        }
                    }
                }
            }
        })
    }
}

pub struct InterruptAgentTool {
    provider: Arc<dyn SubagentProvider>,
}

impl InterruptAgentTool {
    #[must_use]
    pub fn new(provider: Arc<dyn SubagentProvider>) -> Self {
        Self { provider }
    }
}

impl Tool for InterruptAgentTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec::new(
            ToolSchema::new(
                "interrupt_agent",
                "Stop a running subagent.",
                json!({
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "target": {"type": "string", "description": "Subagent id or name."}
                    },
                    "required": ["target"]
                }),
            ),
            false,
        )
        .with_capabilities(ToolCapabilities {
            read_only: false,
            concurrency_safe: false,
            destructive: false,
            open_world: false,
        })
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let target = required_target(&input)?;
            let task = resolve(self.provider.as_ref(), &target)?;
            if task.status != SubagentTaskStatus::Running {
                return Ok(ToolResult::error(
                    context.call_id,
                    ErrorCode::InvalidInput,
                    format!("subagent {target} is not running"),
                ));
            }
            if self.provider.stop_task(task.id) {
                Ok(ToolResult::text(
                    context.call_id,
                    format!("Stopped subagent {}.", task.name),
                    false,
                ))
            } else {
                Ok(ToolResult::error(
                    context.call_id,
                    ErrorCode::SubagentFailed,
                    format!("subagent {target} could not be stopped"),
                ))
            }
        })
    }
}

pub struct SendMessageTool {
    provider: Arc<dyn SubagentProvider>,
}

impl SendMessageTool {
    #[must_use]
    pub fn new(provider: Arc<dyn SubagentProvider>) -> Self {
        Self { provider }
    }
}

impl Tool for SendMessageTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec::new(
            ToolSchema::new(
                "send_message",
                "Send a message to a running subagent's inbox, resume an idle subagent, or fork it into a new session first.",
                json!({
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "target": {"type": "string", "description": "Subagent id or name."},
                        "message": {"type": "string"},
                        "fork": {"type": "boolean", "description": "Fork the child before sending."},
                        "wait": {"type": "boolean", "description": "Wait for the result (default true)."}
                    },
                    "required": ["target", "message"]
                }),
            ),
            false,
        )
        .with_capabilities(ToolCapabilities {
            read_only: false,
            concurrency_safe: false,
            destructive: false,
            open_world: false,
        })
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let target = required_target(&input)?;
            let message = input
                .get("message")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|message| !message.is_empty())
                .ok_or_else(|| {
                    ToolError::new("send_message requires a message")
                        .with_code(ErrorCode::InvalidArguments)
                })?
                .to_string();
            let fork = input.get("fork").and_then(Value::as_bool).unwrap_or(false);
            let wait = input.get("wait").and_then(Value::as_bool).unwrap_or(true);
            let task = resolve(self.provider.as_ref(), &target)?;
            let steered = !fork && task.status == SubagentTaskStatus::Running;
            let run = self
                .provider
                .continue_session(SubagentContinueRequest {
                    child_id: task.id,
                    prompt: message,
                    fork,
                    delivery: if wait {
                        Delivery::Caller
                    } else {
                        Delivery::Parent
                    },
                    cancel: context.cancel.clone(),
                })
                .await
                .map_err(|error| ToolError::new(error.to_string()).with_code(error.code()))?;
            if steered {
                let mut tool_result = ToolResult::text(
                    context.call_id,
                    format!(
                        "Delivered message to running subagent \"{}\" (session {}).",
                        run.name, run.child_id
                    ),
                    false,
                );
                tool_result.meta = Some(json!({
                    "subagent": {
                        "id": run.child_id,
                        "name": run.name,
                        "status": "running",
                        "steered": true
                    }
                }));
                return Ok(tool_result);
            }
            if !wait {
                return Ok(ToolResult::text(
                    context.call_id,
                    format!(
                        "Subagent \"{}\" resumed in the background (session {}).",
                        run.name, run.child_id
                    ),
                    false,
                ));
            }
            let result = run.result.await.map_err(|_| {
                ToolError::new("subagent result channel closed")
                    .with_code(ErrorCode::SubagentFailed)
            })?;
            let mut result_text = truncate(&result.output, MAX_RESULT_CHARS);
            if result_text.trim().is_empty() {
                result_text = "(subagent returned no closing message)".to_string();
            }
            let mut tool_result = if result.stop_reason.is_completed() {
                ToolResult::text(context.call_id, result_text, false)
            } else if matches!(
                result.stop_reason,
                SubagentStopReason::MaxTokens | SubagentStopReason::MaxTurns
            ) {
                let message = if result.output.trim().is_empty() {
                    result.stop_reason.label().to_string()
                } else {
                    format!(
                        "subagent stopped at a step or output limit\n\nPartial output:\n{}",
                        truncate(&result.output, MAX_RESULT_CHARS)
                    )
                };
                ToolResult::error(context.call_id, ErrorCode::SubagentLimit, message)
            } else {
                ToolResult::error(
                    context.call_id,
                    ErrorCode::SubagentFailed,
                    result.stop_reason.label().to_string(),
                )
            };
            tool_result.meta = Some(json!({
                "subagent": {
                    "id": result.child_id,
                    "name": result.name,
                    "status": result.stop_reason.label(),
                    "forked": fork
                }
            }));
            Ok(tool_result)
        })
    }
}

fn required_target(input: &Value) -> Result<String, ToolError> {
    input
        .get("target")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|target| !target.is_empty())
        .map(ToString::to_string)
        .ok_or_else(|| ToolError::new("target is required").with_code(ErrorCode::InvalidArguments))
}

fn resolve(provider: &dyn SubagentProvider, target: &str) -> Result<SubagentTaskView, ToolError> {
    let tasks = provider.tasks();
    if let Ok(id) = target.parse::<SessionId>() {
        if let Some(task) = tasks.iter().find(|task| task.id == id) {
            return Ok(task.clone());
        }
    }
    let matches = tasks
        .iter()
        .filter(|task| task.name == target)
        .collect::<Vec<_>>();
    match matches.as_slice() {
        [task] => Ok((*task).clone()),
        [] => Err(ToolError::new(format!("unknown subagent: {target}"))
            .with_code(ErrorCode::InvalidArguments)),
        _ => Err(
            ToolError::new(format!("subagent name {target} is ambiguous; use its id"))
                .with_code(ErrorCode::InvalidArguments),
        ),
    }
}

fn agent_result(call_id: aox_types::ToolCallId, task: &SubagentTaskView) -> ToolResult {
    let text = if task.output.trim().is_empty() {
        format!("Subagent {} is {}.", task.name, task.status.label())
    } else {
        task.output.clone()
    };
    let mut result = if task.status == SubagentTaskStatus::Completed {
        ToolResult::text(call_id, text, false)
    } else {
        ToolResult::error(call_id, ErrorCode::SubagentFailed, text)
    };
    result.meta = Some(json!({
        "subagent": {
            "id": task.id,
            "name": task.name,
            "status": task.status.label(),
            "usage": task.usage,
            "tool_uses": task.tool_uses,
            "duration_ms": task.duration_ms
        }
    }));
    result
}
