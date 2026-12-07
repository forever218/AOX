use aox_session::{SessionEvent, SessionEventData, SurfaceRow};
use aox_types::{EventSeq, TokenUsage};

use crate::estimate::{estimate_message, static_tokens};

pub const AUTO_COMPACT_BUFFER_TOKENS: u64 = 13_000;
pub const BLOCKING_BUFFER_TOKENS: u64 = 3_000;
pub const OUTPUT_RESERVE_TOKENS: u64 = 20_000;
/// Below this span size a summary's fixed overhead can dominate; the
/// non-shrinking guard applies only to substantial spans.
pub const MIN_SUMMARY_SHRINK_TOKENS: u64 = 64;
pub const SUMMARY_MAX_OUTPUT_TOKENS: u32 = 20_000;
pub const MAX_CONSECUTIVE_FAILURES: u32 = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompactionPolicy {
    pub enabled: bool,
    pub trigger_tokens: Option<u64>,
    pub retain_percent: u8,
    pub max_summary_tokens: u32,
}

impl Default for CompactionPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            trigger_tokens: None,
            retain_percent: 16,
            max_summary_tokens: SUMMARY_MAX_OUTPUT_TOKENS,
        }
    }
}

impl CompactionPolicy {
    #[must_use]
    pub fn effective_window(&self, context_window: u64, max_output_tokens: u64) -> u64 {
        context_window.saturating_sub(max_output_tokens.min(OUTPUT_RESERVE_TOKENS))
    }

    #[must_use]
    pub fn trigger_tokens(&self, context_window: u64, max_output_tokens: u64) -> u64 {
        self.trigger_tokens.unwrap_or_else(|| {
            let effective = self.effective_window(context_window, max_output_tokens);
            if effective <= AUTO_COMPACT_BUFFER_TOKENS {
                if effective >= 2 {
                    (effective * 80 / 100).max(1)
                } else {
                    0
                }
            } else {
                effective - AUTO_COMPACT_BUFFER_TOKENS
            }
        })
    }

    #[must_use]
    pub fn blocking_tokens(&self, context_window: u64, max_output_tokens: u64) -> u64 {
        let effective = self.effective_window(context_window, max_output_tokens);
        if effective <= AUTO_COMPACT_BUFFER_TOKENS {
            if effective >= 2 {
                (effective * 95 / 100).max(1)
            } else {
                0
            }
        } else {
            effective - BLOCKING_BUFFER_TOKENS
        }
    }

    #[must_use]
    pub fn retain_tokens(&self, context_window: u64, max_output_tokens: u64) -> u64 {
        self.effective_window(context_window, max_output_tokens)
            .saturating_mul(u64::from(self.retain_percent.min(100)))
            / 100
    }

    #[must_use]
    pub fn should_compact(&self, tokens: u64, context_window: u64, max_output_tokens: u64) -> bool {
        self.enabled && tokens >= self.trigger_tokens(context_window, max_output_tokens)
    }

    #[must_use]
    pub fn is_blocking(&self, tokens: u64, context_window: u64, max_output_tokens: u64) -> bool {
        tokens >= self.blocking_tokens(context_window, max_output_tokens)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextEstimate {
    pub tokens: u64,
}

#[must_use]
pub fn context_tokens(
    rows: &[SurfaceRow],
    usage: Option<TokenUsage>,
    anchor: Option<EventSeq>,
    system: Option<&str>,
    tools: &[aox_types::ToolSchema],
) -> ContextEstimate {
    let static_tokens = static_tokens(system, tools);
    let usage = usage.filter(|usage| usage.total_tokens() > 0);
    match (usage, anchor) {
        (Some(usage), Some(anchor)) => ContextEstimate {
            tokens: usage.total_tokens().saturating_add(
                rows.iter()
                    .filter(|row| row.seq > anchor)
                    .map(|row| estimate_message(&row.message))
                    .sum::<u64>(),
            ),
        },
        _ => ContextEstimate {
            tokens: static_tokens.saturating_add(
                rows.iter()
                    .map(|row| estimate_message(&row.message))
                    .sum::<u64>(),
            ),
        },
    }
}

/// Incremental form of [`context_tokens`]. Row token estimates are cached by
/// sequence, so a step only estimates rows appended since the previous call;
/// a replacement (a changed sequence) rebuilds the cache. The anchor lookup is
/// a binary search over the ordered surface rows.
#[derive(Debug, Default)]
pub struct ContextEstimator {
    seqs: Vec<EventSeq>,
    row_tokens: Vec<u64>,
}

impl ContextEstimator {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn estimate(
        &mut self,
        rows: &[SurfaceRow],
        usage: Option<TokenUsage>,
        anchor: Option<EventSeq>,
        system: Option<&str>,
        tools: &[aox_types::ToolSchema],
    ) -> ContextEstimate {
        let prefix_matches = rows.len() >= self.seqs.len()
            && rows
                .iter()
                .zip(&self.seqs)
                .all(|(row, seq)| row.seq == *seq);
        if !prefix_matches {
            self.seqs.clear();
            self.row_tokens.clear();
        }
        for row in &rows[self.seqs.len()..] {
            self.seqs.push(row.seq);
            self.row_tokens.push(estimate_message(&row.message));
        }
        let usage = usage.filter(|usage| usage.total_tokens() > 0);
        match (usage, anchor) {
            (Some(usage), Some(anchor)) => {
                // A surface replacement keeps the original position but gets
                // the replacement event's seq, so rows are not seq-sorted.
                let trailing = rows
                    .iter()
                    .zip(&self.row_tokens)
                    .filter(|(row, _)| row.seq > anchor)
                    .map(|(_, tokens)| *tokens)
                    .sum::<u64>();
                ContextEstimate {
                    tokens: usage.total_tokens().saturating_add(trailing),
                }
            }
            _ => ContextEstimate {
                tokens: static_tokens(system, tools).saturating_add(self.row_tokens.iter().sum()),
            },
        }
    }
}

#[must_use]
pub fn last_usage_anchor(events: &[SessionEvent]) -> Option<(EventSeq, TokenUsage)> {
    let index = events.iter().rposition(|event| {
        matches!(
            &event.data,
            SessionEventData::AssistantMessage { usage: Some(_), .. }
        )
    })?;
    // The usage measured a request before any later replacement; reusing it
    // would count both the original and its replacement.
    if events[index + 1..].iter().any(|event| {
        matches!(
            event.data,
            SessionEventData::ToolResultReplaced { .. }
                | SessionEventData::ToolResultPruned { .. }
                | SessionEventData::CompactionSummary { .. }
        )
    }) {
        return None;
    }
    match &events[index].data {
        SessionEventData::AssistantMessage {
            usage: Some(usage), ..
        } => Some((events[index].seq, *usage)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threshold_arithmetic_matches_the_cc_budget() {
        let policy = CompactionPolicy::default();
        assert_eq!(policy.effective_window(200_000, 1_024), 198_976);
        assert_eq!(policy.trigger_tokens(200_000, 1_024), 185_976);
        assert_eq!(policy.blocking_tokens(200_000, 1_024), 195_976);
        assert_eq!(policy.retain_tokens(200_000, 1_024), 31_836);
    }

    #[test]
    fn incremental_estimator_matches_the_full_estimate() {
        use aox_types::{Message, ToolSchema};

        fn row(seq: u64, text: &str) -> SurfaceRow {
            SurfaceRow {
                seq: EventSeq::new(seq),
                message: Message::user(text),
            }
        }

        let mut rows = vec![row(0, "a"), row(1, "bb")];
        let usage = Some(TokenUsage {
            input_tokens: 100,
            ..TokenUsage::default()
        });
        let mut estimator = ContextEstimator::new();
        let tools: &[ToolSchema] = &[];
        let estimate = estimator.estimate(&rows, usage, Some(EventSeq::new(1)), Some("sys"), tools);
        assert_eq!(
            estimate,
            context_tokens(&rows, usage, Some(EventSeq::new(1)), Some("sys"), tools)
        );

        rows.push(row(2, "cccc"));
        let estimate = estimator.estimate(&rows, usage, Some(EventSeq::new(0)), Some("sys"), tools);
        assert_eq!(
            estimate,
            context_tokens(&rows, usage, Some(EventSeq::new(0)), Some("sys"), tools)
        );

        // A replacement changes the sequence at the splice point, which must
        // invalidate the cached prefix instead of reusing it.
        rows[1] = row(5, "replaced");
        rows.truncate(2);
        let estimate = estimator.estimate(&rows, None, None, Some("sys"), tools);
        assert_eq!(
            estimate,
            context_tokens(&rows, None, None, Some("sys"), tools)
        );
    }

    #[test]
    fn a_replacement_after_the_usage_invalidates_the_anchor() {
        use aox_types::{Message, ToolCallId, ToolResult};

        let usage = TokenUsage {
            input_tokens: 100,
            ..TokenUsage::default()
        };
        let assistant = SessionEvent::materialize_at(
            aox_session::NewSessionEvent::new(SessionEventData::AssistantMessage {
                turn: aox_types::TurnId::new(1),
                step: aox_types::StepId::new(1),
                message: Message::assistant("done", "mock", "mock-1"),
                usage: Some(usage),
                interrupted: false,
            }),
            EventSeq::new(0),
            1,
        );
        let result = ToolResult::text(ToolCallId::new("call-1").unwrap(), "text", false);
        let replacement = SessionEvent::materialize_at(
            aox_session::NewSessionEvent::new(SessionEventData::ToolResultReplaced {
                turn: aox_types::TurnId::new(1),
                step: aox_types::StepId::new(1),
                result,
                reason: None,
            }),
            EventSeq::new(1),
            1,
        );
        assert_eq!(
            last_usage_anchor(std::slice::from_ref(&assistant)),
            Some((EventSeq::new(0), usage))
        );
        assert_eq!(last_usage_anchor(&[assistant, replacement]), None);
    }

    #[test]
    fn the_anchored_estimate_tolerates_non_monotonic_replacement_rows() {
        use aox_types::{Message, ToolSchema};

        fn row(seq: u64, text: &str) -> SurfaceRow {
            SurfaceRow {
                seq: EventSeq::new(seq),
                message: Message::user(text),
            }
        }

        // A surface replacement keeps its old position but carries the new
        // replacement event's seq, so rows are not seq-sorted.
        let rows = vec![row(5, "replacement"), row(1, "old"), row(6, "after")];
        let usage = Some(TokenUsage {
            input_tokens: 100,
            ..TokenUsage::default()
        });
        let tools: &[ToolSchema] = &[];
        let anchor = Some(EventSeq::new(4));
        let mut estimator = ContextEstimator::new();
        let estimate = estimator.estimate(&rows, usage, anchor, Some("sys"), tools);
        assert_eq!(
            estimate,
            context_tokens(&rows, usage, anchor, Some("sys"), tools)
        );
    }

    #[test]
    fn trigger_override_can_lower_the_threshold() {
        let policy = CompactionPolicy {
            trigger_tokens: Some(1_000),
            ..CompactionPolicy::default()
        };
        assert!(policy.should_compact(1_000, 200_000, 1_024));
        assert!(!policy.should_compact(999, 200_000, 1_024));
    }
}
