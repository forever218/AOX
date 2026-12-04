use std::sync::{Arc, Mutex};

use aox_schedule::{
    Clock, DeliveryAck, ManualClock, ScheduleConfig, ScheduleDelivery, ScheduleService,
};
use aox_types::{
    ErrorCode, Message, MessageSource, ScheduleCreateRequest, ScheduleError, ScheduleId,
    SchedulePatch, ScheduleStatus, ScheduleTarget, ScheduleTargetRequest, ScheduleTiming,
    SessionId, MIN_SCHEDULE_INTERVAL_SECONDS,
};
use tempfile::TempDir;

const NOW: i64 = 1_790_000_000_000;
const MINUTE: i64 = 60_000;

#[derive(Default)]
struct Recorder {
    deliveries: Mutex<Vec<(ScheduleTarget, Message)>>,
    new_sessions: Mutex<Vec<SessionId>>,
}

impl ScheduleDelivery for Recorder {
    fn deliver(
        &self,
        target: &ScheduleTarget,
        message: Message,
    ) -> Result<DeliveryAck, ScheduleError> {
        self.deliveries
            .lock()
            .unwrap()
            .push((target.clone(), message.clone()));
        let target_session_id = match target.session_id() {
            Some(id) => id,
            None => {
                let id = SessionId::new();
                self.new_sessions.lock().unwrap().push(id);
                id
            }
        };
        Ok(DeliveryAck {
            message_id: message.id,
            target_session_id,
        })
    }
}

fn config() -> ScheduleConfig {
    ScheduleConfig {
        history_days: 30,
        history_records: 200,
        retry_ms: 60_000,
        tick_ms: 1_000,
    }
}

fn service(delivery: Arc<Recorder>, clock: Arc<ManualClock>) -> ScheduleService {
    ScheduleService::open(None, delivery, clock, config()).unwrap()
}

fn create_after(service: &ScheduleService, seconds: u64) -> aox_types::ScheduleView {
    let session = SessionId::new();
    service
        .create(
            ScheduleCreateRequest {
                title: "Check the deploy".to_string(),
                prompt: "Check the deployment status.".to_string(),
                timing: ScheduleTiming::After {
                    after_seconds: seconds,
                },
                target: Some(ScheduleTargetRequest::Session {
                    session_id: session,
                }),
            },
            None,
        )
        .unwrap()
}

fn create_every(service: &ScheduleService, seconds: u64) -> aox_types::ScheduleView {
    let session = SessionId::new();
    service
        .create(
            ScheduleCreateRequest {
                title: "Recurring".to_string(),
                prompt: "Look again.".to_string(),
                timing: ScheduleTiming::Every {
                    every_seconds: seconds,
                },
                target: Some(ScheduleTargetRequest::Session {
                    session_id: session,
                }),
            },
            None,
        )
        .unwrap()
}

#[test]
fn a_one_shot_fires_once_and_records_its_history() {
    let delivery = Arc::new(Recorder::default());
    let clock = Arc::new(ManualClock::new(NOW));
    let service = service(delivery.clone(), clock.clone());
    let task = create_after(&service, 10);
    assert_eq!(task.scheduled_at_ms, NOW + 10_000);
    assert_eq!(task.status, ScheduleStatus::Active);

    clock.advance(9_000);
    service.tick();
    assert!(delivery.deliveries.lock().unwrap().is_empty());

    clock.advance(1_000);
    service.tick();
    let deliveries = delivery.deliveries.lock().unwrap();
    assert_eq!(deliveries.len(), 1);
    assert!(matches!(
        deliveries[0].1.source,
        MessageSource::Schedule { schedule_id, .. } if schedule_id == task.id
    ));
    assert!(deliveries[0].1.text().contains("[SCHEDULE REMINDER]"));
    drop(deliveries);

    let view = service.view(task.id).unwrap();
    assert_eq!(view.status, ScheduleStatus::Ended);
    assert_eq!(view.delivery_count, 1);
    let history = service.history(task.id, 10).unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].prompt, "Check the deployment status.");
    service.tick();
    assert_eq!(delivery.deliveries.lock().unwrap().len(), 1);
    service.shutdown();
}

#[test]
fn a_recurring_task_advances_and_catches_up_only_once() {
    let delivery = Arc::new(Recorder::default());
    let clock = Arc::new(ManualClock::new(NOW));
    let service = service(delivery.clone(), clock.clone());
    let task = create_every(&service, 60);

    clock.advance(MINUTE);
    service.tick();
    let view = service.view(task.id).unwrap();
    assert_eq!(view.status, ScheduleStatus::Active);
    assert_eq!(view.scheduled_at_ms, NOW + 2 * MINUTE);

    clock.advance(3 * MINUTE + 20_000);
    service.tick();
    assert_eq!(delivery.deliveries.lock().unwrap().len(), 2);
    let view = service.view(task.id).unwrap();
    assert!(view.scheduled_at_ms > clock.now_ms());
    service.shutdown();
}

#[test]
fn reopening_the_store_delivers_one_missed_occurrence() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("schedules.json");
    let clock = Arc::new(ManualClock::new(NOW));
    let first_delivery = Arc::new(Recorder::default());
    {
        let service = ScheduleService::open(
            Some(path.clone()),
            first_delivery.clone(),
            clock.clone(),
            config(),
        )
        .unwrap();
        create_every(&service, 60);
        service.shutdown();
    }
    clock.set(NOW + 3 * MINUTE + 5_000);
    let delivery = Arc::new(Recorder::default());
    let service =
        ScheduleService::open(Some(path), delivery.clone(), clock.clone(), config()).unwrap();
    let deliveries = delivery.deliveries.lock().unwrap();
    assert_eq!(deliveries.len(), 1, "catch-up collapses missed occurrences");
    drop(deliveries);
    let view = service.list().into_iter().next().unwrap();
    assert!(view.scheduled_at_ms > clock.now_ms());
    service.shutdown();
}

#[test]
fn pause_resume_and_edit_apply_revision_checks() {
    let delivery = Arc::new(Recorder::default());
    let clock = Arc::new(ManualClock::new(NOW));
    let service = service(delivery.clone(), clock.clone());
    let task = create_every(&service, 60);
    let paused = service
        .set_active(task.id, false, Some(task.updated_at_ms))
        .unwrap();
    assert_eq!(paused.status, ScheduleStatus::Paused);
    clock.advance(10 * MINUTE);
    service.tick();
    assert!(delivery.deliveries.lock().unwrap().is_empty());

    let resumed = service
        .set_active(task.id, true, Some(paused.updated_at_ms))
        .unwrap();
    assert_eq!(resumed.status, ScheduleStatus::Active);
    assert!(resumed.scheduled_at_ms > clock.now_ms());

    let conflict = service
        .edit(
            task.id,
            SchedulePatch {
                title: Some("New title".to_string()),
                ..SchedulePatch::default()
            },
            Some(task.updated_at_ms),
        )
        .unwrap_err();
    assert_eq!(conflict.code, ErrorCode::ScheduleConflict);
    let edited = service
        .edit(
            task.id,
            SchedulePatch {
                title: Some("New title".to_string()),
                ..SchedulePatch::default()
            },
            Some(resumed.updated_at_ms),
        )
        .unwrap();
    assert_eq!(edited.title, "New title");
    service.shutdown();
}

#[test]
fn run_now_respects_the_delivery_floor_without_moving_the_schedule() {
    let delivery = Arc::new(Recorder::default());
    let clock = Arc::new(ManualClock::new(NOW));
    let service = service(delivery.clone(), clock.clone());
    let task = create_every(&service, 60);
    let before = service.view(task.id).unwrap().scheduled_at_ms;
    let first = service.run_now(task.id).unwrap();
    assert_eq!(first.scheduled_at_ms, before);
    assert_eq!(delivery.deliveries.lock().unwrap().len(), 1);

    let too_soon = service.run_now(task.id).unwrap_err();
    assert_eq!(too_soon.code, ErrorCode::ScheduleTooFrequent);
    clock.advance(MIN_SCHEDULE_INTERVAL_SECONDS as i64 * 1000);
    service.run_now(task.id).unwrap();
    assert_eq!(delivery.deliveries.lock().unwrap().len(), 2);
    service.shutdown();
}

#[test]
fn targets_reserve_or_create_a_session_per_delivery() {
    let delivery = Arc::new(Recorder::default());
    let clock = Arc::new(ManualClock::new(NOW));
    let service = service(delivery.clone(), clock.clone());
    let once = service
        .create(
            ScheduleCreateRequest {
                title: "Once".to_string(),
                prompt: "Once.".to_string(),
                timing: ScheduleTiming::After { after_seconds: 1 },
                target: Some(ScheduleTargetRequest::NewOnce {
                    cwd: Some("E:/work".to_string()),
                }),
            },
            None,
        )
        .unwrap();
    let reserved = once.target.session_id().unwrap();
    clock.advance(1_000);
    service.tick();
    let after = service.view(once.id).unwrap();
    assert_eq!(
        after.target,
        ScheduleTarget::Session {
            session_id: reserved
        }
    );
    assert_eq!(delivery.deliveries.lock().unwrap().len(), 1);

    let fresh = service
        .create(
            ScheduleCreateRequest {
                title: "Fresh".to_string(),
                prompt: "Fresh.".to_string(),
                timing: ScheduleTiming::After { after_seconds: 1 },
                target: Some(ScheduleTargetRequest::New { cwd: None }),
            },
            None,
        )
        .unwrap();
    clock.advance(1_000);
    service.tick();
    assert_eq!(delivery.deliveries.lock().unwrap().len(), 2);
    let after = service.view(fresh.id).unwrap();
    assert!(matches!(after.target, ScheduleTarget::New { .. }));
    assert_eq!(delivery.new_sessions.lock().unwrap().len(), 1);
    service.shutdown();
}

#[test]
fn invalid_and_too_frequent_timings_are_rejected() {
    let delivery = Arc::new(Recorder::default());
    let clock = Arc::new(ManualClock::new(NOW));
    let service = service(delivery, clock);
    let session = SessionId::new();
    let too_frequent = service
        .create(
            ScheduleCreateRequest {
                title: "Too often".to_string(),
                prompt: "No.".to_string(),
                timing: ScheduleTiming::Every { every_seconds: 30 },
                target: Some(ScheduleTargetRequest::Session {
                    session_id: session,
                }),
            },
            None,
        )
        .unwrap_err();
    assert_eq!(too_frequent.code, ErrorCode::ScheduleTooFrequent);
    let bad_zone = service
        .create(
            ScheduleCreateRequest {
                title: "Bad zone".to_string(),
                prompt: "No.".to_string(),
                timing: ScheduleTiming::Daily {
                    time: "09:00".to_string(),
                    time_zone: "Mars/Olympus".to_string(),
                },
                target: Some(ScheduleTargetRequest::Session {
                    session_id: session,
                }),
            },
            None,
        )
        .unwrap_err();
    assert_eq!(bad_zone.code, ErrorCode::ScheduleInvalid);
}

#[test]
fn history_is_bounded_by_the_configured_records() {
    let delivery = Arc::new(Recorder::default());
    let clock = Arc::new(ManualClock::new(NOW));
    let service = ScheduleService::open(
        None,
        delivery.clone(),
        clock.clone(),
        ScheduleConfig {
            history_records: 2,
            ..config()
        },
    )
    .unwrap();
    let task = create_every(&service, 60);
    for _ in 0..4 {
        clock.advance(MINUTE);
        service.tick();
    }
    let history = service.history(task.id, 10).unwrap();
    assert_eq!(history.len(), 2);
    let view = service.view(task.id).unwrap();
    assert_eq!(view.delivery_count, 2);
    service.shutdown();
}

#[test]
fn a_corrupt_store_fails_closed_and_preserves_the_file() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("schedules.json");
    std::fs::write(&path, b"{ not json").unwrap();
    let delivery = Arc::new(Recorder::default());
    let clock = Arc::new(ManualClock::new(NOW));
    let error = ScheduleService::open(Some(path.clone()), delivery, clock, config()).unwrap_err();
    assert_eq!(error.code, ErrorCode::ScheduleStore);
    assert_eq!(std::fs::read(&path).unwrap(), b"{ not json");
}

#[test]
fn a_second_owner_cannot_open_the_schedule_store() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("schedules.json");
    let delivery = Arc::new(Recorder::default());
    let clock = Arc::new(ManualClock::new(NOW));
    let first = ScheduleService::open(
        Some(path.clone()),
        delivery.clone(),
        clock.clone(),
        config(),
    )
    .unwrap();
    let error = ScheduleService::open(Some(path.clone()), delivery, clock, config()).unwrap_err();
    assert_eq!(error.code, ErrorCode::ScheduleStore);
    drop(first);
    ScheduleService::open(
        Some(path),
        Arc::new(Recorder::default()),
        Arc::new(ManualClock::new(NOW)),
        config(),
    )
    .unwrap();
}

#[test]
fn delete_removes_a_task_and_unknown_ids_report_not_found() {
    let delivery = Arc::new(Recorder::default());
    let clock = Arc::new(ManualClock::new(NOW));
    let service = service(delivery, clock);
    let task = create_after(&service, 60);
    service.delete(task.id, Some(task.updated_at_ms)).unwrap();
    assert!(service.list().is_empty());
    let unknown = ScheduleId::new();
    assert_eq!(
        service.view(unknown).unwrap_err().code,
        ErrorCode::ScheduleNotFound
    );
    assert_eq!(
        service.delete(unknown, None).unwrap_err().code,
        ErrorCode::ScheduleNotFound
    );
    service.shutdown();
}

#[derive(Default)]
struct Lifecycle {
    events: Mutex<Vec<(String, ScheduleId)>>,
}

impl aox_schedule::ScheduleObserver for Lifecycle {
    fn event(&self, action: &str, view: &aox_types::ScheduleView) {
        self.events
            .lock()
            .unwrap()
            .push((action.to_string(), view.id));
    }
}

#[test]
fn lifecycle_observer_sees_create_and_delivery() {
    let delivery = Arc::new(Recorder::default());
    let clock = Arc::new(ManualClock::new(NOW));
    let service = service(delivery, clock.clone());
    let lifecycle = Arc::new(Lifecycle::default());
    service.set_observer(lifecycle.clone());
    let view = create_after(&service, 60);
    assert_eq!(
        lifecycle.events.lock().unwrap().as_slice(),
        &[("created".to_string(), view.id)]
    );
    clock.advance(MINUTE + 1);
    service.tick();
    let events = lifecycle.events.lock().unwrap();
    assert!(events
        .iter()
        .any(|(action, id)| action == "delivered" && *id == view.id));
    drop(events);
    service.shutdown();
}
