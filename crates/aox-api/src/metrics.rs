//! In-memory counters for diagnostics. They are not durable state; the
//! session log remains the source of truth.

use std::sync::{Arc, Mutex};

use aox_session::{SessionEvent, SessionEventData};
use aox_types::{ErrorCode, TokenUsage};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct MetricsView {
    pub turns_started: u64,
    pub turns_completed: u64,
    pub steps: u64,
    pub tool_calls: u64,
    pub tool_failures: u64,
    pub approvals_asked: u64,
    pub approvals_allowed: u64,
    pub approvals_denied: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_tokens: u64,
    pub compactions: u64,
    pub errors: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error_code: Option<String>,
    /// Observed from model turns, never an active network probe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_reachable: Option<bool>,
}

#[derive(Clone, Default)]
pub(crate) struct Metrics {
    inner: Arc<Mutex<MetricsView>>,
}

impl Metrics {
    pub(crate) fn view(&self) -> MetricsView {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub(crate) fn apply(&self, event: &SessionEvent) {
        let mut metrics = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match &event.data {
            SessionEventData::TurnStart { .. } => {
                metrics.turns_started = metrics.turns_started.saturating_add(1);
            }
            SessionEventData::TurnEnd { .. } => {
                metrics.turns_completed = metrics.turns_completed.saturating_add(1);
            }
            SessionEventData::StepStart { .. } => {
                metrics.steps = metrics.steps.saturating_add(1);
            }
            SessionEventData::ToolCall { .. } => {
                metrics.tool_calls = metrics.tool_calls.saturating_add(1);
            }
            SessionEventData::ToolResult { result, .. } => {
                if result.is_error {
                    metrics.tool_failures = metrics.tool_failures.saturating_add(1);
                }
            }
            SessionEventData::ApprovalAsked { .. } => {
                metrics.approvals_asked = metrics.approvals_asked.saturating_add(1);
            }
            SessionEventData::ApprovalDecided { outcome, .. } => {
                if outcome.is_allowed() {
                    metrics.approvals_allowed = metrics.approvals_allowed.saturating_add(1);
                } else {
                    metrics.approvals_denied = metrics.approvals_denied.saturating_add(1);
                }
            }
            SessionEventData::AssistantMessage { usage, .. } => {
                metrics.provider_reachable = Some(true);
                if let Some(usage) = usage {
                    add_usage(&mut metrics, usage);
                }
            }
            SessionEventData::CompactionEnd { .. } => {
                metrics.compactions = metrics.compactions.saturating_add(1);
            }
            _ => {}
        }
    }

    pub(crate) fn record_error(&self, code: ErrorCode) {
        let mut metrics = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        metrics.errors = metrics.errors.saturating_add(1);
        metrics.last_error_code = Some(code.as_str().to_string());
        if code == ErrorCode::LlmError {
            metrics.provider_reachable = Some(false);
        }
    }
}

fn add_usage(metrics: &mut MetricsView, usage: &TokenUsage) {
    metrics.input_tokens = metrics.input_tokens.saturating_add(usage.input_tokens);
    metrics.output_tokens = metrics.output_tokens.saturating_add(usage.output_tokens);
    metrics.cache_tokens = metrics
        .cache_tokens
        .saturating_add(usage.cache_creation_input_tokens)
        .saturating_add(usage.cache_read_input_tokens);
}
