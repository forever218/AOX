//! In-memory counters for diagnostics. They are not durable state; the
//! session log remains the source of truth. Counters are replayed from the
//! recorded log at open, so a resumed session reports session totals.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use aox_session::{PolicyOutcome, RequestHeaderReason, SessionEvent, SessionEventData};
use aox_types::{ErrorCode, ModelPrice, PermissionMode, TokenUsage};
use serde::{Deserialize, Serialize};

const TOKEN_BUCKETS: &[(&str, u64)] = &[
    ("0-1k", 1_000),
    ("1k-8k", 8_000),
    ("8k-32k", 32_000),
    ("32k-128k", 128_000),
    ("128k+", u64::MAX),
];

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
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
    /// Cache creation plus cache read; kept for older exports.
    pub cache_tokens: u64,
    #[serde(default)]
    pub cache_creation_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cost_usd: f64,
    #[serde(default)]
    pub cost_known: bool,
    #[serde(default)]
    pub cache_breaks: u64,
    #[serde(default)]
    pub cache_break_reasons: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_cache_break: Option<String>,
    #[serde(default)]
    pub auto_decisions: u64,
    #[serde(default)]
    pub auto_allowed: u64,
    #[serde(default)]
    pub auto_asked: u64,
    #[serde(default)]
    pub auto_denied: u64,
    /// Assistant-message count per total-token bucket.
    #[serde(default)]
    pub token_histogram: BTreeMap<String, u64>,
    pub compactions: u64,
    pub errors: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error_code: Option<String>,
    /// Observed from model turns, never an active network probe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_reachable: Option<bool>,
}

#[derive(Clone)]
pub(crate) struct Metrics {
    inner: Arc<Mutex<MetricsInner>>,
}

struct MetricsInner {
    view: MetricsView,
    price: Option<ModelPrice>,
}

impl Default for Metrics {
    fn default() -> Self {
        Self {
            inner: Arc::new(Mutex::new(MetricsInner {
                view: MetricsView::default(),
                price: None,
            })),
        }
    }
}

impl Metrics {
    pub(crate) fn view(&self) -> MetricsView {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .view
            .clone()
    }

    /// Rebuilds counters from a recorded log. Request headers set the price
    /// before the assistant messages that consume it.
    pub(crate) fn replay(&self, events: &[SessionEvent]) {
        for event in events {
            self.apply(event);
        }
    }

    pub(crate) fn apply(&self, event: &SessionEvent) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match &event.data {
            SessionEventData::TurnStart { .. } => {
                inner.view.turns_started = inner.view.turns_started.saturating_add(1);
            }
            SessionEventData::TurnEnd { .. } => {
                inner.view.turns_completed = inner.view.turns_completed.saturating_add(1);
            }
            SessionEventData::StepStart { .. } => {
                inner.view.steps = inner.view.steps.saturating_add(1);
            }
            SessionEventData::ToolCall { .. } => {
                inner.view.tool_calls = inner.view.tool_calls.saturating_add(1);
            }
            SessionEventData::ToolResult { result, .. } => {
                if result.is_error {
                    inner.view.tool_failures = inner.view.tool_failures.saturating_add(1);
                }
            }
            SessionEventData::ApprovalAsked { .. } => {
                inner.view.approvals_asked = inner.view.approvals_asked.saturating_add(1);
            }
            SessionEventData::ApprovalDecided { outcome, .. } => {
                if outcome.is_allowed() {
                    inner.view.approvals_allowed = inner.view.approvals_allowed.saturating_add(1);
                } else {
                    inner.view.approvals_denied = inner.view.approvals_denied.saturating_add(1);
                }
            }
            SessionEventData::PolicyDecided { outcome, mode, .. } => {
                if *mode == PermissionMode::Auto {
                    inner.view.auto_decisions = inner.view.auto_decisions.saturating_add(1);
                    match outcome {
                        PolicyOutcome::Allow => {
                            inner.view.auto_allowed = inner.view.auto_allowed.saturating_add(1);
                        }
                        PolicyOutcome::Ask => {
                            inner.view.auto_asked = inner.view.auto_asked.saturating_add(1);
                        }
                        PolicyOutcome::Deny => {
                            inner.view.auto_denied = inner.view.auto_denied.saturating_add(1);
                        }
                    }
                }
            }
            SessionEventData::RequestHeader { header, reason, .. } => {
                inner.price = header
                    .route
                    .as_ref()
                    .and_then(|route| route.price)
                    .or_else(|| aox_types::model_price(&header.model));
                if *reason != RequestHeaderReason::Initial {
                    inner.view.cache_breaks = inner.view.cache_breaks.saturating_add(1);
                    *inner
                        .view
                        .cache_break_reasons
                        .entry(reason.as_str().to_string())
                        .or_default() += 1;
                    inner.view.last_cache_break = Some(reason.as_str().to_string());
                }
            }
            SessionEventData::AssistantMessage { usage, .. } => {
                inner.view.provider_reachable = Some(true);
                if let Some(usage) = usage {
                    let price = inner.price;
                    add_usage(&mut inner.view, price, usage);
                }
            }
            SessionEventData::CompactionEnd { .. } => {
                inner.view.compactions = inner.view.compactions.saturating_add(1);
            }
            _ => {}
        }
    }

    pub(crate) fn record_error(&self, code: ErrorCode) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        inner.view.errors = inner.view.errors.saturating_add(1);
        inner.view.last_error_code = Some(code.as_str().to_string());
        if code == ErrorCode::LlmError {
            inner.view.provider_reachable = Some(false);
        }
    }
}

fn add_usage(view: &mut MetricsView, price: Option<ModelPrice>, usage: &TokenUsage) {
    view.input_tokens = view.input_tokens.saturating_add(usage.input_tokens);
    view.output_tokens = view.output_tokens.saturating_add(usage.output_tokens);
    view.cache_creation_tokens = view
        .cache_creation_tokens
        .saturating_add(usage.cache_creation_input_tokens);
    view.cache_read_tokens = view
        .cache_read_tokens
        .saturating_add(usage.cache_read_input_tokens);
    view.cache_tokens = view
        .cache_tokens
        .saturating_add(usage.cache_creation_input_tokens)
        .saturating_add(usage.cache_read_input_tokens);
    if let Some(price) = price {
        view.cost_usd += price.cost(usage);
        view.cost_known = true;
    }
    let bucket = token_bucket(usage.total_tokens());
    *view.token_histogram.entry(bucket.to_string()).or_default() += 1;
}

fn token_bucket(tokens: u64) -> &'static str {
    for (label, upper) in TOKEN_BUCKETS {
        if tokens < *upper || *upper == u64::MAX {
            return label;
        }
    }
    "128k+"
}

#[cfg(test)]
mod tests {
    use super::*;
    use aox_session::{RequestHeader, SessionEvent};
    use aox_types::{EventSeq, Message, TokenUsage};

    fn event(seq: u64, data: SessionEventData) -> SessionEvent {
        SessionEvent {
            seq: EventSeq::new(seq),
            time: 0,
            data,
            surface: None,
            ignorable: false,
        }
    }

    fn header(model: &str) -> RequestHeader {
        RequestHeader {
            provider: "openai".to_string(),
            model: model.to_string(),
            tools: Vec::new(),
            params: serde_json::Value::Null,
            context_window: None,
            system_digest: None,
            tools_digest: String::new(),
            tool_schemas: Vec::new(),
            route: None,
        }
    }

    #[test]
    fn usage_cost_cache_breaks_and_histogram_are_aggregated() {
        let metrics = Metrics::default();
        let usage = TokenUsage {
            input_tokens: 1_000_000,
            output_tokens: 1_000_000,
            cache_creation_input_tokens: 1_000_000,
            cache_read_input_tokens: 1_000_000,
            reasoning_tokens: 0,
        };
        metrics.apply(&event(
            1,
            SessionEventData::RequestHeader {
                header: header("claude-sonnet-5-5"),
                reason: RequestHeaderReason::Initial,
            },
        ));
        metrics.apply(&event(
            2,
            SessionEventData::AssistantMessage {
                turn: aox_types::TurnId::new(1),
                step: aox_types::StepId::new(1),
                message: Message::assistant("ok", "mock", "mock-1"),
                usage: Some(usage),
                interrupted: false,
            },
        ));
        metrics.apply(&event(
            3,
            SessionEventData::RequestHeader {
                header: header("claude-sonnet-5-5"),
                reason: RequestHeaderReason::ToolsChanged,
            },
        ));
        metrics.apply(&event(
            4,
            SessionEventData::PolicyDecided {
                tool: "shell".to_string(),
                outcome: PolicyOutcome::Deny,
                mode: PermissionMode::Auto,
                rule: None,
                signals: Vec::new(),
            },
        ));
        let view = metrics.view();
        assert!((view.cost_usd - 22.05).abs() < 1e-9);
        assert!(view.cost_known);
        assert_eq!(view.cache_creation_tokens, 1_000_000);
        assert_eq!(view.cache_read_tokens, 1_000_000);
        assert_eq!(view.cache_breaks, 1);
        assert_eq!(view.cache_break_reasons.get("tools_changed"), Some(&1));
        assert_eq!(view.last_cache_break.as_deref(), Some("tools_changed"));
        assert_eq!(view.auto_decisions, 1);
        assert_eq!(view.auto_denied, 1);
        let total = view.token_histogram.values().sum::<u64>();
        assert_eq!(total, 1);
    }

    #[test]
    fn replay_reconstructs_a_resumed_session() {
        let events = vec![
            event(
                1,
                SessionEventData::RequestHeader {
                    header: header("claude-haiku-5-5"),
                    reason: RequestHeaderReason::Initial,
                },
            ),
            event(
                2,
                SessionEventData::AssistantMessage {
                    turn: aox_types::TurnId::new(1),
                    step: aox_types::StepId::new(1),
                    message: Message::assistant("ok", "mock", "mock-1"),
                    usage: Some(TokenUsage {
                        input_tokens: 1_000_000,
                        output_tokens: 0,
                        cache_creation_input_tokens: 0,
                        cache_read_input_tokens: 0,
                        reasoning_tokens: 0,
                    }),
                    interrupted: false,
                },
            ),
        ];
        let metrics = Metrics::default();
        metrics.replay(&events);
        assert!((metrics.view().cost_usd - 1.0).abs() < 1e-9);
    }

    #[test]
    fn unknown_models_keep_cost_unknown() {
        let metrics = Metrics::default();
        metrics.apply(&event(
            1,
            SessionEventData::RequestHeader {
                header: header("mock-1"),
                reason: RequestHeaderReason::Initial,
            },
        ));
        metrics.apply(&event(
            2,
            SessionEventData::AssistantMessage {
                turn: aox_types::TurnId::new(1),
                step: aox_types::StepId::new(1),
                message: Message::assistant("ok", "mock", "mock-1"),
                usage: Some(TokenUsage::default()),
                interrupted: false,
            },
        ));
        assert!(!metrics.view().cost_known);
        assert_eq!(metrics.view().cost_usd, 0.0);
    }
}
