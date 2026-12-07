use std::sync::{Arc, Mutex};
use std::time::Duration;

use aox_sandbox::{LocalSandbox, SandboxMode};
use aox_tools::{JobControl, JobRequest, Tool, ToolContext, ToolScopeContext};
use aox_types::{
    ErrorCode, JobChunk, JobError, JobId, JobKillOutcome, JobOutputInfo, JobRead, JobStatus,
    JobView, ToolCallId,
};
use serde_json::json;

use super::{JobKillTool, JobListTool, JobOutputTool, ShellTool};

#[derive(Default)]
struct FakeJobs {
    started: Mutex<Vec<JobRequest>>,
    settled: std::sync::atomic::AtomicBool,
}

impl FakeJobs {
    fn current(&self, id: JobId) -> JobView {
        if self.settled.load(std::sync::atomic::Ordering::SeqCst) {
            view(id, JobStatus::Completed, Some("exit code: 0"))
        } else {
            view(id, JobStatus::Running, None)
        }
    }
}

impl std::fmt::Debug for FakeJobs {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("FakeJobs").finish()
    }
}

fn view(id: JobId, status: JobStatus, detail: Option<&str>) -> JobView {
    JobView {
        id,
        kind: "shell".to_string(),
        label: "build the thing".to_string(),
        status,
        progress: None,
        detail: detail.map(str::to_string),
        exit_code: None,
        started_at: 1,
        finished_at: None,
        output: JobOutputInfo {
            total: 6,
            earliest: 0,
            spill_paths: Vec::new(),
        },
    }
}

impl JobControl for FakeJobs {
    fn start(&self, request: JobRequest) -> Result<JobView, JobError> {
        self.started.lock().unwrap().push(request);
        Ok(view(JobId::new(), JobStatus::Running, None))
    }

    fn get(&self, id: JobId) -> Result<JobView, JobError> {
        Ok(self.current(id))
    }

    fn list(&self) -> Vec<JobView> {
        vec![
            view(JobId::new(), JobStatus::Running, None),
            view(JobId::new(), JobStatus::Completed, Some("exit code: 0")),
        ]
    }

    fn read(&self, id: JobId) -> Result<JobRead, JobError> {
        Ok(JobRead {
            chunks: vec![JobChunk {
                at: 0,
                text: "hello\n".to_string(),
                channel: aox_types::JobChannel::Stdout,
                gap_before: false,
            }],
            lossy: false,
            job: self.current(id),
        })
    }

    fn wait(&self, id: JobId, _timeout: Duration) -> Result<JobView, JobError> {
        self.settled
            .store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(self.current(id))
    }

    fn kill(&self, _id: JobId, _reason: Option<&str>) -> Result<JobKillOutcome, JobError> {
        Ok(JobKillOutcome::Requested)
    }
}

#[derive(Debug)]
struct LimitJobs;

impl JobControl for LimitJobs {
    fn start(&self, _request: JobRequest) -> Result<JobView, JobError> {
        Err(JobError::new(
            ErrorCode::JobLimitReached,
            "background job limit reached",
        ))
    }

    fn get(&self, _id: JobId) -> Result<JobView, JobError> {
        Err(JobError::new(ErrorCode::JobNotFound, "no job"))
    }

    fn list(&self) -> Vec<JobView> {
        Vec::new()
    }

    fn read(&self, _id: JobId) -> Result<JobRead, JobError> {
        Err(JobError::new(ErrorCode::JobNotFound, "no job"))
    }

    fn wait(&self, _id: JobId, _timeout: Duration) -> Result<JobView, JobError> {
        Err(JobError::new(ErrorCode::JobNotFound, "no job"))
    }

    fn kill(&self, _id: JobId, _reason: Option<&str>) -> Result<JobKillOutcome, JobError> {
        Ok(JobKillOutcome::AlreadyFinished)
    }
}

#[tokio::test]
async fn a_full_background_budget_runs_foreground_shell_directly() {
    let temp = tempfile::tempdir().unwrap();
    let tool = ShellTool::new(Arc::new(LocalSandbox));
    let context = ToolContext::new(ToolCallId::new("call-limit").unwrap(), temp.path())
        .with_workspace(temp.path().to_path_buf())
        .with_sandbox_mode(SandboxMode::DangerFullAccess)
        .with_job_control(Arc::new(LimitJobs));
    let result = tool
        .execute(json!({"command": "echo hello"}), context)
        .await
        .unwrap();
    assert!(!result.is_error, "{}", result.text_content());
    assert!(result.text_content().contains("hello"));
}

fn context(control: Option<Arc<FakeJobs>>) -> ToolContext {
    let context = ToolContext::new(ToolCallId::new("call-job").unwrap(), ".")
        .with_sandbox_mode(SandboxMode::DangerFullAccess);
    match control {
        Some(control) => context.with_job_control(control),
        None => context,
    }
}

#[tokio::test]
async fn job_output_renders_the_delta_and_status_line() {
    let control = Arc::new(FakeJobs::default());
    let result = JobOutputTool
        .execute(
            json!({"job_id": JobId::new().to_string()}),
            context(Some(control)),
        )
        .await
        .unwrap();
    assert!(!result.is_error);
    assert_eq!(result.text_content(), "hello\n[status: running]");
}

#[tokio::test]
async fn job_output_can_wait_before_reading() {
    let control = Arc::new(FakeJobs::default());
    let result = JobOutputTool
        .execute(
            json!({
                "job_id": JobId::new().to_string(),
                "wait": true,
                "timeout_ms": 1000
            }),
            context(Some(control)),
        )
        .await
        .unwrap();
    assert!(result
        .text_content()
        .contains("[status: completed, exit code: 0]"));
}

#[tokio::test]
async fn job_list_and_kill_render_their_results() {
    let control = Arc::new(FakeJobs::default());
    let listed = JobListTool
        .execute(json!({}), context(Some(control.clone())))
        .await
        .unwrap();
    assert!(listed.text_content().contains("[shell] running"));
    assert!(listed
        .text_content()
        .contains("[shell] completed, exit code: 0"));

    let killed = JobKillTool
        .execute(
            json!({"job_id": JobId::new().to_string()}),
            context(Some(control)),
        )
        .await
        .unwrap();
    assert!(!killed.is_error);
    assert!(killed.text_content().contains("requested cancellation"));
}

#[tokio::test]
async fn job_tools_fail_closed_without_a_service() {
    let result = JobListTool.execute(json!({}), context(None)).await.unwrap();
    assert!(result.is_error);
    assert_eq!(
        result.error.as_ref().and_then(|error| error.error_code()),
        Some(ErrorCode::JobUnavailable)
    );
    let scope = ToolScopeContext::new(".");
    assert!(!JobListTool.is_active(&scope));
    assert!(JobListTool.is_active(&scope.with_jobs_available(true)));
}

#[tokio::test]
async fn shell_run_in_background_registers_the_confined_command() {
    let control = Arc::new(FakeJobs::default());
    let shell = ShellTool::new(Arc::new(LocalSandbox));
    let result = shell
        .execute(
            json!({"command": "echo hi", "run_in_background": true}),
            context(Some(control.clone())),
        )
        .await
        .unwrap();
    assert!(!result.is_error);
    assert!(result.text_content().contains("started background job"));
    let started = control.started.lock().unwrap();
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].kind, "shell");
    assert_eq!(started[0].label, "echo hi");
    #[cfg(windows)]
    {
        let idx = started[0]
            .argv
            .iter()
            .position(|arg| arg == "-EncodedCommand")
            .expect("Windows shell should pass -EncodedCommand");
        let encoded = &started[0].argv[idx + 1];
        let raw = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, encoded)
            .expect("valid base64");
        let units: Vec<u16> = raw
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        let decoded = String::from_utf16(&units).expect("valid utf16");
        assert!(decoded.contains("echo hi"), "{decoded}");
    }
    #[cfg(not(windows))]
    {
        assert!(started[0].argv.iter().any(|arg| arg.contains("echo hi")));
    }
}

#[tokio::test]
async fn job_output_surfaces_running_and_completed_log_hints_when_empty() {
    #[derive(Debug)]
    struct EmptyJobs(JobStatus, Vec<String>, u64);
    impl JobControl for EmptyJobs {
        fn start(&self, _request: JobRequest) -> Result<JobView, JobError> {
            unreachable!()
        }
        fn get(&self, id: JobId) -> Result<JobView, JobError> {
            let mut v = view(id, self.0, None);
            v.output.total = self.2;
            v.output.spill_paths = self.1.clone();
            Ok(v)
        }
        fn list(&self) -> Vec<JobView> {
            Vec::new()
        }
        fn read(&self, id: JobId) -> Result<JobRead, JobError> {
            let mut v = view(id, self.0, None);
            v.output.total = self.2;
            v.output.spill_paths = self.1.clone();
            Ok(JobRead {
                chunks: Vec::new(),
                lossy: false,
                job: v,
            })
        }
        fn wait(&self, id: JobId, _timeout: Duration) -> Result<JobView, JobError> {
            self.get(id)
        }
        fn kill(&self, _id: JobId, _reason: Option<&str>) -> Result<JobKillOutcome, JobError> {
            Ok(JobKillOutcome::AlreadyFinished)
        }
    }

    let running = JobOutputTool
        .execute(
            json!({"job_id": JobId::new().to_string()}),
            ToolContext::new(ToolCallId::new("c1").unwrap(), ".")
                .with_job_control(Arc::new(EmptyJobs(JobStatus::Running, Vec::new(), 0))),
        )
        .await
        .unwrap();
    assert!(
        running
            .text_content()
            .contains("running; no new output yet"),
        "{}",
        running.text_content()
    );

    let done = JobOutputTool
        .execute(
            json!({"job_id": JobId::new().to_string()}),
            ToolContext::new(ToolCallId::new("c2").unwrap(), ".").with_job_control(Arc::new(
                EmptyJobs(JobStatus::Completed, vec!["logs/out.log".to_string()], 42),
            )),
        )
        .await
        .unwrap();
    assert!(
        done.text_content().contains("logs: logs/out.log"),
        "{}",
        done.text_content()
    );
}

#[tokio::test]
async fn shell_run_in_background_without_a_service_is_an_error() {
    let shell = ShellTool::new(Arc::new(LocalSandbox));
    let result = shell
        .execute(
            json!({"command": "echo hi", "run_in_background": true}),
            context(None),
        )
        .await
        .unwrap();
    assert!(result.is_error);
    assert_eq!(
        result.error.as_ref().and_then(|error| error.error_code()),
        Some(ErrorCode::JobUnavailable)
    );
}

#[derive(Default)]
struct HangingJobs {
    killed: Mutex<Vec<(JobId, Option<String>)>>,
    fail_detail: Mutex<Option<String>>,
}

impl std::fmt::Debug for HangingJobs {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("HangingJobs").finish()
    }
}

impl JobControl for HangingJobs {
    fn start(&self, _request: JobRequest) -> Result<JobView, JobError> {
        Ok(view(JobId::new(), JobStatus::Running, None))
    }

    fn get(&self, id: JobId) -> Result<JobView, JobError> {
        Ok(view(id, JobStatus::Running, None))
    }

    fn list(&self) -> Vec<JobView> {
        Vec::new()
    }

    fn read(&self, id: JobId) -> Result<JobRead, JobError> {
        Ok(JobRead {
            chunks: Vec::new(),
            lossy: false,
            job: view(id, JobStatus::Failed, None),
        })
    }

    fn wait(&self, id: JobId, _timeout: Duration) -> Result<JobView, JobError> {
        if let Some(detail) = self.fail_detail.lock().unwrap().clone() {
            return Ok(view(id, JobStatus::Failed, Some(&detail)));
        }
        Ok(view(id, JobStatus::Running, None))
    }

    fn kill(&self, id: JobId, reason: Option<&str>) -> Result<JobKillOutcome, JobError> {
        self.killed
            .lock()
            .unwrap()
            .push((id, reason.map(str::to_string)));
        Ok(JobKillOutcome::Requested)
    }
}

#[tokio::test]
async fn shell_foreground_timeout_kills_job_and_returns_timeout_error() {
    let jobs = Arc::new(HangingJobs::default());
    let shell = ShellTool::new(Arc::new(LocalSandbox));
    let result = shell
        .execute(
            json!({"command": "sleep 10", "timeout_ms": 50}),
            ToolContext::new(ToolCallId::new("call-to").unwrap(), ".")
                .with_sandbox_mode(SandboxMode::DangerFullAccess)
                .with_job_control(jobs.clone()),
        )
        .await
        .unwrap();
    assert!(result.is_error);
    assert_eq!(
        result.error.as_ref().and_then(|error| error.error_code()),
        Some(ErrorCode::Timeout)
    );
    let killed = jobs.killed.lock().unwrap();
    assert_eq!(killed.len(), 1);
    assert_eq!(killed[0].1.as_deref(), Some("timeout"));
}

#[tokio::test]
async fn shell_surfaces_job_failure_detail_when_exit_code_is_none() {
    let jobs = Arc::new(HangingJobs {
        killed: Mutex::new(Vec::new()),
        fail_detail: Mutex::new(Some("spawn failed: binary missing".to_string())),
    });
    let shell = ShellTool::new(Arc::new(LocalSandbox));
    let result = shell
        .execute(
            json!({"command": "missing-bin"}),
            ToolContext::new(ToolCallId::new("call-fail").unwrap(), ".")
                .with_sandbox_mode(SandboxMode::DangerFullAccess)
                .with_job_control(jobs),
        )
        .await
        .unwrap();
    assert!(result.is_error);
    assert!(
        result
            .text_content()
            .contains("spawn failed: binary missing"),
        "{}",
        result.text_content()
    );
}
