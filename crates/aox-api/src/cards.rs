//! Tool card and diff view models derived from the session log.

use std::collections::{HashMap, HashSet};

use aox_session::{try_derive_surface, SessionEvent, SessionEventData, SurfaceRow};
use aox_types::{
    ContentBlock, ErrorCode, EventSeq, MessageRole, MessageSource, StepId, ToolCallId, ToolResult,
    TurnId,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const MAX_OUTPUT_CHARS: usize = 4_000;
const MAX_DIFF_LINES: usize = 200;
const CONTEXT_LINES: usize = 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCardStatus {
    Running,
    Succeeded,
    Failed,
    Denied,
    Aborted,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffKind {
    Context,
    Add,
    Remove,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DiffLine {
    pub kind: DiffKind,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_line: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_line: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DiffView {
    pub path: String,
    pub lines: Vec<DiffLine>,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolCardError {
    pub code: String,
    pub kind: ErrorCode,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolCardView {
    pub call_id: ToolCallId,
    pub name: String,
    pub turn: TurnId,
    pub step: StepId,
    pub status: ToolCardStatus,
    pub input: Value,
    pub output: String,
    pub output_truncated: bool,
    pub error: Option<ToolCardError>,
    pub diff: Option<DiffView>,
}

/// Derives cards from the log. When the surface is underivable this keeps the
/// historical event-only first pass; authoritative callers open the session
/// through `CoreHandle`, which fails closed instead of using this fallback.
#[must_use]
pub fn derive_tool_cards(events: &[SessionEvent]) -> Vec<ToolCardView> {
    match try_derive_surface(events) {
        Ok(rows) => derive_tool_cards_with_rows(events, &rows),
        Err(_) => ToolCardState::first_pass(events).cards,
    }
}

pub(crate) fn derive_tool_cards_with_rows(
    events: &[SessionEvent],
    rows: &[SurfaceRow],
) -> Vec<ToolCardView> {
    ToolCardState::rebuild(events, rows).visible()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CardOrigin {
    Event,
    SurfaceRow,
}

/// Full-fold order is every event-created card in log order, then every
/// surface-row-created card in surface order. A later `ToolCall` event promotes
/// a row-created card into the event group.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum CardOrder {
    Event(usize),
    Row(usize),
}

struct CallRef<'a> {
    call_id: &'a ToolCallId,
    name: &'a str,
    arguments: &'a str,
}

/// Incremental tool-card fold. Event and surface-row appends are O(row size);
/// a surface replacement rebuilds the fold from the retained log.
#[derive(Default)]
pub(crate) struct ToolCardState {
    cards: Vec<ToolCardView>,
    orders: Vec<CardOrder>,
    index: HashMap<ToolCallId, usize>,
    row_created: HashSet<ToolCallId>,
    results: HashMap<ToolCallId, Vec<(usize, ToolResult)>>,
    completed: HashSet<ToolCallId>,
    visible: HashMap<ToolCallId, usize>,
    generation: u64,
}

impl ToolCardState {
    pub(crate) fn rebuild(events: &[SessionEvent], rows: &[SurfaceRow]) -> Self {
        let mut state = Self::default();
        for (event_index, event) in events.iter().enumerate() {
            state.apply_event(event, event_index);
        }
        let by_seq: HashMap<EventSeq, &SessionEvent> =
            events.iter().map(|event| (event.seq, event)).collect();
        for (row_index, row) in rows.iter().enumerate() {
            state.add_visible(row);
            if row.message.role != MessageRole::Assistant {
                continue;
            }
            let Some(event) = by_seq.get(&row.seq) else {
                continue;
            };
            let SessionEventData::AssistantMessage { turn, step, .. } = &event.data else {
                continue;
            };
            for block in &row.message.content {
                if let ContentBlock::ToolCall {
                    id,
                    name,
                    arguments,
                } = block
                {
                    state.insert_call(
                        CallRef {
                            call_id: id,
                            name,
                            arguments,
                        },
                        *turn,
                        *step,
                        CardOrigin::SurfaceRow,
                        CardOrder::Row(row_index),
                    );
                }
            }
        }
        state
    }

    pub(crate) fn first_pass(events: &[SessionEvent]) -> Self {
        let mut state = Self::default();
        for (event_index, event) in events.iter().enumerate() {
            state.apply_event(event, event_index);
        }
        state
    }

    pub(crate) fn apply(
        &mut self,
        event: &SessionEvent,
        new_row: Option<&SurfaceRow>,
        event_index: usize,
        row_index: usize,
    ) {
        self.apply_event(event, event_index);
        let Some(row) = new_row else {
            return;
        };
        self.add_visible(row);
        if row.message.role != MessageRole::Assistant {
            return;
        }
        let SessionEventData::AssistantMessage { turn, step, .. } = &event.data else {
            return;
        };
        for block in &row.message.content {
            if let ContentBlock::ToolCall {
                id,
                name,
                arguments,
            } = block
            {
                self.insert_call(
                    CallRef {
                        call_id: id,
                        name,
                        arguments,
                    },
                    *turn,
                    *step,
                    CardOrigin::SurfaceRow,
                    CardOrder::Row(row_index),
                );
            }
        }
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    fn bump(&mut self) {
        self.generation = self.generation.saturating_add(1);
    }

    pub(crate) fn visible(&self) -> Vec<ToolCardView> {
        let mut order = (0..self.cards.len()).collect::<Vec<_>>();
        order.sort_by_key(|index| self.orders[*index]);
        order
            .into_iter()
            .filter_map(|index| {
                let card = &self.cards[index];
                (self.visible.contains_key(&card.call_id)
                    || !self.completed.contains(&card.call_id))
                .then(|| card.clone())
            })
            .collect()
    }

    fn apply_event(&mut self, event: &SessionEvent, event_index: usize) {
        match &event.data {
            SessionEventData::ToolCall {
                turn,
                step,
                call_id,
                name,
                arguments,
            } => self.insert_call(
                CallRef {
                    call_id,
                    name,
                    arguments,
                },
                *turn,
                *step,
                CardOrigin::Event,
                CardOrder::Event(event_index),
            ),
            SessionEventData::ToolResult { result, .. } => {
                self.record_result(result, event.surface.is_some(), event_index);
            }
            _ => {}
        }
    }

    fn insert_call(
        &mut self,
        call: CallRef<'_>,
        turn: TurnId,
        step: StepId,
        origin: CardOrigin,
        order: CardOrder,
    ) {
        if let Some(&index) = self.index.get(call.call_id) {
            if origin == CardOrigin::Event && self.row_created.remove(call.call_id) {
                self.promote(index, call, turn, step, order);
                self.bump();
            }
            return;
        }
        let call_id = call.call_id.clone();
        let first = self
            .results
            .get(&call_id)
            .and_then(|results| results.first())
            .map(|(_, result)| result);
        let mut card = Self::new_card(call, turn, step);
        if let Some(result) = first {
            apply_result(&mut card, result);
        }
        let index = self.cards.len();
        self.index.insert(call_id.clone(), index);
        if origin == CardOrigin::SurfaceRow {
            self.row_created.insert(call_id);
        }
        self.cards.push(card);
        self.orders.push(order);
        self.bump();
    }

    /// A row-created card that later gets a `ToolCall` event is recreated from
    /// that event, matching a from-scratch fold whose first pass sees the event.
    fn promote(
        &mut self,
        index: usize,
        call: CallRef<'_>,
        turn: TurnId,
        step: StepId,
        order: CardOrder,
    ) {
        let CardOrder::Event(event_index) = order else {
            return;
        };
        let call_id = call.call_id;
        let mut card = Self::new_card(call, turn, step);
        let mut applied_after = false;
        if let Some(results) = self.results.get(call_id) {
            for (result_index, result) in results {
                if *result_index > event_index {
                    apply_result(&mut card, result);
                    applied_after = true;
                }
            }
            if !applied_after {
                if let Some((_, first)) = results.first() {
                    apply_result(&mut card, first);
                }
            }
        }
        self.cards[index] = card;
        self.orders[index] = order;
    }

    fn new_card(call: CallRef<'_>, turn: TurnId, step: StepId) -> ToolCardView {
        let input = serde_json::from_str::<Value>(call.arguments).unwrap_or(Value::Null);
        let diff = diff_for(call.name, &input);
        ToolCardView {
            call_id: call.call_id.clone(),
            name: call.name.to_string(),
            turn,
            step,
            status: ToolCardStatus::Running,
            diff,
            input,
            output: String::new(),
            output_truncated: false,
            error: None,
        }
    }

    fn record_result(&mut self, result: &ToolResult, completes: bool, event_index: usize) {
        self.results
            .entry(result.call_id.clone())
            .or_default()
            .push((event_index, result.clone()));
        if completes {
            self.completed.insert(result.call_id.clone());
        }
        let Some(index) = self.index.get(&result.call_id).copied() else {
            return;
        };
        if !self.row_created.contains(&result.call_id)
            || self.cards[index].status == ToolCardStatus::Running
        {
            apply_result(&mut self.cards[index], result);
            self.bump();
        }
    }

    fn add_visible(&mut self, row: &SurfaceRow) {
        let mut changed = false;
        for block in &row.message.content {
            if let ContentBlock::ToolCall { id, .. } = block {
                *self.visible.entry(id.clone()).or_default() += 1;
                changed = true;
            }
        }
        if let MessageSource::Tool { call_id } = &row.message.source {
            *self.visible.entry(call_id.clone()).or_default() += 1;
            changed = true;
        }
        if changed {
            self.bump();
        }
    }
}

fn apply_result(card: &mut ToolCardView, result: &ToolResult) {
    card.status = status_for(result);
    card.error = result.error.as_ref().map(|error| ToolCardError {
        code: error.code.clone(),
        kind: error.error_code().unwrap_or(ErrorCode::ToolError),
        message: error.message.clone(),
    });
    let (output, truncated) = truncate(&result_text(result), MAX_OUTPUT_CHARS);
    card.output = output;
    card.output_truncated = truncated;
}

fn status_for(result: &ToolResult) -> ToolCardStatus {
    if !result.is_error {
        return ToolCardStatus::Succeeded;
    }
    let code = result.error.as_ref().and_then(|error| error.error_code());
    match code {
        Some(ErrorCode::Aborted | ErrorCode::AbortedBeforeDispatch) => ToolCardStatus::Aborted,
        Some(
            ErrorCode::ToolDenied
            | ErrorCode::PolicyDenied
            | ErrorCode::ApprovalDenied
            | ErrorCode::ToolGuardDenied,
        ) => ToolCardStatus::Denied,
        _ => ToolCardStatus::Failed,
    }
}

fn result_text(result: &ToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|block| block.as_text())
        .collect::<Vec<_>>()
        .join("")
}

fn truncate(text: &str, limit: usize) -> (String, bool) {
    let mut output = String::with_capacity(limit.min(text.len()));
    let mut characters = text.chars();
    for character in characters.by_ref().take(limit) {
        output.push(character);
    }
    (output, characters.next().is_some())
}

fn diff_for(name: &str, input: &Value) -> Option<DiffView> {
    let path = input
        .get("file_path")
        .or_else(|| input.get("path"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    match name {
        "edit_file" => {
            let old = input.get("old_string").and_then(Value::as_str)?;
            let new = input.get("new_string").and_then(Value::as_str)?;
            Some(line_diff(path, old, new))
        }
        "write_file" => {
            let content = input.get("content").and_then(Value::as_str)?;
            Some(line_diff(path, "", content))
        }
        _ => None,
    }
}

fn line_diff(path: String, old: &str, new: &str) -> DiffView {
    let old_lines = split_lines(old);
    let new_lines = split_lines(new);
    let mut prefix = 0;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < old_lines.len().saturating_sub(prefix)
        && suffix < new_lines.len().saturating_sub(prefix)
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let mut lines = Vec::new();
    let context_start = prefix.saturating_sub(CONTEXT_LINES);
    for (index, line) in old_lines
        .iter()
        .skip(context_start)
        .take(prefix.min(CONTEXT_LINES))
        .enumerate()
    {
        let number = Some(line_number(context_start + index));
        lines.push(DiffLine {
            kind: DiffKind::Context,
            text: line.to_string(),
            old_line: number,
            new_line: number,
        });
    }
    for (index, line) in old_lines[prefix..old_lines.len() - suffix]
        .iter()
        .enumerate()
    {
        lines.push(DiffLine {
            kind: DiffKind::Remove,
            text: line.to_string(),
            old_line: Some(line_number(prefix + index)),
            new_line: None,
        });
    }
    for (index, line) in new_lines[prefix..new_lines.len() - suffix]
        .iter()
        .enumerate()
    {
        lines.push(DiffLine {
            kind: DiffKind::Add,
            text: line.to_string(),
            old_line: None,
            new_line: Some(line_number(prefix + index)),
        });
    }
    let suffix_old_start = old_lines.len().saturating_sub(suffix);
    let suffix_new_start = new_lines.len().saturating_sub(suffix);
    for (index, line) in new_lines
        .iter()
        .skip(suffix_new_start)
        .take(suffix.min(CONTEXT_LINES))
        .enumerate()
    {
        lines.push(DiffLine {
            kind: DiffKind::Context,
            text: line.to_string(),
            old_line: Some(line_number(suffix_old_start + index)),
            new_line: Some(line_number(suffix_new_start + index)),
        });
    }
    let truncated = lines.len() > MAX_DIFF_LINES;
    lines.truncate(MAX_DIFF_LINES);
    DiffView {
        path,
        lines,
        truncated,
    }
}

fn line_number(index: usize) -> u32 {
    u32::try_from(index.saturating_add(1)).unwrap_or(u32::MAX)
}

fn split_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    text.lines().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use aox_session::{NewSessionEvent, SurfaceIntent};
    use aox_types::{EventSeq, Message, MessageSource, ToolResult};

    fn event(seq: u64, data: SessionEventData, surface: Option<SurfaceIntent>) -> SessionEvent {
        let mut input = NewSessionEvent::new(data);
        input.surface = surface;
        SessionEvent::materialize_at(input, EventSeq::new(seq), 1_700_000_000_000)
    }

    fn call(seq: u64, name: &str, arguments: Value) -> SessionEvent {
        event(
            seq,
            SessionEventData::ToolCall {
                turn: TurnId::new(1),
                step: StepId::new(1),
                call_id: ToolCallId::new(format!("call-{seq}")).unwrap(),
                name: name.to_string(),
                arguments: arguments.to_string(),
            },
            None,
        )
    }

    fn result(seq: u64, call_seq: u64, text: &str, is_error: bool) -> SessionEvent {
        let id = ToolCallId::new(format!("call-{call_seq}")).unwrap();
        let result = if is_error {
            ToolResult::error(id, aox_types::ErrorCode::ApprovalDenied, text)
        } else {
            ToolResult::text(id, text, false)
        };
        event(
            seq,
            SessionEventData::ToolResult {
                turn: TurnId::new(1),
                step: StepId::new(1),
                result,
            },
            None,
        )
    }

    #[test]
    fn cards_track_status_output_and_errors() {
        let events = vec![
            call(0, "read_file", serde_json::json!({"file_path": "a.txt"})),
            result(1, 0, "contents", false),
            call(2, "shell", serde_json::json!({"command": "rm x"})),
            result(3, 2, "approval not granted", true),
        ];
        let cards = derive_tool_cards(&events);
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0].status, ToolCardStatus::Succeeded);
        assert_eq!(cards[0].output, "contents");
        assert_eq!(cards[1].status, ToolCardStatus::Denied);
        assert_eq!(
            cards[1].error.as_ref().map(|error| error.code.as_str()),
            Some("APPROVAL_DENIED")
        );
    }

    #[test]
    fn edit_calls_produce_a_line_diff() {
        let events = vec![call(
            0,
            "edit_file",
            serde_json::json!({
                "file_path": "src/a.rs",
                "old_string": "one\ntwo\nthree",
                "new_string": "one\nTWO\nthree"
            }),
        )];
        let cards = derive_tool_cards(&events);
        let diff = cards[0].diff.as_ref().unwrap();
        assert_eq!(diff.path, "src/a.rs");
        let removed = diff
            .lines
            .iter()
            .find(|line| line.kind == DiffKind::Remove && line.text == "two")
            .unwrap();
        assert_eq!(removed.old_line, Some(2));
        assert_eq!(removed.new_line, None);
        let added = diff
            .lines
            .iter()
            .find(|line| line.kind == DiffKind::Add && line.text == "TWO")
            .unwrap();
        assert_eq!(added.old_line, None);
        assert_eq!(added.new_line, Some(2));
        assert!(diff
            .lines
            .iter()
            .any(|line| line.kind == DiffKind::Context && line.new_line == Some(1)));
    }

    #[test]
    fn assistant_calls_without_tool_call_events_still_get_cards() {
        let message = Message::new(
            MessageRole::Assistant,
            MessageSource::Model {
                provider: "mock".to_string(),
                model: "mock-1".to_string(),
            },
            vec![ContentBlock::ToolCall {
                id: ToolCallId::new("call-9").unwrap(),
                name: "shell".to_string(),
                arguments: "{\"command\":\"ls\"}".to_string(),
            }],
        );
        let events = vec![
            event(
                0,
                SessionEventData::AssistantMessage {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    message,
                    usage: None,
                    interrupted: false,
                },
                Some(SurfaceIntent::append()),
            ),
            result(1, 9, "not granted", true),
        ];
        let cards = derive_tool_cards(&events);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].call_id.as_str(), "call-9");
        assert_eq!(cards[0].name, "shell");
        assert_eq!(cards[0].status, ToolCardStatus::Denied);
        assert_eq!(cards[0].input["command"], "ls");
    }

    #[test]
    fn diff_keeps_context_adjacent_to_the_change() {
        let events = vec![call(
            0,
            "edit_file",
            serde_json::json!({
                "file_path": "src/a.rs",
                "old_string": "a\nb\nc\nd\ne\nf\nold",
                "new_string": "a\nb\nc\nd\ne\nf\nnew"
            }),
        )];
        let cards = derive_tool_cards(&events);
        let diff = cards[0].diff.as_ref().unwrap();
        let context = diff
            .lines
            .iter()
            .take_while(|line| line.kind == DiffKind::Context)
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>();
        assert_eq!(context, ["d", "e", "f"]);
    }

    #[test]
    fn compacted_away_tool_calls_are_not_carded() {
        let events = vec![
            event(
                0,
                SessionEventData::UserMessage {
                    message: Message::user("old"),
                },
                Some(SurfaceIntent::append()),
            ),
            call(1, "read_file", serde_json::json!({"file_path": "old.txt"})),
            event(
                2,
                SessionEventData::ToolResult {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    result: ToolResult::text(
                        ToolCallId::new("call-1").unwrap(),
                        "old contents",
                        false,
                    ),
                },
                Some(SurfaceIntent::append()),
            ),
            event(
                3,
                SessionEventData::CompactionSummary {
                    summary: vec![aox_types::ContentBlock::text("summary")],
                    shadowed: vec![EventSeq::new(0), EventSeq::new(1), EventSeq::new(2)],
                    tokens: 1,
                    preserved_range: Vec::new(),
                    discovered_tools: Vec::new(),
                },
                Some(SurfaceIntent::replace(EventSeq::new(0), EventSeq::new(2))),
            ),
            call(4, "read_file", serde_json::json!({"file_path": "new.txt"})),
            event(
                5,
                SessionEventData::ToolResult {
                    turn: TurnId::new(2),
                    step: StepId::new(1),
                    result: ToolResult::text(
                        ToolCallId::new("call-4").unwrap(),
                        "new contents",
                        false,
                    ),
                },
                Some(SurfaceIntent::append()),
            ),
        ];
        let cards = derive_tool_cards(&events);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].call_id, ToolCallId::new("call-4").unwrap());
    }

    #[test]
    fn long_output_is_truncated() {
        let events = vec![
            call(0, "read_file", serde_json::json!({"file_path": "a.txt"})),
            result(1, 0, &"x".repeat(MAX_OUTPUT_CHARS + 10), false),
        ];
        let cards = derive_tool_cards(&events);
        assert!(cards[0].output_truncated);
        assert_eq!(cards[0].output.chars().count(), MAX_OUTPUT_CHARS);
    }
}
