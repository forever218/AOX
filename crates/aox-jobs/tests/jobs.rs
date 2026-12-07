use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aox_jobs::{JobNotifier, JobService};
use aox_tools::JobRequest;
use aox_types::{ErrorCode, JobStatus, JobView};
use tempfile::TempDir;

fn request(script: &str) -> JobRequest {
    let (argv, cwd) = if cfg!(windows) {
        (
            vec!["cmd.exe".to_string(), "/C".to_string(), script.to_string()],
            std::env::current_dir().unwrap(),
        )
    } else {
        (
            vec!["sh".to_string(), "-c".to_string(), script.to_string()],
            std::env::current_dir().unwrap(),
        )
    };
    JobRequest {
        kind: "shell".to_string(),
        label: script.to_string(),
        argv,
        cwd,
        env: Vec::new(),
    }
}

fn sleep_request() -> JobRequest {
    #[cfg(windows)]
    {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string());
        JobRequest {
            kind: "shell".to_string(),
            label: "sleep".to_string(),
            argv: vec![
                format!("{root}\\System32\\ping.exe"),
                "-n".to_string(),
                "30".to_string(),
                "127.0.0.1".to_string(),
            ],
            cwd: std::env::current_dir().unwrap(),
            // The child needs no PATH for an absolute executable.
            env: Vec::new(),
        }
    }
    #[cfg(not(windows))]
    {
        request("sleep 30")
    }
}

fn service(temp: &TempDir) -> JobService {
    JobService::new(temp.path().join("spill"), None)
}

fn wait_status(service: &JobService, id: aox_types::JobId, status: JobStatus) -> JobView {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let view = service.get(id).unwrap();
        if view.status == status {
            return view;
        }
        assert!(
            Instant::now() < deadline,
            "job stayed {:?}, expected {status:?}",
            view.status
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[derive(Default)]
struct Capture {
    notices: Mutex<Vec<(JobView, Option<String>)>>,
    lifecycle: Mutex<Vec<(String, JobView)>>,
}

impl JobNotifier for Capture {
    fn settled(&self, view: &JobView, inline_output: Option<&str>) {
        self.notices
            .lock()
            .unwrap()
            .push((view.clone(), inline_output.map(str::to_string)));
    }

    fn lifecycle(&self, action: &str, view: &JobView) {
        self.lifecycle
            .lock()
            .unwrap()
            .push((action.to_string(), view.clone()));
    }
}

#[test]
fn output_reads_split_streams_and_spill_carries_the_full_text() {
    let temp = TempDir::new().unwrap();
    let service = service(&temp);
    let job = service
        .start(request("echo hello & echo oops 1>&2"))
        .unwrap();
    assert!(!job.output.spill_paths.is_empty());
    let settled = service.wait(job.id, Duration::from_secs(10)).unwrap();
    assert_eq!(settled.status, JobStatus::Completed);
    assert_eq!(settled.exit_code, Some(0));
    let read = service.read(job.id).unwrap();
    assert!(!read.lossy);
    let text = aox_types::render_job_delta(&read.chunks, read.lossy, &read.job.output.spill_paths);
    assert!(text.contains("hello"), "{text}");
    assert!(text.contains("[stderr]\noops"), "{text}");
    let stdout_path = PathBuf::from(&read.job.output.spill_paths[0]);
    let spill = std::fs::read_to_string(stdout_path).unwrap();
    assert!(spill.contains("hello"));
    let second = service.read(job.id).unwrap();
    assert!(second.chunks.is_empty());
    assert_eq!(second.job.status, JobStatus::Completed);
}

#[test]
fn a_wait_timeout_leaves_the_job_running_and_a_kill_settles_it() {
    let temp = TempDir::new().unwrap();
    let service = service(&temp);
    let job = service.start(sleep_request()).unwrap();
    let running = service.wait(job.id, Duration::from_millis(50)).unwrap();
    assert_eq!(running.status, JobStatus::Running);
    assert_eq!(
        service.kill(job.id, Some("test stop")).unwrap().as_str(),
        "cancellation-requested"
    );
    let killed = wait_status(&service, job.id, JobStatus::Killed);
    assert_eq!(killed.detail.as_deref(), Some("test stop"));
    assert_eq!(
        service.kill(job.id, None).unwrap().as_str(),
        "already-finished"
    );
    service.shutdown();
}

#[test]
fn a_settlement_extends_one_inline_notice_unless_a_waiter_collected_it() {
    let temp = TempDir::new().unwrap();
    let capture = Arc::new(Capture::default());
    let service = JobService::new(
        temp.path().join("spill"),
        Some(capture.clone() as Arc<dyn JobNotifier>),
    );
    let awaited = service.start(request("echo awaited")).unwrap();
    let view = service.wait(awaited.id, Duration::from_secs(10)).unwrap();
    assert_eq!(view.status, JobStatus::Completed);
    assert!(capture.notices.lock().unwrap().is_empty());

    let notice = service.start(request("echo notified")).unwrap();
    wait_status(&service, notice.id, JobStatus::Completed);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if !capture.notices.lock().unwrap().is_empty() {
            break;
        }
        assert!(Instant::now() < deadline, "no completion notice");
        std::thread::sleep(Duration::from_millis(20));
    }
    let notices = capture.notices.lock().unwrap();
    let (job, inline) = &notices[0];
    assert_eq!(job.id, notice.id);
    assert!(inline.as_deref().unwrap_or_default().contains("notified"));
    service.shutdown();
}

#[test]
fn a_killed_job_does_not_emit_a_completion_notice() {
    let temp = TempDir::new().unwrap();
    let capture = Arc::new(Capture::default());
    let service = JobService::new(
        temp.path().join("spill"),
        Some(capture.clone() as Arc<dyn JobNotifier>),
    );
    let job = service.start(sleep_request()).unwrap();
    service.kill(job.id, None).unwrap();
    wait_status(&service, job.id, JobStatus::Killed);
    std::thread::sleep(Duration::from_millis(100));
    assert!(capture.notices.lock().unwrap().is_empty());
    service.shutdown();
}

#[test]
fn the_active_limit_rejects_a_new_job_and_shutdown_kills_it() {
    let temp = TempDir::new().unwrap();
    let service =
        JobService::with_limits(temp.path().join("spill"), None, 256 * 1024, 16 * 1024, 1);
    let job = service.start(sleep_request()).unwrap();
    let error = service.start(request("echo second")).unwrap_err();
    assert_eq!(error.code, ErrorCode::JobLimitReached);
    service.shutdown();
    let view = service.get(job.id).unwrap();
    assert_eq!(view.status, JobStatus::Killed);
    assert_eq!(
        service.start(request("echo after")).unwrap_err().code,
        ErrorCode::JobUnavailable
    );
}

#[test]
fn the_ring_is_bounded_while_the_spill_keeps_every_byte() {
    let temp = TempDir::new().unwrap();
    let service = JobService::with_limits(temp.path().join("spill"), None, 1024, 256, 4);
    #[cfg(windows)]
    let job = service
        .start(request("for /L %i in (1,1,4000) do @echo abcdefghij"))
        .unwrap();
    #[cfg(not(windows))]
    let job = service
        .start(request(
            "i=0; while [ $i -lt 4000 ]; do echo abcdefghij; i=$((i+1)); done",
        ))
        .unwrap();
    let settled = service.wait(job.id, Duration::from_secs(20)).unwrap();
    assert_eq!(settled.status, JobStatus::Completed);
    assert!(settled.output.total >= 44_000, "{}", settled.output.total);
    assert!(settled.output.earliest > 0);
    let read = service.read(job.id).unwrap();
    assert!(read.lossy);
    let text = aox_types::render_job_delta(&read.chunks, read.lossy, &read.job.output.spill_paths);
    assert!(text.contains("dropped from memory"), "{text}");
    assert!(text.contains("abcdefghij"));
    let spill = std::fs::metadata(&read.job.output.spill_paths[0])
        .unwrap()
        .len();
    assert_eq!(spill, settled.output.total);
    service.shutdown();
}

#[test]
fn an_unknown_job_reports_not_found() {
    let temp = TempDir::new().unwrap();
    let service = service(&temp);
    let id = aox_types::JobId::new();
    assert_eq!(service.read(id).unwrap_err().code, ErrorCode::JobNotFound);
    assert_eq!(
        service.kill(id, None).unwrap_err().code,
        ErrorCode::JobNotFound
    );
    assert_eq!(
        service.wait(id, Duration::from_millis(1)).unwrap_err().code,
        ErrorCode::JobNotFound
    );
}

#[test]
fn lifecycle_actions_cover_start_and_settlement() {
    let temp = TempDir::new().unwrap();
    let capture = Arc::new(Capture::default());
    let service = JobService::new(
        temp.path().join("spill"),
        Some(capture.clone() as Arc<dyn JobNotifier>),
    );
    let job = service.start(request("echo lifecycle")).unwrap();
    service.wait(job.id, Duration::from_secs(10)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let actions = capture
            .lifecycle
            .lock()
            .unwrap()
            .iter()
            .map(|(action, _)| action.clone())
            .collect::<Vec<_>>();
        if actions.iter().any(|action| action == "started")
            && actions.iter().any(|action| action == "settled")
        {
            break;
        }
        assert!(Instant::now() < deadline, "missing lifecycle: {actions:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(capture.lifecycle.lock().unwrap()[0].1.id, job.id);
    service.shutdown();
}

#[test]
fn producer_plugins_stream_progress_events_and_non_consuming_reads() {
    use aox_jobs::{
        JobEvent, JobEventKind, JobEventListener, JobExecution, JobOutcome, JobProducer, JobSink,
    };

    #[derive(Debug)]
    struct MockProducer {
        sink: Mutex<Option<JobSink>>,
    }

    struct MockExec;
    impl JobExecution for MockExec {
        fn kill(&self, _reason: Option<&str>) -> Result<(), aox_types::JobError> {
            Ok(())
        }
    }

    impl JobProducer for MockProducer {
        fn kind(&self) -> &str {
            "custom"
        }

        fn start(
            &self,
            _id: aox_types::JobId,
            _request: JobRequest,
            sink: JobSink,
        ) -> Result<Box<dyn JobExecution>, aox_types::JobError> {
            *self.sink.lock().unwrap() = Some(sink);
            Ok(Box::new(MockExec))
        }
    }

    struct Events(Mutex<Vec<JobEventKind>>);
    impl JobEventListener for Events {
        fn on_event(&self, event: &JobEvent) {
            self.0.lock().unwrap().push(event.kind);
        }
    }

    let temp = TempDir::new().unwrap();
    let capture = Arc::new(Capture::default());
    let service = JobService::new(
        temp.path().join("spill"),
        Some(capture.clone() as Arc<dyn JobNotifier>),
    );
    let producer = Arc::new(MockProducer {
        sink: Mutex::new(None),
    });
    service.register_producer(producer.clone());
    let events = Arc::new(Events(Mutex::new(Vec::new())));
    let sub = service.subscribe(events.clone());

    let started = service
        .start(JobRequest {
            kind: "custom".to_string(),
            label: "build artifact".to_string(),
            argv: Vec::new(),
            cwd: temp.path().to_path_buf(),
            env: Vec::new(),
        })
        .unwrap();
    let sink = producer.sink.lock().unwrap().take().unwrap();
    sink.set_progress(Some("step 1/2".to_string()));
    sink.append(aox_types::JobChannel::Stdout, "part-1\n");
    assert_eq!(
        service.get(started.id).unwrap().progress.as_deref(),
        Some("step 1/2")
    );

    // Non-consuming observer read leaves model cursor at 0.
    let (obs_chunks, next, lossy, _) = service.read_at(started.id, 0).unwrap();
    assert!(!lossy);
    assert_eq!(next, 7);
    assert_eq!(obs_chunks[0].text, "part-1\n");

    sink.finish(JobOutcome {
        status: JobStatus::Completed,
        exit_code: Some(0),
        detail: Some("done".to_string()),
        result: None,
    });
    // Non-consuming settlement notice preserves model cursor so `read()` still sees part-1.
    let notices = capture.notices.lock().unwrap();
    assert_eq!(notices.len(), 1);
    assert!(notices[0]
        .1
        .as_deref()
        .unwrap_or_default()
        .contains("part-1"));
    let first_read = service.read(started.id).unwrap();
    assert_eq!(first_read.chunks.len(), 1);
    assert!(first_read.chunks[0].text.contains("part-1"));
    assert!(service.read(started.id).unwrap().chunks.is_empty());
    service.unsubscribe(sub);
    let recorded = events.0.lock().unwrap();
    assert!(recorded.contains(&JobEventKind::Registered));
    assert!(recorded.contains(&JobEventKind::Progress));
    assert!(recorded.contains(&JobEventKind::Output));
    assert!(recorded.contains(&JobEventKind::Settled));
    service.shutdown();
}

#[test]
fn persisted_jobs_recover_across_restart_and_mark_unfinished_interrupted() {
    use aox_jobs::{JobExecution, JobProducer, JobSink};

    #[derive(Debug)]
    struct HangingProducer;
    struct HangingExec;
    impl JobExecution for HangingExec {
        fn kill(&self, _reason: Option<&str>) -> Result<(), aox_types::JobError> {
            Ok(())
        }
    }
    impl JobProducer for HangingProducer {
        fn kind(&self) -> &str {
            "hanging"
        }
        fn start(
            &self,
            _id: aox_types::JobId,
            _request: JobRequest,
            sink: JobSink,
        ) -> Result<Box<dyn JobExecution>, aox_types::JobError> {
            sink.append(aox_types::JobChannel::Stdout, "persisted line\n");
            Ok(Box::new(HangingExec))
        }
    }

    let temp = TempDir::new().unwrap();
    let spill = temp.path().join("spill");
    let running_id = {
        let first = JobService::new(&spill, None);
        first.register_producer(Arc::new(HangingProducer));
        let done = first.start(request("echo survived")).unwrap();
        first.wait(done.id, Duration::from_secs(10)).unwrap();
        let unfinished = first
            .start(JobRequest {
                kind: "hanging".to_string(),
                label: "hang".to_string(),
                argv: Vec::new(),
                cwd: temp.path().to_path_buf(),
                env: Vec::new(),
            })
            .unwrap();
        drop(first);
        unfinished.id
    };

    let reopened = JobService::new(&spill, None);
    let list = reopened.list();
    assert_eq!(list.len(), 2, "{list:?}");
    let recovered_unfinished = reopened.get(running_id).unwrap();
    assert_eq!(recovered_unfinished.status, JobStatus::Failed);
    assert_eq!(
        recovered_unfinished.detail.as_deref(),
        Some("interrupted by host restart")
    );
    let read = reopened.read(running_id).unwrap();
    let rendered =
        aox_types::render_job_delta(&read.chunks, read.lossy, &read.job.output.spill_paths);
    assert!(rendered.contains("persisted line"), "{rendered}");
    reopened.remove(running_id).unwrap();
    assert!(reopened.get(running_id).is_err());
    reopened.shutdown();
}

#[test]
fn cancelled_wait_does_not_suppress_completion_notice() {
    let temp = TempDir::new().unwrap();
    let capture = Arc::new(Capture::default());
    let service = Arc::new(JobService::new(
        temp.path().join("spill"),
        Some(capture.clone() as Arc<dyn JobNotifier>),
    ));
    #[cfg(windows)]
    let cmd = {
        // The job clears the environment, so resolve ping absolutely instead
        // of depending on PATH.
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string());
        format!("{root}\\System32\\ping.exe -n 2 127.0.0.1 >nul & echo finished-after-wait")
    };
    #[cfg(not(windows))]
    let cmd = "sleep 0.2; echo finished-after-wait".to_string();
    let job = service.start(request(&cmd)).unwrap();
    let waited = service.wait(job.id, Duration::from_millis(20)).unwrap();
    assert_eq!(waited.status, JobStatus::Running);

    wait_status(&service, job.id, JobStatus::Completed);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if !capture.notices.lock().unwrap().is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "completion notice was suppressed after timed-out wait"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let notices = capture.notices.lock().unwrap();
    assert_eq!(notices[0].0.id, job.id);
    assert!(notices[0]
        .1
        .as_deref()
        .unwrap_or_default()
        .contains("finished-after-wait"));
    service.shutdown();
}

#[test]
fn settled_job_output_remains_readable_after_inline_notice_and_uses_display_spill_paths() {
    let temp = TempDir::new().unwrap();
    let capture = Arc::new(Capture::default());
    let service = JobService::new(
        temp.path().join("spill"),
        Some(capture.clone() as Arc<dyn JobNotifier>),
    );
    let job = service
        .start(request("echo out-line & echo err-line 1>&2"))
        .unwrap();
    assert!(!job.output.spill_paths.is_empty());
    assert!(job
        .output
        .spill_paths
        .iter()
        .all(|path| !path.starts_with(r"\\?\")));

    let settled = service.wait(job.id, Duration::from_secs(10)).unwrap();
    assert_eq!(settled.status, JobStatus::Completed);

    // Even when a settlement notice is captured (e.g. without prior waiters),
    // verify the ring remains readable via `read()`.
    let notice_job = service
        .start(request("echo bg-out & echo bg-err 1>&2"))
        .unwrap();
    wait_status(&service, notice_job.id, JobStatus::Completed);
    let deadline = Instant::now() + Duration::from_secs(5);
    while capture.notices.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline, "missing completion notice");
        std::thread::sleep(Duration::from_millis(20));
    }
    let read = service.read(notice_job.id).unwrap();
    let text = aox_types::render_job_delta(&read.chunks, read.lossy, &read.job.output.spill_paths);
    assert!(text.contains("bg-out"), "{text}");
    assert!(text.contains("bg-err"), "{text}");
    service.shutdown();
}

#[cfg(windows)]
#[test]
fn kill_terminates_grandchild_processes_on_windows() {
    let temp = TempDir::new().unwrap();
    let marker = temp.path().join("grandchild-escaped.txt");
    let service = service(&temp);
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string());
    let cmd = format!("{root}\\System32\\cmd.exe");
    let ping = format!("{root}\\System32\\ping.exe");
    let inner = format!("echo ready & {ping} -n 3 127.0.0.1 >nul & echo alive>%MARKER%");
    let job = service
        .start(JobRequest {
            kind: "shell".to_string(),
            label: "grandchild-tree".to_string(),
            argv: vec![
                cmd.clone(),
                "/C".to_string(),
                cmd.clone(),
                "/C".to_string(),
                inner,
            ],
            cwd: std::env::current_dir().unwrap(),
            env: vec![
                (
                    std::ffi::OsString::from("SystemRoot"),
                    std::ffi::OsString::from(&root),
                ),
                (
                    std::ffi::OsString::from("COMSPEC"),
                    std::ffi::OsString::from(&cmd),
                ),
                (
                    std::ffi::OsString::from("MARKER"),
                    marker.as_os_str().to_os_string(),
                ),
            ],
        })
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let (chunks, _, _, view) = service.read_at(job.id, 0).unwrap();
        if chunks.iter().any(|chunk| chunk.text.contains("ready")) {
            break;
        }
        assert!(
            !view.status.is_terminal(),
            "job exited before ready: {:?} {:?}",
            view.status,
            chunks
        );
        assert!(Instant::now() < deadline, "grandchild did not become ready");
        std::thread::sleep(Duration::from_millis(20));
    }
    service.kill(job.id, Some("stop tree")).unwrap();
    wait_status(&service, job.id, JobStatus::Killed);
    std::thread::sleep(Duration::from_millis(2_500));
    assert!(
        !marker.exists(),
        "grandchild process survived JobService::kill"
    );
    service.shutdown();
}
