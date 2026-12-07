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

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolMetric {
    #[serde(default)]
    pub calls: u64,
    #[serde(default)]
    pub failures: u64,
    #[serde(default)]
    pub total_ms: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MetricsView {
    pub turns_started: u64,
    pub turns_completed: u64,
    #[serde(default)]
    pub turns_failed: u64,
    #[serde(default)]
    pub turns_aborted: u64,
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
    /// Wall time spent waiting for assistant responses.
    #[serde(default)]
    pub llm_ms: u64,
    /// Wall time spent in tools.
    #[serde(default)]
    pub tool_ms: u64,
    /// Wall time across completed turns.
    #[serde(default)]
    pub turn_ms: u64,
    /// Turns that contributed a turn duration.
    #[serde(default)]
    pub turns_timed: u64,
    /// Total tokens of the latest assistant response.
    #[serde(default)]
    pub context_tokens: u64,
    /// Context window of the latest request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// Latest context occupancy as a percentage of the window.
    #[serde(default)]
    pub context_percent: f64,
    /// Latest usage split into input/output/cache buckets.
    #[serde(default)]
    pub context_breakdown: BTreeMap<String, u64>,
    /// Cumulative time-to-first-token across timed LLM steps.
    #[serde(default)]
    pub ttft_ms: u64,
    /// Number of LLM steps that recorded TTFT/decode timing.
    #[serde(default)]
    pub ttft_samples: u64,
    /// Time-to-first-token of the most recent timed LLM step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_ttft_ms: Option<u64>,
    /// Cumulative stream decode duration (`total_ms - ttft_ms`).
    #[serde(default)]
    pub decode_ms: u64,
    /// Stream decode duration of the most recent timed LLM step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_decode_ms: Option<u64>,
    /// Per-tool call, failure, and duration counters.
    #[serde(default)]
    pub tool_metrics: BTreeMap<String, ToolMetric>,
}

#[derive(Clone)]
pub(crate) struct Metrics {
    inner: Arc<Mutex<MetricsInner>>,
}

struct MetricsInner {
    view: MetricsView,
    price: Option<ModelPrice>,
    turn_started_at: Option<i64>,
    step_started_at: Option<i64>,
    tool_started_at: BTreeMap<aox_types::ToolCallId, i64>,
    tool_names: BTreeMap<aox_types::ToolCallId, String>,
    /// Provider-reported prompt pressure at the latest usage sample.
    pressure_tokens: u64,
    /// Estimated tokens added to the model-visible surface so far.
    surface_tokens: u64,
    /// `surface_tokens` when the latest usage sample was taken.
    sampled_surface_tokens: u64,
    pending_usage: BTreeMap<(aox_types::TurnId, aox_types::StepId), TokenUsage>,
}

impl Default for Metrics {
    fn default() -> Self {
        Self {
            inner: Arc::new(Mutex::new(MetricsInner {
                view: MetricsView::default(),
                price: None,
                turn_started_at: None,
                step_started_at: None,
                tool_started_at: BTreeMap::new(),
                tool_names: BTreeMap::new(),
                pressure_tokens: 0,
                surface_tokens: 0,
                sampled_surface_tokens: 0,
                pending_usage: BTreeMap::new(),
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
                inner.turn_started_at = Some(event.time);
            }
            SessionEventData::TurnEnd { reason, .. } => {
                let pending = std::mem::take(&mut inner.pending_usage);
                for (_, usage) in pending {
                    let price = inner.price;
                    add_usage(&mut inner.view, price, &usage);
                }
                inner.view.turns_completed = inner.view.turns_completed.saturating_add(1);
                match reason {
                    aox_session::TurnEndReason::Error { .. }
                    | aox_session::TurnEndReason::Blocked { .. }
                    | aox_session::TurnEndReason::MaxSteps => {
                        inner.view.turns_failed = inner.view.turns_failed.saturating_add(1);
                    }
                    aox_session::TurnEndReason::Aborted { .. }
                    | aox_session::TurnEndReason::Interrupted => {
                        inner.view.turns_aborted = inner.view.turns_aborted.saturating_add(1);
                    }
                    _ => {}
                }
                if let Some(start) = inner.turn_started_at.take() {
                    inner.view.turn_ms = inner
                        .view
                        .turn_ms
                        .saturating_add(elapsed_ms(start, event.time));
                    inner.view.turns_timed = inner.view.turns_timed.saturating_add(1);
                }
            }
            SessionEventData::StepStart { .. } => {
                inner.view.steps = inner.view.steps.saturating_add(1);
                inner.step_started_at = Some(event.time);
            }
            SessionEventData::ToolCall { call_id, name, .. } => {
                inner.view.tool_calls = inner.view.tool_calls.saturating_add(1);
                inner.tool_names.insert(call_id.clone(), name.clone());
                let entry = inner.view.tool_metrics.entry(name.clone()).or_default();
                entry.calls = entry.calls.saturating_add(1);
            }
            SessionEventData::ToolStarted { call_id, .. } => {
                inner.tool_started_at.insert(call_id.clone(), event.time);
            }
            SessionEventData::ToolResult { result, .. } => {
                let tool_name = inner.tool_names.remove(&result.call_id);
                if result.is_error {
                    inner.view.tool_failures = inner.view.tool_failures.saturating_add(1);
                }
                let elapsed = inner
                    .tool_started_at
                    .remove(&result.call_id)
                    .map(|start| elapsed_ms(start, event.time));
                if let Some(duration) = elapsed {
                    inner.view.tool_ms = inner.view.tool_ms.saturating_add(duration);
                }
                if let Some(name) = tool_name {
                    let entry = inner.view.tool_metrics.entry(name).or_default();
                    if result.is_error {
                        entry.failures = entry.failures.saturating_add(1);
                    }
                    if let Some(duration) = elapsed {
                        entry.total_ms = entry.total_ms.saturating_add(duration);
                    }
                }
                let tokens = result
                    .content
                    .iter()
                    .map(aox_compact::estimate_block)
                    .fold(4, u64::saturating_add);
                inner.surface_tokens = inner.surface_tokens.saturating_add(tokens);
                refresh_context(&mut inner);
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
                if let Some(window) = header.context_window {
                    inner.view.context_window = Some(window);
                    inner.view.context_percent =
                        context_percent(inner.view.context_tokens, inner.view.context_window);
                }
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
            SessionEventData::UserMessage { message } => {
                inner.surface_tokens = inner
                    .surface_tokens
                    .saturating_add(aox_compact::estimate_message(message));
                refresh_context(&mut inner);
            }
            SessionEventData::DeveloperMessage { message, .. } => {
                inner.surface_tokens = inner
                    .surface_tokens
                    .saturating_add(aox_compact::estimate_message(message));
                refresh_context(&mut inner);
            }
            SessionEventData::AssistantAttempt { turn, step, stream } => {
                if let Some(previous) = inner.pending_usage.remove(&(*turn, *step)) {
                    let price = inner.price;
                    add_usage(&mut inner.view, price, &previous);
                }
                if let Some(usage) = stream.iter().rev().find_map(|record| {
                    (record.kind == aox_session::StreamRecordKind::Usage)
                        .then(|| serde_json::from_value::<TokenUsage>(record.data.clone()).ok())
                        .flatten()
                }) {
                    inner.pending_usage.insert((*turn, *step), usage);
                }
            }
            SessionEventData::AssistantMessage {
                turn,
                step,
                message,
                usage,
                ..
            } => {
                inner.view.provider_reachable = Some(true);
                if let Some(start) = inner.step_started_at.take() {
                    inner.view.llm_ms = inner
                        .view
                        .llm_ms
                        .saturating_add(elapsed_ms(start, event.time));
                }
                if let Some(usage) = usage {
                    inner.pending_usage.remove(&(*turn, *step));
                    let price = inner.price;
                    add_usage(&mut inner.view, price, usage);
                    // The prompt pressure excludes this response; sample the
                    // surface before adding the assistant message so its own
                    // growth is part of the next projection.
                    inner.pressure_tokens = usage.context_tokens();
                    inner.sampled_surface_tokens = inner.surface_tokens;
                    inner.view.context_breakdown.clear();
                    inner
                        .view
                        .context_breakdown
                        .insert("input".to_string(), usage.input_tokens);
                    inner
                        .view
                        .context_breakdown
                        .insert("output".to_string(), usage.output_tokens);
                    inner
                        .view
                        .context_breakdown
                        .insert("cache_read".to_string(), usage.cache_read_input_tokens);
                    inner.view.context_breakdown.insert(
                        "cache_creation".to_string(),
                        usage.cache_creation_input_tokens,
                    );
                }
                let output = usage.map_or_else(
                    || aox_compact::estimate_message(message),
                    |usage| usage.output_tokens,
                );
                inner.surface_tokens = inner.surface_tokens.saturating_add(output);
                refresh_context(&mut inner);
            }
            SessionEventData::CompactionSummary { summary, .. } => {
                // The summarized span is not the new context: it is replaced
                // by the summary plus the retained tail and static prompt.
                // Estimate the summary now; the next usage sample corrects it.
                let summary_tokens = summary
                    .iter()
                    .filter_map(aox_types::ContentBlock::as_text)
                    .map(|text| (text.chars().count() as u64).saturating_add(3) / 4)
                    .sum::<u64>();
                inner.pressure_tokens = summary_tokens.max(1);
                inner.surface_tokens = 0;
                inner.sampled_surface_tokens = 0;
                inner.view.context_breakdown.clear();
                refresh_context(&mut inner);
            }
            SessionEventData::CompactionEnd { usage, .. } => {
                inner.view.compactions = inner.view.compactions.saturating_add(1);
                if let Some(usage) = usage {
                    let price = inner.price;
                    add_usage(&mut inner.view, price, usage);
                }
            }
            SessionEventData::Custom { type_name, payload } if type_name == "cache_break" => {
                if let Some(reason) = payload.get("reason").and_then(serde_json::Value::as_str) {
                    // The request header and the response can report the same
                    // break. Count it once, but keep response-only breaks.
                    if inner.view.last_cache_break.as_deref() != Some(reason) {
                        inner.view.cache_breaks = inner.view.cache_breaks.saturating_add(1);
                        *inner
                            .view
                            .cache_break_reasons
                            .entry(reason.to_string())
                            .or_default() += 1;
                        inner.view.last_cache_break = Some(reason.to_string());
                    }
                }
            }
            SessionEventData::Custom { type_name, payload }
                if type_name == "aox.mcp.sampling"
                    && payload.get("status").and_then(serde_json::Value::as_str)
                        == Some("completed") =>
            {
                if let Some(usage) = payload
                    .get("usage")
                    .and_then(|value| serde_json::from_value::<TokenUsage>(value.clone()).ok())
                {
                    let price = inner.price;
                    add_usage(&mut inner.view, price, &usage);
                }
            }
            SessionEventData::Custom { type_name, payload } if type_name == "llm_timing" => {
                let ttft = payload.get("ttft_ms").and_then(serde_json::Value::as_u64);
                let decode = payload.get("decode_ms").and_then(serde_json::Value::as_u64);
                if let Some(ttft) = ttft {
                    inner.view.ttft_ms = inner.view.ttft_ms.saturating_add(ttft);
                    inner.view.ttft_samples = inner.view.ttft_samples.saturating_add(1);
                    inner.view.last_ttft_ms = Some(ttft);
                }
                if let Some(decode) = decode {
                    inner.view.decode_ms = inner.view.decode_ms.saturating_add(decode);
                    inner.view.last_decode_ms = Some(decode);
                }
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

    pub(crate) fn set_provider_reachable(&self, reachable: bool) {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .view
            .provider_reachable = Some(reachable);
    }
}

fn elapsed_ms(start: i64, end: i64) -> u64 {
    u64::try_from(end.saturating_sub(start)).unwrap_or(0)
}

fn context_percent(tokens: u64, window: Option<u64>) -> f64 {
    window.filter(|window| *window > 0).map_or(0.0, |window| {
        (tokens as f64 / window as f64 * 100.0).clamp(0.0, 100.0)
    })
}

fn refresh_context(inner: &mut MetricsInner) {
    inner.view.context_tokens = inner.pressure_tokens.saturating_add(
        inner
            .surface_tokens
            .saturating_sub(inner.sampled_surface_tokens),
    );
    inner.view.context_percent =
        context_percent(inner.view.context_tokens, inner.view.context_window);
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
    } else {
        // A usage sample without a price makes the session total incomplete.
        view.cost_known = false;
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
                call_id: None,
                turn: None,
                step: None,
                source: None,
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

    fn event_at(seq: u64, time: i64, data: SessionEventData) -> SessionEvent {
        SessionEvent {
            seq: EventSeq::new(seq),
            time,
            data,
            surface: None,
            ignorable: false,
        }
    }

    #[test]
    fn timing_and_context_pressure_follow_the_log() {
        let metrics = Metrics::default();
        let turn = aox_types::TurnId::new(1);
        let step = aox_types::StepId::new(1);
        let call = aox_types::ToolCallId::new("call-1").unwrap();
        let mut request = header("claude-sonnet-5-5");
        request.context_window = Some(1_000);
        metrics.apply(&event_at(1, 100, SessionEventData::TurnStart { turn }));
        metrics.apply(&event_at(
            2,
            105,
            SessionEventData::RequestHeader {
                header: request,
                reason: RequestHeaderReason::Initial,
            },
        ));
        metrics.apply(&event_at(
            3,
            110,
            SessionEventData::StepStart { turn, step },
        ));
        metrics.apply(&event_at(
            4,
            120,
            SessionEventData::ToolStarted {
                turn,
                step,
                call_id: call.clone(),
            },
        ));
        metrics.apply(&event_at(
            5,
            145,
            SessionEventData::ToolResult {
                turn,
                step,
                result: aox_types::ToolResult::text(call, "ok", false),
            },
        ));
        metrics.apply(&event_at(
            6,
            200,
            SessionEventData::AssistantMessage {
                turn,
                step,
                message: Message::assistant("ok", "mock", "mock-1"),
                usage: Some(TokenUsage {
                    input_tokens: 100,
                    output_tokens: 50,
                    cache_creation_input_tokens: 10,
                    cache_read_input_tokens: 20,
                    reasoning_tokens: 0,
                }),
                interrupted: false,
            },
        ));
        metrics.apply(&event_at(
            7,
            250,
            SessionEventData::TurnEnd {
                turn,
                reason: aox_session::TurnEndReason::Completed,
            },
        ));
        let view = metrics.view();
        assert_eq!(view.tool_ms, 25);
        assert_eq!(view.llm_ms, 90);
        assert_eq!(view.turn_ms, 150);
        assert_eq!(view.turns_timed, 1);
        assert_eq!(view.context_tokens, 180);
        assert_eq!(view.context_window, Some(1_000));
        assert!((view.context_percent - 18.0).abs() < 1e-9);
        assert_eq!(view.context_breakdown.get("input"), Some(&100));
        assert_eq!(view.context_breakdown.get("cache_read"), Some(&20));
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

    #[test]
    fn d1_metrics_fold_ttft_decode_turn_outcomes_and_per_tool_stats() {
        use aox_types::{StepId, ToolCallId, ToolResult, TurnId};
        let metrics = Metrics::default();
        let events = vec![
            SessionEvent {
                seq: EventSeq::new(1),
                time: 100,
                data: SessionEventData::TurnStart {
                    turn: TurnId::new(1),
                },
                surface: None,
                ignorable: false,
            },
            SessionEvent {
                seq: EventSeq::new(2),
                time: 145,
                data: SessionEventData::Custom {
                    type_name: "llm_timing".to_string(),
                    payload: serde_json::json!({
                        "turn": 1,
                        "step": 1,
                        "ttft_ms": 18,
                        "decode_ms": 27,
                        "total_ms": 45,
                    }),
                },
                surface: None,
                ignorable: true,
            },
            SessionEvent {
                seq: EventSeq::new(3),
                time: 150,
                data: SessionEventData::ToolCall {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    call_id: ToolCallId::new("c1").unwrap(),
                    name: "read_file".to_string(),
                    arguments: "{}".to_string(),
                },
                surface: None,
                ignorable: false,
            },
            SessionEvent {
                seq: EventSeq::new(4),
                time: 155,
                data: SessionEventData::ToolStarted {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    call_id: ToolCallId::new("c1").unwrap(),
                },
                surface: None,
                ignorable: false,
            },
            SessionEvent {
                seq: EventSeq::new(5),
                time: 175,
                data: SessionEventData::ToolResult {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    result: ToolResult::error(
                        ToolCallId::new("c1").unwrap(),
                        ErrorCode::ToolError,
                        "failed",
                    ),
                },
                surface: None,
                ignorable: false,
            },
            SessionEvent {
                seq: EventSeq::new(6),
                time: 180,
                data: SessionEventData::TurnEnd {
                    turn: TurnId::new(1),
                    reason: aox_session::TurnEndReason::Error {
                        code: "io_error".to_string(),
                        message: "failed".to_string(),
                    },
                },
                surface: None,
                ignorable: false,
            },
            SessionEvent {
                seq: EventSeq::new(7),
                time: 200,
                data: SessionEventData::TurnEnd {
                    turn: TurnId::new(2),
                    reason: aox_session::TurnEndReason::Interrupted,
                },
                surface: None,
                ignorable: false,
            },
        ];
        metrics.replay(&events);
        let view = metrics.view();
        assert_eq!(view.ttft_ms, 18);
        assert_eq!(view.ttft_samples, 1);
        assert_eq!(view.last_ttft_ms, Some(18));
        assert_eq!(view.decode_ms, 27);
        assert_eq!(view.last_decode_ms, Some(27));
        assert_eq!(view.turns_failed, 1);
        assert_eq!(view.turns_aborted, 1);
        let read_stats = view.tool_metrics.get("read_file").expect("tool metric");
        assert_eq!(read_stats.calls, 1);
        assert_eq!(read_stats.failures, 1);
        assert_eq!(read_stats.total_ms, 20);
    }

    #[test]
    fn max_steps_turn_end_counts_as_turns_failed() {
        use aox_types::TurnId;
        let metrics = Metrics::default();
        metrics.apply(&event_at(
            1,
            100,
            SessionEventData::TurnStart {
                turn: TurnId::new(1),
            },
        ));
        metrics.apply(&event_at(
            2,
            200,
            SessionEventData::TurnEnd {
                turn: TurnId::new(1),
                reason: aox_session::TurnEndReason::MaxSteps,
            },
        ));
        let view = metrics.view();
        assert_eq!(view.turns_completed, 1);
        assert_eq!(view.turns_failed, 1);
        assert_eq!(view.turns_aborted, 0);
    }
}
