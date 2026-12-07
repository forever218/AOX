use aox_goal::{GoalProjection, GoalService, GoalState};
use aox_session::{NewSessionEvent, Projection, SessionEvent, SessionEventData};
use aox_types::{
    ContentBlock, ErrorCode, EventSeq, GoalActivation, GoalBlockReason, GoalChange, GoalId,
    GoalOperation, GoalPhase, Message, MessageRole, MessageSource, DEFAULT_MAX_GOAL_ROUNDS,
};
use serde_json::json;

fn event(seq: u64, data: SessionEventData) -> SessionEvent {
    SessionEvent::materialize_at(
        NewSessionEvent::new(data),
        EventSeq::new(seq),
        1_700_000_000_000,
    )
}

fn change_event(seq: u64, change: &GoalChange) -> SessionEvent {
    event(
        seq,
        SessionEventData::GoalChange {
            change: change.clone(),
        },
    )
}

fn round_event(seq: u64, goal_id: GoalId, revision: u32, round: u32) -> SessionEvent {
    event(
        seq,
        SessionEventData::UserMessage {
            message: Message::new(
                MessageRole::User,
                MessageSource::Goal {
                    goal_id,
                    revision,
                    round,
                },
                vec![ContentBlock::text("goal round")],
            ),
        },
    )
}

fn block(reason: &str) -> GoalBlockReason {
    GoalBlockReason {
        code: "model-reported".to_string(),
        message: reason.to_string(),
    }
}

#[test]
fn create_uses_the_default_cap_and_arms() {
    let service = GoalService::empty();
    let created = service.create("ship the migration", None).unwrap();
    let view = created.view.expect("created view");
    assert_eq!(view.phase, GoalPhase::Active);
    assert_eq!(view.revision, 1);
    assert_eq!(view.max_goal_rounds, DEFAULT_MAX_GOAL_ROUNDS);
    assert_eq!(view.rounds_started, 0);
    assert_eq!(view.activation, GoalActivation::Armed);
    assert_eq!(created.change.operation(), GoalOperation::Create);
    assert_eq!(service.view().unwrap(), view);
    assert_eq!(service.failure(), None);
}

#[test]
fn a_second_non_complete_goal_is_rejected() {
    let service = GoalService::empty();
    let created = service.create("first", None).unwrap();
    let error = service.create("second", None).unwrap_err();
    assert_eq!(error.code, ErrorCode::GoalAlreadyExists);

    let view = created.view.unwrap();
    service.complete(view.reference()).unwrap();
    let replacement = service.create("second", Some(4)).unwrap().view.unwrap();
    assert_eq!(replacement.max_goal_rounds, 4);
    assert_ne!(replacement.id, view.id, "a replacement gets a fresh id");
}

#[test]
fn stale_revisions_are_rejected() {
    let service = GoalService::empty();
    let view = service.create("work", None).unwrap().view.unwrap();
    service
        .edit(view.reference(), Some("revised"), None)
        .unwrap();
    let error = service
        .pause(view.reference())
        .expect_err("the original ref is stale");
    assert_eq!(error.code, ErrorCode::GoalStaleRevision);
}

#[test]
fn lifecycle_transitions_and_activation_are_consistent() {
    let service = GoalService::empty();
    let view = service.create("work", None).unwrap().view.unwrap();
    assert_eq!(view.activation, GoalActivation::Armed);

    let paused = service.pause(view.reference()).unwrap().view.unwrap();
    assert_eq!(paused.phase, GoalPhase::Paused);
    assert_eq!(paused.activation, GoalActivation::Disarmed);

    let resumed = service.resume(paused.reference()).unwrap().view.unwrap();
    assert_eq!(resumed.phase, GoalPhase::Active);
    assert_eq!(resumed.activation, GoalActivation::Armed);

    let blocked = service
        .block(resumed.reference(), block("provider unavailable"))
        .unwrap()
        .view
        .unwrap();
    assert_eq!(blocked.phase, GoalPhase::Blocked);
    assert_eq!(
        blocked.blocked_reason.as_ref().unwrap().message,
        "provider unavailable"
    );
    assert_eq!(blocked.activation, GoalActivation::Disarmed);

    let resumed = service.resume(blocked.reference()).unwrap().view.unwrap();
    assert_eq!(resumed.phase, GoalPhase::Active);
    assert!(
        resumed.blocked_reason.is_none(),
        "resume clears the blocker"
    );

    let complete = service.complete(resumed.reference()).unwrap().view.unwrap();
    assert_eq!(complete.phase, GoalPhase::Complete);
    assert_eq!(complete.activation, GoalActivation::Disarmed);
    assert_eq!(
        service.complete(complete.reference()).unwrap_err().code,
        ErrorCode::GoalInvalid
    );

    let cleared = service.clear(complete.reference()).unwrap();
    assert_eq!(cleared.change.operation(), GoalOperation::Clear);
    assert!(cleared.view.is_none());
    assert!(service.view().is_none());
}

#[test]
fn an_edit_changes_definition_without_changing_phase() {
    let service = GoalService::empty();
    let view = service.create("work", Some(5)).unwrap().view.unwrap();
    let edited = service
        .edit(view.reference(), Some("  refined  "), Some(8))
        .unwrap()
        .view
        .unwrap();
    assert_eq!(edited.objective, "refined");
    assert_eq!(edited.max_goal_rounds, 8);
    assert_eq!(edited.phase, GoalPhase::Active);
    assert_eq!(edited.revision, 2);
    assert_eq!(
        service
            .edit(edited.reference(), None, None)
            .unwrap_err()
            .code,
        ErrorCode::GoalInvalid
    );
}

#[test]
fn rounds_are_sequential_and_the_cap_blocks_resume() {
    let service = GoalService::empty();
    let view = service.create("work", Some(1)).unwrap().view.unwrap();
    service.record_round(view.id, 1, 1).unwrap();
    assert_eq!(service.view().unwrap().rounds_started, 1);
    service.record_round(view.id, 1, 1).unwrap();
    assert_eq!(service.view().unwrap().rounds_started, 1);
    let error = service.record_round(view.id, 1, 3).unwrap_err();
    assert_eq!(error.code, ErrorCode::GoalStateCorrupt);
    assert!(service.failure().is_some());

    let service = GoalService::empty();
    let view = service.create("work", Some(1)).unwrap().view.unwrap();
    service.record_round(view.id, 1, 1).unwrap();
    let paused = service.pause(view.reference()).unwrap().view.unwrap();
    let error = service.resume(paused.reference()).unwrap_err();
    assert_eq!(error.code, ErrorCode::GoalInvalid);
    assert!(error.message.contains("exhausted"));
}

#[test]
fn replay_reconstructs_the_goal_and_rounds() {
    let service = GoalService::empty();
    let created = service.create("ship", Some(4)).unwrap();
    let view = created.view.unwrap();
    service.record_round(view.id, 1, 1).unwrap();
    let edited = service
        .edit(view.reference(), Some("ship it"), None)
        .unwrap();
    let paused = service.pause(edited.view.unwrap().reference()).unwrap();

    let events = vec![
        change_event(0, &created.change),
        round_event(1, view.id, 1, 1),
        change_event(2, &edited.change),
        change_event(3, &paused.change),
    ];
    let state = GoalState::from_events(&events);
    assert_eq!(state.failure(), None);
    assert_eq!(state.rounds_started(), 1);
    let goal = state.goal().unwrap();
    assert_eq!(goal.phase, GoalPhase::Paused);
    assert_eq!(goal.objective, "ship it");
    assert_eq!(goal.revision, 3);

    let projection = GoalProjection::from_events(&events);
    let snapshot = projection.snapshot();
    assert_eq!(snapshot["goal"]["phase"], json!("paused"));
    assert_eq!(snapshot["rounds_started"], json!(1));
    assert_eq!(snapshot["failure"], json!(null));
}

#[test]
fn a_resumed_service_starts_disarmed() {
    let service = GoalService::empty();
    let created = service.create("ship", None).unwrap();
    let events = vec![change_event(0, &created.change)];
    let resumed = GoalService::from_events(&events, DEFAULT_MAX_GOAL_ROUNDS);
    let view = resumed.view().unwrap();
    assert_eq!(view.phase, GoalPhase::Active);
    assert_eq!(view.activation, GoalActivation::Disarmed);
    assert_eq!(resumed.failure(), None);
}

#[test]
fn an_invalid_change_records_a_replay_failure() {
    let service = GoalService::empty();
    let created = service.create("ship", Some(4)).unwrap();
    let view = created.view.unwrap();
    let broken = match created.change.clone() {
        GoalChange::Snapshot {
            operation,
            goal,
            rounds_started,
            created_at,
            updated_at,
        } => GoalChange::Snapshot {
            operation,
            goal: aox_types::GoalSnapshot {
                revision: goal.revision + 3,
                ..goal
            },
            rounds_started,
            created_at,
            updated_at,
        },
        GoalChange::Clear { .. } => unreachable!(),
    };
    let events = vec![change_event(0, &created.change), change_event(1, &broken)];
    let state = GoalState::from_events(&events);
    assert!(state.failure().unwrap().contains("session event 1"));
    let projection = GoalProjection::from_events(&events);
    assert!(projection.snapshot()["failure"].is_string());

    // A stale round is also a strict failure.
    let events = vec![
        change_event(0, &created.change),
        round_event(1, view.id, 7, 1),
    ];
    let state = GoalState::from_events(&events);
    assert!(state.failure().unwrap().contains("goal round"));
}

#[test]
fn resync_keeps_activation_only_for_an_active_goal() {
    let service = GoalService::empty();
    let created = service.create("ship", None).unwrap();
    let events = vec![change_event(0, &created.change)];
    service.resync(&events);
    assert_eq!(
        service.view().unwrap().activation,
        GoalActivation::Armed,
        "an active goal keeps its live activation across a resync"
    );

    let view = service.view().unwrap();
    let paused = service.pause(view.reference()).unwrap();
    service.resync(&events);
    assert_eq!(
        service.view().unwrap().phase,
        GoalPhase::Active,
        "resync rebuilds from the log, not the optimistic pause"
    );
    assert_eq!(
        service.view().unwrap().activation,
        GoalActivation::Disarmed,
        "an uncommitted pause leaves continuation disarmed"
    );

    let events = vec![
        change_event(0, &created.change),
        change_event(1, &paused.change),
    ];
    service.resync(&events);
    assert_eq!(service.view().unwrap().phase, GoalPhase::Paused);
    assert_eq!(service.view().unwrap().activation, GoalActivation::Disarmed);
}

#[test]
fn fold_rejects_malformed_blocked_reason_codes() {
    let service = GoalService::empty();
    let created = service.create("ship", None).unwrap();
    let view = created.view.unwrap();
    for bad_code in ["", "1bad", "bad-", "-bad", "bad--code", "Bad"] {
        let broken = GoalChange::Snapshot {
            operation: GoalOperation::Block,
            goal: aox_types::GoalSnapshot {
                id: view.id,
                revision: 2,
                objective: view.objective.clone(),
                phase: GoalPhase::Blocked,
                blocked_reason: Some(GoalBlockReason {
                    code: bad_code.to_string(),
                    message: "blocked".to_string(),
                }),
                max_goal_rounds: view.max_goal_rounds,
            },
            rounds_started: 0,
            created_at: view.created_at,
            updated_at: view.updated_at,
        };
        let state =
            GoalState::from_events(&[change_event(0, &created.change), change_event(1, &broken)]);
        assert!(
            state.failure().is_some(),
            "expected fold failure for bad code {bad_code:?}"
        );
    }

    let valid = GoalChange::Snapshot {
        operation: GoalOperation::Block,
        goal: aox_types::GoalSnapshot {
            id: view.id,
            revision: 2,
            objective: view.objective,
            phase: GoalPhase::Blocked,
            blocked_reason: Some(GoalBlockReason {
                code: "step-2".to_string(),
                message: "blocked".to_string(),
            }),
            max_goal_rounds: view.max_goal_rounds,
        },
        rounds_started: 0,
        created_at: view.created_at,
        updated_at: view.updated_at,
    };
    let state =
        GoalState::from_events(&[change_event(0, &created.change), change_event(1, &valid)]);
    assert_eq!(state.failure(), None);
}
