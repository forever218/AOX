//! Deterministic test doubles and fixtures.
#![forbid(unsafe_code)]

mod rpc_harness;
mod sse_server;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use aox_policy::{Answerer, ApprovalPolicy, ApprovalService};
use aox_types::{ApprovalOutcome, ApprovalRequest};

pub use aox_agent::MemorySession;
pub use aox_llm::{MockAdapter, MockResponse};
pub use rpc_harness::{JsonRpcStdioClient, RpcHarnessError};
pub use sse_server::{RecordedHttpRequest, SseFaultServer, SseFrameSpec, SseScriptedResponse};

#[derive(Clone, Debug)]
pub struct ScriptedAnswerer {
    outcomes: Arc<Mutex<VecDeque<ApprovalOutcome>>>,
}

impl ScriptedAnswerer {
    #[must_use]
    pub fn new(outcomes: impl IntoIterator<Item = ApprovalOutcome>) -> Self {
        Self {
            outcomes: Arc::new(Mutex::new(outcomes.into_iter().collect())),
        }
    }

    #[must_use]
    pub fn service(self) -> ApprovalService {
        let answerer: Arc<dyn Answerer> = Arc::new(self);
        ApprovalService::new(ApprovalPolicy::Ask, Some(answerer))
    }

    #[must_use]
    pub fn remaining(&self) -> usize {
        self.outcomes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }
}

impl Answerer for ScriptedAnswerer {
    fn decide(&self, _request: &ApprovalRequest) -> ApprovalOutcome {
        self.outcomes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pop_front()
            .unwrap_or(ApprovalOutcome::Unavailable)
    }
}

fn project_temp_root() -> std::path::PathBuf {
    if let Some(path) = std::env::var_os("CARGO_TARGET_TMPDIR") {
        return std::path::PathBuf::from(path);
    }
    if let Some(path) = std::env::var_os("CARGO_TARGET_DIR") {
        return std::path::PathBuf::from(path).join("tmp");
    }
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("target")
        .join("tmp")
}

/// Create a temporary directory under the project's `target/tmp` root.
///
/// Never uses the OS temp directory.
pub fn test_tempdir() -> tempfile::TempDir {
    let root = project_temp_root();
    std::fs::create_dir_all(&root).expect("failed to create the project temp root");
    let canonical = root.canonicalize().unwrap_or(root);
    let directory = tempfile::Builder::new()
        .prefix("aox-test-")
        .tempdir_in(&canonical)
        .expect("failed to create a project temp directory");
    let resolved = directory
        .path()
        .canonicalize()
        .expect("failed to resolve the project temp directory");
    assert!(
        resolved.starts_with(&canonical),
        "test temp directory escaped the project temp root: {}",
        resolved.display()
    );
    directory
}

#[cfg(test)]
mod tests {
    #[test]
    fn test_tempdir_stays_under_the_project_temp_root() {
        let directory = super::test_tempdir();
        let path = directory.path().canonicalize().unwrap();
        let root = super::project_temp_root();
        let root = root.canonicalize().unwrap_or(root);
        assert!(path.starts_with(&root));
    }
}
