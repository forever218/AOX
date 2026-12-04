use std::collections::HashMap;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aox_tools::{JobControl, JobRequest};
use aox_types::{
    render_job_delta, ErrorCode, JobChannel, JobError, JobId, JobKillOutcome, JobOutputInfo,
    JobRead, JobStatus, JobView, DEFAULT_MAX_ACTIVE_JOBS, JOB_INLINE_BYTES, JOB_RING_BYTES,
    JOB_SETTLED_BYTES,
};

use crate::ring::OutputRing;

const POLL_INTERVAL: Duration = Duration::from_millis(20);
const SHUTDOWN_WAIT: Duration = Duration::from_secs(5);
const MAX_SETTLED_JOBS: usize = 32;

/// Receives settlements the model did not already collect. The host decides
/// how a notice reaches the agent; this service only reports it once.
pub trait JobNotifier: Send + Sync {
    fn settled(&self, view: &JobView, inline_output: Option<&str>);
    /// Log-only lifecycle observation. The default keeps existing notifiers
    /// source-compatible.
    fn lifecycle(&self, _action: &str, _view: &JobView) {}
}

pub(crate) struct Shared {
    inner: Mutex<Inner>,
    wake: Condvar,
    notifier: Option<Arc<dyn JobNotifier>>,
    ring_bytes: usize,
    settled_bytes: usize,
    max_active: usize,
    spill_dir: PathBuf,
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
    kill_reason: Option<String>,
    suppressed: bool,
    child: Arc<Mutex<Option<Child>>>,
    spill: Vec<Option<File>>,
    reaper: Option<JoinHandle<()>>,
}

/// Process-local registry. Jobs run as child processes and outlive the turn
/// that started them; they end when their process exits, a kill lands, or the
/// service shuts down.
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
        Self {
            shared: Arc::new(Shared {
                inner: Mutex::new(Inner {
                    order: Vec::new(),
                    jobs: HashMap::new(),
                    closed: false,
                }),
                wake: Condvar::new(),
                notifier,
                ring_bytes: ring_bytes.max(1),
                settled_bytes: settled_bytes.max(1),
                max_active: max_active.max(1),
                spill_dir: spill_dir.into(),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.shared
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn start(&self, request: JobRequest) -> Result<JobView, JobError> {
        if request.argv.is_empty() {
            return Err(JobError::new(
                ErrorCode::JobInvalid,
                "the background command is empty",
            ));
        }
        let id = JobId::new();
        let mut state = self.lock();
        if state.closed {
            return Err(JobError::new(
                ErrorCode::JobUnavailable,
                "the background job service is shutting down",
            ));
        }
        prune_settled(&mut state);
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

        let (spill, spill_paths) = open_spill(&self.shared.spill_dir, id);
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
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        #[cfg(unix)]
        {
            // The job owns its process group so termination reaches children
            // that inherit the output pipes.
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                for path in &spill_paths {
                    let _ = std::fs::remove_file(path);
                }
                return Err(JobError::new(
                    ErrorCode::JobSpawnFailed,
                    format!("failed to start the background command: {error}"),
                ));
            }
        };
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let started_at = now_millis();
        let view = JobView {
            id,
            kind: request.kind,
            label: request.label,
            status: JobStatus::Running,
            progress: None,
            detail: None,
            exit_code: None,
            started_at,
            finished_at: None,
            output: JobOutputInfo {
                total: 0,
                earliest: 0,
                spill_paths,
            },
        };
        let child = Arc::new(Mutex::new(Some(child)));
        state.order.push(id);
        state.jobs.insert(
            id,
            JobRecord {
                view: view.clone(),
                ring: OutputRing::default(),
                cursor: 0,
                waiters: 0,
                kill_reason: None,
                suppressed: false,
                child: child.clone(),
                spill,
                reaper: None,
            },
        );
        drop(state);
        if let Some(notifier) = &self.shared.notifier {
            notifier.lifecycle("started", &view);
        }

        let mut readers = Vec::new();
        if let Some(stdout) = stdout {
            readers.push(spawn_reader(
                self.shared.clone(),
                id,
                stdout,
                JobChannel::Stdout,
            ));
        }
        if let Some(stderr) = stderr {
            readers.push(spawn_reader(
                self.shared.clone(),
                id,
                stderr,
                JobChannel::Stderr,
            ));
        }
        let shared = self.shared.clone();
        let cleanup_child = child.clone();
        let reaper = match std::thread::Builder::new()
            .name(format!("aox-job-{}", &id.to_string()[..8]))
            .spawn(move || reaper_loop(shared, id, child, readers))
        {
            Ok(reaper) => reaper,
            Err(error) => {
                if let Some(child) = cleanup_child
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .as_mut()
                {
                    terminate(child);
                }
                let mut state = self.lock();
                if let Some(mut record) = state.jobs.remove(&id) {
                    remove_spills(&mut record);
                }
                state.order.retain(|queued| *queued != id);
                return Err(JobError::new(
                    ErrorCode::JobSpawnFailed,
                    format!("the job watcher could not start: {error}"),
                ));
            }
        };
        if let Some(record) = self.lock().jobs.get_mut(&id) {
            record.reaper = Some(reaper);
        }
        Ok(view)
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
        let view = state.jobs.get(&id).map(|record| record.view.clone());
        state.jobs.remove(&id);
        state.order.retain(|job| *job != id);
        drop(state);
        if let (Some(notifier), Some(view)) = (&self.shared.notifier, view) {
            notifier.lifecycle("removed", &view);
        }
        Ok(())
    }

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
        Ok(JobRead {
            chunks,
            lossy,
            job: record.view.clone(),
        })
    }

    pub fn wait(&self, id: JobId, timeout: Duration) -> Result<JobView, JobError> {
        let mut state = self.lock();
        let Some(record) = state.jobs.get(&id) else {
            return Err(not_found(id));
        };
        if record.view.status.is_terminal() {
            return Ok(record.view.clone());
        }
        if let Some(record) = state.jobs.get_mut(&id) {
            record.waiters += 1;
        }
        let deadline = Instant::now() + timeout;
        let mut counted = true;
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
            if state
                .jobs
                .get(&id)
                .is_none_or(|record| record.view.status.is_terminal())
            {
                counted = false;
                break;
            }
        }
        if counted {
            if let Some(record) = state.jobs.get_mut(&id) {
                record.waiters = record.waiters.saturating_sub(1);
            }
        }
        state
            .jobs
            .get(&id)
            .map(|record| record.view.clone())
            .ok_or_else(|| not_found(id))
    }

    pub fn kill(&self, id: JobId, reason: Option<&str>) -> Result<JobKillOutcome, JobError> {
        let child = {
            let mut state = self.lock();
            let record = state.jobs.get_mut(&id).ok_or_else(|| not_found(id))?;
            if record.view.status.is_terminal() {
                return Ok(JobKillOutcome::AlreadyFinished);
            }
            record.suppressed = true;
            if record.view.status != JobStatus::Stopping {
                record.view.status = JobStatus::Stopping;
                if let Some(reason) = reason {
                    record.kill_reason = Some(reason.to_string());
                }
            }
            record.child.clone()
        };
        // A kill that wins the race against process exit still settles through
        // the reaper, which observes the terminated child.
        if let Some(child) = child
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_mut()
        {
            terminate(child);
        }
        Ok(JobKillOutcome::Requested)
    }

    /// Kills every live job and waits a bounded time for the records to settle.
    pub fn shutdown(&self) {
        let mut children = Vec::new();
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
                    children.push(record.child.clone());
                }
            }
        }
        for child in children {
            if let Some(child) = child
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .as_mut()
            {
                terminate(child);
            }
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
        let reapers = state
            .jobs
            .values_mut()
            .filter_map(|record| record.reaper.take())
            .collect::<Vec<_>>();
        drop(state);
        for reaper in reapers {
            let _ = reaper.join();
        }
        // Jobs do not survive the service, so their full-output files are
        // temporary too. A live record that outlived the bounded wait keeps
        // its files for post-mortem inspection.
        let mut state = self.lock();
        for record in state.jobs.values_mut() {
            if record.view.status.is_terminal() {
                remove_spills(record);
            }
        }
    }
}

fn open_spill(dir: &std::path::Path, id: JobId) -> (Vec<Option<File>>, Vec<String>) {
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
            paths.push(path.to_string_lossy().to_string());
        }
    }
    (files, paths)
}

fn prune_settled(state: &mut Inner) {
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
            if let Some(record) = state.jobs.get_mut(&id) {
                remove_spills(record);
            }
            state.jobs.remove(&id);
            excess -= 1;
        } else {
            kept.push(id);
        }
    }
    state.order = kept;
}

fn spawn_reader<R: Read + Send + 'static>(
    shared: Arc<Shared>,
    id: JobId,
    mut pipe: R,
    channel: JobChannel,
) -> JoinHandle<()> {
    let name = format!(
        "aox-job-{}-{}",
        &id.to_string()[..8],
        match channel {
            JobChannel::Stdout => "out",
            JobChannel::Stderr => "err",
        }
    );
    std::thread::Builder::new()
        .name(name)
        .spawn(move || {
            let mut buffer = [0u8; 8192];
            loop {
                match pipe.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(read) => {
                        let text = String::from_utf8_lossy(&buffer[..read]).into_owned();
                        append(&shared, id, text, channel);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        })
        .ok()
        .unwrap_or_else(|| std::thread::spawn(|| {}))
}

fn append(shared: &Shared, id: JobId, text: String, channel: JobChannel) {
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
    let stream = match channel {
        JobChannel::Stdout => 0,
        JobChannel::Stderr => 1,
    };
    if let Some(file) = record.spill.get_mut(stream).and_then(Option::as_mut) {
        let _ = file.write_all(text.as_bytes());
    }
    record.ring.append(text, channel, shared.ring_bytes);
    refresh_output(record);
    shared.wake.notify_all();
}

fn reaper_loop(
    shared: Arc<Shared>,
    id: JobId,
    child: Arc<Mutex<Option<Child>>>,
    readers: Vec<JoinHandle<()>>,
) {
    let exit = loop {
        std::thread::sleep(POLL_INTERVAL);
        let outcome = {
            let mut guard = child
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match guard.as_mut() {
                Some(child) => match child.try_wait() {
                    Ok(Some(status)) => Some(Exit::Code(status.code())),
                    Ok(None) => None,
                    Err(error) => Some(Exit::Error(error.to_string())),
                },
                None => Some(Exit::Error("the job process handle was lost".to_string())),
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
    // The pipe reaches EOF once the last writer exits; joining before
    // settlement keeps the final bytes in the ring and the spill file.
    for reader in readers {
        let _ = reader.join();
    }
    settle(&shared, id, exit);
}

enum Exit {
    Code(Option<i32>),
    Error(String),
}

fn settle(shared: &Shared, id: JobId, exit: Exit) {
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
    match exit {
        Exit::Code(code) => {
            record.view.exit_code = code;
            if killed {
                record.view.status = JobStatus::Killed;
                record.view.detail = Some(
                    record
                        .kill_reason
                        .clone()
                        .unwrap_or_else(|| "killed before exit".to_string()),
                );
            } else {
                record.view.status = JobStatus::Completed;
                record.view.detail = Some(format!("exit code: {}", code.unwrap_or(-1)));
            }
        }
        Exit::Error(error) => {
            record.view.status = JobStatus::Failed;
            record.view.detail = Some(format!("job watcher failed: {error}"));
        }
    }
    record.view.finished_at = Some(now_millis());
    record.view.progress = None;
    record.ring.trim(
        (shared.settled_bytes as u64).max(record.ring.total.saturating_sub(record.cursor)) as usize,
    );
    refresh_output(record);
    let awaited = record.waiters > 0;
    let notify = !record.suppressed && !closed && !awaited && shared.notifier.is_some();
    let inline = if notify && record.ring.total <= JOB_INLINE_BYTES as u64 {
        let (chunks, next, lossy) = record.ring.read_from(record.cursor);
        record.cursor = next;
        let spill = record.view.output.spill_paths.clone();
        Some(render_job_delta(&chunks, lossy, &spill))
    } else {
        None
    };
    let view = record.view.clone();
    shared.wake.notify_all();
    drop(state);
    if let Some(notifier) = &shared.notifier {
        if notify {
            notifier.settled(&view, inline.as_deref());
        }
        notifier.lifecycle("settled", &view);
    }
}

fn remove_spills(record: &mut JobRecord) {
    for path in record.view.output.spill_paths.drain(..) {
        let _ = std::fs::remove_file(path);
    }
    record.spill = vec![None, None];
}

fn refresh_output(record: &mut JobRecord) {
    record.view.output.total = record.ring.total;
    record.view.output.earliest = record.ring.earliest;
}

/// Ends the direct child and, on Windows, its descendant tree. Without the
/// tree kill an orphaned command can keep the inherited pipes open, which
/// would stall the reader threads and the settlement.
fn terminate(child: &mut Child) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = Command::new("taskkill")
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
    // Jobs are spawned with process_group(0), so the negative pid addresses
    // the whole tree. A sweep after the direct child exits catches children
    // forked in the race just before the first signal.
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
