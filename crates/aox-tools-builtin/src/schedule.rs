//! Model-facing durable schedule controls.
#![allow(clippy::result_large_err)] // tool errors are built once at the boundary

use std::sync::Arc;

use aox_tools::{ScheduleControl, Tool, ToolContext, ToolError, ToolSpec};
use aox_types::{
    ErrorCode, ScheduleCreateRequest, ScheduleId, SchedulePatch, ScheduleTargetRequest,
    ScheduleTiming, ScheduleView, ToolResult,
};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};

use crate::{mutating, read_only, spec, text_result, tool_error};

fn control(context: &ToolContext) -> Result<Arc<dyn ScheduleControl>, ToolResult> {
    context.schedule_control.clone().ok_or_else(|| {
        tool_error(
            context,
            ErrorCode::ScheduleUnavailable,
            "no schedule service is attached",
        )
    })
}

fn parse_id(input: &Value) -> Result<ScheduleId, ToolError> {
    let raw = input
        .get("schedule_id")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            ToolError::new("missing string field 'schedule_id'")
                .with_code(ErrorCode::InvalidArguments)
        })?;
    raw.parse::<ScheduleId>().map_err(|_| {
        ToolError::new(format!("invalid schedule_id: {raw}")).with_code(ErrorCode::InvalidArguments)
    })
}

fn parse_timing(value: &Value) -> Result<ScheduleTiming, ToolError> {
    serde_json::from_value(value.clone()).map_err(|error| {
        ToolError::new(format!("invalid timing: {error}")).with_code(ErrorCode::InvalidArguments)
    })
}

fn parse_target(value: &Value) -> Result<ScheduleTargetRequest, ToolError> {
    serde_json::from_value(value.clone()).map_err(|error| {
        ToolError::new(format!("invalid target: {error}")).with_code(ErrorCode::InvalidArguments)
    })
}

fn render_view(context: &ToolContext, action: &str, view: &ScheduleView) -> ToolResult {
    let json = serde_json::to_string_pretty(view).unwrap_or_else(|_| "{}".to_string());
    let mut result = text_result(
        context,
        format!(
            "{action} scheduled task {} ({}), next {} -> {}.\n{json}",
            view.id,
            view.status.as_str(),
            view.scheduled_at,
            view.target.summary()
        ),
        false,
    );
    result.meta = Some(json!({
        "schedule": serde_json::to_value(view).unwrap_or(Value::Null),
    }));
    result
}

pub struct ScheduleCreateTool;

impl Tool for ScheduleCreateTool {
    fn spec(&self) -> ToolSpec {
        spec(
            "schedule_create",
            "Create a durable task that delivers an instruction at a time or on a recurrence. The target defaults to the current session.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "title": {"type": "string"},
                    "prompt": {"type": "string"},
                    "timing": {
                        "type": "object",
                        "description": "One of: {kind:after,after_seconds}, {kind:at,at:RFC3339}, {kind:every,every_seconds>=60}, {kind:daily,time,time_zone}, {kind:weekly,time,time_zone,weekdays}, {kind:cron,expression,time_zone}, {kind:rrule,rrule}."
                    },
                    "target": {
                        "type": "object",
                        "description": "{kind:session,session_id}, {kind:new_once,cwd?}, or {kind:new,cwd?}."
                    }
                },
                "required": ["title", "prompt", "timing"]
            }),
            mutating(),
        )
    }

    fn is_active(&self, context: &aox_tools::ToolScopeContext) -> bool {
        context.schedules_available
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let control = match control(&context) {
                Ok(control) => control,
                Err(result) => return Ok(result),
            };
            let title = input
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let prompt = input
                .get("prompt")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let timing = match parse_timing(input.get("timing").unwrap_or(&Value::Null)) {
                Ok(timing) => timing,
                Err(error) => return Ok(tool_error(&context, error.code, error.message)),
            };
            let target = match input.get("target") {
                Some(value) if !value.is_null() => match parse_target(value) {
                    Ok(target) => Some(target),
                    Err(error) => return Ok(tool_error(&context, error.code, error.message)),
                },
                _ => None,
            };
            let request = ScheduleCreateRequest {
                title: title.to_string(),
                prompt: prompt.to_string(),
                timing,
                target,
            };
            match control.create(request, context.session_id) {
                Ok(view) => Ok(render_view(&context, "created", &view)),
                Err(error) => Ok(tool_error(&context, error.code, error.message)),
            }
        })
    }
}

pub struct ScheduleListTool;

impl Tool for ScheduleListTool {
    fn spec(&self) -> ToolSpec {
        spec(
            "schedule_list",
            "List durable scheduled tasks with their next occurrence, status, and target.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "active": {"type": "boolean"}
                }
            }),
            read_only(),
        )
    }

    fn is_active(&self, context: &aox_tools::ToolScopeContext) -> bool {
        context.schedules_available
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let control = match control(&context) {
                Ok(control) => control,
                Err(result) => return Ok(result),
            };
            let active = input.get("active").and_then(Value::as_bool);
            let tasks = match control.list_result() {
                Ok(tasks) => tasks,
                Err(error) => return Ok(tool_error(&context, error.code, error.message)),
            };
            let tasks = tasks
                .into_iter()
                .filter(|task| {
                    active.is_none_or(|active| {
                        (task.status == aox_types::ScheduleStatus::Active) == active
                    })
                })
                .collect::<Vec<_>>();
            let text = if tasks.is_empty() {
                "(no scheduled tasks)".to_string()
            } else {
                tasks
                    .iter()
                    .map(|task| {
                        format!(
                            "{} [{}] {} — next {} -> {}",
                            task.id,
                            task.status.as_str(),
                            task.title,
                            task.scheduled_at,
                            task.target.summary()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let mut result = text_result(&context, text, false);
            result.meta = Some(json!({
                "schedules": tasks
                    .iter()
                    .map(|task| serde_json::to_value(task).unwrap_or(Value::Null))
                    .collect::<Vec<_>>(),
            }));
            Ok(result)
        })
    }
}

pub struct ScheduleEditTool;

impl Tool for ScheduleEditTool {
    fn spec(&self) -> ToolSpec {
        spec(
            "schedule_edit",
            "Update or delete a durable scheduled task. Pass the revision you read to detect concurrent changes.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "schedule_id": {"type": "string"},
                    "action": {"type": "string", "enum": ["update", "delete"]},
                    "title": {"type": "string"},
                    "prompt": {"type": "string"},
                    "timing": {"type": "object"},
                    "target": {"type": "object"},
                    "active": {"type": "boolean"},
                    "expected_updated_at_ms": {"type": "integer"}
                },
                "required": ["schedule_id", "action"]
            }),
            mutating(),
        )
    }

    fn is_active(&self, context: &aox_tools::ToolScopeContext) -> bool {
        context.schedules_available
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, ToolError>> {
        Box::pin(async move {
            let id = match parse_id(&input) {
                Ok(id) => id,
                Err(error) => return Ok(tool_error(&context, error.code, error.message)),
            };
            let control = match control(&context) {
                Ok(control) => control,
                Err(result) => return Ok(result),
            };
            let expected = input.get("expected_updated_at_ms").and_then(Value::as_i64);
            let action = input.get("action").and_then(Value::as_str).unwrap_or("");
            if action == "delete" {
                return match control.delete(id, expected) {
                    Ok(()) => Ok(text_result(
                        &context,
                        format!("deleted scheduled task {id}"),
                        false,
                    )),
                    Err(error) => Ok(tool_error(&context, error.code, error.message)),
                };
            }
            if action != "update" {
                return Ok(tool_error(
                    &context,
                    ErrorCode::InvalidArguments,
                    "action must be update or delete",
                ));
            }
            let timing = match input.get("timing") {
                Some(value) if !value.is_null() => match parse_timing(value) {
                    Ok(timing) => Some(timing),
                    Err(error) => return Ok(tool_error(&context, error.code, error.message)),
                },
                _ => None,
            };
            let target = match input.get("target") {
                Some(value) if !value.is_null() => match parse_target(value) {
                    Ok(target) => Some(target),
                    Err(error) => return Ok(tool_error(&context, error.code, error.message)),
                },
                _ => None,
            };
            let patch = SchedulePatch {
                title: input
                    .get("title")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                prompt: input
                    .get("prompt")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                timing,
                target,
                active: input.get("active").and_then(Value::as_bool),
            };
            match control.edit(id, patch, expected) {
                Ok(view) => Ok(render_view(&context, "updated", &view)),
                Err(error) => Ok(tool_error(&context, error.code, error.message)),
            }
        })
    }
}
