use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::str::FromStr;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aox_tools::{JobControl, JobRequest};
use aox_types::{
    render_job_delta, ErrorCode, JobChannel, JobChunk, JobError, JobId, JobKillOutcome,
    JobOutputInfo, JobRead, JobStatus, JobView, DEFAULT_MAX_ACTIVE_JOBS, JOB_INLINE_BYTES,
    JOB_RING_BYTES, JOB_SETTLED_BYTES,
};
use serde::{Deserialize, Serialize};

use crate::ring::OutputRing;

const POLL_INTERVAL: Duration = Duration::from_millis(20);
const SHUTDOWN_WAIT: Duration = Duration::from_secs(5);
const MAX_SETTLED_JOBS: usize = 32;
pub const MAX_SPILL_BYTES: u64 = 16 * 1024 * 1024;
const META_VERSION: u32 = 1;

/// Receives settlements the model did not already collect. The host decides
/// how a notice reaches the agent; this service only reports it once.
pub trait JobNotifier: Send + Sync {
    fn settled(&self, view: &JobView, inline_output: Option<&str>);
    /// Log-only lifecycle observation. The default keeps existing notifiers
    /// source-compatible.
    fn lifecycle(&self, _action: &str, _view: &JobView) {}
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JobEventKind {
    Registered,
    Progress,
    Output,
    Settled,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JobEvent {
    pub kind: JobEventKind,
    pub job: JobView,
    pub chunk: Option<JobChunk>,
}

pub trait JobEventListener: Send + Sync {
    fn on_event(&self, event: &JobEvent);
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JobOutcome {
    pub status: JobStatus,
    pub exit_code: Option<i32>,
    pub detail: Option<String>,
    pub result: Option<String>,
}

impl JobOutcome {
    #[must_use]
    pub fn completed(exit_code: Option<i32>) -> Self {
        Self {
            status: JobStatus::Completed,
            exit_code,
            detail: Some(format!("exit code: {}", exit_code.unwrap_or(0))),
            result: None,
        }
    }
}

pub trait JobExecution: Send + Sync {
    fn kill(&self, reason: Option<&str>) -> Result<(), JobError>;
}

pub trait JobProducer: Send + Sync + fmt::Debug {
    fn kind(&self) -> &str;

    fn start(
        &self,
        id: JobId,
        request: JobRequest,
        sink: JobSink,
    ) -> Result<Box<dyn JobExecution>, JobError>;
}

#[derive(Clone)]
pub struct JobSink {
    id: JobId,
    shared: Arc<Shared>,
}

impl fmt::Debug for JobSink {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("JobSink")
            .field("id", &self.id)
            .finish()
    }
}

impl JobSink {
    #[must_use]
    pub fn id(&self) -> JobId {
        self.id
    }

    pub fn append(&self, channel: JobChannel, text: impl Into<String>) {
        append(&self.shared, self.id, text.into(), channel);
    }

    pub fn append_bytes(&self, channel: JobChannel, bytes: &[u8]) {
        if !bytes.is_empty() {
            append(
                &self.shared,
                self.id,
                String::from_utf8_lossy(bytes).into_owned(),
                channel,
            );
        }
    }

    pub fn set_progress(&self, progress: Option<String>) {
        update_progress(&self.shared, self.id, progress);
    }

    pub fn finish(&self, outcome: JobOutcome) {
        settle_outcome(&self.shared, self.id, outcome);
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct PersistedJob {
    version: u32,
    view: JobView,
    cursor: u64,
}

pub(crate) struct Shared {
    inner: Mutex<Inner>,
    wake: Condvar,
    notifier: Option<Arc<dyn JobNotifier>>,
    listeners: Mutex<HashMap<u64, Arc<dyn JobEventListener>>>,
    next_listener: Mutex<u64>,
    producers: Mutex<HashMap<String, Arc<dyn JobProducer>>>,
    ring_bytes: usize,
    settled_bytes: usize,
    max_active: usize,
    max_spill_bytes: u64,
    spill_dir: PathBuf,
    store_error: Mutex<Option<String>>,
}

struct Inner {
    order: Vec<JobId>,
    jobs: HashMap<JobId, JobRecord>,
    closed: bool,
}

struct JobRecord {
    view: JobView,
    ring: OutputRing,
    cursor: u64,
    waiters: usize,
    foreground: bool,
    kill_reason: Option<String>,
    suppressed: bool,
    execution: Option<Arc<dyn JobExecution>>,
    spill: Vec<Option<File>>,
    spill_bytes: [u64; 2],
}

/// Process-local registry. Shell and producer jobs outlive the turn that
/// started them, persist metadata to `spill_dir`, and recover across restarts
/// as historical settled records.
pub struct JobService {
    shared: Arc<Shared>,
}

impl fmt::Debug for JobService {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.lock();
        formatter
            .debug_struct("JobService")
            .field("jobs", &state.order.len())
            .field("closed", &state.closed)
            .field("spill_dir", &self.shared.spill_dir)
            .finish()
    }
}

impl JobService {
    #[must_use]
    pub fn new(spill_dir: impl Into<PathBuf>, notifier: Option<Arc<dyn JobNotifier>>) -> Self {
        Self::with_limits(
            spill_dir,
            notifier,
            JOB_RING_BYTES,
            JOB_SETTLED_BYTES,
            DEFAULT_MAX_ACTIVE_JOBS,
        )
    }

    #[must_use]
    pub fn with_limits(
        spill_dir: impl Into<PathBuf>,
        notifier: Option<Arc<dyn JobNotifier>>,
        ring_bytes: usize,
        settled_bytes: usize,
        max_active: usize,
    ) -> Self {
        let spill_dir = spill_dir.into();
        let settled_bytes = settled_bytes.max(1);
        let ring_bytes = ring_bytes.max(1);
        let (order, jobs, load_error) = load_persisted(&spill_dir, settled_bytes);
        let mut producers: HashMap<String, Arc<dyn JobProducer>> = HashMap::new();
        producers.insert("shell".to_string(), Arc::new(ShellJobProducer));
        Self {
            shared: Arc::new(Shared {
                inner: Mutex::new(Inner {
                    order,
                    jobs,
                    closed: false,
                }),
                wake: Condvar::new(),
                notifier,
                listeners: Mutex::new(HashMap::new()),
                next_listener: Mutex::new(1),
                producers: Mutex::new(producers),
                ring_bytes,
                settled_bytes,
                max_active: max_active.max(1),
                max_spill_bytes: MAX_SPILL_BYTES,
                spill_dir,
                store_error: Mutex::new(load_error),
            }),
        }
    }

    pub fn register_producer(&self, producer: Arc<dyn JobProducer>) {
        self.shared
            .producers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(producer.kind().to_string(), producer);
    }

    pub fn subscribe(&self, listener: Arc<dyn JobEventListener>) -> u64 {
        let mut next = self
            .shared
            .next_listener
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let id = *next;
        *next = next.saturating_add(1);
        self.shared
            .listeners
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(id, listener);
        id
    }

    pub fn unsubscribe(&self, subscription_id: u64) {
        self.shared
            .listeners
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&subscription_id);
    }

    #[must_use]
    pub fn last_store_error(&self) -> Option<String> {
        self.shared
            .store_error
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.shared
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn start(&self, request: JobRequest) -> Result<JobView, JobError> {
        self.start_internal(request, false)
    }

    pub fn start_foreground(&self, request: JobRequest) -> Result<JobView, JobError> {
        self.start_internal(request, true)
    }

    fn start_internal(&self, request: JobRequest, foreground: bool) -> Result<JobView, JobError> {
        let producer = self
            .shared
            .producers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&request.kind)
            .cloned()
            .ok_or_else(|| {
                JobError::new(
                    ErrorCode::JobInvalid,
                    format!("unknown background job producer kind: {}", request.kind),
                )
            })?;
        let id = JobId::new();
        {
            let mut state = self.lock();
            if state.closed {
                return Err(JobError::new(
                    ErrorCode::JobUnavailable,
                    "the background job service is shutting down",
                ));
            }
            prune_settled(&self.shared.spill_dir, &mut state);
            let active = state
                .jobs
                .values()
                .filter(|job| !job.view.status.is_terminal())
                .count();
            if active >= self.shared.max_active {
                return Err(JobError::new(
                    ErrorCode::JobLimitReached,
                    format!(
                        "background job limit reached (limit: {}); use job_kill or wait for a job to finish",
                        self.shared.max_active
                    ),
                ));
            }
        }

        let (spill, spill_paths) = open_spill(&self.shared.spill_dir, id);
        let started_at = now_millis();
        let view = JobView {
            id,
            kind: request.kind.clone(),
            label: request.label.clone(),
            status: JobStatus::Running,
            progress: None,
            detail: None,
            exit_code: None,
            started_at,
            finished_at: None,
            output: JobOutputInfo {
                total: 0,
                earliest: 0,
                spill_paths: spill_paths.clone(),
            },
        };
        {
            let mut state = self.lock();
            if state.closed {
                remove_paths(&spill_paths);
                return Err(JobError::new(
                    ErrorCode::JobUnavailable,
                    "the background job service is shutting down",
                ));
            }
            state.order.push(id);
            state.jobs.insert(
                id,
                JobRecord {
                    view: view.clone(),
                    ring: OutputRing::default(),
                    cursor: 0,
                    waiters: 0,
                    foreground,
                    kill_reason: None,
                    suppressed: foreground,
                    execution: None,
                    spill,
                    spill_bytes: [0, 0],
                },
            );
            persist_record(&self.shared, id, state.jobs.get(&id).expect("inserted"));
        }

        let sink = JobSink {
            id,
            shared: self.shared.clone(),
        };
        let execution = match producer.start(id, request, sink) {
            Ok(execution) => Arc::<dyn JobExecution>::from(execution),
            Err(error) => {
                let mut state = self.lock();
                if let Some(mut record) = state.jobs.remove(&id) {
                    remove_spills(&self.shared.spill_dir, &mut record);
                }
                state.order.retain(|queued| *queued != id);
                return Err(error);
            }
        };
        {
            let mut state = self.lock();
            if let Some(record) = state.jobs.get_mut(&id) {
                record.execution = Some(execution.clone());
                if record.view.status == JobStatus::Stopping {
                    let reason = record.kill_reason.clone();
                    drop(state);
                    let _ = execution.kill(reason.as_deref());
                }
            }
        }
        if let Some(notifier) = &self.shared.notifier {
            notifier.lifecycle("started", &view);
        }
        emit_event(
            &self.shared,
            JobEvent {
                kind: JobEventKind::Registered,
                job: view.clone(),
                chunk: None,
            },
        );
        Ok(view)
    }

    pub fn set_progress(&self, id: JobId, progress: Option<String>) -> Result<(), JobError> {
        {
            let state = self.lock();
            if !state.jobs.contains_key(&id) {
                return Err(not_found(id));
            }
        }
        update_progress(&self.shared, id, progress);
        Ok(())
    }

    pub fn get(&self, id: JobId) -> Result<JobView, JobError> {
        let state = self.lock();
        state
            .jobs
            .get(&id)
            .map(|record| record.view.clone())
            .ok_or_else(|| not_found(id))
    }

    #[must_use]
    pub fn list(&self) -> Vec<JobView> {
        let state = self.lock();
        state
            .order
            .iter()
            .filter_map(|id| state.jobs.get(id))
            .map(|record| record.view.clone())
            .collect()
    }

    /// Forgets a settled job whose result was already returned inline.
    pub fn remove(&self, id: JobId) -> Result<(), JobError> {
        let mut state = self.lock();
        let terminal = state
            .jobs
            .get(&id)
            .is_some_and(|record| record.view.status.is_terminal());
        if !terminal {
            return Err(JobError::new(ErrorCode::JobInvalid, "job is still running"));
        }
        let mut record = state.jobs.remove(&id).expect("checked");
        let view = record.view.clone();
        remove_spills(&self.shared.spill_dir, &mut record);
        state.order.retain(|job| *job != id);
        drop(state);
        if let Some(notifier) = &self.shared.notifier {
            notifier.lifecycle("removed", &view);
        }
        Ok(())
    }

    /// Consuming model read: advances the job's model cursor.
    pub fn read(&self, id: JobId) -> Result<JobRead, JobError> {
        let mut state = self.lock();
        let record = state.jobs.get_mut(&id).ok_or_else(|| not_found(id))?;
        let (chunks, next, lossy) = record.ring.read_from(record.cursor);
        record.cursor = next;
        if record.view.status.is_terminal() {
            record.ring.trim(
                (self.shared.settled_bytes as u64)
                    .max(record.ring.total.saturating_sub(record.cursor)) as usize,
            );
        }
        refresh_output(record);
        persist_record(&self.shared, id, record);
        Ok(JobRead {
            chunks,
            lossy,
            job: record.view.clone(),
        })
    }

    /// Non-consuming observer read starting from `offset`.
    pub fn read_at(
        &self,
        id: JobId,
        offset: u64,
    ) -> Result<(Vec<JobChunk>, u64, bool, JobView), JobError> {
        let state = self.lock();
        let record = state.jobs.get(&id).ok_or_else(|| not_found(id))?;
        let (chunks, next, lossy) = record.ring.read_from(offset);
        Ok((chunks, next, lossy, record.view.clone()))
    }

    pub fn wait(&self, id: JobId, timeout: Duration) -> Result<JobView, JobError> {
        let mut waiter_guard = WaiterGuard::new(&self.shared, id);
        let mut state = self.lock();
        let Some(record) = state.jobs.get_mut(&id) else {
            return Err(not_found(id));
        };
        if record.view.status.is_terminal() {
            return Ok(record.view.clone());
        }
        record.waiters += 1;
        waiter_guard.active = true;
        let deadline = Instant::now() + timeout;
        loop {
            let settled = state
                .jobs
                .get(&id)
                .is_none_or(|record| record.view.status.is_terminal());
            if settled {
                break;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let (next, _) = self
                .shared
                .wake
                .wait_timeout(state, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state = next;
        }
        if let Some(record) = state.jobs.get_mut(&id) {
            record.waiters = record.waiters.saturating_sub(1);
        }
        waiter_guard.active = false;
        state
            .jobs
            .get(&id)
            .map(|record| record.view.clone())
            .ok_or_else(|| not_found(id))
    }

    pub fn kill(&self, id: JobId, reason: Option<&str>) -> Result<JobKillOutcome, JobError> {
        let (execution, view) = {
            let mut state = self.lock();
            let record = state.jobs.get_mut(&id).ok_or_else(|| not_found(id))?;
            if record.view.status.is_terminal() {
                return Ok(JobKillOutcome::AlreadyFinished);
            }
            record.suppressed = true;
            let transitioned = record.view.status != JobStatus::Stopping;
            if transitioned {
                record.view.status = JobStatus::Stopping;
                if let Some(reason) = reason {
                    record.kill_reason = Some(reason.to_string());
                }
                persist_record(&self.shared, id, record);
            }
            (
                record.execution.clone(),
                transitioned.then(|| record.view.clone()),
            )
        };
        if let (Some(notifier), Some(view)) = (&self.shared.notifier, view.as_ref()) {
            notifier.lifecycle("killing", view);
        }
        if let Some(execution) = execution {
            execution.kill(reason)?;
        }
        Ok(JobKillOutcome::Requested)
    }

    /// Kills every live job and waits a bounded time for the records to settle.
    pub fn shutdown(&self) {
        let mut executions = Vec::new();
        {
            let mut state = self.lock();
            state.closed = true;
            for record in state.jobs.values_mut() {
                if !record.view.status.is_terminal() {
                    record.suppressed = true;
                    record.view.status = JobStatus::Stopping;
                    record
                        .kill_reason
                        .get_or_insert_with(|| "shutdown".to_string());
                    if let Some(execution) = &record.execution {
                        executions.push(execution.clone());
                    }
                }
            }
        }
        for execution in executions {
            let _ = execution.kill(Some("shutdown"));
        }
        let deadline = Instant::now() + SHUTDOWN_WAIT;
        let mut state = self.lock();
        while state
            .jobs
            .values()
            .any(|record| !record.view.status.is_terminal())
        {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let (next, _) = self
                .shared
                .wake
                .wait_timeout(state, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state = next;
        }
    }
}

#[derive(Debug)]
struct ShellJobProducer;

struct ShellExecution {
    child: Arc<Mutex<Option<Child>>>,
    reaper: Mutex<Option<JoinHandle<()>>>,
}

impl JobExecution for ShellExecution {
    fn kill(&self, _reason: Option<&str>) -> Result<(), JobError> {
        if let Some(child) = self
            .child
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_mut()
        {
            terminate(child);
        }
        Ok(())
    }
}

impl Drop for ShellExecution {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.reaper.lock() {
            let _ = guard.take();
        }
    }
}

impl JobProducer for ShellJobProducer {
    fn kind(&self) -> &str {
        "shell"
    }

    fn start(
        &self,
        id: JobId,
        request: JobRequest,
        sink: JobSink,
    ) -> Result<Box<dyn JobExecution>, JobError> {
        if request.argv.is_empty() {
            return Err(JobError::new(
                ErrorCode::JobInvalid,
                "the background command is empty",
            ));
        }
        let mut command = Command::new(&request.argv[0]);
        command
            .args(&request.argv[1..])
            .current_dir(&request.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env_clear();
        for (key, value) in &request.env {
            command.env(key, value);
        }
        #[cfg(windows)]
        {
            use std::io::IsTerminal;
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            if !(std::io::stdout().is_terminal() && is_sandbox_helper(&request.argv[0])) {
                command.creation_flags(CREATE_NO_WINDOW);
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = command.spawn().map_err(|error| {
            JobError::new(
                ErrorCode::JobSpawnFailed,
                format!("failed to start the background command: {error}"),
            )
        })?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let child = Arc::new(Mutex::new(Some(child)));
        let mut readers = Vec::new();
        if let Some(stdout) = stdout {
            readers.push(spawn_reader(sink.clone(), stdout, JobChannel::Stdout));
        }
        if let Some(stderr) = stderr {
            readers.push(spawn_reader(sink.clone(), stderr, JobChannel::Stderr));
        }
        let watch_child = child.clone();
        let reaper = std::thread::Builder::new()
            .name(format!("aox-job-{}", &id.to_string()[..8]))
            .spawn(move || reaper_loop(sink, watch_child, readers))
            .map_err(|error| {
                if let Some(child) = child
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .as_mut()
                {
                    terminate(child);
                }
                JobError::new(
                    ErrorCode::JobSpawnFailed,
                    format!("the job watcher could not start: {error}"),
                )
            })?;
        Ok(Box::new(ShellExecution {
            child,
            reaper: Mutex::new(Some(reaper)),
        }))
    }
}

#[cfg(windows)]
fn is_sandbox_helper(program: &str) -> bool {
    Path::new(program)
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            name.eq_ignore_ascii_case("aox-sandbox-win.exe")
                || name.eq_ignore_ascii_case("aox-sandbox-win")
        })
}

fn spawn_reader<R: Read + Send + 'static>(
    sink: JobSink,
    mut pipe: R,
    channel: JobChannel,
) -> JoinHandle<()> {
    let name = format!(
        "aox-job-{}-{}",
        &sink.id().to_string()[..8],
        match channel {
            JobChannel::Stdout => "out",
            JobChannel::Stderr => "err",
        }
    );
    std::thread::Builder::new()
        .name(name)
        .spawn(move || {
            let mut buffer = [0u8; 8192];
            let mut carry = Vec::with_capacity(4);
            loop {
                match pipe.read(&mut buffer) {
                    Ok(0) => {
                        if !carry.is_empty() {
                            sink.append(channel, String::from_utf8_lossy(&carry).into_owned());
                            carry.clear();
                        }
                        break;
                    }
                    Ok(read) => flush_utf8_chunk(&sink, channel, &mut carry, &buffer[..read]),
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        if !carry.is_empty() {
                            sink.append(channel, String::from_utf8_lossy(&carry).into_owned());
                            carry.clear();
                        }
                        break;
                    }
                }
            }
        })
        .ok()
        .unwrap_or_else(|| std::thread::spawn(|| {}))
}

fn flush_utf8_chunk(sink: &JobSink, channel: JobChannel, carry: &mut Vec<u8>, chunk: &[u8]) {
    if chunk.is_empty() {
        return;
    }
    let slice: &[u8] = if carry.is_empty() {
        chunk
    } else {
        carry.extend_from_slice(chunk);
        carry.as_slice()
    };
    let mut offset = 0usize;
    let mut decoded = String::new();
    while offset < slice.len() {
        match std::str::from_utf8(&slice[offset..]) {
            Ok(valid) => {
                decoded.push_str(valid);
                offset = slice.len();
                break;
            }
            Err(error) => {
                let valid_up_to = error.valid_up_to();
                if valid_up_to > 0 {
                    // SAFETY invariant avoided: `from_utf8` verified `0..valid_up_to`.
                    if let Ok(valid) = std::str::from_utf8(&slice[offset..offset + valid_up_to]) {
                        decoded.push_str(valid);
                    }
                    offset += valid_up_to;
                }
                match error.error_len() {
                    Some(invalid_len) => {
                        decoded.push('\u{FFFD}');
                        offset += invalid_len;
                    }
                    None => break,
                }
            }
        }
    }
    if !decoded.is_empty() {
        sink.append(channel, decoded);
    }
    if offset < slice.len() {
        let remainder = slice[offset..].to_vec();
        *carry = remainder;
    } else {
        carry.clear();
    }
}

fn reaper_loop(sink: JobSink, child: Arc<Mutex<Option<Child>>>, readers: Vec<JoinHandle<()>>) {
    let exit = loop {
        std::thread::sleep(POLL_INTERVAL);
        let outcome = {
            let mut guard = child
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match guard.as_mut() {
                Some(child) => match child.try_wait() {
                    Ok(Some(status)) => Some(Ok(status.code())),
                    Ok(None) => None,
                    Err(error) => Some(Err(error.to_string())),
                },
                None => Some(Err("the job process handle was lost".to_string())),
            }
        };
        if let Some(exit) = outcome {
            break exit;
        }
    };
    #[cfg(unix)]
    {
        let pid = child
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .map(Child::id);
        if let Some(pid) = pid {
            kill_group(pid);
        }
    }
    for reader in readers {
        let _ = reader.join();
    }
    let outcome = match exit {
        Ok(code) => JobOutcome {
            status: JobStatus::Completed,
            exit_code: code,
            detail: Some(format!("exit code: {}", code.unwrap_or(-1))),
            result: None,
        },
        Err(error) => JobOutcome {
            status: JobStatus::Failed,
            exit_code: None,
            detail: Some(format!("job watcher failed: {error}")),
            result: None,
        },
    };
    sink.finish(outcome);
}

fn open_spill(dir: &Path, id: JobId) -> (Vec<Option<File>>, Vec<String>) {
    let mut files = vec![None, None];
    let mut paths = Vec::new();
    if std::fs::create_dir_all(dir).is_err() {
        return (files, paths);
    }
    for (index, stream) in ["stdout", "stderr"].iter().enumerate() {
        let path = dir.join(format!("{id}-{stream}.log"));
        if let Ok(file) = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&path)
        {
            if let Some(slot) = files.get_mut(index) {
                *slot = Some(file);
            }
            paths.push(aox_types::display_path(&path));
        }
    }
    (files, paths)
}

fn meta_path(spill_dir: &Path, id: JobId) -> PathBuf {
    spill_dir.join(format!("{id}.meta.json"))
}

fn write_persisted(spill_dir: &Path, entry: &PersistedJob) -> Result<(), String> {
    std::fs::create_dir_all(spill_dir)
        .map_err(|error| format!("cannot create {}: {error}", spill_dir.display()))?;
    let path = meta_path(spill_dir, entry.view.id);
    let tmp = spill_dir.join(format!("{}.meta.json.tmp", entry.view.id));
    let bytes = serde_json::to_vec_pretty(entry)
        .map_err(|error| format!("cannot encode job metadata {}: {error}", entry.view.id))?;
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&tmp)
        .map_err(|error| format!("cannot write {}: {error}", tmp.display()))?;
    file.write_all(&bytes)
        .map_err(|error| format!("cannot write {}: {error}", tmp.display()))?;
    file.sync_all()
        .map_err(|error| format!("cannot sync {}: {error}", tmp.display()))?;
    drop(file);
    std::fs::rename(&tmp, &path).map_err(|error| {
        let _ = std::fs::remove_file(&tmp);
        format!("cannot persist {}: {error}", path.display())
    })
}

fn persist_record(shared: &Shared, id: JobId, record: &JobRecord) {
    let entry = PersistedJob {
        version: META_VERSION,
        view: record.view.clone(),
        cursor: record.cursor,
    };
    if let Err(error) = write_persisted(&shared.spill_dir, &entry) {
        *shared
            .store_error
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(error);
    }
    let _ = id;
}

fn read_tail(path: &str, max_bytes: usize) -> (String, u64) {
    let Ok(mut file) = File::open(path) else {
        return (String::new(), 0);
    };
    let Ok(meta) = file.metadata() else {
        return (String::new(), 0);
    };
    let len = meta.len();
    let keep = max_bytes as u64;
    let sought = len > keep;
    if sought {
        let _ = file.seek(SeekFrom::Start(len - keep));
    }
    let mut bytes = Vec::new();
    if file.read_to_end(&mut bytes).is_err() {
        return (String::new(), len);
    }
    let mut start = 0usize;
    if sought {
        while start < bytes.len() && start < 3 && (bytes[start] & 0xC0) == 0x80 {
            start += 1;
        }
    }
    (String::from_utf8_lossy(&bytes[start..]).into_owned(), len)
}

fn delete_persisted_files(spill_dir: &Path, entry: &PersistedJob) {
    remove_paths(&entry.view.output.spill_paths);
    let _ = std::fs::remove_file(meta_path(spill_dir, entry.view.id));
    for stream in ["stdout", "stderr"] {
        let _ = std::fs::remove_file(spill_dir.join(format!("{}-{stream}.log", entry.view.id)));
    }
}

fn cleanup_orphaned_spill_files(spill_dir: &Path, kept_ids: &HashSet<JobId>) {
    let Ok(entries) = std::fs::read_dir(spill_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if name.ends_with(".meta.json.tmp") {
            let _ = std::fs::remove_file(&path);
            continue;
        }
        let stem = name
            .strip_suffix(".meta.json")
            .or_else(|| name.strip_suffix("-stdout.log"))
            .or_else(|| name.strip_suffix("-stderr.log"));
        if let Some(id_str) = stem {
            if let Ok(id) = JobId::from_str(id_str) {
                if !kept_ids.contains(&id) {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }
}

fn load_persisted(
    spill_dir: &Path,
    settled_bytes: usize,
) -> (Vec<JobId>, HashMap<JobId, JobRecord>, Option<String>) {
    let mut order = Vec::new();
    let mut jobs = HashMap::new();
    let mut load_error = None;
    let Ok(entries) = std::fs::read_dir(spill_dir) else {
        return (order, jobs, load_error);
    };
    let mut recovered = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_none_or(|name| !name.ends_with(".meta.json"))
        {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            load_error.get_or_insert_with(|| format!("cannot read {}", path.display()));
            continue;
        };
        let Ok(mut persisted) = serde_json::from_slice::<PersistedJob>(&bytes) else {
            load_error.get_or_insert_with(|| format!("corrupt job metadata {}", path.display()));
            continue;
        };
        if persisted.version != META_VERSION {
            load_error.get_or_insert_with(|| {
                format!(
                    "unsupported job metadata version {} in {}",
                    persisted.version,
                    path.display()
                )
            });
            continue;
        }
        if !persisted.view.status.is_terminal() {
            persisted.view.status = JobStatus::Failed;
            persisted.view.detail = Some("interrupted by host restart".to_string());
            persisted.view.finished_at = Some(now_millis());
            persisted.view.progress = None;
            if let Err(error) = write_persisted(spill_dir, &persisted) {
                load_error.get_or_insert(error);
            }
        }
        recovered.push(persisted);
    }
    recovered.sort_by_key(|entry| entry.view.started_at);
    if recovered.len() > MAX_SETTLED_JOBS {
        let drop_count = recovered.len() - MAX_SETTLED_JOBS;
        for evicted in recovered.drain(..drop_count) {
            delete_persisted_files(spill_dir, &evicted);
        }
    }
    let kept_ids: HashSet<JobId> = recovered.iter().map(|entry| entry.view.id).collect();
    cleanup_orphaned_spill_files(spill_dir, &kept_ids);
    for persisted in recovered {
        let (stdout_tail, stdout_len) = persisted
            .view
            .output
            .spill_paths
            .first()
            .map_or_else(|| (String::new(), 0), |path| read_tail(path, settled_bytes));
        let (stderr_tail, stderr_len) = persisted
            .view
            .output
            .spill_paths
            .get(1)
            .map_or_else(|| (String::new(), 0), |path| read_tail(path, settled_bytes));
        let persisted_total = persisted
            .view
            .output
            .total
            .max(stdout_len.saturating_add(stderr_len));
        let mut ring = OutputRing::default();
        ring.restore_spills(persisted_total, stdout_tail, stderr_tail, settled_bytes);
        let id = persisted.view.id;
        let mut view = persisted.view;
        view.output.total = ring.total;
        view.output.earliest = ring.earliest;
        let cursor = persisted.cursor.min(ring.total);
        order.push(id);
        jobs.insert(
            id,
            JobRecord {
                view,
                ring,
                cursor,
                waiters: 0,
                kill_reason: None,
                suppressed: true,
                foreground: false,
                execution: None,
                spill: vec![None, None],
                spill_bytes: [stdout_len, stderr_len],
            },
        );
    }
    (order, jobs, load_error)
}

fn prune_settled(spill_dir: &Path, state: &mut Inner) {
    let settled = state
        .jobs
        .values()
        .filter(|record| record.view.status.is_terminal())
        .count();
    if settled <= MAX_SETTLED_JOBS {
        return;
    }
    let mut excess = settled - MAX_SETTLED_JOBS;
    let mut kept = Vec::with_capacity(state.order.len());
    for id in state.order.drain(..) {
        let terminal = state
            .jobs
            .get(&id)
            .is_some_and(|record| record.view.status.is_terminal());
        if terminal && excess > 0 {
            if let Some(mut record) = state.jobs.remove(&id) {
                remove_spills(spill_dir, &mut record);
            }
            excess -= 1;
        } else {
            kept.push(id);
        }
    }
    state.order = kept;
}

fn emit_event(shared: &Shared, event: JobEvent) {
    let listeners = shared
        .listeners
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .values()
        .cloned()
        .collect::<Vec<_>>();
    for listener in listeners {
        listener.on_event(&event);
    }
}

fn update_progress(shared: &Shared, id: JobId, progress: Option<String>) {
    let view = {
        let mut state = shared
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(record) = state.jobs.get_mut(&id) else {
            return;
        };
        if record.view.status.is_terminal() || record.view.progress == progress {
            return;
        }
        record.view.progress = progress;
        persist_record(shared, id, record);
        record.view.clone()
    };
    if let Some(notifier) = &shared.notifier {
        notifier.lifecycle("progress", &view);
    }
    emit_event(
        shared,
        JobEvent {
            kind: JobEventKind::Progress,
            job: view,
            chunk: None,
        },
    );
}

fn append(shared: &Shared, id: JobId, text: String, channel: JobChannel) {
    if text.is_empty() {
        return;
    }
    let event = {
        let mut state = shared
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(record) = state.jobs.get_mut(&id) else {
            return;
        };
        if record.view.status.is_terminal() {
            return;
        }
        let at = record.ring.total;
        let stream = match channel {
            JobChannel::Stdout => 0,
            JobChannel::Stderr => 1,
        };
        write_spill(record, stream, &text, shared.max_spill_bytes);
        let chunk = JobChunk {
            at,
            text: text.clone(),
            channel,
            gap_before: false,
        };
        record.ring.append(text, channel, shared.ring_bytes);
        refresh_output(record);
        shared.wake.notify_all();
        JobEvent {
            kind: JobEventKind::Output,
            job: record.view.clone(),
            chunk: Some(chunk),
        }
    };
    emit_event(shared, event);
}

fn settle_outcome(shared: &Shared, id: JobId, outcome: JobOutcome) {
    let mut state = shared
        .inner
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let closed = state.closed;
    let Some(record) = state.jobs.get_mut(&id) else {
        return;
    };
    if record.view.status.is_terminal() {
        return;
    }
    let killed = record.kill_reason.is_some() || record.view.status == JobStatus::Stopping;
    if let Some(result_text) = outcome.result {
        if !result_text.is_empty() && record.ring.total == 0 {
            write_spill(record, 0, &result_text, shared.max_spill_bytes);
            record
                .ring
                .append(result_text, JobChannel::Stdout, shared.ring_bytes);
        }
    }
    if killed {
        record.view.status = JobStatus::Killed;
        record.view.exit_code = outcome.exit_code;
        record.view.detail = Some(
            record
                .kill_reason
                .clone()
                .or(outcome.detail)
                .unwrap_or_else(|| "killed before exit".to_string()),
        );
    } else {
        record.view.status = if outcome.status.is_terminal() {
            outcome.status
        } else {
            JobStatus::Completed
        };
        record.view.exit_code = outcome.exit_code;
        record.view.detail = outcome.detail;
    }
    record.view.finished_at = Some(now_millis());
    record.view.progress = None;
    record.execution = None;
    for slot in &mut record.spill {
        if let Some(file) = slot.take() {
            let _ = file.sync_all();
        }
    }
    record.ring.trim(
        (shared.settled_bytes as u64).max(record.ring.total.saturating_sub(record.cursor)) as usize,
    );
    refresh_output(record);
    let awaited = record.waiters > 0 || record.foreground;
    let notify = !record.suppressed && !closed && !awaited && shared.notifier.is_some();
    let inline = if notify && record.ring.total <= JOB_INLINE_BYTES as u64 {
        // Non-consuming read so a subsequent `job_output` in the same turn can
        // still inspect the captured output before the completion notice arrives.
        let (chunks, _next, lossy) = record.ring.read_from(record.cursor);
        let spill = record.view.output.spill_paths.clone();
        Some(render_job_delta(&chunks, lossy, &spill))
    } else {
        None
    };
    persist_record(shared, id, record);
    let view = record.view.clone();
    shared.wake.notify_all();
    drop(state);
    if let Some(notifier) = &shared.notifier {
        if notify {
            notifier.settled(&view, inline.as_deref());
        }
        notifier.lifecycle("settled", &view);
    }
    emit_event(
        shared,
        JobEvent {
            kind: JobEventKind::Settled,
            job: view,
            chunk: None,
        },
    );
}

fn write_spill(record: &mut JobRecord, stream: usize, text: &str, max_spill_bytes: u64) {
    let Some(slot) = record.spill.get_mut(stream) else {
        return;
    };
    let Some(file) = slot.as_mut() else {
        return;
    };
    let written = record.spill_bytes[stream];
    if written >= max_spill_bytes {
        let _ = file.flush();
        *slot = None;
        return;
    }
    let remaining = usize::try_from(max_spill_bytes - written).unwrap_or(usize::MAX);
    let raw = text.as_bytes();
    let slice = if raw.len() <= remaining {
        raw
    } else {
        let mut end = remaining;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        &raw[..end]
    };
    if !slice.is_empty() {
        let _ = file.write_all(slice);
        let _ = file.flush();
        record.spill_bytes[stream] = written.saturating_add(slice.len() as u64);
    }
    if raw.len() > remaining {
        let _ = file.flush();
        *slot = None;
    }
}

struct WaiterGuard<'a> {
    shared: &'a Shared,
    id: JobId,
    active: bool,
}

impl<'a> WaiterGuard<'a> {
    fn new(shared: &'a Shared, id: JobId) -> Self {
        Self {
            shared,
            id,
            active: false,
        }
    }
}

impl Drop for WaiterGuard<'_> {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        let mut state = self
            .shared
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(record) = state.jobs.get_mut(&self.id) {
            record.waiters = record.waiters.saturating_sub(1);
        }
        self.shared.wake.notify_all();
    }
}

fn remove_spills(spill_dir: &Path, record: &mut JobRecord) {
    remove_paths(&record.view.output.spill_paths);
    record.view.output.spill_paths.clear();
    record.spill = vec![None, None];
    let _ = std::fs::remove_file(meta_path(spill_dir, record.view.id));
}

fn remove_paths(paths: &[String]) {
    for path in paths {
        let _ = std::fs::remove_file(path);
    }
}

fn refresh_output(record: &mut JobRecord) {
    record.view.output.total = record.ring.total;
    record.view.output.earliest = record.ring.earliest;
}

fn terminate(child: &mut Child) {
    if let Ok(Some(_)) = child.try_wait() {
        return;
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let taskkill = std::env::var_os("SystemRoot")
            .or_else(|| std::env::var_os("WINDIR"))
            .map(|root| PathBuf::from(root).join("System32").join("taskkill.exe"))
            .filter(|path| path.is_file())
            .unwrap_or_else(|| PathBuf::from("taskkill"));
        let _ = Command::new(taskkill)
            .args(["/PID", &child.id().to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
    #[cfg(unix)]
    kill_group(child.id());
    let _ = child.kill();
}

#[cfg(unix)]
fn kill_group(pid: u32) {
    let _ = Command::new("kill")
        .args(["-KILL", "--", &format!("-{pid}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

fn not_found(id: JobId) -> JobError {
    JobError::new(
        ErrorCode::JobNotFound,
        format!("unknown background job {id}"),
    )
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
        })
}

impl JobControl for JobService {
    fn start(&self, request: JobRequest) -> Result<JobView, JobError> {
        JobService::start(self, request)
    }

    fn start_foreground(&self, request: JobRequest) -> Result<JobView, JobError> {
        JobService::start_foreground(self, request)
    }

    fn get(&self, id: JobId) -> Result<JobView, JobError> {
        JobService::get(self, id)
    }

    fn list(&self) -> Vec<JobView> {
        JobService::list(self)
    }

    fn read(&self, id: JobId) -> Result<JobRead, JobError> {
        JobService::read(self, id)
    }

    fn wait(&self, id: JobId, timeout: Duration) -> Result<JobView, JobError> {
        JobService::wait(self, id, timeout)
    }

    fn kill(&self, id: JobId, reason: Option<&str>) -> Result<JobKillOutcome, JobError> {
        JobService::kill(self, id, reason)
    }

    fn remove(&self, id: JobId) -> Result<(), JobError> {
        JobService::remove(self, id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct ManualProducer {
        sink: Mutex<Option<JobSink>>,
    }

    struct ManualExec;
    impl JobExecution for ManualExec {
        fn kill(&self, _reason: Option<&str>) -> Result<(), JobError> {
            Ok(())
        }
    }

    impl JobProducer for ManualProducer {
        fn kind(&self) -> &str {
            "manual"
        }

        fn start(
            &self,
            _id: JobId,
            _request: JobRequest,
            sink: JobSink,
        ) -> Result<Box<dyn JobExecution>, JobError> {
            *self.sink.lock().unwrap() = Some(sink);
            Ok(Box::new(ManualExec))
        }
    }

    #[derive(Default)]
    struct NoticeCapture(Mutex<Vec<(JobView, Option<String>)>>);

    impl JobNotifier for NoticeCapture {
        fn settled(&self, view: &JobView, inline_output: Option<&str>) {
            self.0
                .lock()
                .unwrap()
                .push((view.clone(), inline_output.map(str::to_string)));
        }
    }

    #[test]
    fn spill_log_file_is_bounded_by_max_spill_bytes() {
        let temp = tempfile::tempdir().unwrap();
        let mut service = JobService::new(temp.path().join("spill"), None);
        Arc::get_mut(&mut service.shared).unwrap().max_spill_bytes = 64;
        let producer = Arc::new(ManualProducer {
            sink: Mutex::new(None),
        });
        service.register_producer(producer.clone());
        let view = service
            .start(JobRequest {
                kind: "manual".to_string(),
                label: "cap".to_string(),
                argv: Vec::new(),
                cwd: temp.path().to_path_buf(),
                env: Vec::new(),
            })
            .unwrap();
        let sink = producer.sink.lock().unwrap().take().unwrap();
        sink.append(JobChannel::Stdout, "0123456789".repeat(20));
        sink.finish(JobOutcome::completed(Some(0)));

        let spill_len = std::fs::metadata(&view.output.spill_paths[0])
            .unwrap()
            .len();
        assert_eq!(spill_len, 64);
    }

    #[test]
    fn waiter_guard_decrements_waiters_on_timeout_and_allows_completion_notice() {
        let temp = tempfile::tempdir().unwrap();
        let capture = Arc::new(NoticeCapture::default());
        let service = JobService::new(
            temp.path().join("spill"),
            Some(capture.clone() as Arc<dyn JobNotifier>),
        );
        let producer = Arc::new(ManualProducer {
            sink: Mutex::new(None),
        });
        service.register_producer(producer.clone());
        let view = service
            .start(JobRequest {
                kind: "manual".to_string(),
                label: "wait-timeout".to_string(),
                argv: Vec::new(),
                cwd: temp.path().to_path_buf(),
                env: Vec::new(),
            })
            .unwrap();
        let sink = producer.sink.lock().unwrap().take().unwrap();
        let running = service.wait(view.id, Duration::from_millis(20)).unwrap();
        assert_eq!(running.status, JobStatus::Running);
        assert_eq!(service.lock().jobs.get(&view.id).unwrap().waiters, 0);

        sink.append(JobChannel::Stdout, "done\n");
        sink.finish(JobOutcome::completed(Some(0)));
        assert_eq!(capture.0.lock().unwrap().len(), 1);
    }

    #[test]
    fn startup_cleanup_deletes_settled_files_past_limit_and_orphans() {
        let temp = tempfile::tempdir().unwrap();
        let spill = temp.path().join("spill");
        std::fs::create_dir_all(&spill).unwrap();

        let mut old_ids = Vec::new();
        for idx in 0..(MAX_SETTLED_JOBS + 3) {
            let id = JobId::new();
            let stdout = spill.join(format!("{id}-stdout.log"));
            let stderr = spill.join(format!("{id}-stderr.log"));
            std::fs::write(&stdout, "out").unwrap();
            std::fs::write(&stderr, "").unwrap();
            let entry = PersistedJob {
                version: META_VERSION,
                view: JobView {
                    id,
                    kind: "shell".to_string(),
                    label: format!("job-{idx}"),
                    status: JobStatus::Completed,
                    progress: None,
                    detail: None,
                    exit_code: Some(0),
                    started_at: 1_000 + idx as i64,
                    finished_at: Some(1_100 + idx as i64),
                    output: JobOutputInfo {
                        total: 3,
                        earliest: 0,
                        spill_paths: vec![
                            stdout.to_string_lossy().to_string(),
                            stderr.to_string_lossy().to_string(),
                        ],
                    },
                },
                cursor: 0,
            };
            write_persisted(&spill, &entry).unwrap();
            old_ids.push(id);
        }

        let orphan_id = JobId::new();
        let orphan_log = spill.join(format!("{orphan_id}-stdout.log"));
        let stale_tmp = spill.join(format!("{orphan_id}.meta.json.tmp"));
        std::fs::write(&orphan_log, "orphan").unwrap();
        std::fs::write(&stale_tmp, "tmp").unwrap();

        let service = JobService::new(&spill, None);
        assert_eq!(service.list().len(), MAX_SETTLED_JOBS);
        for dropped_id in &old_ids[..3] {
            assert!(!meta_path(&spill, *dropped_id).exists());
            assert!(!spill.join(format!("{dropped_id}-stdout.log")).exists());
            assert!(!spill.join(format!("{dropped_id}-stderr.log")).exists());
        }
        assert!(!orphan_log.exists());
        assert!(!stale_tmp.exists());
        assert!(meta_path(&spill, *old_ids.last().unwrap()).exists());
    }

    #[cfg(windows)]
    #[test]
    fn recognizes_sandbox_helper_executable() {
        assert!(is_sandbox_helper("aox-sandbox-win"));
        assert!(is_sandbox_helper("aox-sandbox-win.exe"));
        assert!(is_sandbox_helper(
            r"E:\AOX\target\debug\AOX-SANDBOX-WIN.EXE"
        ));
        assert!(!is_sandbox_helper("powershell.exe"));
        assert!(!is_sandbox_helper(r"C:\tmp\aox-sandbox-win.cmd"));
    }
}
