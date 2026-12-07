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

#[test]
fn pending_target_session_identity_is_reused_across_crashed_delivery_reopen() {
    use std::sync::atomic::{AtomicBool, Ordering};

    type AttemptLog = Arc<Mutex<Vec<(Option<SessionId>, aox_types::MessageId)>>>;

    #[derive(Clone)]
    struct CapturePending {
        attempts: AttemptLog,
        abort_on_first: Arc<AtomicBool>,
    }

    impl ScheduleDelivery for CapturePending {
        fn deliver(
            &self,
            _target: &ScheduleTarget,
            _message: Message,
        ) -> Result<DeliveryAck, ScheduleError> {
            unreachable!("deliver_with_pending is called directly")
        }

        fn deliver_with_pending(
            &self,
            _target: &ScheduleTarget,
            message: Message,
            pending_session_id: Option<SessionId>,
        ) -> Result<DeliveryAck, ScheduleError> {
            self.attempts
                .lock()
                .unwrap()
                .push((pending_session_id, message.id));
            if self.abort_on_first.swap(false, Ordering::SeqCst) {
                panic!("simulated mid-delivery crash");
            }
            Ok(DeliveryAck {
                message_id: message.id,
                target_session_id: pending_session_id.expect("pending session id reserved"),
            })
        }
    }

    let temp = TempDir::new().unwrap();
    let path = temp.path().join("schedules.json");
    let attempts = Arc::new(Mutex::new(Vec::new()));
    let delivery = Arc::new(CapturePending {
        attempts: attempts.clone(),
        abort_on_first: Arc::new(AtomicBool::new(true)),
    });
    let clock = Arc::new(ManualClock::new(NOW));
    {
        let service = ScheduleService::open(
            Some(path.clone()),
            delivery.clone(),
            clock.clone(),
            config(),
        )
        .unwrap();
        let _created = service
            .create(
                ScheduleCreateRequest {
                    title: "Create session".to_string(),
                    prompt: "Hello new session".to_string(),
                    timing: ScheduleTiming::After { after_seconds: 10 },
                    target: Some(ScheduleTargetRequest::New { cwd: None }),
                },
                None,
            )
            .unwrap();
        clock.advance(10_000);
        let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            service.tick();
        }));
        assert!(crashed.is_err());
    }

    let reopened = ScheduleService::open(Some(path), delivery, clock, config()).unwrap();
    let view = reopened.list().pop().unwrap();
    assert!(view.last_delivery.is_some());
    let recorded = attempts.lock().unwrap();
    assert_eq!(recorded.len(), 2);
    assert!(recorded[0].0.is_some());
    assert_eq!(recorded[0], recorded[1]);
    assert_eq!(
        view.last_delivery.unwrap().target_session_id,
        recorded[0].0.unwrap()
    );
}

#[test]
fn read_only_inspects_without_lock_and_ownership_release_enables_handoff() {
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("schedules.json");
    let delivery = Arc::new(Recorder::default());
    let clock = Arc::new(ManualClock::new(NOW));
    let first = Arc::new(
        ScheduleService::open(
            Some(path.clone()),
            delivery.clone(),
            clock.clone(),
            config(),
        )
        .unwrap(),
    );
    let task = create_after(&first, 60);
    assert_eq!(
        ScheduleService::owner_info(&path).unwrap().pid,
        std::process::id()
    );

    // Passive read-only handle opens without blocking on the exclusive lock and refuses writes.
    let reader = ScheduleService::open_read_only(Some(path.clone())).unwrap();
    assert_eq!(reader.list().len(), 1);
    assert_eq!(
        reader.delete(task.id, None).unwrap_err().code,
        ErrorCode::ScheduleUnavailable
    );
    drop(reader);

    // Explicit ownership release allows takeover even while an Arc handle remains alive.
    first.release_ownership();
    let second = ScheduleService::open_with_mode(
        Some(path),
        delivery,
        clock,
        config(),
        aox_schedule::ScheduleOpenMode::TakeoverIfStale,
    )
    .unwrap();
    assert_eq!(second.list().len(), 1);
    drop(second);
    drop(first);
}

#[test]
fn takeover_if_stale_recovers_dead_lock_and_refuses_live_owner() {
    use fs2::FileExt;
    let temp = TempDir::new().unwrap();
    let path = temp.path().join("schedules.json");
    let lock_path = path.with_extension("lock");
    let owner_path = path.with_extension("owner.json");

    // Hold `.lock` while recording a dead PID in `owner.json` (simulating inherited handle after crash).
    let held_lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)
        .unwrap();
    held_lock.try_lock_exclusive().unwrap();
    std::fs::write(&owner_path, r#"{"pid":99999999,"started_at_ms":1000}"#).unwrap();

    // Exclusive must fail closed.
    let err = ScheduleService::open(
        Some(path.clone()),
        Arc::new(Recorder::default()),
        Arc::new(ManualClock::new(NOW)),
        config(),
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::ScheduleStore);

    // TakeoverIfStale must succeed and claim ownership for the current process.
    let recovered = ScheduleService::open_with_mode(
        Some(path.clone()),
        Arc::new(Recorder::default()),
        Arc::new(ManualClock::new(NOW)),
        config(),
        aox_schedule::ScheduleOpenMode::TakeoverIfStale,
    )
    .unwrap();
    assert_eq!(
        ScheduleService::owner_info(&path).unwrap().pid,
        std::process::id()
    );
    drop(held_lock);

    // While `recovered` is alive, even TakeoverIfStale must refuse to steal from a live owner.
    let err = ScheduleService::open_with_mode(
        Some(path),
        Arc::new(Recorder::default()),
        Arc::new(ManualClock::new(NOW)),
        config(),
        aox_schedule::ScheduleOpenMode::TakeoverIfStale,
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::ScheduleStore);
    drop(recovered);
}

#[test]
fn fire_does_not_clobber_concurrent_edit_or_resurrect_delete_and_guards_run_now() {
    use std::sync::mpsc;

    struct BlockingDelivery {
        entered: mpsc::Sender<()>,
        release: Mutex<Option<mpsc::Receiver<()>>>,
    }

    impl ScheduleDelivery for BlockingDelivery {
        fn deliver(
            &self,
            target: &ScheduleTarget,
            message: Message,
        ) -> Result<DeliveryAck, ScheduleError> {
            let _ = self.entered.send(());
            if let Some(rx) = self.release.lock().unwrap().take() {
                let _ = rx.recv();
            }
            Ok(DeliveryAck {
                message_id: message.id,
                target_session_id: target.session_id().unwrap_or_default(),
            })
        }
    }

    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let delivery = Arc::new(BlockingDelivery {
        entered: entered_tx,
        release: Mutex::new(Some(release_rx)),
    });
    let clock = Arc::new(ManualClock::new(NOW));
    let service = Arc::new(ScheduleService::open(None, delivery, clock.clone(), config()).unwrap());
    let task = create_every(&service, 60);

    clock.advance(MINUTE);
    let svc_bg = service.clone();
    let handle = std::thread::spawn(move || {
        svc_bg.tick();
    });
    entered_rx.recv().unwrap();

    // While firing: run_now must be rejected without touching pending_delivery.
    let err = service.run_now(task.id).unwrap_err();
    assert_eq!(err.code, ErrorCode::ScheduleConflict);

    // Concurrent edit pausing the task must survive fire() completion.
    service
        .set_active(task.id, false, Some(task.updated_at_ms))
        .unwrap();
    release_tx.send(()).unwrap();
    handle.join().unwrap();

    let after = service.view(task.id).unwrap();
    assert_eq!(after.status, ScheduleStatus::Paused);
    assert_eq!(after.delivery_count, 1);

    // Concurrent delete while firing must not resurrect the task.
    let (entered_tx2, entered_rx2) = mpsc::channel();
    let (release_tx2, release_rx2) = mpsc::channel();
    let delivery2 = Arc::new(BlockingDelivery {
        entered: entered_tx2,
        release: Mutex::new(Some(release_rx2)),
    });
    let clock2 = Arc::new(ManualClock::new(NOW));
    let service2 =
        Arc::new(ScheduleService::open(None, delivery2, clock2.clone(), config()).unwrap());
    let task2 = create_after(&service2, 10);
    clock2.advance(10_000);
    let svc_bg2 = service2.clone();
    let handle2 = std::thread::spawn(move || {
        svc_bg2.tick();
    });
    entered_rx2.recv().unwrap();
    service2
        .delete(task2.id, Some(task2.updated_at_ms))
        .unwrap();
    release_tx2.send(()).unwrap();
    handle2.join().unwrap();
    assert!(service2.list().is_empty());
    service.shutdown();
    service2.shutdown();
}

#[test]
fn run_now_rejects_unrecovered_pending_delivery_after_crash() {
    use std::sync::atomic::{AtomicBool, Ordering};

    struct CrashOnce {
        crash: AtomicBool,
    }

    impl ScheduleDelivery for CrashOnce {
        fn deliver(
            &self,
            target: &ScheduleTarget,
            message: Message,
        ) -> Result<DeliveryAck, ScheduleError> {
            if self.crash.swap(false, Ordering::SeqCst) {
                panic!("simulated crash");
            }
            Ok(DeliveryAck {
                message_id: message.id,
                target_session_id: target.session_id().unwrap_or_default(),
            })
        }
    }

    let temp = TempDir::new().unwrap();
    let path = temp.path().join("schedules.json");
    let clock = Arc::new(ManualClock::new(NOW));
    let session = SessionId::new();
    let id;
    {
        let service = ScheduleService::open(
            Some(path.clone()),
            Arc::new(CrashOnce {
                crash: AtomicBool::new(true),
            }),
            clock.clone(),
            config(),
        )
        .unwrap();
        let created = service
            .create(
                ScheduleCreateRequest {
                    title: "Manual crash".to_string(),
                    prompt: "Hello".to_string(),
                    timing: ScheduleTiming::After {
                        after_seconds: 3_600,
                    },
                    target: Some(ScheduleTargetRequest::Session {
                        session_id: session,
                    }),
                },
                None,
            )
            .unwrap();
        id = created.id;
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = service.run_now(id);
        }));
    }

    // Reopen before scheduled_at_ms: pending_delivery from crashed run_now is preserved and blocks overwriting.
    let reopened =
        ScheduleService::open(Some(path), Arc::new(Recorder::default()), clock, config()).unwrap();
    let err = reopened.run_now(id).unwrap_err();
    assert_eq!(err.code, ErrorCode::ScheduleConflict);
    reopened.shutdown();
}

#[test]
fn failed_timed_delivery_schedules_single_retry_before_failing() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct FlakyDelivery {
        attempts: AtomicUsize,
    }

    impl ScheduleDelivery for FlakyDelivery {
        fn deliver(
            &self,
            target: &ScheduleTarget,
            message: Message,
        ) -> Result<DeliveryAck, ScheduleError> {
            let attempt = self.attempts.fetch_add(1, Ordering::SeqCst);
            if attempt == 0 {
                return Err(ScheduleError::new(
                    ErrorCode::ScheduleStore,
                    "transient delivery failure",
                ));
            }
            Ok(DeliveryAck {
                message_id: message.id,
                target_session_id: target.session_id().unwrap_or_default(),
            })
        }
    }

    let delivery = Arc::new(FlakyDelivery {
        attempts: AtomicUsize::new(0),
    });
    let clock = Arc::new(ManualClock::new(NOW));
    let svc = ScheduleService::open(None, delivery.clone(), clock.clone(), config()).unwrap();
    let view = create_after(&svc, 60);
    clock.advance(MINUTE + 1);
    svc.tick();
    // First failure keeps task active with pending delivery error recorded.
    let pending = svc.view(view.id).unwrap();
    assert_eq!(pending.status, ScheduleStatus::Active);
    assert_eq!(
        pending.last_error.as_deref(),
        Some("transient delivery failure")
    );
    assert_eq!(delivery.attempts.load(Ordering::SeqCst), 1);

    // Retry fires after retry_ms and succeeds.
    clock.advance(60_000);
    svc.tick();
    let completed = svc.view(view.id).unwrap();
    assert_eq!(completed.status, ScheduleStatus::Ended);
    assert_eq!(delivery.attempts.load(Ordering::SeqCst), 2);
    svc.shutdown();
}

#[test]
fn target_cwd_validation_rejects_empty_or_nul() {
    let svc = service(
        Arc::new(Recorder::default()),
        Arc::new(ManualClock::new(NOW)),
    );
    let bad_empty = svc
        .create(
            ScheduleCreateRequest {
                title: "Bad target".to_string(),
                prompt: "Hello".to_string(),
                timing: ScheduleTiming::After { after_seconds: 60 },
                target: Some(ScheduleTargetRequest::New {
                    cwd: Some("   ".to_string()),
                }),
            },
            None,
        )
        .unwrap_err();
    assert_eq!(bad_empty.code, ErrorCode::ScheduleInvalid);

    let bad_nul = svc
        .create(
            ScheduleCreateRequest {
                title: "Bad nul target".to_string(),
                prompt: "Hello".to_string(),
                timing: ScheduleTiming::After { after_seconds: 60 },
                target: Some(ScheduleTargetRequest::NewOnce {
                    cwd: Some("a\0b".to_string()),
                }),
            },
            None,
        )
        .unwrap_err();
    assert_eq!(bad_nul.code, ErrorCode::ScheduleInvalid);
    svc.shutdown();
}
