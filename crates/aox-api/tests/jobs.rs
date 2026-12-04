use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use aox_api::{CoreHandle, CoreSettings, PermissionMode};
use aox_llm::{MockAdapter, MockResponse};
use aox_session::{Access, SessionEventData, SessionHandle, SessionStore};
use aox_session_jsonl::JsonlSessionStore;
use aox_tools::JobRequest;
use aox_types::{JobStatus, MessageSource, SessionId, ToolCallId};
use serde_json::json;
use tempfile::TempDir;

fn settings(workspace: &Path) -> CoreSettings {
    CoreSettings {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        workspace: workspace.to_path_buf(),
        permission_mode: PermissionMode::BypassPermissions,
        sandbox_mode: aox_api::SandboxMode::DangerFullAccess,
        goal_round_driver: false,
        ..CoreSettings::default()
    }
}

fn open(
    workspace: &Path,
    root: &Path,
    responses: Vec<MockResponse>,
) -> (CoreHandle, Arc<MockAdapter>, SessionId) {
    let adapter = Arc::new(MockAdapter::new(responses));
    let agent = aox_api::RuntimeBuilder::new()
        .with_adapter(adapter.clone())
        .with_sandbox(Arc::new(aox_sandbox::LocalSandbox))
        .build(&settings(workspace), false)
        .unwrap()
        .agent;
    let store = JsonlSessionStore::new(root);
    let header = aox_session::SessionHeader::new(workspace.to_string_lossy());
    let id = header.id;
    store.create(header).unwrap();
    let core = CoreHandle::open_jsonl(store, id, agent).unwrap();
    core.set_goal_round_driver(false);
    (core, adapter, id)
}

fn read_events(root: &Path, id: SessionId) -> Vec<aox_session::SessionEvent> {
    let mut read = JsonlSessionStore::new(root).open(id, Access::Read).unwrap();
    read.read_all().unwrap()
}

#[tokio::test]
async fn a_background_shell_job_notifies_the_idle_agent() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let root = temp.path().join("sessions");
    let (core, _adapter, id) = open(
        &workspace,
        &root,
        vec![
            MockResponse::tool_call(
                ToolCallId::new("call-shell").unwrap(),
                "shell",
                json!({"command": "echo hello-from-job", "run_in_background": true}).to_string(),
            ),
            MockResponse::text("started"),
            MockResponse::text("notice handled"),
        ],
    );
    core.submit("run the check in the background").unwrap();
    core.when_idle().await.unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    let job = loop {
        if let Some(job) = core.jobs().list().into_iter().next() {
            if job.status.is_terminal() {
                break job;
            }
        }
        assert!(tokio::time::Instant::now() < deadline, "job did not settle");
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    assert_eq!(job.status, JobStatus::Completed);
    assert_eq!(job.exit_code, Some(0));
    tokio::time::timeout(Duration::from_secs(10), core.when_idle())
        .await
        .expect("notice turn")
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let notice = loop {
        let events = read_events(&root, id);
        if let Some(notice) = events.iter().find_map(|event| match &event.data {
            SessionEventData::UserMessage { message }
                if matches!(&message.source, MessageSource::Plugin { name } if name == "jobs") =>
            {
                Some(message.text())
            }
            _ => None,
        }) {
            break notice;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "a completion notice was logged"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    core.shutdown().unwrap();
    assert!(notice.contains("background job"), "{notice}");
    assert!(notice.contains("hello-from-job"), "{notice}");
}

#[tokio::test]
async fn shutdown_kills_a_running_background_job() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path().join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let root = temp.path().join("sessions");
    let (core, _adapter, _id) = open(&workspace, &root, Vec::new());
    let request = sleep_request();
    let job = core.jobs().start(request).unwrap();
    assert_eq!(job.status, JobStatus::Running);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(core.jobs().get(job.id).unwrap().status, JobStatus::Running);
    core.shutdown().unwrap();
    assert_eq!(core.jobs().get(job.id).unwrap().status, JobStatus::Killed);
}

fn sleep_request() -> JobRequest {
    #[cfg(windows)]
    let argv = {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".to_string());
        vec![
            format!("{root}\\System32\\ping.exe"),
            "-n".to_string(),
            "30".to_string(),
            "127.0.0.1".to_string(),
        ]
    };
    #[cfg(not(windows))]
    let argv = vec!["sleep".to_string(), "30".to_string()];
    JobRequest {
        kind: "shell".to_string(),
        label: "sleep".to_string(),
        argv,
        cwd: std::env::current_dir().unwrap(),
        env: Vec::new(),
    }
}
