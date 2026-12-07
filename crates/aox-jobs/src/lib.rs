//! Process-local background jobs: one registry per core, child processes that
//! outlive a turn, a bounded per-job output ring backed by a disk spill, and a
//! single completion notice for settlements the model did not collect.
#![forbid(unsafe_code)]

mod ring;
mod service;

use aox_types::JobView;

pub use service::{
    JobEvent, JobEventKind, JobEventListener, JobExecution, JobNotifier, JobOutcome, JobProducer,
    JobService, JobSink, MAX_SPILL_BYTES,
};

/// The model-visible completion notice. `inline` is a non-consuming snapshot
/// taken at settlement when the whole stream fits the inline budget so
/// `job_output` can still read the full output in the same turn.
#[must_use]
pub fn job_completion_notice(view: &JobView, inline: Option<&str>) -> String {
    let head = format!(
        "background job {} ({}: {}) finished {}.",
        view.id,
        view.kind,
        view.label_line(),
        view.status_line()
    );
    match inline {
        None => format!("{head} Read its output with job_output."),
        Some("") => format!("{head} No new output."),
        Some(output) => {
            let output = output.trim_end_matches('\n');
            format!("{head} Output:\n{output}")
        }
    }
}
