use std::time::Duration;

use aox_api::{AgentStatus, CoreEvent, CoreHandle, SelectionSource};
use aox_ui::{
    ListId, OverlayId, OverlayKind, PickerId, SubmitPriority, UiController, UiIntent, ViewAction,
};

fn controller() -> UiController {
    let core = CoreHandle::mock().expect("mock core");
    UiController::attach(core, SelectionSource::Tui).0
}

#[test]
fn snapshot_reports_the_attached_session() {
    let mut ui = controller();
    let snapshot = ui.snapshot();
    assert_eq!(snapshot.session_id, ui.session_id());
    assert_eq!(snapshot.status, AgentStatus::Idle);
    assert!(snapshot.catalog.is_none());
    assert_eq!(snapshot.selection, aox_api::SelectionView::default());
    ui.shutdown();
}

#[test]
fn view_actions_own_overlay_list_and_picker_state() {
    let mut ui = controller();
    ui.apply_view(ViewAction::OpenOverlay {
        id: OverlayId::new("palette"),
        kind: OverlayKind::Popup,
    });
    assert!(ui.overlays().contains(&OverlayId::new("palette")));
    ui.apply_view(ViewAction::CloseTopOverlay);
    assert!(ui.overlays().is_empty());

    let sessions = ListId::new("sessions");
    ui.apply_view(ViewAction::SyncList {
        list: sessions.clone(),
        len: 5,
    });
    ui.apply_view(ViewAction::MoveSelection {
        list: sessions.clone(),
        delta: 2,
    });
    assert_eq!(ui.list(&sessions).unwrap().selected(), 2);

    let models = PickerId::new("models");
    ui.apply_view(ViewAction::SyncPicker {
        picker: models.clone(),
        total: 4,
        visible: vec![1, 3],
    });
    ui.apply_view(ViewAction::MovePicker {
        picker: models.clone(),
        delta: 1,
    });
    let picker = ui.picker(&models).unwrap();
    assert_eq!(picker.selected_source(), Some(3));
    ui.shutdown();
}

#[test]
fn dispatch_submits_composer_text_and_clears_it() {
    let mut ui = controller();
    ui.apply_view(ViewAction::SetComposerText("hello".to_string()));
    ui.apply_view(ViewAction::SetPriority(SubmitPriority::Next));
    let outcome = ui.dispatch(UiIntent::SubmitComposer).expect("submit");
    assert!(outcome.message_id.is_some());
    assert!(ui.composer().is_empty());
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while ui
        .core()
        .and_then(|core| core.queue().ok())
        .map_or(0, |queue| queue.len())
        > 0
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    ui.shutdown();
}

#[test]
fn selecting_a_model_without_a_catalog_is_a_typed_error() {
    let mut ui = controller();
    let error = ui
        .dispatch(UiIntent::SelectModel {
            selection: aox_api::ModelSelection {
                provider: "work".to_string(),
                model: "sonnet".to_string(),
                reasoning_effort: None,
            },
            scope: aox_api::SelectionScope::Session,
        })
        .unwrap_err();
    assert!(matches!(error, aox_ui::UiError::Selection(_)));
    ui.shutdown();
}

#[test]
fn observed_error_events_accumulate_presentation_notices() {
    let mut ui = controller();
    ui.observe(&CoreEvent::Error(aox_api::Notice::new(
        aox_api::ErrorCode::InvalidInput,
        "boom",
    )));
    assert_eq!(ui.notices().len(), 1);
    assert_eq!(ui.snapshot().notices.len(), 1);
    ui.shutdown();
}

#[test]
fn cancel_turn_clears_queued_inbox() {
    let mut ui = controller();
    ui.apply_view(ViewAction::SetComposerText("queued".to_string()));
    ui.dispatch(UiIntent::SubmitComposer).expect("submit");
    ui.dispatch(UiIntent::CancelTurn).expect("cancel");
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while ui
        .core()
        .and_then(|core| core.queue().ok())
        .map_or(0, |queue| queue.len())
        > 0
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        ui.core()
            .and_then(|core| core.queue().ok())
            .map_or(0, |queue| queue.len()),
        0
    );
    ui.shutdown();
}
