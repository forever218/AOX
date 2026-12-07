use std::sync::Arc;

use aox_goal::GoalService;
use aox_tools::{QuestionGate, Tool, ToolContext};
use aox_types::{
    GoalAuthority, GoalChange, GoalOperation, GoalPhase, QuestionOutcome, ToolCallId, UserAnswer,
    UserAnswerBatch, GOAL_BLOCK_APPROVE_LABEL, GOAL_BLOCK_DECLINE_LABEL, GOAL_BLOCK_QUESTION_ID,
};
use futures_util::future::BoxFuture;
use serde_json::json;

use super::{CreateGoalTool, GetGoalTool, UpdateGoalTool};

#[derive(Debug)]
struct FixedGate(QuestionOutcome);

impl QuestionGate for FixedGate {
    fn ask<'a>(
        &'a self,
        _request: &'a aox_types::UserQuestionRequest,
        _cancel: &'a aox_tools::CancellationToken,
    ) -> BoxFuture<'a, QuestionOutcome> {
        let outcome = self.0.clone();
        Box::pin(async move { outcome })
    }
}

fn context(
    service: &Arc<GoalService>,
    authority: GoalAuthority,
    gate: Option<QuestionOutcome>,
) -> ToolContext {
    let context = ToolContext::new(ToolCallId::new("call-goal").unwrap(), ".")
        .with_goal_control(service.clone())
        .with_goal_authority(authority);
    match gate {
        Some(outcome) => context.with_question_gate(Arc::new(FixedGate(outcome))),
        None => context,
    }
}

fn block_answer(label: &str) -> QuestionOutcome {
    QuestionOutcome::Answered(UserAnswerBatch {
        answers: vec![UserAnswer {
            id: GOAL_BLOCK_QUESTION_ID.to_string(),
            selected: vec![label.to_string()],
            custom: None,
        }],
    })
}

fn update_input(view: &aox_types::GoalView, action: &str) -> serde_json::Value {
    json!({
        "goal_id": view.id.to_string(),
        "revision": view.revision,
        "action": action
    })
}

fn operation(result: &aox_types::ToolResult) -> Option<GoalOperation> {
    result
        .meta
        .as_ref()
        .and_then(|meta| meta.get("goal_change"))
        .and_then(|change| serde_json::from_value::<GoalChange>(change.clone()).ok())
        .map(|change| change.operation())
}

#[tokio::test]
async fn get_goal_is_null_before_creation() {
    let service = Arc::new(GoalService::empty());
    let result = GetGoalTool
        .execute(
            json!({}),
            context(&service, GoalAuthority::DirectHuman, None),
        )
        .await
        .unwrap();
    assert!(!result.is_error);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&result.text_content()).unwrap(),
        json!({"goal": null})
    );
}

#[tokio::test]
async fn create_goal_round_trips_a_durable_change() {
    let service = Arc::new(GoalService::empty());
    let result = CreateGoalTool
        .execute(
            json!({"objective": "  ship the migration  ", "max_goal_rounds": 8}),
            context(&service, GoalAuthority::DirectHuman, None),
        )
        .await
        .unwrap();
    assert!(!result.is_error, "{}", result.text_content());
    assert_eq!(operation(&result), Some(GoalOperation::Create));
    let view = service.view().unwrap();
    assert_eq!(view.objective, "ship the migration");
    assert_eq!(view.max_goal_rounds, 8);
    assert!(result.text_content().contains("\"activation\":\"armed\""));

    let second = CreateGoalTool
        .execute(
            json!({"objective": "another"}),
            context(&service, GoalAuthority::DirectHuman, None),
        )
        .await
        .unwrap();
    assert!(second.is_error);
    assert_eq!(
        second
            .error
            .as_ref()
            .and_then(aox_types::ToolErrorInfo::error_code),
        Some(aox_types::ErrorCode::GoalAlreadyExists)
    );
}

#[tokio::test]
async fn create_requires_a_direct_human_turn() {
    let service = Arc::new(GoalService::empty());
    let result = CreateGoalTool
        .execute(
            json!({"objective": "ship"}),
            context(&service, GoalAuthority::None, None),
        )
        .await
        .unwrap();
    assert!(result.is_error);
    assert!(result.text_content().contains("direct human"));
}

#[tokio::test]
async fn update_round_trips_edit_pause_resume_and_complete() {
    let service = Arc::new(GoalService::empty());
    let created = CreateGoalTool
        .execute(
            json!({"objective": "ship"}),
            context(&service, GoalAuthority::DirectHuman, None),
        )
        .await
        .unwrap();
    assert_eq!(operation(&created), Some(GoalOperation::Create));
    let view = service.view().unwrap();

    let edited = UpdateGoalTool
        .execute(
            json!({
                "goal_id": view.id.to_string(),
                "revision": view.revision,
                "action": "edit",
                "objective": "ship it"
            }),
            context(&service, GoalAuthority::DirectHuman, None),
        )
        .await
        .unwrap();
    assert_eq!(operation(&edited), Some(GoalOperation::Edit));
    let view = service.view().unwrap();
    assert_eq!(view.objective, "ship it");

    let paused = UpdateGoalTool
        .execute(
            update_input(&view, "pause"),
            context(&service, GoalAuthority::DirectHuman, None),
        )
        .await
        .unwrap();
    assert_eq!(operation(&paused), Some(GoalOperation::Pause));
    let view = service.view().unwrap();
    assert_eq!(view.phase, GoalPhase::Paused);

    let rejected = UpdateGoalTool
        .execute(
            update_input(&view, "resume"),
            context(&service, GoalAuthority::DirectHuman, None),
        )
        .await
        .unwrap();
    assert!(rejected.is_error);
    assert!(rejected
        .text_content()
        .contains("user must run /goal resume"));
}

#[tokio::test]
async fn the_stale_revision_is_rejected() {
    let service = Arc::new(GoalService::empty());
    let view = service.create("ship", None).unwrap().view.unwrap();
    service
        .edit(view.reference(), Some("changed"), None)
        .unwrap();
    let result = UpdateGoalTool
        .execute(
            update_input(&view, "pause"),
            context(&service, GoalAuthority::DirectHuman, None),
        )
        .await
        .unwrap();
    assert!(result.is_error);
    assert_eq!(
        result
            .error
            .as_ref()
            .and_then(aox_types::ToolErrorInfo::error_code),
        Some(aox_types::ErrorCode::GoalStaleRevision)
    );
}

#[tokio::test]
async fn blocked_requires_user_confirmation_and_stops_the_goal() {
    let service = Arc::new(GoalService::empty());
    let view = service.create("ship", None).unwrap().view.unwrap();
    let mut input = update_input(&view, "blocked");
    input["blocked_reason"] = json!("the provider is unavailable");

    let declined = UpdateGoalTool
        .execute(
            input.clone(),
            context(
                &service,
                GoalAuthority::DirectHuman,
                Some(block_answer(GOAL_BLOCK_DECLINE_LABEL)),
            ),
        )
        .await
        .unwrap();
    assert!(!declined.is_error);
    assert!(declined.meta.is_none(), "declining records no change");
    assert!(declined.text_content().contains("declined"));
    assert_eq!(service.view().unwrap().phase, GoalPhase::Active);

    let approved = UpdateGoalTool
        .execute(
            input,
            context(
                &service,
                GoalAuthority::DirectHuman,
                Some(block_answer(GOAL_BLOCK_APPROVE_LABEL)),
            ),
        )
        .await
        .unwrap();
    assert_eq!(operation(&approved), Some(GoalOperation::Block));
    let view = service.view().unwrap();
    assert_eq!(view.phase, GoalPhase::Blocked);
    assert_eq!(
        view.blocked_reason.unwrap().message,
        "the provider is unavailable"
    );
}

#[tokio::test]
async fn a_goal_round_needs_three_rounds_and_may_complete() {
    let service = Arc::new(GoalService::empty());
    let view = service.create("ship", Some(4)).unwrap().view.unwrap();
    service.record_round(view.id, 1, 1).unwrap();
    let view = service.view().unwrap();
    let mut input = update_input(&view, "blocked");
    input["blocked_reason"] = json!("same failure every round");
    let early = UpdateGoalTool
        .execute(
            input.clone(),
            context(
                &service,
                GoalAuthority::GoalRound {
                    goal_id: view.id,
                    revision: view.revision,
                    round: 1,
                },
                Some(block_answer(GOAL_BLOCK_APPROVE_LABEL)),
            ),
        )
        .await
        .unwrap();
    assert!(early.is_error);
    assert!(early.text_content().contains("at least 3"));

    service.record_round(view.id, view.revision, 2).unwrap();
    service.record_round(view.id, view.revision, 3).unwrap();
    let view = service.view().unwrap();
    assert_eq!(view.rounds_started, 3);
    input = update_input(&view, "blocked");
    input["blocked_reason"] = json!("same failure every round");
    let blocked = UpdateGoalTool
        .execute(
            input,
            context(
                &service,
                GoalAuthority::GoalRound {
                    goal_id: view.id,
                    revision: view.revision,
                    round: 3,
                },
                Some(block_answer(GOAL_BLOCK_APPROVE_LABEL)),
            ),
        )
        .await
        .unwrap();
    assert_eq!(operation(&blocked), Some(GoalOperation::Block));

    let service = Arc::new(GoalService::empty());
    let view = service.create("ship", Some(4)).unwrap().view.unwrap();
    service.record_round(view.id, 1, 1).unwrap();
    let view = service.view().unwrap();
    let completed = UpdateGoalTool
        .execute(
            update_input(&view, "complete"),
            context(
                &service,
                GoalAuthority::GoalRound {
                    goal_id: view.id,
                    revision: view.revision,
                    round: 1,
                },
                None,
            ),
        )
        .await
        .unwrap();
    assert_eq!(operation(&completed), Some(GoalOperation::Complete));
    assert!(completed
        .text_content()
        .contains("Write the closing message"));
}

#[derive(Debug)]
struct FailingGoalSink {
    service: Arc<GoalService>,
}

impl aox_tools::GoalChangeSink for FailingGoalSink {
    fn persist(&self, _change: &GoalChange) -> Result<(), aox_types::GoalError> {
        Err(aox_types::GoalError::new(
            aox_types::ErrorCode::SessionWrite,
            "simulated disk full",
        ))
    }

    fn rollback(&self) {
        self.service.resync(&[]);
    }
}

#[tokio::test]
async fn goal_change_sink_failure_rolls_back_service_state() {
    let service = Arc::new(GoalService::empty());
    let sink = Arc::new(FailingGoalSink {
        service: service.clone(),
    });
    let ctx = context(&service, GoalAuthority::DirectHuman, None).with_goal_change_sink(sink);
    let result = CreateGoalTool
        .execute(json!({"objective": "should rollback"}), ctx)
        .await
        .unwrap();
    assert!(result.is_error);
    assert_eq!(
        result.error.as_ref().and_then(|e| e.error_code()),
        Some(aox_types::ErrorCode::SessionWrite)
    );
    assert!(
        service.view().is_none(),
        "failed persist must roll back GoalService"
    );
}
