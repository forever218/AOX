use std::any::Any;
use std::collections::BTreeMap;

use aox_types::{
    EventSeq, Message, PermissionMode, TodoCounts, TodoItem, TodoStatus, TokenUsage, TurnId,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::event::{
    InboxTarget, ModelRoute, ModelSelectionRecord, RequestHeader, RequestHeaderReason,
    SessionEvent, SessionEventData, TurnEndReason,
};

pub trait Projection: Send {
    fn key(&self) -> &str;
    fn apply(&mut self, event: &SessionEvent);
    fn snapshot(&self) -> Value;
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProjectionSnapshot {
    pub as_of_seq: EventSeq,
    pub values: BTreeMap<String, Value>,
}

#[derive(Default)]
pub struct ProjectionRegistry {
    projections: BTreeMap<String, Box<dyn Projection>>,
    last_seq: Option<EventSeq>,
    applied: usize,
}

impl ProjectionRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, projection: Box<dyn Projection>) {
        self.projections
            .insert(projection.key().to_string(), projection);
    }

    /// Applies one event. Re-applying an already seen sequence is a no-op, so
    /// the live observer and a replay catch-up can share one registry.
    pub fn apply(&mut self, event: &SessionEvent) {
        if self.last_seq.is_some_and(|seq| event.seq <= seq) {
            return;
        }
        for projection in self.projections.values_mut() {
            projection.apply(event);
        }
        self.last_seq = Some(event.seq);
        self.applied = self.applied.saturating_add(1);
    }

    pub fn replay(&mut self, events: &[SessionEvent]) {
        for event in events {
            self.apply(event);
        }
    }

    #[must_use]
    pub fn as_of_seq(&self) -> EventSeq {
        self.last_seq.unwrap_or_default()
    }

    #[must_use]
    pub fn applied(&self) -> usize {
        self.applied
    }

    #[must_use]
    pub fn projection<T: Projection + 'static>(&self, key: &str) -> Option<&T> {
        self.projections.get(key)?.as_any().downcast_ref::<T>()
    }

    pub fn projection_mut<T: Projection + 'static>(&mut self, key: &str) -> Option<&mut T> {
        self.projections
            .get_mut(key)?
            .as_any_mut()
            .downcast_mut::<T>()
    }

    #[must_use]
    pub fn snapshot(&self) -> ProjectionSnapshot {
        ProjectionSnapshot {
            as_of_seq: self.as_of_seq(),
            values: self
                .projections
                .iter()
                .map(|(key, projection)| (key.clone(), projection.snapshot()))
                .collect(),
        }
    }
}

#[derive(Default)]
pub struct EventCountProjection {
    count: u64,
}

impl Projection for EventCountProjection {
    fn key(&self) -> &str {
        "event_count"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn apply(&mut self, _event: &SessionEvent) {
        self.count = self.count.saturating_add(1);
    }

    fn snapshot(&self) -> Value {
        Value::from(self.count)
    }
}

#[derive(Default)]
pub struct MessageCountProjection {
    count: u64,
}

impl Projection for MessageCountProjection {
    fn key(&self) -> &str {
        "message_count"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn apply(&mut self, event: &SessionEvent) {
        if matches!(
            event.data,
            SessionEventData::UserMessage { .. }
                | SessionEventData::DeveloperMessage { .. }
                | SessionEventData::SystemMessage { .. }
                | SessionEventData::AssistantMessage { .. }
                | SessionEventData::ContextSnapshot { .. }
                | SessionEventData::ToolResult { .. }
                | SessionEventData::CompactionSummary { .. }
        ) {
            self.count = self.count.saturating_add(1);
        }
    }

    fn snapshot(&self) -> Value {
        Value::from(self.count)
    }
}

#[derive(Default)]
pub struct TodoProjection {
    todos: Vec<TodoItem>,
}

impl TodoProjection {
    #[must_use]
    pub fn todos(&self) -> &[TodoItem] {
        &self.todos
    }

    #[must_use]
    pub fn counts(&self) -> TodoCounts {
        let mut counts = TodoCounts {
            pending: 0,
            in_progress: 0,
            completed: 0,
        };
        for todo in &self.todos {
            match todo.status {
                TodoStatus::Pending => counts.pending += 1,
                TodoStatus::InProgress => counts.in_progress += 1,
                TodoStatus::Completed => counts.completed += 1,
            }
        }
        counts
    }
}

impl Projection for TodoProjection {
    fn key(&self) -> &str {
        "todos"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn apply(&mut self, event: &SessionEvent) {
        if let SessionEventData::TodoWrite { todos } = &event.data {
            let all_completed = todos
                .iter()
                .all(|todo| todo.status == TodoStatus::Completed);
            self.todos = if all_completed {
                Vec::new()
            } else {
                todos.clone()
            };
        }
    }

    fn snapshot(&self) -> Value {
        serde_json::to_value(&self.todos).unwrap_or(Value::Null)
    }
}

#[derive(Default)]
pub struct UsageProjection {
    total: TokenUsage,
    pending: BTreeMap<(aox_types::TurnId, aox_types::StepId), TokenUsage>,
    last: Option<TokenUsage>,
    attempts: u64,
}

impl UsageProjection {
    #[must_use]
    pub fn total(&self) -> TokenUsage {
        self.total
    }

    #[must_use]
    pub fn last(&self) -> Option<TokenUsage> {
        self.last
    }

    #[must_use]
    pub fn attempts(&self) -> u64 {
        self.attempts
    }
}

impl Projection for UsageProjection {
    fn key(&self) -> &str {
        "usage"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn apply(&mut self, event: &SessionEvent) {
        match &event.data {
            SessionEventData::AssistantAttempt { turn, step, stream } => {
                if let Some(previous) = self.pending.remove(&(*turn, *step)) {
                    self.total.merge(previous);
                    self.attempts = self.attempts.saturating_add(1);
                }
                if let Some(usage) = stream_usage(stream) {
                    self.pending.insert((*turn, *step), usage);
                }
            }
            SessionEventData::AssistantMessage {
                turn,
                step,
                usage: Some(usage),
                ..
            } => {
                self.pending.remove(&(*turn, *step));
                self.total.merge(*usage);
                self.last = Some(*usage);
                self.attempts = self.attempts.saturating_add(1);
            }
            SessionEventData::CompactionEnd {
                usage: Some(usage), ..
            } => {
                self.total.merge(*usage);
                self.last = Some(*usage);
                self.attempts = self.attempts.saturating_add(1);
            }
            SessionEventData::Custom { type_name, payload }
                if type_name == "aox.mcp.sampling"
                    && payload.get("status").and_then(Value::as_str) == Some("completed") =>
            {
                if let Some(usage) = payload
                    .get("usage")
                    .and_then(|value| serde_json::from_value::<TokenUsage>(value.clone()).ok())
                {
                    self.total.merge(usage);
                    self.last = Some(usage);
                    self.attempts = self.attempts.saturating_add(1);
                }
            }
            SessionEventData::TurnEnd { .. } => {
                for (_, usage) in std::mem::take(&mut self.pending) {
                    self.total.merge(usage);
                    self.attempts = self.attempts.saturating_add(1);
                }
            }
            _ => {}
        }
    }

    fn snapshot(&self) -> Value {
        json!({
            "total": self.total,
            "last": self.last,
            "attempts": self.attempts,
        })
    }
}

fn stream_usage(stream: &[crate::event::StreamRecord]) -> Option<TokenUsage> {
    stream.iter().rev().find_map(|record| {
        (record.kind == crate::event::StreamRecordKind::Usage)
            .then(|| serde_json::from_value(record.data.clone()).ok())
            .flatten()
    })
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct InboxState {
    pub next_turn: Vec<Message>,
    pub next_step: Vec<Message>,
}

impl InboxState {
    #[must_use]
    pub fn pending(&self, target: InboxTarget) -> &[Message] {
        match target {
            InboxTarget::NextTurn => &self.next_turn,
            InboxTarget::NextStep => &self.next_step,
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.next_turn.is_empty() && self.next_step.is_empty()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.next_turn.len() + self.next_step.len()
    }

    fn list_mut(&mut self, target: InboxTarget) -> &mut Vec<Message> {
        match target {
            InboxTarget::NextTurn => &mut self.next_turn,
            InboxTarget::NextStep => &mut self.next_step,
        }
    }
}

/// Reconstructs pending input from durable `InboxSpliced` events. An invalid
/// splice or duplicate identity leaves the projection failed closed.
#[derive(Default)]
pub struct InboxProjection {
    state: InboxState,
    error: Option<String>,
}

impl InboxProjection {
    #[must_use]
    pub fn from_state(state: InboxState) -> Self {
        Self { state, error: None }
    }

    #[must_use]
    pub fn state(&self) -> &InboxState {
        &self.state
    }

    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Validates one splice without mutating the projection. The durable
    /// writer must call this before appending, so an invalid splice never
    /// reaches the log.
    pub fn check_splice(
        &self,
        target: InboxTarget,
        start: usize,
        removed: usize,
        inserted: &[Message],
    ) -> Result<(), String> {
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        self.candidate(target, start, removed, inserted).map(|_| ())
    }

    /// Applies one splice without a session event. Used by the durable writer
    /// after it has recorded the same splice.
    pub fn apply_splice_data(
        &mut self,
        target: InboxTarget,
        start: usize,
        removed: usize,
        inserted: &[Message],
    ) -> Result<(), String> {
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        match self.candidate(target, start, removed, inserted) {
            Ok(candidate) => {
                *self.state.list_mut(target) = candidate;
                Ok(())
            }
            Err(reason) => {
                let error = format!("invalid inbox splice: {reason}");
                self.error = Some(error.clone());
                Err(error)
            }
        }
    }

    pub fn apply_splice(&mut self, event: &SessionEvent) -> Result<(), String> {
        let SessionEventData::InboxSpliced {
            target,
            start,
            removed,
            inserted,
            ..
        } = &event.data
        else {
            return Ok(());
        };
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        match self.candidate(*target, *start, *removed, inserted) {
            Ok(candidate) => {
                *self.state.list_mut(*target) = candidate;
                Ok(())
            }
            Err(reason) => {
                let error = format!(
                    "invalid persisted inbox splice at session seq {}: {reason}",
                    event.seq.get()
                );
                self.error = Some(error.clone());
                Err(error)
            }
        }
    }

    fn candidate(
        &self,
        target: InboxTarget,
        start: usize,
        removed: usize,
        inserted: &[Message],
    ) -> Result<Vec<Message>, String> {
        let current = self.state.pending(target);
        if start > current.len() || removed > current.len().saturating_sub(start) {
            return Err("splice is out of bounds".to_string());
        }
        let mut candidate = current.to_vec();
        candidate.splice(start..start + removed, inserted.iter().cloned());
        let other = match target {
            InboxTarget::NextTurn => &self.state.next_step,
            InboxTarget::NextStep => &self.state.next_turn,
        };
        let mut ids = std::collections::BTreeSet::new();
        for message in candidate.iter().chain(other.iter()) {
            if !ids.insert(message.id) {
                return Err(format!("message {} is already pending", message.id));
            }
        }
        Ok(candidate)
    }
}

impl Projection for InboxProjection {
    fn key(&self) -> &str {
        "inbox"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn apply(&mut self, event: &SessionEvent) {
        let _ = self.apply_splice(event);
    }

    fn snapshot(&self) -> Value {
        let mut value = json!({
            "next_turn": self.state.next_turn,
            "next_step": self.state.next_step,
        });
        if let Some(error) = &self.error {
            value["error"] = Value::from(error.clone());
        }
        value
    }
}

#[derive(Default)]
pub struct RequestProjection {
    provider: Option<String>,
    model: Option<String>,
    context_window: Option<u64>,
    header: Option<RequestHeader>,
    reason: Option<RequestHeaderReason>,
}

impl RequestProjection {
    #[must_use]
    pub fn provider(&self) -> Option<&str> {
        self.provider.as_deref()
    }

    #[must_use]
    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    #[must_use]
    pub fn context_window(&self) -> Option<u64> {
        self.context_window
    }

    #[must_use]
    pub fn header(&self) -> Option<&RequestHeader> {
        self.header.as_ref()
    }

    #[must_use]
    pub fn reason(&self) -> Option<RequestHeaderReason> {
        self.reason
    }
}

impl Projection for RequestProjection {
    fn key(&self) -> &str {
        "request"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn apply(&mut self, event: &SessionEvent) {
        match &event.data {
            SessionEventData::RequestHeader { header, reason } => {
                self.provider = Some(header.provider.clone());
                self.model = Some(header.model.clone());
                self.context_window = header.context_window;
                self.header = Some(header.clone());
                self.reason = Some(*reason);
            }
            SessionEventData::RequestContext { context } => {
                self.provider = Some(context.provider.clone());
                self.model = Some(context.model.clone());
                self.context_window = context.context_window;
            }
            _ => {}
        }
    }

    fn snapshot(&self) -> Value {
        json!({
            "provider": self.provider,
            "model": self.model,
            "context_window": self.context_window,
            "system_digest": self.header.as_ref().and_then(|header| header.system_digest.clone()),
            "tools_digest": self.header.as_ref().map_or("", |header| header.tools_digest.as_str()),
            "tools": self.header.as_ref().map_or(&[][..], |header| header.tools.as_slice()),
            "reason": self.reason,
        })
    }
}

#[derive(Default)]
pub struct TurnProjection {
    last_turn: Option<TurnId>,
    last_end: Option<TurnEndReason>,
    ended: u32,
}

impl TurnProjection {
    #[must_use]
    pub fn last_turn(&self) -> Option<TurnId> {
        self.last_turn
    }

    #[must_use]
    pub fn last_end(&self) -> Option<&TurnEndReason> {
        self.last_end.as_ref()
    }

    #[must_use]
    pub fn ended(&self) -> u32 {
        self.ended
    }
}

impl Projection for TurnProjection {
    fn key(&self) -> &str {
        "turn"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn apply(&mut self, event: &SessionEvent) {
        match &event.data {
            SessionEventData::TurnStart { turn } => self.last_turn = Some(*turn),
            SessionEventData::TurnEnd { reason, .. } => {
                self.last_end = Some(reason.clone());
                self.ended = self.ended.saturating_add(1);
            }
            _ => {}
        }
    }

    fn snapshot(&self) -> Value {
        json!({
            "last_turn": self.last_turn,
            "last_end": self.last_end,
            "ended": self.ended,
        })
    }
}

pub struct PermissionProjection {
    mode: PermissionMode,
    /// The last mode plan mode was entered from, when the log records one.
    previous: Option<PermissionMode>,
}

impl PermissionProjection {
    #[must_use]
    pub fn new(mode: PermissionMode) -> Self {
        Self {
            mode,
            previous: None,
        }
    }

    #[must_use]
    pub fn mode(&self) -> PermissionMode {
        self.mode
    }

    /// The mode a resumed plan-mode session should return to on approval.
    #[must_use]
    pub fn restore_mode(&self) -> Option<PermissionMode> {
        if self.mode == PermissionMode::Plan {
            self.previous.filter(|mode| *mode != PermissionMode::Plan)
        } else {
            None
        }
    }

    pub fn set(&mut self, mode: PermissionMode) {
        if mode == PermissionMode::Plan {
            if self.mode != PermissionMode::Plan {
                self.previous = Some(self.mode);
            }
        } else {
            self.previous = None;
        }
        self.mode = mode;
    }
}

impl Default for PermissionProjection {
    fn default() -> Self {
        Self {
            mode: PermissionMode::Default,
            previous: None,
        }
    }
}

impl Projection for PermissionProjection {
    fn key(&self) -> &str {
        "permission"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn apply(&mut self, event: &SessionEvent) {
        if let SessionEventData::PermissionModeChanged { mode, previous } = &event.data {
            if *mode == PermissionMode::Plan {
                if let Some(previous) = previous.filter(|mode| *mode != PermissionMode::Plan) {
                    self.previous = Some(previous);
                }
            } else {
                self.previous = None;
            }
            self.mode = *mode;
        }
    }

    fn snapshot(&self) -> Value {
        json!({"mode": self.mode, "previous": self.previous})
    }
}

/// Durable model selection state. A selection is pending until a later request
/// header records the same route; a fallback header does not clear it.
#[derive(Default)]
pub struct ModelSelectionProjection {
    selected: Option<(EventSeq, ModelSelectionRecord)>,
    selected_applied: bool,
    last_header: Option<(EventSeq, ModelSelectionRecord)>,
}

impl ModelSelectionProjection {
    /// The latest recorded selection, which is the effective next route.
    #[must_use]
    pub fn selected(&self) -> Option<&ModelSelectionRecord> {
        self.selected.as_ref().map(|(_, record)| record)
    }

    /// The route recorded by the latest request header, synthesized from
    /// `provider`/`model` for logs written before route records existed.
    #[must_use]
    pub fn last_used(&self) -> Option<&ModelSelectionRecord> {
        self.last_header.as_ref().map(|(_, record)| record)
    }

    #[must_use]
    pub fn pending(&self) -> bool {
        self.selected.is_some() && !self.selected_applied
    }
}

fn route_matches(route: &ModelRoute, record: &ModelSelectionRecord) -> bool {
    route.provider_id == record.provider_id
        && route.model_key == record.model_key
        && route.reasoning_effort == record.reasoning_effort
}

impl Projection for ModelSelectionProjection {
    fn key(&self) -> &str {
        "model_selection"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn apply(&mut self, event: &SessionEvent) {
        match &event.data {
            SessionEventData::ModelSelectionChanged { to, .. } => {
                self.selected = Some((event.seq, to.clone()));
                self.selected_applied = false;
            }
            SessionEventData::RequestHeader { header, .. } => {
                self.last_header = Some((event.seq, ModelSelectionRecord::from_header(header)));
                if let (Some(route), Some((selected_seq, record))) =
                    (header.route.as_ref(), self.selected.as_ref())
                {
                    if event.seq > *selected_seq && route_matches(route, record) {
                        self.selected_applied = true;
                    }
                }
            }
            _ => {}
        }
    }

    fn snapshot(&self) -> Value {
        json!({
            "selected": self.selected.as_ref().map(|(_, record)| record),
            "pending": self.pending(),
            "last_used": self.last_used(),
        })
    }
}

/// Counts automatic policy decisions and keeps the latest one for the
/// diagnostics surface.
const MAX_POLICY_AUDIT_ENTRIES: usize = 128;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PolicyDecisionEntry {
    pub seq: aox_types::EventSeq,
    pub time: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<aox_types::TurnId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<aox_types::StepId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<aox_types::ToolCallId>,
    pub tool: String,
    pub outcome: crate::event::PolicyOutcome,
    pub mode: aox_types::PermissionMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub signals: Vec<String>,
}

#[derive(Default)]
pub struct PolicyAuditProjection {
    allows: u64,
    asks: u64,
    denies: u64,
    last: Option<Value>,
    by_source: std::collections::BTreeMap<String, u64>,
    entries: Vec<PolicyDecisionEntry>,
}

impl PolicyAuditProjection {
    #[must_use]
    pub fn allows(&self) -> u64 {
        self.allows
    }

    #[must_use]
    pub fn asks(&self) -> u64 {
        self.asks
    }

    #[must_use]
    pub fn denies(&self) -> u64 {
        self.denies
    }

    #[must_use]
    pub fn by_source(&self) -> &std::collections::BTreeMap<String, u64> {
        &self.by_source
    }

    #[must_use]
    pub fn entries(&self) -> &[PolicyDecisionEntry] {
        &self.entries
    }
}

impl Projection for PolicyAuditProjection {
    fn key(&self) -> &str {
        "policy_audit"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn apply(&mut self, event: &SessionEvent) {
        let SessionEventData::PolicyDecided {
            tool,
            outcome,
            mode,
            rule,
            signals,
            call_id,
            turn,
            step,
            source,
        } = &event.data
        else {
            return;
        };
        match outcome {
            crate::event::PolicyOutcome::Allow => self.allows = self.allows.saturating_add(1),
            crate::event::PolicyOutcome::Ask => self.asks = self.asks.saturating_add(1),
            crate::event::PolicyOutcome::Deny => self.denies = self.denies.saturating_add(1),
        }
        let source_key = source
            .clone()
            .unwrap_or_else(|| format!("mode:{}", mode.as_str()));
        *self.by_source.entry(source_key).or_insert(0) += 1;
        let entry = PolicyDecisionEntry {
            seq: event.seq,
            time: event.time,
            turn: *turn,
            step: *step,
            call_id: call_id.clone(),
            tool: tool.clone(),
            outcome: *outcome,
            mode: *mode,
            source: source.clone(),
            rule: rule.clone(),
            signals: signals.clone(),
        };
        if self.entries.len() >= MAX_POLICY_AUDIT_ENTRIES {
            let drain = self.entries.len() - MAX_POLICY_AUDIT_ENTRIES + 1;
            self.entries.drain(..drain);
        }
        self.entries.push(entry);
        self.last = Some(json!({
            "tool": tool,
            "outcome": outcome,
            "mode": mode,
            "source": source,
            "rule": rule,
            "signals": signals,
            "call_id": call_id,
            "turn": turn,
            "step": step,
        }));
    }

    fn snapshot(&self) -> Value {
        json!({
            "allows": self.allows,
            "asks": self.asks,
            "denies": self.denies,
            "by_source": self.by_source,
            "entries": self.entries,
            "last": self.last,
        })
    }
}

/// Folds the live working directory from durable change events. The project
/// origin stays in the session header.
pub struct WorkingDirectoryProjection {
    cwd: String,
}

impl WorkingDirectoryProjection {
    #[must_use]
    pub fn new(cwd: impl Into<String>) -> Self {
        Self { cwd: cwd.into() }
    }

    #[must_use]
    pub fn cwd(&self) -> &str {
        &self.cwd
    }
}

impl Projection for WorkingDirectoryProjection {
    fn key(&self) -> &str {
        "working_directory"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn apply(&mut self, event: &SessionEvent) {
        if let SessionEventData::WorkingDirectoryChanged { cwd } = &event.data {
            self.cwd.clone_from(cwd);
        }
    }

    fn snapshot(&self) -> Value {
        json!({"cwd": self.cwd})
    }
}

const MAX_LIFECYCLE_ENTRIES: usize = 128;

/// Log-derived lifecycle timeline entry for jobs, teams, and schedules.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LifecycleEntry {
    pub seq: EventSeq,
    pub time: i64,
    pub source: String,
    pub action: String,
    pub subject: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Folds `aox.job`, `aox.team`, and `aox.schedule` custom events from the
/// authoritative session log so the timeline survives replay and resume.
#[derive(Default)]
pub struct LifecycleProjection {
    entries: Vec<LifecycleEntry>,
    total: u64,
}

impl LifecycleProjection {
    #[must_use]
    pub fn entries(&self) -> &[LifecycleEntry] {
        &self.entries
    }

    #[must_use]
    pub fn total(&self) -> u64 {
        self.total
    }
}

impl Projection for LifecycleProjection {
    fn key(&self) -> &str {
        "lifecycle"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn apply(&mut self, event: &SessionEvent) {
        let SessionEventData::Custom { type_name, payload } = &event.data else {
            return;
        };
        let Some(source) = (match type_name.as_str() {
            "aox.job" => Some("job"),
            "aox.team" => Some("team"),
            "aox.schedule" => Some("schedule"),
            _ => None,
        }) else {
            return;
        };
        let entry = lifecycle_entry(event.seq, event.time, source, payload);
        self.total = self.total.saturating_add(1);
        if self.entries.len() >= MAX_LIFECYCLE_ENTRIES {
            let drain = self.entries.len() + 1 - MAX_LIFECYCLE_ENTRIES;
            self.entries.drain(..drain);
        }
        self.entries.push(entry);
    }

    fn snapshot(&self) -> Value {
        json!({
            "total": self.total,
            "entries": self.entries,
        })
    }
}

fn lifecycle_entry(seq: EventSeq, time: i64, source: &str, payload: &Value) -> LifecycleEntry {
    let action = payload
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("event")
        .to_string();
    let status = payload
        .get("status")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let subject = match source {
        "job" => payload
            .get("label")
            .or_else(|| payload.get("job_id"))
            .and_then(Value::as_str)
            .unwrap_or("job")
            .to_string(),
        "schedule" => payload
            .get("title")
            .or_else(|| payload.get("schedule_id"))
            .and_then(Value::as_str)
            .unwrap_or("schedule")
            .to_string(),
        "team" => payload
            .get("task_id")
            .or_else(|| payload.get("to"))
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .or_else(|| {
                payload
                    .get("request_id")
                    .and_then(Value::as_u64)
                    .map(|id| format!("request-{id}"))
            })
            .unwrap_or_else(|| "board".to_string()),
        _ => source.to_string(),
    };
    let detail = match source {
        "job" => {
            let mut parts = Vec::new();
            if let Some(kind) = payload.get("kind").and_then(Value::as_str) {
                parts.push(kind.to_string());
            }
            if let Some(code) = payload.get("exit_code").and_then(Value::as_i64) {
                parts.push(format!("exit={code}"));
            }
            if let Some(progress) = payload.get("progress").and_then(Value::as_str) {
                parts.push(progress.to_string());
            }
            (!parts.is_empty()).then(|| parts.join(" · "))
        }
        "team" => {
            let mut parts = Vec::new();
            if let (Some(from), Some(to)) = (
                payload.get("from").and_then(Value::as_str),
                payload.get("to").and_then(Value::as_str),
            ) {
                parts.push(format!("{from} -> {to}"));
            }
            if let Some(owner) = payload.get("owner").and_then(Value::as_str) {
                parts.push(format!("owner={owner}"));
            }
            if let Some(version) = payload.get("version").and_then(Value::as_u64) {
                parts.push(format!("v{version}"));
            }
            (!parts.is_empty()).then(|| parts.join(" · "))
        }
        "schedule" => payload
            .get("scheduled_at_ms")
            .and_then(Value::as_i64)
            .map(|at| format!("at={at}")),
        _ => None,
    };
    LifecycleEntry {
        seq,
        time,
        source: source.to_string(),
        action,
        subject,
        status,
        detail,
    }
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;
    use crate::event::NewSessionEvent;

    #[test]
    fn lifecycle_projection_folds_job_team_and_schedule_events() {
        let mut projection = LifecycleProjection::default();
        let events = [
            SessionEvent::materialize_at(
                NewSessionEvent::new(SessionEventData::Custom {
                    type_name: "aox.job".to_string(),
                    payload: json!({
                        "action": "started",
                        "job_id": "j1",
                        "kind": "shell",
                        "label": "cargo test",
                        "status": "running"
                    }),
                }),
                EventSeq::new(1),
                100,
            ),
            SessionEvent::materialize_at(
                NewSessionEvent::new(SessionEventData::Custom {
                    type_name: "aox.team".to_string(),
                    payload: json!({
                        "action": "task_claimed",
                        "task_id": "t1",
                        "owner": "worker",
                        "version": 2
                    }),
                }),
                EventSeq::new(2),
                200,
            ),
            SessionEvent::materialize_at(
                NewSessionEvent::new(SessionEventData::Custom {
                    type_name: "aox.schedule".to_string(),
                    payload: json!({
                        "action": "created",
                        "schedule_id": "s1",
                        "title": "Check",
                        "status": "active",
                        "scheduled_at_ms": 500
                    }),
                }),
                EventSeq::new(3),
                300,
            ),
            SessionEvent::materialize_at(
                NewSessionEvent::new(SessionEventData::Custom {
                    type_name: "other.custom".to_string(),
                    payload: json!({"action": "ignored"}),
                }),
                EventSeq::new(4),
                400,
            ),
        ];
        for event in &events {
            projection.apply(event);
        }
        assert_eq!(projection.total(), 3);
        assert_eq!(projection.entries().len(), 3);
        assert_eq!(projection.entries()[0].source, "job");
        assert_eq!(projection.entries()[0].subject, "cargo test");
        assert_eq!(projection.entries()[1].source, "team");
        assert_eq!(
            projection.entries()[1].detail.as_deref(),
            Some("owner=worker · v2")
        );
        assert_eq!(projection.entries()[2].source, "schedule");
        assert_eq!(projection.entries()[2].subject, "Check");
    }

    #[test]
    fn d6_policy_audit_projection_records_identity_and_source_breakdown() {
        let mut projection = PolicyAuditProjection::default();
        let ev1 = SessionEvent::materialize_at(
            NewSessionEvent::new(SessionEventData::PolicyDecided {
                tool: "shell".to_string(),
                outcome: crate::event::PolicyOutcome::Ask,
                mode: aox_types::PermissionMode::Auto,
                rule: Some("shell(rm)".to_string()),
                signals: vec!["rule.ask".to_string()],
                call_id: Some(aox_types::ToolCallId::new("c1").unwrap()),
                turn: Some(aox_types::TurnId::new(1)),
                step: Some(aox_types::StepId::new(2)),
                source: Some("rule:project".to_string()),
            }),
            EventSeq::new(1),
            100,
        );
        let ev2 = SessionEvent::materialize_at(
            NewSessionEvent::new(SessionEventData::PolicyDecided {
                tool: "write_file".to_string(),
                outcome: crate::event::PolicyOutcome::Deny,
                mode: aox_types::PermissionMode::Plan,
                rule: Some("plan mode blocks mutations".to_string()),
                signals: vec!["mode:plan".to_string()],
                call_id: Some(aox_types::ToolCallId::new("c2").unwrap()),
                turn: Some(aox_types::TurnId::new(2)),
                step: Some(aox_types::StepId::new(1)),
                source: Some("plan".to_string()),
            }),
            EventSeq::new(2),
            200,
        );
        projection.apply(&ev1);
        projection.apply(&ev2);
        assert_eq!(projection.asks(), 1);
        assert_eq!(projection.denies(), 1);
        assert_eq!(projection.by_source().get("rule:project"), Some(&1));
        assert_eq!(projection.by_source().get("plan"), Some(&1));
        assert_eq!(projection.entries().len(), 2);
        assert_eq!(
            projection.entries()[0]
                .call_id
                .as_ref()
                .map(aox_types::ToolCallId::as_str),
            Some("c1")
        );
        assert_eq!(
            projection.entries()[1].turn,
            Some(aox_types::TurnId::new(2))
        );
    }
}
