use aox_session::{SessionEvent, SessionEventData, SurfaceRow};
use aox_types::{
    ContentBlock, EventSeq, Message, MessageRole, MessageSource, StepId, ToolResult, TurnId,
};
use serde_json::{json, Value};

use crate::estimate::estimate_message;

#[derive(Clone, Debug, PartialEq)]
pub struct CompactionPlan {
    pub start: EventSeq,
    pub end: EventSeq,
    pub shadowed: Vec<EventSeq>,
    pub prefix: Vec<Message>,
    pub tokens: u64,
    /// `[first_kept, last_kept]` of the retained tail, when one exists.
    pub preserved_range: Vec<EventSeq>,
    /// Tool names used inside the summarized span, in first-use order.
    pub discovered_tools: Vec<String>,
}

#[must_use]
pub fn plan_compaction(rows: &[SurfaceRow], retain_tokens: u64) -> Option<CompactionPlan> {
    let first = rows.iter().position(|row| {
        !matches!(
            row.message.role,
            MessageRole::System | MessageRole::Developer
        )
    })?;
    let mut cut = retained_cut(rows, first, retain_tokens);
    while cut > first && (!balanced(&rows[..cut]) || splits_api_round(rows, cut)) {
        cut -= 1;
    }
    if cut <= first {
        // If one API round spans the entire tail after `first`, summarize all
        // of `rows[first..]` with no retained tail rather than failing forever.
        if rows.len() > first && balanced(&rows[..rows.len()]) {
            cut = rows.len();
        } else {
            return None;
        }
    }
    let selected = &rows[first..cut];
    let prefix = rows[..cut]
        .iter()
        .map(|row| row.message.clone())
        .collect::<Vec<_>>();
    let tokens = selected
        .iter()
        .map(|row| estimate_message(&row.message))
        .fold(0, u64::saturating_add);
    let tail = &rows[cut..];
    let preserved_range = match (tail.first(), tail.last()) {
        (Some(first), Some(last)) => vec![first.seq, last.seq],
        _ => Vec::new(),
    };
    let mut discovered_tools = Vec::new();
    for row in selected {
        for block in &row.message.content {
            if let ContentBlock::ToolCall { name, .. } = block {
                if !discovered_tools.contains(name) {
                    discovered_tools.push(name.clone());
                }
            }
        }
    }
    Some(CompactionPlan {
        start: selected.first()?.seq,
        end: selected.last()?.seq,
        shadowed: selected.iter().map(|row| row.seq).collect(),
        prefix,
        tokens,
        preserved_range,
        discovered_tools,
    })
}

/// Groups surface rows at API-round boundaries: a new round starts when an
/// assistant message carries a new `MessageId`. Prevents splitting streamed
/// multi-block assistant responses or tool-call/result rounds.
#[must_use]
pub fn group_by_api_round(rows: &[SurfaceRow]) -> Vec<&[SurfaceRow]> {
    let mut groups = Vec::new();
    let mut start = 0usize;
    let mut last_assistant_id = None;
    for (idx, row) in rows.iter().enumerate() {
        if row.message.role == MessageRole::Assistant {
            if Some(row.message.id) != last_assistant_id && idx > start {
                groups.push(&rows[start..idx]);
                start = idx;
            }
            last_assistant_id = Some(row.message.id);
        }
    }
    if start < rows.len() {
        groups.push(&rows[start..]);
    }
    groups
}

fn splits_api_round(rows: &[SurfaceRow], cut: usize) -> bool {
    let (Some(left), Some(right)) = (rows.get(cut.saturating_sub(1)), rows.get(cut)) else {
        return false;
    };
    if matches!(
        left.message.role,
        MessageRole::Assistant | MessageRole::Tool
    ) && right.message.role == MessageRole::Assistant
    {
        // Do not split two assistant blocks belonging to the same API message id
        // (even if tool results appeared between streamed assistant chunks).
        let left_assistant = rows[..cut]
            .iter()
            .rev()
            .find_map(|row| (row.message.role == MessageRole::Assistant).then_some(row.message.id));
        if left_assistant == Some(right.message.id) {
            return true;
        }
    }
    false
}

fn retained_cut(rows: &[SurfaceRow], first: usize, retain_tokens: u64) -> usize {
    if rows.len() <= first + 1 {
        return rows.len();
    }
    let mut cut = rows.len();
    let mut retained = 0u64;
    while cut > first + 1 {
        retained = retained.saturating_add(estimate_message(&rows[cut - 1].message));
        cut -= 1;
        if retained >= retain_tokens {
            break;
        }
    }
    if cut >= rows.len() {
        cut = rows.len() - 1;
    }
    cut
}

/// Tool results beyond the most recent `keep` are replaced with a small,
/// deterministic excerpt before the summary request. History is not modified.
pub const KEEP_RECENT_TOOL_RESULTS: usize = 8;
const PRUNED_EXCERPT_CHARS: usize = 160;

/// Model-free microcompaction budgets, in Unicode code points. A result over
/// `PRUNE_THRESHOLD_CHARS` keeps its first `PRUNE_HEAD_CHARS` and last
/// `PRUNE_TAIL_CHARS`, joined by `PRUNE_MARKER`.
pub const PRUNE_THRESHOLD_CHARS: usize = 8_192;
pub const PRUNE_HEAD_CHARS: usize = 4_096;
pub const PRUNE_TAIL_CHARS: usize = 1_024;
pub const PRUNE_MARKER: &str = "\n\n[... tool result middle pruned ...]\n\n";

#[derive(Clone, Debug, PartialEq)]
pub struct PrunedToolResult {
    pub seq: EventSeq,
    pub turn: TurnId,
    pub step: StepId,
    pub result: ToolResult,
}

/// Deterministic pruning of over-budget tool results on the current surface.
/// Only original `ToolResult` rows are candidates; a replacement is emitted as
/// `ToolResultPruned`, so the recorded history keeps the full output.
#[must_use]
pub fn prune_candidates(events: &[SessionEvent], rows: &[SurfaceRow]) -> Vec<PrunedToolResult> {
    let mut candidates = Vec::new();
    for row in rows {
        if row.message.role != MessageRole::Tool {
            continue;
        }
        let Ok(index) = events.binary_search_by(|event| event.seq.cmp(&row.seq)) else {
            continue;
        };
        let SessionEventData::ToolResult { turn, step, result } = &events[index].data else {
            continue;
        };
        let Some(content) = prune_content(&result.content) else {
            continue;
        };
        let mut result = result.clone();
        result.content = content;
        let mut meta = result.meta.take().unwrap_or_else(|| json!({}));
        if let Some(object) = meta.as_object_mut() {
            object.insert("pruned".to_string(), Value::Bool(true));
        } else {
            meta = json!({"pruned": true});
        }
        result.meta = Some(meta);
        candidates.push(PrunedToolResult {
            seq: row.seq,
            turn: *turn,
            step: *step,
            result,
        });
    }
    candidates
}

/// Replaces the text middle of an over-budget tool result while preserving the
/// order of non-text blocks. Returns `None` when the result is within budget.
#[must_use]
pub fn prune_content(blocks: &[ContentBlock]) -> Option<Vec<ContentBlock>> {
    let total = text_chars(blocks);
    if total <= PRUNE_THRESHOLD_CHARS {
        return None;
    }
    let removed_start = PRUNE_HEAD_CHARS;
    let removed_end = total.saturating_sub(PRUNE_TAIL_CHARS);
    let mut pruned = Vec::with_capacity(blocks.len());
    let mut consumed = 0usize;
    let mut marker_inserted = false;
    for block in blocks {
        let ContentBlock::Text { text } = block else {
            pruned.push(block.clone());
            continue;
        };
        let points = text.chars().collect::<Vec<_>>();
        let block_start = consumed;
        let block_end = block_start.saturating_add(points.len());
        let head_end = points.len().min(removed_start.saturating_sub(block_start));
        let tail_start = points.len().min(removed_end.saturating_sub(block_start));
        let intersects = block_start < removed_end && block_end > removed_start;
        let marker = if intersects && !marker_inserted {
            marker_inserted = true;
            PRUNE_MARKER
        } else {
            ""
        };
        let mut text = points[..head_end].iter().collect::<String>();
        text.push_str(marker);
        text.extend(&points[tail_start..]);
        if !text.is_empty() {
            pruned.push(ContentBlock::text(text));
        }
        consumed = block_end;
    }
    if !marker_inserted {
        return None;
    }
    let after = text_chars(&pruned);
    (after <= PRUNE_THRESHOLD_CHARS && after < total).then_some(pruned)
}

fn text_chars(blocks: &[ContentBlock]) -> usize {
    blocks
        .iter()
        .filter_map(ContentBlock::as_text)
        .map(|text| text.chars().count())
        .sum()
}

pub fn prune_tool_results(messages: &mut [Message], keep: usize) {
    let mut seen = 0usize;
    for message in messages.iter_mut().rev() {
        if message.role != MessageRole::Tool {
            continue;
        }
        seen += 1;
        if seen <= keep {
            continue;
        }
        let original = message
            .content
            .iter()
            .filter_map(ContentBlock::as_text)
            .collect::<String>();
        let size = original.len();
        let excerpt = original
            .chars()
            .take(PRUNED_EXCERPT_CHARS)
            .collect::<String>();
        let call = match &message.source {
            MessageSource::Tool { call_id } => call_id.to_string(),
            _ => "unknown".to_string(),
        };
        message.content = vec![ContentBlock::text(format!(
            "[tool result pruned before compaction: call {call}, {size} bytes; excerpt: {excerpt}]"
        ))];
    }
}

fn balanced(rows: &[SurfaceRow]) -> bool {
    let mut pending = 0i64;
    for row in rows {
        match row.message.role {
            MessageRole::Assistant => {
                let calls = row
                    .message
                    .content
                    .iter()
                    .filter(|block| matches!(block, ContentBlock::ToolCall { .. }))
                    .count() as i64;
                pending = pending.saturating_add(calls);
            }
            MessageRole::Tool => {
                pending = pending.saturating_sub(1);
                if pending < 0 {
                    return false;
                }
            }
            _ => {}
        }
    }
    pending == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use aox_session::{NewSessionEvent, SurfaceCache};
    use aox_types::{Message, ToolCallId};

    #[test]
    fn over_budget_results_keep_head_and_tail_with_one_marker() {
        let text = format!(
            "{}{}{}",
            "h".repeat(PRUNE_HEAD_CHARS),
            "m".repeat(10_000),
            "t".repeat(PRUNE_TAIL_CHARS)
        );
        let pruned = prune_content(&[ContentBlock::text(text)]).expect("over budget");
        let text = pruned[0].as_text().expect("text block");
        assert!(text.starts_with(&"h".repeat(PRUNE_HEAD_CHARS)));
        assert!(text.ends_with(&"t".repeat(PRUNE_TAIL_CHARS)));
        assert_eq!(text.matches(PRUNE_MARKER).count(), 1);
        assert_eq!(
            text.chars().count(),
            PRUNE_HEAD_CHARS + PRUNE_MARKER.chars().count() + PRUNE_TAIL_CHARS
        );
    }

    #[test]
    fn in_budget_and_rich_blocks_are_preserved() {
        assert!(prune_content(&[ContentBlock::text("short")]).is_none());
        let blocks = vec![
            ContentBlock::Image {
                source: "img".to_string(),
                media_type: "image/png".to_string(),
            },
            ContentBlock::text("x".repeat(PRUNE_THRESHOLD_CHARS + 1)),
        ];
        let pruned = prune_content(&blocks).expect("over budget");
        assert!(matches!(pruned[0], ContentBlock::Image { .. }));
        assert_eq!(pruned.len(), 2);
        assert!(pruned[1].as_text().unwrap().contains(PRUNE_MARKER));
    }

    #[test]
    fn only_over_budget_surface_tool_results_are_candidates() {
        let big = ToolResult::text(
            ToolCallId::new("big").unwrap(),
            "x".repeat(PRUNE_THRESHOLD_CHARS + 100),
            false,
        );
        let small = ToolResult::text(ToolCallId::new("small").unwrap(), "ok", false);
        let events = vec![
            SessionEvent::materialize_at(
                NewSessionEvent::visible(SessionEventData::UserMessage {
                    message: Message::user("go"),
                }),
                EventSeq::new(0),
                0,
            ),
            SessionEvent::materialize_at(
                NewSessionEvent::visible(SessionEventData::ToolResult {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    result: small,
                }),
                EventSeq::new(1),
                0,
            ),
            SessionEvent::materialize_at(
                NewSessionEvent::visible(SessionEventData::ToolResult {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    result: big,
                }),
                EventSeq::new(2),
                0,
            ),
        ];
        let rows = SurfaceCache::from_events(&events).unwrap();
        let candidates = prune_candidates(&events, rows.rows());
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].seq, EventSeq::new(2));
        assert_eq!(candidates[0].result.call_id.as_str(), "big");
        assert!(candidates[0].result.content[0]
            .as_text()
            .unwrap()
            .contains(PRUNE_MARKER));
    }

    #[test]
    fn old_tool_results_are_pruned_deterministically() {
        let mut messages = (0..10)
            .map(|index| {
                let mut message = Message::tool_result(aox_types::ToolResult::text(
                    ToolCallId::new(format!("call-{index}")).unwrap(),
                    format!("result {index}"),
                    false,
                ));
                message.source = MessageSource::Tool {
                    call_id: ToolCallId::new(format!("call-{index}")).unwrap(),
                };
                message
            })
            .collect::<Vec<_>>();
        prune_tool_results(&mut messages, 3);
        for message in &messages[..7] {
            let text = message.text();
            assert!(
                text.starts_with("[tool result pruned before compaction:"),
                "{text}"
            );
            assert!(text.contains("call-"));
        }
        for (index, message) in messages[7..].iter().enumerate() {
            assert_eq!(message.text(), format!("result {}", index + 7));
        }
    }
}

#[cfg(test)]
mod plan_tests {
    use super::*;
    use aox_types::{Message, MessageRole, ToolCallId, ToolSchema};

    fn row(seq: u64, message: Message) -> SurfaceRow {
        SurfaceRow {
            seq: EventSeq::new(seq),
            message,
        }
    }

    #[test]
    fn the_summary_prefix_keeps_full_tool_results() {
        let call = ToolCallId::new("call-1").unwrap();
        let mut assistant = Message::assistant("using a tool", "mock", "mock-1");
        assistant.content.push(ContentBlock::ToolCall {
            id: call.clone(),
            name: "echo".to_string(),
            arguments: "{}".to_string(),
        });
        let full = "x".repeat(PRUNE_THRESHOLD_CHARS + 100);
        let tool = Message::new(
            MessageRole::Tool,
            MessageSource::Tool { call_id: call },
            vec![ContentBlock::text(full.clone())],
        );
        let rows = vec![
            row(0, Message::user("start")),
            row(1, assistant),
            row(2, tool),
            row(3, Message::user("tail")),
        ];
        let plan = plan_compaction(&rows, 0).expect("plan");
        let prefix_tool = plan
            .prefix
            .iter()
            .find(|message| message.role == MessageRole::Tool)
            .expect("tool message");
        assert_eq!(prefix_tool.text(), full);
        assert!(!prefix_tool.text().contains("pruned before compaction"));
    }

    #[test]
    fn the_plan_records_the_preserved_tail_and_discovered_tools() {
        let call = ToolCallId::new("call-1").unwrap();
        let mut assistant = Message::assistant("using a tool", "mock", "mock-1");
        assistant.content.push(ContentBlock::ToolCall {
            id: call.clone(),
            name: "echo".to_string(),
            arguments: "{}".to_string(),
        });
        let mut tool = Message::new(
            MessageRole::Tool,
            MessageSource::Tool { call_id: call },
            vec![ContentBlock::text("result")],
        );
        tool.created_at = 1;
        let rows = vec![
            row(0, Message::user("start")),
            row(1, assistant),
            row(2, tool),
            row(3, Message::user("tail")),
        ];
        let plan = plan_compaction(&rows, 0).expect("plan");
        assert_eq!(plan.discovered_tools, vec!["echo".to_string()]);
        assert_eq!(
            plan.preserved_range,
            vec![EventSeq::new(3), EventSeq::new(3)]
        );
        // The retained tail is not shadowed.
        assert!(!plan.shadowed.contains(&EventSeq::new(3)));
        let _ = ToolSchema::new("echo", "echo", serde_json::json!({}));
    }

    #[test]
    fn b1_plan_respects_assistant_message_id_boundaries_and_keeps_leading_system_prefix() {
        let mut a1 = Message::assistant("part 1", "mock", "mock-1");
        let shared_id = a1.id;
        a1.content.push(ContentBlock::ToolCall {
            id: ToolCallId::new("c1").unwrap(),
            name: "read".to_string(),
            arguments: "{}".to_string(),
        });
        let t1 = Message::new(
            MessageRole::Tool,
            MessageSource::Tool {
                call_id: ToolCallId::new("c1").unwrap(),
            },
            vec![ContentBlock::text("ok")],
        );
        let mut a2 = Message::assistant("part 2", "mock", "mock-1");
        a2.id = shared_id;
        let rows = vec![
            row(0, Message::system("sys")),
            row(1, Message::user("start")),
            row(2, a1),
            row(3, t1),
            row(4, a2),
            row(5, Message::user("final tail")),
        ];
        assert_eq!(group_by_api_round(&rows).len(), 2);
        let plan = plan_compaction(&rows, 5).expect("plan");
        assert!(plan.prefix[0].role == MessageRole::System);
        assert!(!plan.shadowed.contains(&EventSeq::new(0)));
        assert!(!plan.shadowed.contains(&EventSeq::new(5)));
    }
}
