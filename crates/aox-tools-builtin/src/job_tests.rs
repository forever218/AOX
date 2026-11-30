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
    assert!(started[0].argv.iter().any(|arg| arg.contains("echo hi")));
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
