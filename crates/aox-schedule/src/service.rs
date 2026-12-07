use std::collections::HashSet;
use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use aox_types::{
    schedule_reminder_text, ContentBlock, ErrorCode, Message, MessageId, MessageRole,
    MessageSource, ScheduleCreateRequest, ScheduleDeliveryReceipt, ScheduleDeliveryRecord,
    ScheduleError, ScheduleId, SchedulePatch, ScheduleStatus, ScheduleTarget,
    ScheduleTargetRequest, ScheduleView, SessionId, MAX_SCHEDULE_TITLE_CHARS,
    MIN_SCHEDULE_INTERVAL_SECONDS,
};

use crate::store::{self, ScheduleOpenMode, ScheduleOwner, StoredTask};
use crate::timing;

/// Wall clock seam so tests drive occurrences explicitly.
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> i64;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| {
                i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
            })
    }
}

/// A clock tests move by hand.
#[derive(Debug)]
pub struct ManualClock {
    now_ms: AtomicI64,
}

impl ManualClock {
    #[must_use]
    pub fn new(now_ms: i64) -> Self {
        Self {
            now_ms: AtomicI64::new(now_ms),
        }
    }

    pub fn set(&self, now_ms: i64) {
        self.now_ms.store(now_ms, Ordering::SeqCst);
    }

    pub fn advance(&self, delta_ms: i64) {
        self.now_ms.fetch_add(delta_ms, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now_ms(&self) -> i64 {
        self.now_ms.load(Ordering::SeqCst)
    }
}

/// Result of one durable inbox enqueue.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeliveryAck {
    pub message_id: MessageId,
    pub target_session_id: SessionId,
}

/// Host destination adapter. The service owns timing and task state; the host
/// owns session creation and durable inbox insertion.
pub trait ScheduleObserver: Send + Sync {
    fn event(&self, action: &str, view: &ScheduleView);
}

pub trait ScheduleDelivery: Send + Sync {
    fn deliver(
        &self,
        target: &ScheduleTarget,
        message: Message,
    ) -> Result<DeliveryAck, ScheduleError>;

    /// Delivers `message`, optionally using a pre-allocated target session
    /// identity reserved in `pending_delivery` for crash-safe retries.
    fn deliver_with_pending(
        &self,
        target: &ScheduleTarget,
        message: Message,
        _pending_session_id: Option<SessionId>,
    ) -> Result<DeliveryAck, ScheduleError> {
        self.deliver(target, message)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ScheduleConfig {
    pub history_days: i64,
    pub history_records: usize,
    /// Delay before a failed timed delivery is retried.
    pub retry_ms: i64,
    /// Longest timer sleep; mutations wake it earlier.
    pub tick_ms: u64,
}

impl Default for ScheduleConfig {
    fn default() -> Self {
        Self {
            history_days: crate::store::DEFAULT_HISTORY_DAYS,
            history_records: crate::store::DEFAULT_HISTORY_RECORDS,
            retry_ms: 60_000,
            tick_ms: 1_000,
        }
    }
}

struct Shared {
    inner: Mutex<Inner>,
    wake: Condvar,
    clock: Arc<dyn Clock>,
    delivery: Arc<dyn ScheduleDelivery>,
    observer: Mutex<Option<Arc<dyn ScheduleObserver>>>,
    store_path: Option<PathBuf>,
    config: ScheduleConfig,
}

struct Inner {
    tasks: Vec<StoredTask>,
    firing: HashSet<ScheduleId>,
    closed: bool,
    read_only: bool,
    store_error: Option<String>,
    last_error: Option<String>,
}

/// Durable scheduled tasks. One service owns the store file; `start_timer`
/// runs the catch-up-aware dispatch loop.
pub struct ScheduleService {
    shared: Arc<Shared>,
    timer: Mutex<Option<JoinHandle<()>>>,
    store_lock: Mutex<Option<std::fs::File>>,
}

impl fmt::Debug for ScheduleService {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let inner = self.lock();
        formatter
            .debug_struct("ScheduleService")
            .field("tasks", &inner.tasks.len())
            .field("closed", &inner.closed)
            .field("store_error", &inner.store_error)
            .field("last_error", &inner.last_error)
            .finish()
    }
}

impl ScheduleService {
    /// Loads the store and delivers every overdue task once (the latest missed
    /// occurrence) before returning.
    pub fn open(
        store_path: Option<PathBuf>,
        delivery: Arc<dyn ScheduleDelivery>,
        clock: Arc<dyn Clock>,
        config: ScheduleConfig,
    ) -> Result<Self, ScheduleError> {
        Self::open_with_mode(
            store_path,
            delivery,
            clock,
            config,
            ScheduleOpenMode::Exclusive,
        )
    }

    /// Opens the schedule store in read-only passive mode without acquiring an
    /// exclusive owner lock or starting dispatch timers.
    pub fn open_read_only(store_path: Option<PathBuf>) -> Result<Self, ScheduleError> {
        Self::open_with_mode(
            store_path,
            Arc::new(NoDelivery),
            Arc::new(SystemClock),
            ScheduleConfig::default(),
            ScheduleOpenMode::ReadOnly,
        )
    }

    /// Loads the store under the requested ownership mode.
    pub fn open_with_mode(
        store_path: Option<PathBuf>,
        delivery: Arc<dyn ScheduleDelivery>,
        clock: Arc<dyn Clock>,
        config: ScheduleConfig,
        mode: ScheduleOpenMode,
    ) -> Result<Self, ScheduleError> {
        let now = clock.now_ms();
        let lock = match (&store_path, mode) {
            (Some(path), ScheduleOpenMode::Exclusive | ScheduleOpenMode::TakeoverIfStale) => {
                Some(store::acquire_lock(path, mode, now)?)
            }
            _ => None,
        };
        let tasks = match &store_path {
            Some(path) => store::load(path)?,
            None => Vec::new(),
        };
        let read_only = mode == ScheduleOpenMode::ReadOnly;
        let service = Self {
            store_lock: Mutex::new(lock),
            shared: Arc::new(Shared {
                inner: Mutex::new(Inner {
                    tasks,
                    firing: HashSet::new(),
                    closed: false,
                    read_only,
                    store_error: None,
                    last_error: None,
                }),
                wake: Condvar::new(),
                clock,
                delivery,
                observer: Mutex::new(None),
                store_path,
                config,
            }),
            timer: Mutex::new(None),
        };
        if !read_only {
            service.tick();
        }
        Ok(service)
    }

    /// Returns metadata for the current exclusive owner marker on `path`, if any.
    #[must_use]
    pub fn owner_info(path: &std::path::Path) -> Option<ScheduleOwner> {
        store::read_owner(path)
    }

    /// Stops timer dispatch and releases any held store lock so another handle
    /// can take ownership without dropping every `Arc` reference first.
    pub fn release_ownership(&self) {
        self.shutdown();
    }

    /// A service that refuses mutation because its store could not be loaded.
    #[must_use]
    pub fn failed(error: ScheduleError) -> Self {
        Self {
            store_lock: Mutex::new(None),
            shared: Arc::new(Shared {
                inner: Mutex::new(Inner {
                    tasks: Vec::new(),
                    firing: HashSet::new(),
                    closed: false,
                    read_only: false,
                    store_error: Some(error.message.clone()),
                    last_error: Some(error.message),
                }),
                wake: Condvar::new(),
                clock: Arc::new(SystemClock),
                delivery: Arc::new(NoDelivery),
                observer: Mutex::new(None),
                store_path: None,
                config: ScheduleConfig::default(),
            }),
            timer: Mutex::new(None),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.shared
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Starts the dispatch thread. Catch-up has already run in `open`.
    pub fn start_timer(&self) {
        let mut slot = self
            .timer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        {
            let inner = self.lock();
            if slot.is_some() || inner.closed || inner.read_only || inner.store_error.is_some() {
                return;
            }
        }
        let shared = self.shared.clone();
        match std::thread::Builder::new()
            .name("aox-schedule".to_string())
            .spawn(move || timer_loop(shared))
        {
            Ok(handle) => *slot = Some(handle),
            Err(error) => {
                self.lock().last_error =
                    Some(format!("the schedule timer could not start: {error}"));
            }
        }
    }

    /// Installs a log-only lifecycle observer. It runs outside the task lock.
    pub fn set_observer(&self, observer: Arc<dyn ScheduleObserver>) {
        *self
            .shared
            .observer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(observer);
    }

    fn notify(&self, action: &str, view: &ScheduleView) {
        if let Ok(observer) = self.shared.observer.lock() {
            if let Some(observer) = observer.as_ref() {
                observer.event(action, view);
            }
        }
    }

    /// Delivers every task that is due at the current clock time.
    pub fn tick(&self) {
        tick(&self.shared);
    }

    pub fn shutdown(&self) {
        {
            let mut inner = self.lock();
            inner.closed = true;
        }
        self.shared.wake.notify_all();
        let handle = self
            .timer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(handle) = handle {
            let _ = handle.join();
        }
        if let Some(lock_file) = self
            .store_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
        {
            drop(lock_file);
            if let Some(path) = &self.shared.store_path {
                store::remove_owner(path);
            }
        }
    }

    pub fn create(
        &self,
        request: ScheduleCreateRequest,
        actor: Option<SessionId>,
    ) -> Result<ScheduleView, ScheduleError> {
        let now = self.shared.clock.now_ms();
        let title = validate_title(&request.title)?;
        let prompt = validate_prompt(&request.prompt)?;
        let (timing, scheduled_at_ms) = timing::first_occurrence(&request.timing, now)?;
        let target = resolve_target(request.target, actor)?;
        let mut inner = self.lock();
        refuse_write(&inner)?;
        let task = StoredTask {
            id: ScheduleId::new(),
            title,
            prompt,
            timing,
            target,
            status: ScheduleStatus::Active,
            scheduled_at_ms,
            created_at_ms: now,
            updated_at_ms: now,
            last_delivery: None,
            delivery_history: Vec::new(),
            earlier_records_unavailable: false,
            earlier_records_pruned: false,
            last_error: None,
            retry_at_ms: None,
            failed_occurrence_at_ms: None,
            pending_delivery: None,
        };
        let view = task.view();
        inner.tasks.push(task);
        save(&self.shared, &mut inner)?;
        self.shared.wake.notify_all();
        drop(inner);
        self.notify("created", &view);
        Ok(view)
    }

    /// Lists tasks, or reports why the store is unavailable instead of
    /// presenting an empty list as "no schedules".
    pub fn list_result(&self) -> Result<Vec<ScheduleView>, ScheduleError> {
        let inner = self.lock();
        if let Some(message) = &inner.store_error {
            return Err(ScheduleError::new(
                ErrorCode::ScheduleStore,
                message.clone(),
            ));
        }
        let mut tasks = inner.tasks.iter().map(StoredTask::view).collect::<Vec<_>>();
        tasks.sort_by(|left, right| {
            let left_active = left.status == ScheduleStatus::Active;
            let right_active = right.status == ScheduleStatus::Active;
            right_active.cmp(&left_active).then_with(|| {
                if left_active {
                    left.scheduled_at_ms.cmp(&right.scheduled_at_ms)
                } else {
                    right.updated_at_ms.cmp(&left.updated_at_ms)
                }
            })
        });
        Ok(tasks)
    }

    /// Convenience for passive surfaces; the schedule list tool uses
    /// [`Self::list_result`] so a broken store is not shown as empty.
    #[must_use]
    pub fn list(&self) -> Vec<ScheduleView> {
        self.list_result().unwrap_or_default()
    }

    pub fn view(&self, id: ScheduleId) -> Result<ScheduleView, ScheduleError> {
        let inner = self.lock();
        if let Some(message) = &inner.store_error {
            return Err(ScheduleError::new(
                ErrorCode::ScheduleStore,
                message.clone(),
            ));
        }
        inner
            .tasks
            .iter()
            .find(|task| task.id == id)
            .map(StoredTask::view)
            .ok_or_else(|| not_found(id))
    }

    /// Newest-first saved deliveries.
    pub fn history(
        &self,
        id: ScheduleId,
        limit: usize,
    ) -> Result<Vec<ScheduleDeliveryRecord>, ScheduleError> {
        let inner = self.lock();
        let task = inner
            .tasks
            .iter()
            .find(|task| task.id == id)
            .ok_or_else(|| not_found(id))?;
        Ok(task
            .delivery_history
            .iter()
            .rev()
            .take(limit.max(1))
            .cloned()
            .collect())
    }

    pub fn edit(
        &self,
        id: ScheduleId,
        patch: SchedulePatch,
        expected_updated_at_ms: Option<i64>,
    ) -> Result<ScheduleView, ScheduleError> {
        let now = self.shared.clock.now_ms();
        let mut inner = self.lock();
        refuse_write(&inner)?;
        let index = inner
            .tasks
            .iter()
            .position(|task| task.id == id)
            .ok_or_else(|| not_found(id))?;
        if let Some(expected) = expected_updated_at_ms {
            if inner.tasks[index].updated_at_ms != expected {
                return Err(ScheduleError::new(
                    ErrorCode::ScheduleConflict,
                    format!("schedule {id} changed since revision {expected}"),
                ));
            }
        }
        let mut task = inner.tasks[index].clone();
        if let Some(title) = &patch.title {
            task.title = validate_title(title)?;
        }
        if let Some(prompt) = &patch.prompt {
            task.prompt = validate_prompt(prompt)?;
        }
        let mut timing_changed = false;
        if let Some(timing) = &patch.timing {
            if *timing != task.timing {
                let (normalized, at) = timing::first_occurrence(timing, now)?;
                task.timing = normalized;
                task.scheduled_at_ms = at;
                timing_changed = true;
                task.status = ScheduleStatus::Active;
            }
        }
        if let Some(target) = patch.target.clone() {
            task.target = resolve_target(Some(target), None)?;
            task.pending_delivery = None;
            task.failed_occurrence_at_ms = None;
        }
        if timing_changed {
            task.pending_delivery = None;
            task.failed_occurrence_at_ms = None;
        }
        match patch.active {
            Some(false) => {
                task.status = ScheduleStatus::Paused;
            }
            Some(true) if !timing_changed => {
                if task.status == ScheduleStatus::Paused {
                    match timing::next_occurrence(&task.timing, now)? {
                        Some(next) => {
                            task.scheduled_at_ms = next;
                            task.status = ScheduleStatus::Active;
                        }
                        None => {
                            return Err(ScheduleError::new(
                                ErrorCode::ScheduleInvalid,
                                "this task has no future occurrence; change its timing before resuming",
                            ));
                        }
                    }
                } else if task.status == ScheduleStatus::Ended {
                    return Err(ScheduleError::new(
                        ErrorCode::ScheduleInvalid,
                        "an ended task cannot resume; change its timing",
                    ));
                }
            }
            Some(true) => {
                task.status = ScheduleStatus::Active;
            }
            None => {}
        }
        task.updated_at_ms = now.max(task.updated_at_ms.saturating_add(1));
        task.retry_at_ms = None;
        task.last_error = None;
        let view = task.view();
        inner.tasks[index] = task;
        save(&self.shared, &mut inner)?;
        self.shared.wake.notify_all();
        drop(inner);
        self.notify("edited", &view);
        Ok(view)
    }

    pub fn delete(
        &self,
        id: ScheduleId,
        expected_updated_at_ms: Option<i64>,
    ) -> Result<(), ScheduleError> {
        let mut inner = self.lock();
        refuse_write(&inner)?;
        let index = inner
            .tasks
            .iter()
            .position(|task| task.id == id)
            .ok_or_else(|| not_found(id))?;
        if let Some(expected) = expected_updated_at_ms {
            if inner.tasks[index].updated_at_ms != expected {
                return Err(ScheduleError::new(
                    ErrorCode::ScheduleConflict,
                    format!("schedule {id} changed since revision {expected}"),
                ));
            }
        }
        let view = inner.tasks[index].view();
        inner.tasks.remove(index);
        save(&self.shared, &mut inner)?;
        self.shared.wake.notify_all();
        drop(inner);
        self.notify("deleted", &view);
        Ok(())
    }

    pub fn set_active(
        &self,
        id: ScheduleId,
        active: bool,
        expected_updated_at_ms: Option<i64>,
    ) -> Result<ScheduleView, ScheduleError> {
        self.edit(
            id,
            SchedulePatch {
                active: Some(active),
                ..SchedulePatch::default()
            },
            expected_updated_at_ms,
        )
    }

    /// Delivers one manual occurrence without moving the committed next time.
    pub fn run_now(&self, id: ScheduleId) -> Result<ScheduleView, ScheduleError> {
        let now = self.shared.clock.now_ms();
        fire_internal(&self.shared, id, Some(now), false, true)
    }

    #[must_use]
    pub fn last_error(&self) -> Option<String> {
        let inner = self.lock();
        inner
            .last_error
            .clone()
            .or_else(|| inner.store_error.clone())
    }
}

fn notify_shared(shared: &Shared, action: &str, view: &ScheduleView) {
    if let Ok(observer) = shared.observer.lock() {
        if let Some(observer) = observer.as_ref() {
            observer.event(action, view);
        }
    }
}

fn timer_loop(shared: Arc<Shared>) {
    loop {
        let now = shared.clock.now_ms();
        let wait_ms = {
            let inner = shared
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if inner.closed {
                return;
            }
            next_wait_ms(&inner, now, shared.config.tick_ms)
        };
        let inner = shared
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (inner, _) = shared
            .wake
            .wait_timeout(inner, Duration::from_millis(wait_ms))
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let closed = inner.closed;
        drop(inner);
        if closed {
            return;
        }
        tick(&shared);
    }
}

fn tick(shared: &Shared) {
    let mut tried = HashSet::new();
    loop {
        let now = shared.clock.now_ms();
        let id = {
            let inner = shared
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if inner.closed || inner.store_error.is_some() {
                return;
            }
            inner
                .tasks
                .iter()
                .filter(|task| {
                    task.status == ScheduleStatus::Active
                        && task.scheduled_at_ms <= now
                        && task.retry_at_ms.is_none_or(|retry| retry <= now)
                        && task.failed_occurrence_at_ms != Some(task.scheduled_at_ms)
                        && !inner.firing.contains(&task.id)
                        && !tried.contains(&task.id)
                })
                .min_by_key(|task| task.scheduled_at_ms)
                .map(|task| task.id)
        };
        let Some(id) = id else {
            return;
        };
        tried.insert(id);
        let _ = fire_internal(shared, id, None, true, false);
    }
}

/// Delivers one occurrence. Timed fires advance the rule; manual runs do not.
fn fire_internal(
    shared: &Shared,
    id: ScheduleId,
    occurrence_override: Option<i64>,
    advance: bool,
    is_run_now: bool,
) -> Result<ScheduleView, ScheduleError> {
    let now = shared.clock.now_ms();
    let (
        occurrence,
        target,
        prompt,
        message_id,
        pending_session_id,
        locked_updated_at,
        locked_target,
    ) = {
        let mut inner = shared
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if is_run_now {
            refuse_write(&inner)?;
        } else if inner.closed {
            return Err(ScheduleError::new(
                ErrorCode::ScheduleInvalid,
                "the schedule service is shutting down",
            ));
        }
        if inner.firing.contains(&id) {
            return Err(ScheduleError::new(
                ErrorCode::ScheduleConflict,
                "the schedule is already being delivered",
            ));
        }
        let task = inner
            .tasks
            .iter()
            .find(|task| task.id == id)
            .ok_or_else(|| not_found(id))?;
        if is_run_now {
            if task.status == ScheduleStatus::Ended {
                return Err(ScheduleError::new(
                    ErrorCode::ScheduleInvalid,
                    "an ended task cannot run",
                ));
            }
            if task.pending_delivery.is_some() {
                return Err(ScheduleError::new(
                    ErrorCode::ScheduleConflict,
                    "the schedule has a pending delivery awaiting recovery",
                ));
            }
            if let Some(receipt) = &task.last_delivery {
                if receipt.delivered_at_ms + MIN_SCHEDULE_INTERVAL_SECONDS as i64 * 1000 > now {
                    return Err(ScheduleError::new(
                        ErrorCode::ScheduleTooFrequent,
                        format!(
                            "schedule {id} delivered within the last {MIN_SCHEDULE_INTERVAL_SECONDS} seconds"
                        ),
                    ));
                }
            }
        } else {
            if task.status != ScheduleStatus::Active {
                return Err(ScheduleError::new(
                    ErrorCode::ScheduleInvalid,
                    "the schedule is not active",
                ));
            }
            if let Some(floor) = task.last_delivery.as_ref().map(|receipt| {
                receipt.delivered_at_ms + MIN_SCHEDULE_INTERVAL_SECONDS as i64 * 1000
            }) {
                if floor > now {
                    if let Some(task) = inner.tasks.iter_mut().find(|task| task.id == id) {
                        task.retry_at_ms = Some(floor);
                    }
                    return Err(ScheduleError::new(
                        ErrorCode::ScheduleTooFrequent,
                        "the delivery floor has not elapsed",
                    ));
                }
            }
        }
        if is_run_now {
            if let Some(task) = inner.tasks.iter_mut().find(|task| task.id == id) {
                task.failed_occurrence_at_ms = None;
            }
        }
        let task = inner
            .tasks
            .iter()
            .find(|task| task.id == id)
            .ok_or_else(|| not_found(id))?;
        let occurrence = occurrence_override.unwrap_or(task.scheduled_at_ms);
        let target = task.target.clone();
        let prompt = task.prompt.clone();
        let locked_updated_at = task.updated_at_ms;
        let pending_existing = task
            .pending_delivery
            .as_ref()
            .filter(|pending| pending.occurrence_at_ms == occurrence);
        let message_id = pending_existing.map_or_else(MessageId::new, |pending| pending.message_id);
        let pending_session_id = pending_existing
            .and_then(|pending| pending.target_session_id)
            .or_else(|| match &task.target {
                ScheduleTarget::Session { session_id }
                | ScheduleTarget::NewOnce { session_id, .. } => Some(*session_id),
                ScheduleTarget::New { .. } => Some(SessionId::new()),
            });
        inner.firing.insert(id);
        if let Some(task) = inner.tasks.iter_mut().find(|task| task.id == id) {
            if task.pending_delivery.as_ref().is_none_or(|pending| {
                pending.occurrence_at_ms != occurrence
                    || pending.message_id != message_id
                    || pending.target_session_id != pending_session_id
            }) {
                task.pending_delivery = Some(store::PendingDelivery {
                    occurrence_at_ms: occurrence,
                    message_id,
                    target_session_id: pending_session_id,
                });
                if let Err(error) = save(shared, &mut inner) {
                    inner.firing.remove(&id);
                    return Err(error);
                }
            }
        }
        (
            occurrence,
            target.clone(),
            prompt,
            message_id,
            pending_session_id,
            locked_updated_at,
            target,
        )
    };
    let mut message = Message::new(
        MessageRole::User,
        MessageSource::Schedule {
            schedule_id: id,
            occurrence_at_ms: occurrence,
        },
        vec![ContentBlock::text(schedule_reminder_text(&prompt))],
    );
    message.id = message_id;
    let delivered = shared
        .delivery
        .deliver_with_pending(&target, message, pending_session_id);
    let mut inner = shared
        .inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    inner.firing.remove(&id);
    match delivered {
        Err(error) => {
            let Some(task) = inner.tasks.iter_mut().find(|task| task.id == id) else {
                return Err(not_found(id));
            };
            let concurrently_edited = task.updated_at_ms != locked_updated_at;
            if !concurrently_edited {
                if shared.config.retry_ms > 0 && advance && task.retry_at_ms.is_none() {
                    task.last_error = Some(error.message.clone());
                    task.retry_at_ms = Some(now.saturating_add(shared.config.retry_ms));
                    task.updated_at_ms = now.max(task.updated_at_ms.saturating_add(1));
                    let view = task.view();
                    inner.last_error =
                        Some(format!("schedule {id} delivery failed; retrying: {error}"));
                    let _ = save(shared, &mut inner);
                    drop(inner);
                    notify_shared(shared, "retry_scheduled", &view);
                } else {
                    task.pending_delivery = None;
                    task.last_error = Some(error.message.clone());
                    task.retry_at_ms = None;
                    task.failed_occurrence_at_ms = Some(occurrence);
                    if advance {
                        let advance_at = occurrence.max(now);
                        if task.timing.is_recurring() {
                            match advance_occurrence(task, advance_at, now) {
                                Ok(Some(next)) => task.scheduled_at_ms = next,
                                Ok(None) => task.status = ScheduleStatus::Ended,
                                Err(advance_error) => {
                                    task.last_error = Some(advance_error.message);
                                    task.status = ScheduleStatus::Ended;
                                }
                            }
                        } else {
                            task.status = ScheduleStatus::Ended;
                        }
                    }
                    task.updated_at_ms = now.max(task.updated_at_ms.saturating_add(1));
                    let view = task.view();
                    inner.last_error = Some(format!("schedule {id} was not delivered: {error}"));
                    let _ = save(shared, &mut inner);
                    drop(inner);
                    notify_shared(shared, "failed", &view);
                }
            }
            Err(error)
        }
        Ok(ack) => {
            let Some(task) = inner.tasks.iter_mut().find(|task| task.id == id) else {
                return Err(not_found(id));
            };
            let concurrently_edited = task.updated_at_ms != locked_updated_at;
            let receipt = ScheduleDeliveryReceipt {
                scheduled_at_ms: occurrence,
                delivered_at_ms: shared.clock.now_ms(),
                message_id,
                target_session_id: ack.target_session_id,
            };
            task.record_delivery(
                receipt,
                shared.config.history_days,
                shared.config.history_records,
            );
            if (!concurrently_edited || task.target == locked_target)
                && task
                    .target
                    .session_id()
                    .is_some_and(|session| session == ack.target_session_id)
                && matches!(&task.target, ScheduleTarget::NewOnce { .. })
            {
                task.target = ScheduleTarget::Session {
                    session_id: ack.target_session_id,
                };
            }
            if !concurrently_edited {
                task.retry_at_ms = None;
                task.failed_occurrence_at_ms = None;
                task.pending_delivery = None;
                task.last_error = None;
                if advance {
                    let advance_at = occurrence.max(now);
                    if task.timing.is_recurring() {
                        match advance_occurrence(task, advance_at, now) {
                            Ok(Some(next)) => task.scheduled_at_ms = next,
                            Ok(None) => task.status = ScheduleStatus::Ended,
                            Err(error) => {
                                task.last_error = Some(error.message.clone());
                                task.status = ScheduleStatus::Ended;
                            }
                        }
                    } else {
                        task.status = ScheduleStatus::Ended;
                    }
                }
                task.updated_at_ms = now.max(task.updated_at_ms.saturating_add(1));
            }
            let view = task.view();
            if let Err(error) = save(shared, &mut inner) {
                inner.last_error = Some(error.message.clone());
                return Err(error);
            }
            shared.wake.notify_all();
            drop(inner);
            notify_shared(shared, "delivered", &view);
            Ok(view)
        }
    }
}

/// Next future occurrence that also respects the delivery floor.
fn advance_occurrence(
    task: &StoredTask,
    after_ms: i64,
    now: i64,
) -> Result<Option<i64>, ScheduleError> {
    let floor = after_ms + MIN_SCHEDULE_INTERVAL_SECONDS as i64 * 1000;
    let min_next = floor.max(now.saturating_add(1));
    if let aox_types::ScheduleTiming::Every { every_seconds } = &task.timing {
        let step_ms = i64::try_from(*every_seconds)
            .ok()
            .and_then(|seconds| seconds.checked_mul(1000))
            .ok_or_else(|| {
                ScheduleError::new(ErrorCode::ScheduleInvalid, "the delay is too large")
            })?;
        if step_ms <= 0 {
            return Ok(None);
        }
        let delta = min_next.saturating_sub(after_ms);
        let k = if delta <= 0 {
            1
        } else {
            ((delta - 1) / step_ms).saturating_add(1)
        };
        let next = k
            .checked_mul(step_ms)
            .and_then(|offset| after_ms.checked_add(offset))
            .ok_or_else(|| {
                ScheduleError::new(
                    ErrorCode::ScheduleInvalid,
                    "the resulting instant is out of range",
                )
            })?;
        return Ok(Some(next));
    }
    timing::next_occurrence(&task.timing, min_next.saturating_sub(1))
}

fn next_wait_ms(inner: &Inner, now: i64, tick_ms: u64) -> u64 {
    let until = inner
        .tasks
        .iter()
        .filter(|task| task.status == ScheduleStatus::Active)
        .filter_map(|task| {
            let at = task
                .scheduled_at_ms
                .max(task.retry_at_ms.unwrap_or(i64::MIN));
            (at > now).then_some(at - now)
        })
        .min()
        .unwrap_or(tick_ms as i64);
    u64::try_from(until.clamp(10, tick_ms.max(10) as i64)).unwrap_or(10)
}

fn save(shared: &Shared, inner: &mut Inner) -> Result<(), ScheduleError> {
    if let Some(path) = &shared.store_path {
        store::save(path, &inner.tasks)?;
    }
    Ok(())
}

fn refuse_write(inner: &Inner) -> Result<(), ScheduleError> {
    if let Some(error) = &inner.store_error {
        return Err(ScheduleError::new(ErrorCode::ScheduleStore, error.clone()));
    }
    if inner.read_only {
        return Err(ScheduleError::new(
            ErrorCode::ScheduleUnavailable,
            "the schedule store is read-only",
        ));
    }
    if inner.closed {
        return Err(ScheduleError::new(
            ErrorCode::ScheduleInvalid,
            "the schedule service is shutting down",
        ));
    }
    Ok(())
}

fn resolve_target(
    request: Option<ScheduleTargetRequest>,
    actor: Option<SessionId>,
) -> Result<ScheduleTarget, ScheduleError> {
    match request {
        Some(ScheduleTargetRequest::Session { session_id }) => {
            Ok(ScheduleTarget::Session { session_id })
        }
        Some(ScheduleTargetRequest::NewOnce { cwd }) => {
            validate_target_cwd(cwd.as_deref())?;
            Ok(ScheduleTarget::NewOnce {
                session_id: SessionId::new(),
                cwd,
            })
        }
        Some(ScheduleTargetRequest::New { cwd }) => {
            validate_target_cwd(cwd.as_deref())?;
            Ok(ScheduleTarget::New { cwd })
        }
        None => actor
            .map(|session_id| ScheduleTarget::Session { session_id })
            .ok_or_else(|| {
                ScheduleError::new(
                    ErrorCode::ScheduleInvalid,
                    "a target session is required when no acting session is available",
                )
            }),
    }
}

fn validate_target_cwd(cwd: Option<&str>) -> Result<(), ScheduleError> {
    let Some(cwd) = cwd else {
        return Ok(());
    };
    if cwd.trim().is_empty() || cwd.contains('\0') {
        return Err(ScheduleError::new(
            ErrorCode::ScheduleInvalid,
            "target working directory must be non-empty and valid",
        ));
    }
    Ok(())
}

fn validate_title(title: &str) -> Result<String, ScheduleError> {
    let title = title.trim();
    if title.is_empty() {
        return Err(ScheduleError::new(
            ErrorCode::ScheduleInvalid,
            "title must be non-empty",
        ));
    }
    if title.chars().count() > MAX_SCHEDULE_TITLE_CHARS {
        return Err(ScheduleError::new(
            ErrorCode::ScheduleInvalid,
            format!("title must be at most {MAX_SCHEDULE_TITLE_CHARS} characters"),
        ));
    }
    Ok(title.to_string())
}

fn validate_prompt(prompt: &str) -> Result<String, ScheduleError> {
    let prompt = prompt.trim();
    if prompt.is_empty() {
        return Err(ScheduleError::new(
            ErrorCode::ScheduleInvalid,
            "prompt must be non-empty",
        ));
    }
    Ok(prompt.to_string())
}

fn not_found(id: ScheduleId) -> ScheduleError {
    ScheduleError::new(
        ErrorCode::ScheduleNotFound,
        format!("unknown schedule {id}"),
    )
}

impl Drop for ScheduleService {
    fn drop(&mut self) {
        self.release_ownership();
    }
}

struct NoDelivery;

impl ScheduleDelivery for NoDelivery {
    fn deliver(
        &self,
        _target: &ScheduleTarget,
        _message: Message,
    ) -> Result<DeliveryAck, ScheduleError> {
        Err(ScheduleError::new(
            ErrorCode::ScheduleStore,
            "no schedule delivery service is attached",
        ))
    }
}
