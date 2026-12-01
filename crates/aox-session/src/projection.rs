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

fn record_from_header(header: &RequestHeader) -> ModelSelectionRecord {
    header.route.as_ref().map_or_else(
        || ModelSelectionRecord {
            provider_id: header.provider.clone(),
            provider_kind: header.provider.clone(),
            model_key: header.model.clone(),
            upstream_model: header.model.clone(),
            reasoning_effort: header
                .params
                .get("reasoning_effort")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
        },
        |route| ModelSelectionRecord {
            provider_id: route.provider_id.clone(),
            provider_kind: route.provider_kind.clone(),
            model_key: route.model_key.clone(),
            upstream_model: route.upstream_model.clone(),
            reasoning_effort: route.reasoning_effort.clone(),
        },
    )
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
                self.last_header = Some((event.seq, record_from_header(header)));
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
#[derive(Default)]
pub struct PolicyAuditProjection {
    allows: u64,
    asks: u64,
    denies: u64,
    last: Option<Value>,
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
        } = &event.data
        else {
            return;
        };
        match outcome {
            crate::event::PolicyOutcome::Allow => self.allows = self.allows.saturating_add(1),
            crate::event::PolicyOutcome::Ask => self.asks = self.asks.saturating_add(1),
            crate::event::PolicyOutcome::Deny => self.denies = self.denies.saturating_add(1),
        }
        self.last = Some(json!({
            "tool": tool,
            "outcome": outcome,
            "mode": mode,
            "rule": rule,
            "signals": signals,
        }));
    }

    fn snapshot(&self) -> Value {
        json!({
            "allows": self.allows,
            "asks": self.asks,
            "denies": self.denies,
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
