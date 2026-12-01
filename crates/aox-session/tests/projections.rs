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
        route: None,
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

#[test]
fn model_selection_stays_pending_until_a_matching_header() {
    use aox_session::{
        ModelRoute, ModelSelectionProjection, ModelSelectionRecord, Projection, SelectionReason,
        SelectionSource,
    };

    let record = ModelSelectionRecord {
        provider_id: "work".to_string(),
        provider_kind: "anthropic".to_string(),
        model_key: "sonnet".to_string(),
        upstream_model: "claude-sonnet-5-5".to_string(),
        reasoning_effort: None,
    };
    let route = ModelRoute {
        provider_id: record.provider_id.clone(),
        provider_kind: record.provider_kind.clone(),
        model_key: record.model_key.clone(),
        upstream_model: record.upstream_model.clone(),
        reasoning_effort: None,
        price: None,
    };
    let header = |route: Option<ModelRoute>| RequestHeader {
        provider: "anthropic".to_string(),
        model: "claude-sonnet-5-5".to_string(),
        tools: Vec::new(),
        params: serde_json::Value::Null,
        context_window: None,
        system_digest: None,
        tools_digest: String::new(),
        tool_schemas: Vec::new(),
        route,
    };
    let mut projection = ModelSelectionProjection::default();
    projection.apply(&event(
        1,
        SessionEventData::ModelSelectionChanged {
            from: None,
            to: record.clone(),
            reason: SelectionReason::User,
            source: SelectionSource::Tui,
        },
    ));
    assert!(projection.pending());
    assert_eq!(projection.selected(), Some(&record));
    assert_eq!(projection.last_used(), None);

    let other = ModelRoute {
        provider_id: "home".to_string(),
        model_key: "opus".to_string(),
        upstream_model: "claude-opus-5-5".to_string(),
        ..route.clone()
    };
    projection.apply(&event(
        2,
        SessionEventData::RequestHeader {
            header: header(Some(other)),
            reason: RequestHeaderReason::Retry,
        },
    ));
    assert!(projection.pending());

    projection.apply(&event(
        3,
        SessionEventData::RequestHeader {
            header: header(Some(route)),
            reason: RequestHeaderReason::Initial,
        },
    ));
    assert!(!projection.pending());
    assert_eq!(projection.last_used().unwrap().model_key, "sonnet");
}

#[test]
fn legacy_headers_synthesize_a_last_used_selection() {
    use aox_session::{ModelSelectionProjection, Projection};

    let header = RequestHeader {
        provider: "anthropic".to_string(),
        model: "claude-sonnet-5-5".to_string(),
        tools: Vec::new(),
        params: serde_json::json!({"reasoning_effort": "high"}),
        context_window: None,
        system_digest: None,
        tools_digest: String::new(),
        tool_schemas: Vec::new(),
        route: None,
    };
    let mut projection = ModelSelectionProjection::default();
    projection.apply(&event(
        1,
        SessionEventData::RequestHeader {
            header,
            reason: RequestHeaderReason::Initial,
        },
    ));
    let last = projection.last_used().expect("last used");
    assert_eq!(last.provider_id, "anthropic");
    assert_eq!(last.model_key, "claude-sonnet-5-5");
    assert_eq!(last.reasoning_effort.as_deref(), Some("high"));
    assert!(!projection.pending());
}
