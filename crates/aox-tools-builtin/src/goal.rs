//! Model-facing same-session goal tools.
#![allow(clippy::result_large_err)] // tool errors are built once at the boundary

use std::str::FromStr;

use aox_tools::{GoalControl, Tool, ToolCapabilities, ToolContext, ToolScopeContext, ToolSpec};
use aox_types::{
    goal_block_question, ErrorCode, GoalAuthority, GoalBlockReason, GoalError, GoalId,
    GoalMutation, GoalRef, GoalView, QuestionIntent, QuestionOutcome, ToolResult,
    UserQuestionRequest, GOAL_BLOCK_APPROVE_LABEL, GOAL_BLOCK_MIN_ROUNDS, GOAL_BLOCK_QUESTION_ID,
};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};

use crate::{spec, text_result, tool_error};

const GET_DESCRIPTION: &str =
    "Read the current session goal, including the id and revision that update_goal requires.";

const CREATE_DESCRIPTION: &str = "Create a persisted goal that keeps this session working across automatic continuation rounds. Use it when the direct human request is a long-running objective, even if the user did not say \"goal\"; not for single-turn work.";

const UPDATE_DESCRIPTION: &str = "Update the current goal. edit, pause, and resume require a direct human turn; complete and blocked are also allowed during the exact current goal round. blocked asks the user to confirm before the goal stops.";

fn goal_capabilities() -> ToolCapabilities {
    ToolCapabilities {
        read_only: false,
        concurrency_safe: false,
        destructive: false,
        open_world: false,
    }
}

fn goal_value(view: Option<&GoalView>) -> Value {
    match view {
        None => json!({"goal": null}),
        Some(view) => {
            let mut goal = json!({
                "id": view.id,
                "revision": view.revision,
                "objective": view.objective,
                "phase": view.phase,
                "rounds_started": view.rounds_started,
                "max_goal_rounds": view.max_goal_rounds,
            });
            if let Some(reason) = &view.blocked_reason {
                goal["blocked_reason"] = json!(reason);
            }
            json!({"goal": goal, "activation": view.activation})
        }
    }
}

fn mutation_result(
    context: &ToolContext,
    mutation: GoalMutation,
    suffix: &str,
) -> Result<ToolResult, aox_tools::ToolError> {
    if let Some(sink) = &context.goal_change_sink {
        if let Err(error) = sink.persist(&mutation.change) {
            sink.rollback();
            return Ok(goal_error(context, error));
        }
    }
    let mut text = serde_json::to_string(&goal_value(mutation.view.as_ref()))
        .map_err(|error| aox_tools::ToolError::new(error.to_string()))?;
    if !suffix.is_empty() {
        text.push('\n');
        text.push_str(suffix);
    }
    let change = serde_json::to_value(&mutation.change)
        .map_err(|error| aox_tools::ToolError::new(error.to_string()))?;
    let mut result = text_result(context, text, false);
    result.meta = Some(json!({"goal_change": change}));
    Ok(result)
}

fn replay_result(context: &ToolContext, view: Option<&GoalView>, text: &str) -> ToolResult {
    let value = goal_value(view);
    let json = serde_json::to_string(&value).unwrap_or_else(|_| "{\"goal\":null}".to_string());
    text_result(context, format!("{json}\n{text}"), false)
}

fn require_control(context: &ToolContext) -> Result<&std::sync::Arc<dyn GoalControl>, ToolResult> {
    context.goal_control.as_ref().ok_or_else(|| {
        tool_error(
            context,
            ErrorCode::GoalUnavailable,
            "the goal service is not attached to this session",
        )
    })
}

fn require_direct_human(context: &ToolContext) -> Result<(), ToolResult> {
    if context.goal_authority == GoalAuthority::DirectHuman {
        Ok(())
    } else {
        Err(tool_error(
            context,
            ErrorCode::GoalInvalid,
            "this goal operation requires a direct human turn on a top-level agent",
        ))
    }
}

fn completion_authority(context: &ToolContext, view: &GoalView) -> Result<(), ToolResult> {
    match &context.goal_authority {
        GoalAuthority::DirectHuman => Ok(()),
        GoalAuthority::GoalRound {
            goal_id,
            revision,
            round,
        } if *goal_id == view.id && *revision == view.revision && *round == view.rounds_started => {
            Ok(())
        }
        _ => Err(tool_error(
            context,
            ErrorCode::GoalInvalid,
            "complete and blocked require a direct human turn or the exact current goal round",
        )),
    }
}

fn goal_error(context: &ToolContext, error: GoalError) -> ToolResult {
    tool_error(context, error.code, error.message)
}

fn optional_objective(context: &ToolContext, input: &Value) -> Result<Option<String>, ToolResult> {
    match input.get("objective") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) if value.trim().is_empty() => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.trim().to_string())),
        Some(_) => Err(tool_error(
            context,
            ErrorCode::GoalInvalid,
            "objective must be a string",
        )),
    }
}

fn optional_rounds(context: &ToolContext, input: &Value) -> Result<Option<u32>, ToolResult> {
    match input.get("max_goal_rounds") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => {
            let Some(value) = number.as_u64() else {
                return Err(tool_error(
                    context,
                    ErrorCode::GoalInvalid,
                    "max_goal_rounds must be a positive integer",
                ));
            };
            if value == 0 {
                return Ok(None);
            }
            u32::try_from(value).map(Some).map_err(|_| {
                tool_error(
                    context,
                    ErrorCode::GoalInvalid,
                    "max_goal_rounds is too large",
                )
            })
        }
        Some(_) => Err(tool_error(
            context,
            ErrorCode::GoalInvalid,
            "max_goal_rounds must be a positive integer",
        )),
    }
}

fn goal_ref(context: &ToolContext, input: &Value) -> Result<GoalRef, ToolResult> {
    let goal_id = input
        .get("goal_id")
        .and_then(Value::as_str)
        .ok_or_else(|| tool_error(context, ErrorCode::GoalInvalid, "goal_id is required"))?;
    let id = GoalId::from_str(goal_id).map_err(|_| {
        tool_error(
            context,
            ErrorCode::GoalInvalid,
            "goal_id must be the id returned by get_goal",
        )
    })?;
    let revision = input
        .get("revision")
        .and_then(Value::as_u64)
        .filter(|revision| *revision > 0 && *revision <= u64::from(u32::MAX))
        .ok_or_else(|| {
            tool_error(
                context,
                ErrorCode::GoalInvalid,
                "revision must be the positive revision returned by get_goal",
            )
        })? as u32;
    Ok(GoalRef { id, revision })
}

pub struct GetGoalTool;

impl Tool for GetGoalTool {
    fn spec(&self) -> ToolSpec {
        spec(
            "get_goal",
            GET_DESCRIPTION,
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {}
            }),
            ToolCapabilities {
                read_only: true,
                concurrency_safe: true,
                destructive: false,
                open_world: false,
            },
        )
    }

    fn is_active(&self, context: &ToolScopeContext) -> bool {
        context.goal_available
    }

    fn execute<'a>(
        &'a self,
        _input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, aox_tools::ToolError>> {
        Box::pin(async move {
            let control = match require_control(&context) {
                Ok(control) => control,
                Err(result) => return Ok(result),
            };
            let json = serde_json::to_string(&goal_value(control.view().as_ref()))
                .map_err(|error| aox_tools::ToolError::new(error.to_string()))?;
            Ok(text_result(&context, json, false))
        })
    }
}

pub struct CreateGoalTool;

impl Tool for CreateGoalTool {
    fn spec(&self) -> ToolSpec {
        spec(
            "create_goal",
            CREATE_DESCRIPTION,
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "objective": {
                        "type": "string",
                        "description": "The concrete completion objective inferred from the direct human request."
                    },
                    "max_goal_rounds": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "Optional limit on automatic continuation rounds."
                    }
                },
                "required": ["objective"]
            }),
            goal_capabilities(),
        )
    }

    fn is_active(&self, context: &ToolScopeContext) -> bool {
        context.goal_available
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, aox_tools::ToolError>> {
        Box::pin(async move {
            let control = match require_control(&context) {
                Ok(control) => control,
                Err(result) => return Ok(result),
            };
            if let Err(result) = require_direct_human(&context) {
                return Ok(result);
            }
            let objective = match input.get("objective").and_then(Value::as_str) {
                Some(objective) => objective,
                None => {
                    return Ok(tool_error(
                        &context,
                        ErrorCode::GoalInvalid,
                        "objective is required",
                    ));
                }
            };
            let max_goal_rounds = match optional_rounds(&context, &input) {
                Ok(value) => value,
                Err(_) => {
                    return Ok(tool_error(
                        &context,
                        ErrorCode::GoalInvalid,
                        "max_goal_rounds must be a positive integer",
                    ));
                }
            };
            match control.create(objective, max_goal_rounds) {
                Ok(mutation) => mutation_result(&context, mutation, ""),
                Err(error) => Ok(goal_error(&context, error)),
            }
        })
    }
}

pub struct UpdateGoalTool;

impl Tool for UpdateGoalTool {
    fn is_interactive(&self) -> bool {
        true
    }

    fn spec(&self) -> ToolSpec {
        spec(
            "update_goal",
            UPDATE_DESCRIPTION,
            json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "goal_id": {"type": "string", "description": "Exact id returned by get_goal."},
                    "revision": {"type": "integer", "minimum": 1, "description": "Exact revision returned by get_goal."},
                    "action": {
                        "type": "string",
                        "enum": ["edit", "pause", "resume", "complete", "blocked"],
                        "description": "The lifecycle action."
                    },
                    "objective": {"type": "string", "description": "Replacement objective; valid only with edit."},
                    "max_goal_rounds": {"type": "integer", "minimum": 1, "description": "Replacement cap; valid only with edit."},
                    "blocked_reason": {"type": "string", "description": "Required with blocked: the concrete condition that persists across rounds."}
                },
                "required": ["goal_id", "revision", "action"]
            }),
            goal_capabilities(),
        )
    }

    fn is_active(&self, context: &ToolScopeContext) -> bool {
        context.goal_available
    }

    fn execute<'a>(
        &'a self,
        input: Value,
        context: ToolContext,
    ) -> BoxFuture<'a, Result<ToolResult, aox_tools::ToolError>> {
        Box::pin(async move {
            let control = match require_control(&context) {
                Ok(control) => control,
                Err(result) => return Ok(result),
            };
            let reference = match goal_ref(&context, &input) {
                Ok(reference) => reference,
                Err(result) => return Ok(result),
            };
            let action = match input.get("action").and_then(Value::as_str) {
                Some(action) => action,
                None => {
                    return Ok(tool_error(
                        &context,
                        ErrorCode::GoalInvalid,
                        "action is required",
                    ));
                }
            };
            let Some(view) = control.view() else {
                return Ok(tool_error(
                    &context,
                    ErrorCode::GoalNotFound,
                    "no goal is currently set",
                ));
            };
            match action {
                "edit" => {
                    if let Err(result) = require_direct_human(&context) {
                        return Ok(result);
                    }
                    let objective = match optional_objective(&context, &input) {
                        Ok(value) => value,
                        Err(result) => return Ok(result),
                    };
                    let max_goal_rounds = match optional_rounds(&context, &input) {
                        Ok(value) => value,
                        Err(result) => return Ok(result),
                    };
                    if objective.is_none() && max_goal_rounds.is_none() {
                        return Ok(tool_error(
                            &context,
                            ErrorCode::GoalInvalid,
                            "edit requires objective and/or max_goal_rounds",
                        ));
                    }
                    match control.edit(reference, objective.as_deref(), max_goal_rounds) {
                        Ok(mutation) => mutation_result(&context, mutation, ""),
                        Err(error) => Ok(goal_error(&context, error)),
                    }
                }
                "pause" => {
                    if let Err(result) = require_direct_human(&context) {
                        return Ok(result);
                    }
                    match control.pause(reference) {
                        Ok(mutation) => mutation_result(&context, mutation, ""),
                        Err(error) => Ok(goal_error(&context, error)),
                    }
                }
                "resume" => {
                    if let Err(result) = require_direct_human(&context) {
                        return Ok(result);
                    }
                    if view.phase == aox_types::GoalPhase::Paused {
                        return Ok(tool_error(
                            &context,
                            ErrorCode::GoalInvalid,
                            "the model cannot resume a paused goal; the user must run /goal resume",
                        ));
                    }
                    match control.resume(reference) {
                        Ok(mutation) => mutation_result(&context, mutation, ""),
                        Err(error) => Ok(goal_error(&context, error)),
                    }
                }
                "complete" => {
                    if let Err(result) = completion_authority(&context, &view) {
                        return Ok(result);
                    }
                    match control.complete(reference) {
                        Ok(mutation) => mutation_result(
                            &context,
                            mutation,
                            "The goal is complete. Write the closing message to the user now: state the outcome and the evidence, then stop. Do not call more tools in this run.",
                        ),
                        Err(error) => Ok(goal_error(&context, error)),
                    }
                }
                "blocked" => {
                    if let Err(result) = completion_authority(&context, &view) {
                        return Ok(result);
                    }
                    let reason = match input
                        .get("blocked_reason")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|reason| !reason.is_empty())
                    {
                        Some(reason) => reason.to_string(),
                        None => {
                            return Ok(tool_error(
                                &context,
                                ErrorCode::GoalInvalid,
                                "blocked_reason is required with action blocked",
                            ));
                        }
                    };
                    if matches!(context.goal_authority, GoalAuthority::GoalRound { .. })
                        && view.rounds_started < GOAL_BLOCK_MIN_ROUNDS
                    {
                        return Ok(tool_error(
                            &context,
                            ErrorCode::GoalInvalid,
                            format!(
                                "blocked requires at least {GOAL_BLOCK_MIN_ROUNDS} goal rounds; current round is {}",
                                view.rounds_started
                            ),
                        ));
                    }
                    match confirm_block(&context, &reason).await {
                        BlockConfirmation::Approved => {
                            match control.block(
                                reference,
                                GoalBlockReason {
                                    code: "model-reported".to_string(),
                                    message: reason,
                                },
                            ) {
                                Ok(mutation) => mutation_result(
                                    &context,
                                    mutation,
                                    "The goal is blocked and automatic continuation stopped. Write the closing message to the user now: state the concrete blocker and what you tried, then stop. Do not call more tools in this run.",
                                ),
                                Err(error) => Ok(goal_error(&context, error)),
                            }
                        }
                        BlockConfirmation::Declined(text) => {
                            Ok(replay_result(&context, Some(&view), &text))
                        }
                        BlockConfirmation::Unavailable(text) => Ok(tool_error(
                            &context,
                            ErrorCode::QuestionUnavailable,
                            text,
                        )),
                        BlockConfirmation::Invalid(text) => Ok(tool_error(
                            &context,
                            ErrorCode::InvalidInput,
                            text,
                        )),
                    }
                }
                other => Ok(tool_error(
                    &context,
                    ErrorCode::GoalInvalid,
                    format!(
                        "unknown goal action \"{other}\"; expected edit, pause, resume, complete or blocked"
                    ),
                )),
            }
        })
    }
}

enum BlockConfirmation {
    Approved,
    Declined(String),
    Unavailable(String),
    Invalid(String),
}

async fn confirm_block(context: &ToolContext, reason: &str) -> BlockConfirmation {
    let Some(gate) = &context.question_gate else {
        return BlockConfirmation::Unavailable(
            "no answerer is available for the goal blocker confirmation".to_string(),
        );
    };
    let request = UserQuestionRequest {
        call_id: context.call_id.clone(),
        intent: QuestionIntent::Approval,
        detail: Some(reason.to_string()),
        questions: vec![goal_block_question(reason)],
    };
    match gate.ask(&request, &context.cancel).await {
        QuestionOutcome::Answered(batch) => match batch.validate(&request.questions) {
            Ok(()) => {
                let approved = batch
                    .answers
                    .iter()
                    .find(|answer| answer.id == GOAL_BLOCK_QUESTION_ID)
                    .is_some_and(|answer| {
                        answer.custom.as_deref().is_none_or(str::is_empty)
                            && answer
                                .selected
                                .iter()
                                .any(|label| label == GOAL_BLOCK_APPROVE_LABEL)
                    });
                if approved {
                    BlockConfirmation::Approved
                } else {
                    BlockConfirmation::Declined(
                        "The user declined to block the goal; keep working.".to_string(),
                    )
                }
            }
            Err(error) => {
                BlockConfirmation::Invalid(format!("invalid blocker confirmation: {error}"))
            }
        },
        QuestionOutcome::Cancelled => BlockConfirmation::Declined(
            "The blocker confirmation was cancelled; the goal remains active.".to_string(),
        ),
        QuestionOutcome::Unavailable => BlockConfirmation::Unavailable(
            "no answerer is available for the goal blocker confirmation".to_string(),
        ),
    }
}

#[cfg(test)]
#[path = "goal_tests.rs"]
mod tests;
