//! Model-facing background-job controls.
#![allow(clippy::result_large_err)] // tool errors are built once at the boundary

use std::sync::Arc;
use std::time::Duration;

use aox_tools::{JobControl, Tool, ToolContext, ToolError, ToolSpec};
use aox_types::{
    render_job_delta, ErrorCode, JobId, JobKillOutcome, JobView, DEFAULT_JOB_WAIT_MS,
    MAX_JOB_WAIT_MS,
};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};

use crate::{mutating, read_only, spec, text_result, tool_error};

fn control(context: &ToolContext) -> Result<Arc<dyn JobControl>, aox_types::ToolResult> {
    context.job_control.clone().ok_or_else(|| {
        tool_error(
            context,
            ErrorCode::JobUnavailable,
            "no background job service is attached",
        )
    })
}

fn parse_job_id(input: &Value) -> Result<JobId, ToolError> {
    let raw = input.get("job_id").and_then(Value::as_str).ok_or_else(|| {
        ToolError::new("missing string field 'job_id'").with_code(ErrorCode::InvalidArguments)
    })?;
    raw.parse::<JobId>().map_err(|_| {
        ToolError::new(format!("invalid job_id: {raw}")).with_code(ErrorCode::InvalidArguments)
    })
}

fn public_job(view: &JobView) -> Value {
    json!({
        "id": view.id.to_string(),
        "kind": view.kind,
        "label": view.label,
        "status": view.status.as_str(),
        "detail": view.status_detail(),
        "started_at": view.started_at,
        "finished_at": view.finished_at,
        "spill_paths": view.output.spill_paths,
    })
}

pub struct JobOutputTool;

impl Tool for JobOutputTool {
    fn spec(&self) -> ToolSpec {
        spec(
            "job_output",
            "Read a background job's output since the previous read, optionally waiting for it to finish.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "job_id": {"type": "string"},
                    "wait": {"type": "boolean"},
                    "timeout_ms": {"type": "integer", "minimum": 1, "maximum": MAX_JOB_WAIT_MS}
                },
                "required": ["job_id"]
            }),
            read_only(),
        )
    }

    fn is_active(&self, context: &aox_tools::ToolScopeContext) -> bool {
        context.jobs_available
    }

    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        false
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<aox_types::ToolResult, ToolError>> {
        Box::pin(async move {
            let id = parse_job_id(&input)?;
            let control = match control(&context) {
                Ok(control) => control,
                Err(result) => return Ok(result),
            };
            if input.get("wait").and_then(Value::as_bool) == Some(true) {
                let timeout = Duration::from_millis(
                    input
                        .get("timeout_ms")
                        .and_then(Value::as_u64)
                        .unwrap_or(DEFAULT_JOB_WAIT_MS)
                        .clamp(1, MAX_JOB_WAIT_MS),
                );
                let waiter = control.clone();
                let waited = tokio::select! {
                    result = tokio::task::spawn_blocking(move || waiter.wait(id, timeout)) => {
                        result.map_err(|error| ToolError::new(format!("job wait failed: {error}")))?
                    }
                    _ = context.cancel.cancelled() => {
                        return Ok(tool_error(&context, ErrorCode::Aborted, "job wait cancelled"));
                    }
                };
                if let Err(error) = waited {
                    return Ok(tool_error(&context, error.code, error.message));
                }
            }
            let read = match control.read(id) {
                Ok(read) => read,
                Err(error) => return Ok(tool_error(&context, error.code, error.message)),
            };
            let body = render_job_delta(&read.chunks, read.lossy, &read.job.output.spill_paths);
            let body = if body.is_empty() {
                if !read.job.status.is_terminal() {
                    "(running; no new output yet)".to_string()
                } else if read.job.output.total > 0 && !read.job.output.spill_paths.is_empty() {
                    format!(
                        "(no new output; logs: {})",
                        read.job.output.spill_paths.join(", ")
                    )
                } else {
                    "(no new output)".to_string()
                }
            } else {
                body
            };
            let separator = if body.ends_with('\n') { "" } else { "\n" };
            let mut result = text_result(
                &context,
                format!("{body}{separator}{}", read.job.status_line()),
                read.job.status == aox_types::JobStatus::Failed,
            );
            result.meta = Some(json!({"job": public_job(&read.job)}));
            Ok(result)
        })
    }
}

pub struct JobListTool;

impl Tool for JobListTool {
    fn spec(&self) -> ToolSpec {
        spec(
            "job_list",
            "List background jobs with their ids, kinds, statuses, and labels.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            }),
            read_only(),
        )
    }

    fn is_active(&self, context: &aox_tools::ToolScopeContext) -> bool {
        context.jobs_available
    }

    fn execute<'a>(
        &'a self,
        _input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<aox_types::ToolResult, ToolError>> {
        Box::pin(async move {
            let control = match control(&context) {
                Ok(control) => control,
                Err(result) => return Ok(result),
            };
            let jobs = control.list();
            let text = if jobs.is_empty() {
                "(no background jobs)".to_string()
            } else {
                jobs.iter()
                    .map(|job| {
                        let detail = job
                            .status_detail()
                            .map(|detail| format!(", {detail}"))
                            .unwrap_or_default();
                        format!(
                            "{} [{}] {}{} — {}",
                            job.id,
                            job.kind,
                            job.status.as_str(),
                            detail,
                            job.label_line()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let mut result = text_result(&context, text, false);
            result.meta = Some(json!({"jobs": jobs.iter().map(public_job).collect::<Vec<_>>()}));
            Ok(result)
        })
    }
}

pub struct JobKillTool;

impl Tool for JobKillTool {
    fn spec(&self) -> ToolSpec {
        spec(
            "job_kill",
            "Request cancellation of a running background job.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "job_id": {"type": "string"},
                    "reason": {"type": "string"}
                },
                "required": ["job_id"]
            }),
            mutating(),
        )
    }

    fn is_active(&self, context: &aox_tools::ToolScopeContext) -> bool {
        context.jobs_available
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<aox_types::ToolResult, ToolError>> {
        Box::pin(async move {
            let id = parse_job_id(&input)?;
            let control = match control(&context) {
                Ok(control) => control,
                Err(result) => return Ok(result),
            };
            let reason = input.get("reason").and_then(Value::as_str);
            let outcome = match control.kill(id, reason) {
                Ok(outcome) => outcome,
                Err(error) => return Ok(tool_error(&context, error.code, error.message)),
            };
            let view = match control.get(id) {
                Ok(view) => view,
                Err(error) => return Ok(tool_error(&context, error.code, error.message)),
            };
            let text = match outcome {
                JobKillOutcome::Requested => format!("requested cancellation of job {id}"),
                JobKillOutcome::AlreadyFinished => {
                    format!("job {id} had already finished {}", view.status_line())
                }
            };
            let mut result = text_result(&context, text, false);
            result.meta = Some(json!({
                "outcome": outcome.as_str(),
                "job": public_job(&view),
            }));
            Ok(result)
        })
    }
}
