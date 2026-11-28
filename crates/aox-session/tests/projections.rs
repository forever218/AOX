use aox_session::{
    NewSessionEvent, PermissionProjection, ProjectionRegistry, RequestHeader, RequestHeaderReason,
    RequestProjection, SessionEvent, SessionEventData, TurnEndReason, TurnProjection,
};
use aox_types::{EventSeq, PermissionMode, TurnId};

fn event(seq: u64, data: SessionEventData) -> SessionEvent {
    SessionEvent::materialize_at(
        NewSessionEvent::new(data),
        EventSeq::new(seq),
        1_700_000_000_000,
    )
}

fn registry() -> ProjectionRegistry {
    let mut registry = ProjectionRegistry::new();
    registry.register(Box::new(RequestProjection::default()));
    registry.register(Box::new(TurnProjection::default()));
    registry.register(Box::new(PermissionProjection::new(PermissionMode::Default)));
    registry
}

#[test]
fn typed_projections_fold_once_and_replay_equal() {
    let header = RequestHeader {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        tools: vec!["echo".to_string()],
        params: serde_json::json!({"max_output_tokens": 16}),
        context_window: Some(1000),
        system_digest: Some("system".to_string()),
        tools_digest: "tools".to_string(),
        tool_schemas: Vec::new(),
    };
    let events = vec![
        event(
            0,
            SessionEventData::RequestHeader {
                header,
                reason: RequestHeaderReason::Initial,
            },
        ),
        event(
            1,
            SessionEventData::TurnStart {
                turn: TurnId::new(1),
            },
        ),
        event(
            2,
            SessionEventData::TurnEnd {
                turn: TurnId::new(1),
                reason: TurnEndReason::Completed,
            },
        ),
    ];

    let mut live = registry();
    for event in &events {
        live.apply(event);
    }
    live.apply(&events[2]);
    assert_eq!(live.applied(), 3);
    assert_eq!(live.as_of_seq(), EventSeq::new(2));

    let mut replayed = registry();
    replayed.replay(&events);
    assert_eq!(live.snapshot(), replayed.snapshot());

    let request = live.projection::<RequestProjection>("request").unwrap();
    assert_eq!(request.provider(), Some("mock"));
    assert_eq!(request.model(), Some("mock-1"));
    assert_eq!(request.reason(), Some(RequestHeaderReason::Initial));
    let turn = live.projection::<TurnProjection>("turn").unwrap();
    assert_eq!(turn.last_end(), Some(&TurnEndReason::Completed));
    assert_eq!(turn.ended(), 1);
    let permission = live
        .projection::<PermissionProjection>("permission")
        .unwrap();
    assert_eq!(permission.mode(), PermissionMode::Default);
}

#[test]
fn permission_projection_can_be_updated() {
    let mut registry = registry();
    registry
        .projection_mut::<PermissionProjection>("permission")
        .unwrap()
        .set(PermissionMode::Plan);
    assert_eq!(
        registry
            .projection::<PermissionProjection>("permission")
            .unwrap()
            .mode(),
        PermissionMode::Plan
    );
    assert_eq!(
        registry.snapshot().values["permission"]["mode"],
        serde_json::json!("plan")
    );
}
