use aox_session::{
    InboxOutcome, InboxProjection, InboxTarget, NewSessionEvent, Projection, SessionEvent,
    SessionEventData,
};
use aox_types::{EventSeq, Message};

fn splice(
    seq: u64,
    target: InboxTarget,
    start: usize,
    removed: usize,
    inserted: Vec<Message>,
) -> SessionEvent {
    SessionEvent::materialize_at(
        NewSessionEvent::new(SessionEventData::InboxSpliced {
            target,
            start,
            removed,
            inserted,
            outcome: (removed > 0).then_some(InboxOutcome::Canceled),
        }),
        EventSeq::new(seq),
        1_700_000_000_000,
    )
}

#[test]
fn inbox_projection_folds_turns_and_steps() {
    let first = Message::user("first");
    let steer = Message::user("steer");
    let mut projection = InboxProjection::default();
    projection.apply(&splice(0, InboxTarget::NextTurn, 0, 0, vec![first.clone()]));
    projection.apply(&splice(1, InboxTarget::NextStep, 0, 0, vec![steer.clone()]));
    assert_eq!(projection.state().next_turn, vec![first]);
    assert_eq!(projection.state().next_step, vec![steer.clone()]);
    assert_eq!(projection.state().len(), 2);

    projection.apply(&splice(2, InboxTarget::NextStep, 0, 1, Vec::new()));
    assert!(projection.state().next_step.is_empty());
    assert_eq!(projection.state().next_turn.len(), 1);
    assert!(projection.error().is_none());
}

#[test]
fn inbox_projection_fails_closed_on_an_out_of_bounds_splice() {
    let mut projection = InboxProjection::default();
    let error = projection
        .apply_splice(&splice(
            7,
            InboxTarget::NextTurn,
            3,
            0,
            vec![Message::user("x")],
        ))
        .unwrap_err();
    assert!(error.contains("session seq 7"), "{error}");
    assert!(projection.state().is_empty());
    assert!(projection.error().is_some());
    assert!(projection
        .apply_splice(&splice(
            8,
            InboxTarget::NextTurn,
            0,
            0,
            vec![Message::user("y")]
        ))
        .is_err());
    assert!(projection.state().is_empty());
}

#[test]
fn inbox_projection_rejects_a_duplicate_pending_identity() {
    let message = Message::user("same");
    let mut projection = InboxProjection::default();
    projection.apply(&splice(
        0,
        InboxTarget::NextTurn,
        0,
        0,
        vec![message.clone()],
    ));
    let error = projection
        .apply_splice(&splice(1, InboxTarget::NextStep, 0, 0, vec![message]))
        .unwrap_err();
    assert!(error.contains("already pending"), "{error}");
    assert!(projection.state().next_step.is_empty());
    assert_eq!(projection.state().next_turn.len(), 1);
}

#[test]
fn inbox_splice_events_round_trip_through_json() {
    let event = splice(3, InboxTarget::NextStep, 1, 0, vec![Message::user("hello")]);
    let value = serde_json::to_value(&event).unwrap();
    assert_eq!(value["data"]["type"], "inbox_spliced");
    assert_eq!(value["data"]["data"]["target"], "next-step");
    assert_eq!(value["data"]["data"]["start"], 1);
    let restored: SessionEvent = serde_json::from_value(value).unwrap();
    assert_eq!(restored, event);
}
