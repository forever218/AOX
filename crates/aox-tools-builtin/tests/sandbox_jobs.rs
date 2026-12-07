#![cfg_attr(not(windows), allow(unused_imports, dead_code))]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aox_jobs::{JobEvent, JobEventKind, JobEventListener, JobService};
#[cfg(windows)]
use aox_sandbox::{discover_helper, SandboxMode, WindowsSandbox};
use aox_tools::{JobControl, Tool, ToolContext};
use aox_tools_builtin::{EditFileTool, JobOutputTool, ReadFileTool, ShellTool, WriteFileTool};
use aox_types::{ErrorCode, JobId, JobStatus, ToolCallId};
use serde_json::json;
use tempfile::TempDir;

// Serialize tests that mutate process-wide TEMP/TMP/TMPDIR against read-only tests.
static ENV_LOCK: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

#[cfg(windows)]
fn require_helper() -> PathBuf {
    if let Some(path) = discover_helper().filter(|path| path.is_file()) {
        return path;
    }
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1).take(3) {
            let candidate = ancestor.join("aox-sandbox-win.exe");
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    panic!("aox-sandbox-win.exe not found; run cargo build -p aox-sandbox-win first");
}

// Place test workspaces outside the repo root so aox-sandbox-win.exe under target/debug
// sits outside the workspace, mirroring real external workspaces.
fn external_temp_base() -> PathBuf {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .and_then(|path| path.canonicalize().ok());
    let mut candidates = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(PathBuf::from(local).join("Temp"));
    }
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        candidates.push(
            PathBuf::from(profile)
                .join("AppData")
                .join("Local")
                .join("Temp"),
        );
    }
    if let Some(root) = std::env::var_os("SystemRoot").or_else(|| std::env::var_os("WINDIR")) {
        candidates.push(PathBuf::from(root).join("Temp"));
    }
    candidates.push(std::env::temp_dir());
    for candidate in candidates {
        if candidate.is_dir() {
            if let Ok(canonical) = candidate.canonicalize() {
                if repo_root
                    .as_ref()
                    .is_none_or(|root| !canonical.starts_with(root))
                {
                    return candidate;
                }
            }
        }
    }
    std::env::temp_dir()
}

struct TestHarness {
    _root: TempDir,
    workspace: PathBuf,
    jobs: Arc<JobService>,
    #[cfg(windows)]
    shell: ShellTool,
}

#[cfg(windows)]
impl TestHarness {
    fn new() -> Self {
        let helper = require_helper();
        let root = tempfile::tempdir_in(external_temp_base()).unwrap();
        let workspace = root.path().join("workspace");
        let spill_dir = root.path().join("jobs");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&spill_dir).unwrap();
        let jobs = Arc::new(JobService::new(&spill_dir, None));
        let shell = ShellTool::new(Arc::new(WindowsSandbox::new(helper)));
        Self {
            _root: root,
            workspace,
            jobs,
            shell,
        }
    }

    fn context(&self, call_id: &str) -> ToolContext {
        let control: Arc<dyn JobControl> = self.jobs.clone();
        ToolContext::new(ToolCallId::new(call_id).unwrap(), &self.workspace)
            .with_workspace(&self.workspace)
            .with_sandbox_mode(SandboxMode::WorkspaceWrite)
            .with_job_control(control)
    }
}

struct EnvGuard {
    saved: Vec<(&'static str, Option<OsString>)>,
}

impl EnvGuard {
    fn set(pairs: &[(&'static str, &Path)]) -> Self {
        let mut saved = Vec::with_capacity(pairs.len());
        for (key, value) in pairs {
            saved.push((*key, std::env::var_os(key)));
            std::env::set_var(key, value);
        }
        Self { saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, previous) in self.saved.drain(..) {
            match previous {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
    }
}

struct OutputListener {
    running_chunks: Mutex<Vec<String>>,
}

impl OutputListener {
    fn new() -> Self {
        Self {
            running_chunks: Mutex::new(Vec::new()),
        }
    }
}

impl JobEventListener for OutputListener {
    fn on_event(&self, event: &JobEvent) {
        if event.kind == JobEventKind::Output && event.job.status == JobStatus::Running {
            if let Some(chunk) = &event.chunk {
                self.running_chunks.lock().unwrap().push(chunk.text.clone());
            }
        }
    }
}

#[cfg(windows)]
#[tokio::test]
async fn foreground_command_succeeds_when_temp_points_inside_workspace() {
    let _env_lock = ENV_LOCK.write().await;
    let harness = TestHarness::new();
    let ws_temp = harness.workspace.join("ws-temp");
    std::fs::create_dir_all(&ws_temp).unwrap();
    let _env_guard = EnvGuard::set(&[("TEMP", &ws_temp), ("TMP", &ws_temp), ("TMPDIR", &ws_temp)]);

    let result = harness
        .shell
        .execute(
            json!({
                "command": "Write-Output ('TEMP=' + $env:TEMP); Set-Content -Path (Join-Path $env:TEMP 'probe.txt') -Value 'temp-ok'; Get-Content (Join-Path $env:TEMP 'probe.txt')"
            }),
            harness.context("call-temp-override"),
        )
        .await
        .unwrap();

    let text = result.text_content();
    assert!(!result.is_error, "unexpected error: {text}");
    assert!(text.contains("temp-ok"), "missing probe output: {text}");
    let reported_temp = text
        .lines()
        .find_map(|line| line.strip_prefix("TEMP="))
        .expect("TEMP= line in output")
        .trim();
    let canonical_reported = Path::new(reported_temp)
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from(reported_temp));
    let canonical_ws = harness.workspace.canonicalize().unwrap();
    assert!(
        !canonical_reported.starts_with(&canonical_ws),
        "sandbox temp {} must not overlap workspace {}",
        canonical_reported.display(),
        canonical_ws.display()
    );
    assert_eq!(
        result
            .meta
            .as_ref()
            .and_then(|meta| meta["exit_code"].as_i64()),
        Some(0)
    );
    assert_eq!(
        result
            .meta
            .as_ref()
            .and_then(|meta| meta["sandbox"].as_str()),
        Some("windows-restricted-token")
    );
    harness.jobs.shutdown();
}

#[cfg(windows)]
#[tokio::test]
async fn powershell_cmdlet_failure_after_zero_exit_native_command_reports_error() {
    let _env_lock = ENV_LOCK.read().await;
    let harness = TestHarness::new();

    let result = harness
        .shell
        .execute(
            json!({
                "command": "cmd /c exit 0; Get-Item -Path '.\\definitely-missing-file-12345'"
            }),
            harness.context("call-cmdlet-fail"),
        )
        .await
        .unwrap();

    let text = result.text_content();
    assert!(
        result.is_error,
        "cmdlet failure after zero-exit native call must report is_error=true: {text}"
    );
    assert_eq!(
        result
            .meta
            .as_ref()
            .and_then(|meta| meta["exit_code"].as_i64()),
        Some(1),
        "expected non-zero exit code when $? == $false: {text}"
    );
    harness.jobs.shutdown();
}

#[cfg(windows)]
#[tokio::test]
async fn foreground_timeout_kills_job_and_returns_timeout_error() {
    let _env_lock = ENV_LOCK.read().await;
    let harness = TestHarness::new();

    let result = harness
        .shell
        .execute(
            json!({
                "command": "Start-Sleep -Seconds 30",
                "timeout_ms": 1500,
                "run_in_background": false
            }),
            harness.context("call-fg-timeout"),
        )
        .await
        .unwrap();

    let text = result.text_content();
    assert!(result.is_error, "timeout must return is_error=true: {text}");
    assert_eq!(
        result.error.as_ref().and_then(|error| error.error_code()),
        Some(ErrorCode::Timeout),
        "expected ErrorCode::Timeout: {text}"
    );

    let jobs = harness.jobs.list();
    assert_eq!(jobs.len(), 1, "expected one job record, got {jobs:?}");
    let settled = harness
        .jobs
        .wait(jobs[0].id, Duration::from_secs(5))
        .unwrap();
    assert_eq!(
        settled.status,
        JobStatus::Killed,
        "timed-out foreground job must be killed, not left running: {settled:?}"
    );
    harness.jobs.shutdown();
}

#[cfg(windows)]
#[tokio::test]
async fn background_job_streams_live_output_before_completion() {
    let _env_lock = ENV_LOCK.read().await;
    let harness = TestHarness::new();
    let listener = Arc::new(OutputListener::new());
    let sub_id = harness.jobs.subscribe(listener.clone());
    let stop_flag = harness.workspace.join("stop.flag");

    let started = harness
        .shell
        .execute(
            json!({
                "command": "Write-Output 'chunk-one'; [Console]::Out.Flush(); while (-not (Test-Path 'stop.flag')) { Start-Sleep -Milliseconds 50 }; Write-Output 'chunk-two'",
                "run_in_background": true
            }),
            harness.context("call-bg-start"),
        )
        .await
        .unwrap();

    assert!(!started.is_error, "{}", started.text_content());
    let job_id_str = started
        .meta
        .as_ref()
        .and_then(|meta| meta["job_id"].as_str())
        .expect("job_id in meta")
        .to_string();
    let job_id: JobId = job_id_str.parse().unwrap();

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut saw_live_chunk = false;
    while Instant::now() < deadline {
        let partial = JobOutputTool
            .execute(
                json!({ "job_id": job_id_str, "wait": false }),
                harness.context("call-bg-poll"),
            )
            .await
            .unwrap();
        let text = partial.text_content();
        if text.contains("chunk-one") {
            assert!(
                text.contains("[status: running]"),
                "expected live output while job is still running: {text}"
            );
            assert_eq!(harness.jobs.get(job_id).unwrap().status, JobStatus::Running);
            saw_live_chunk = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        saw_live_chunk,
        "did not observe live output chunk before completion"
    );

    let streamed = listener.running_chunks.lock().unwrap().concat();
    assert!(
        streamed.contains("chunk-one"),
        "expected JobEventKind::Output while running, got: {streamed}"
    );

    std::fs::write(&stop_flag, b"done").unwrap();

    let completed = JobOutputTool
        .execute(
            json!({ "job_id": job_id_str, "wait": true, "timeout_ms": 10000 }),
            harness.context("call-bg-finish"),
        )
        .await
        .unwrap();
    let final_text = completed.text_content();
    assert!(!completed.is_error, "{final_text}");
    assert!(
        final_text.contains("chunk-two"),
        "missing final output chunk: {final_text}"
    );
    assert!(
        !final_text.contains("chunk-one"),
        "consuming delta read should not repeat prior chunk: {final_text}"
    );
    assert!(
        final_text.contains("[status: completed, exit code: 0]"),
        "expected completed status line: {final_text}"
    );

    harness.jobs.unsubscribe(sub_id);
    harness.jobs.shutdown();
}

#[cfg(windows)]
#[tokio::test]
async fn powershell_native_failure_with_trailing_echo_reports_error_and_redirected_zero_succeeds() {
    let _env_lock = ENV_LOCK.read().await;
    let harness = TestHarness::new();

    let fail_res = harness
        .shell
        .execute(
            json!({
                "command": "cmd /c exit 7; \"EXIT=$LASTEXITCODE\""
            }),
            harness.context("call-native-fail-echo"),
        )
        .await
        .unwrap();
    assert!(
        fail_res.is_error,
        "native failure followed by echo must report error: {}",
        fail_res.text_content()
    );
    assert_eq!(
        fail_res.meta.as_ref().and_then(|m| m["exit_code"].as_i64()),
        Some(7)
    );

    let ok_res = harness
        .shell
        .execute(
            json!({
                "command": "cmd /c \"echo warn 1>&2 & exit 0\" 2>&1"
            }),
            harness.context("call-native-zero-stderr"),
        )
        .await
        .unwrap();
    assert!(
        !ok_res.is_error,
        "native exit 0 with redirected stderr must succeed: {}",
        ok_res.text_content()
    );
    assert_eq!(
        ok_res.meta.as_ref().and_then(|m| m["exit_code"].as_i64()),
        Some(0)
    );

    let timeout_res = harness
        .shell
        .execute(
            json!({
                "command": "[Console]::WriteLine('BEFORE_TIMEOUT'); [Console]::Out.Flush(); Start-Sleep -Seconds 30",
                "timeout_ms": 15000
            }),
            harness.context("call-timeout-partial"),
        )
        .await
        .unwrap();
    assert!(timeout_res.is_error);
    assert_eq!(
        timeout_res.error.as_ref().and_then(|e| e.error_code()),
        Some(ErrorCode::Timeout)
    );
    assert!(
        timeout_res.text_content().contains("BEFORE_TIMEOUT"),
        "timeout must preserve partial stdout: {}",
        timeout_res.text_content()
    );

    harness.jobs.shutdown();
}

#[tokio::test]
async fn multi_window_read_unlocks_write_for_large_file_and_edit_accepts_over_256kb() {
    let harness = TestHarness::new();
    let path = harness.workspace.join("large.txt");
    let mut big = String::new();
    for i in 1..=1_400 {
        big.push_str(&format!("line-{i:04}: {}\n", "x".repeat(50)));
    }
    std::fs::write(&path, &big).unwrap();

    let ctx = harness.context("call-read-1");
    let r1 = ReadFileTool
        .execute(json!({ "file_path": "large.txt" }), ctx.clone())
        .await
        .unwrap();
    let t1 = r1.text_content();
    assert!(t1.contains("Use offset="), "{t1}");
    let offset_marker = t1.split("Use offset=").nth(1).unwrap();
    let next_offset: usize = offset_marker
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap();

    let r2 = ReadFileTool
        .execute(
            json!({ "file_path": "large.txt", "offset": next_offset }),
            ctx.clone(),
        )
        .await
        .unwrap();
    assert!(
        r2.text_content().contains("End of file"),
        "{}",
        r2.text_content()
    );

    let w = WriteFileTool
        .execute(
            json!({ "file_path": "large.txt", "content": "rewritten\n" }),
            ctx.clone(),
        )
        .await
        .unwrap();
    assert!(!w.is_error, "{}", w.text_content());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "rewritten\n");

    // >256 KB edit_file works after read
    let huge_path = harness.workspace.join("huge.txt");
    let mut huge = "alpha\n".repeat(45_000);
    huge.push_str("UNIQUE_TARGET\n");
    std::fs::write(&huge_path, &huge).unwrap();
    let _ = ReadFileTool
        .execute(
            json!({ "file_path": "huge.txt", "offset": 44_995, "limit": 20 }),
            ctx.clone(),
        )
        .await
        .unwrap();
    let edited = EditFileTool
        .execute(
            json!({
                "file_path": "huge.txt",
                "old_string": "UNIQUE_TARGET",
                "new_string": "UPDATED_TARGET"
            }),
            ctx.clone(),
        )
        .await
        .unwrap();
    assert!(!edited.is_error, "{}", edited.text_content());

    // edit_file rejects .ipynb
    let nb_path = harness.workspace.join("demo.ipynb");
    std::fs::write(&nb_path, "{}").unwrap();
    let nb_err = EditFileTool
        .execute(
            json!({
                "file_path": "demo.ipynb",
                "old_string": "{}",
                "new_string": "{\"cells\":[]}"
            }),
            ctx,
        )
        .await
        .unwrap_err();
    assert_eq!(nb_err.code, ErrorCode::InvalidEdit);

    harness.jobs.shutdown();
}
