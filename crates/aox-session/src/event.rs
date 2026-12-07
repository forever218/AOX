use std::collections::BTreeSet;

use aox_types::{
    redact_secrets, redact_value, AbortReason, ApprovalId, ApprovalOutcome, ApprovalRequest,
    ContentBlock, EventSeq, GoalChange, Message, PermissionMode, PresentedFile, StepId, TodoItem,
    TokenUsage, ToolCallId, ToolResult, TurnId, WorkspaceChangesSummary,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::surface::SurfaceIntent;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum SessionEventData {
    TurnStart {
        turn: TurnId,
    },
    TurnEnd {
        turn: TurnId,
        reason: TurnEndReason,
    },
    StepStart {
        turn: TurnId,
        step: StepId,
    },
    StepEnd {
        turn: TurnId,
        step: StepId,
    },
    UserMessage {
        message: Message,
    },
    DeveloperMessage {
        turn: TurnId,
        step: StepId,
        message: Message,
        /// The request header whose tool declarations define additions; set
        /// whenever `tool_changes` is present.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        header_seq: Option<EventSeq>,
        /// Typed tool-set change carried by this developer message.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_changes: Option<ToolSetChange>,
    },
    SystemMessage {
        turn: TurnId,
        step: StepId,
        message: Message,
    },
    AssistantMessage {
        turn: TurnId,
        step: StepId,
        message: Message,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<TokenUsage>,
        #[serde(default)]
        interrupted: bool,
    },
    AssistantAttempt {
        turn: TurnId,
        step: StepId,
        stream: Vec<StreamRecord>,
    },
    AssistantReplayState {
        turn: TurnId,
        step: StepId,
        state: Value,
    },
    ToolCall {
        turn: TurnId,
        step: StepId,
        call_id: ToolCallId,
        name: String,
        arguments: String,
    },
    ToolStarted {
        turn: TurnId,
        step: StepId,
        call_id: ToolCallId,
    },
    ToolResult {
        turn: TurnId,
        step: StepId,
        result: ToolResult,
    },
    ToolResultPruned {
        turn: TurnId,
        step: StepId,
        result: ToolResult,
    },
    /// A durable aggregate-budget replacement of an already logged tool
    /// result. The surface intent names the replaced event.
    ToolResultReplaced {
        turn: TurnId,
        step: StepId,
        result: ToolResult,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    TodoWrite {
        todos: Vec<TodoItem>,
    },
    RequestHeader {
        header: RequestHeader,
        reason: RequestHeaderReason,
    },
    RequestContext {
        context: RequestContext,
    },
    /// A durable model-visible context snapshot. The message is the single meta
    /// user message; `items` is the cumulative ledger used to compute the next
    /// delta without a second store.
    ContextSnapshot {
        message: Message,
        items: Vec<ContextItemRecord>,
    },
    CompactionStart {
        turn: TurnId,
    },
    CompactionSummary {
        summary: Vec<ContentBlock>,
        shadowed: Vec<EventSeq>,
        tokens: u64,
        /// Retained tail boundaries, `[first_kept, last_kept]`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        preserved_range: Vec<EventSeq>,
        /// Deferred tools discovered in the summarized span; re-admitted on
        /// the next turn so a checkpoint does not lose them.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        discovered_tools: Vec<String>,
    },
    CompactionEnd {
        turn: TurnId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        /// Usage of the summary request, included in the session usage total.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<aox_types::TokenUsage>,
    },
    ApprovalAsked {
        request: ApprovalRequest,
    },
    ApprovalDecided {
        id: ApprovalId,
        outcome: ApprovalOutcome,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rule: Option<String>,
    },
    InboxSpliced {
        target: InboxTarget,
        start: usize,
        #[serde(default, skip_serializing_if = "is_zero")]
        removed: usize,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        inserted: Vec<Message>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        outcome: Option<InboxOutcome>,
    },
    SessionEndSeed {
        inherited: bool,
    },
    /// The live working directory. The session header keeps the project origin.
    WorkingDirectoryChanged {
        cwd: String,
    },
    /// Additional directories granted workspace access. The full list is
    /// recorded, so folding takes the latest event rather than replaying edits.
    AdditionalDirectoriesChanged {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        roots: Vec<String>,
    },
    /// One complete goal snapshot or a revisioned clear tombstone. Goal state
    /// is model-visible through goal tools and continuation prompts, so the
    /// payload is stored verbatim.
    GoalChange {
        change: GoalChange,
    },
    /// The durable permission mode. On resume this overrides the configured
    /// mode, so a runtime switch survives a restart.
    PermissionModeChanged {
        mode: PermissionMode,
        /// The mode to restore after plan mode when this event enters it.
        /// Absent on old logs and on transitions that do not need it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        previous: Option<PermissionMode>,
    },
    /// A durable session model selection. Pendingness is derived: a selection
    /// newer than the latest request header that used it has not been applied.
    ModelSelectionChanged {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<ModelSelectionRecord>,
        to: ModelSelectionRecord,
        reason: SelectionReason,
        source: SelectionSource,
    },
    /// An automatic policy decision that produced no approval prompt.
    PolicyDecided {
        tool: String,
        outcome: PolicyOutcome,
        mode: PermissionMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rule: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        signals: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_id: Option<ToolCallId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<TurnId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        step: Option<StepId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<String>,
    },
    /// Files declared by a successful `present` call. Client-only; never
    /// enters the model surface.
    DeliverablePresented {
        turn: TurnId,
        call_id: ToolCallId,
        files: Vec<PresentedFile>,
    },
    /// Files changed during the turn by the agent's `write_file` and
    /// `edit_file` calls. Client-only; never enters the model surface.
    WorkspaceChanges {
        summary: WorkspaceChangesSummary,
    },
    Custom {
        type_name: String,
        payload: Value,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InboxTarget {
    NextTurn,
    NextStep,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboxOutcome {
    Canceled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyOutcome {
    Allow,
    Ask,
    Deny,
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TurnEndReason {
    Completed,
    Interrupted,
    Aborted { reason: AbortReason },
    Blocked { reason: String },
    Error { code: String, message: String },
    MaxTokens,
    MaxSteps,
    MaxTurns,
    Forked,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamRecordKind {
    Text,
    Reasoning,
    ToolCall,
    Usage,
    Finish,
    Error,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StreamRecord {
    pub kind: StreamRecordKind,
    pub data: Value,
}

/// A durable model selection with the route identity needed to replay it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelSelectionRecord {
    pub provider_id: String,
    pub provider_kind: String,
    pub model_key: String,
    pub upstream_model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
}

impl ModelSelectionRecord {
    /// Synthesizes a record from a request header. Logs written before route
    /// records existed use the legacy `provider`/`model` pair as identity.
    #[must_use]
    pub fn from_header(header: &RequestHeader) -> Self {
        header.route.as_ref().map_or_else(
            || Self {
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
            |route| Self {
                provider_id: route.provider_id.clone(),
                provider_kind: route.provider_kind.clone(),
                model_key: route.model_key.clone(),
                upstream_model: route.upstream_model.clone(),
                reasoning_effort: route.reasoning_effort.clone(),
            },
        )
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectionReason {
    User,
    Profile,
    Resume,
    Migration,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectionSource {
    Tui,
    Gui,
    Sdk,
    Acp,
    Config,
}

/// The catalog route a request used. Old logs carry only `provider`/`model`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelRoute {
    pub provider_id: String,
    pub provider_kind: String,
    pub model_key: String,
    pub upstream_model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<aox_types::ModelPrice>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RequestHeader {
    pub provider: String,
    pub model: String,
    /// Route identity for named providers; absent on old logs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<ModelRoute>,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub params: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_digest: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tools_digest: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_schemas: Vec<aox_types::ToolSchema>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestHeaderReason {
    Initial,
    ToolsChanged,
    SystemChanged,
    ParamsChanged,
    Retry,
    Compaction,
}

impl RequestHeaderReason {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Initial => "initial",
            Self::ToolsChanged => "tools_changed",
            Self::SystemChanged => "system_changed",
            Self::ParamsChanged => "params_changed",
            Self::Retry => "retry",
            Self::Compaction => "compaction",
        }
    }
}

/// Tool names added to and removed from a route's request declarations. A
/// retained name whose schema changed is not a set change.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ToolSetChange {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<String>,
}

impl ToolSetChange {
    #[must_use]
    pub fn between(
        previous: &[aox_types::ToolSchema],
        current: &[aox_types::ToolSchema],
    ) -> Option<Self> {
        let previous_names = previous
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<BTreeSet<_>>();
        let current_names = current
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<BTreeSet<_>>();
        let added = current
            .iter()
            .filter(|tool| !previous_names.contains(tool.name.as_str()))
            .map(|tool| tool.name.clone())
            .collect::<Vec<_>>();
        let removed = previous
            .iter()
            .filter(|tool| !current_names.contains(tool.name.as_str()))
            .map(|tool| tool.name.clone())
            .collect::<Vec<_>>();
        (!added.is_empty() || !removed.is_empty()).then_some(Self { added, removed })
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RequestContext {
    pub provider: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
}

/// The kind of a durable context item. Kinds group items in the rendered
/// snapshot and make removals attributable.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextItemKind {
    Instruction,
    Fact,
    Tool,
    Skill,
    McpServer,
}

/// One announced context item: its stable name, kind, and a digest of the full
/// item text before any budget truncation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ContextItemRecord {
    pub name: String,
    pub kind: ContextItemKind,
    pub digest: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionEvent {
    pub seq: EventSeq,
    pub time: i64,
    pub data: SessionEventData,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<SurfaceIntent>,
    #[serde(default)]
    pub ignorable: bool,
}

impl SessionEvent {
    #[must_use]
    pub fn materialize(input: NewSessionEvent, seq: EventSeq) -> Self {
        Self::materialize_at(input, seq, now_millis())
    }

    #[must_use]
    pub fn materialize_at(input: NewSessionEvent, seq: EventSeq, time: i64) -> Self {
        let mut data = input.data;
        redact_event_data(&mut data);
        Self {
            seq,
            time,
            data,
            surface: input.surface,
            ignorable: input.ignorable,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NewSessionEvent {
    pub data: SessionEventData,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<SurfaceIntent>,
    #[serde(default)]
    pub ignorable: bool,
}

impl NewSessionEvent {
    #[must_use]
    pub fn new(data: SessionEventData) -> Self {
        Self {
            data,
            surface: None,
            ignorable: false,
        }
    }

    #[must_use]
    pub fn visible(data: SessionEventData) -> Self {
        Self::new(data).with_surface(SurfaceIntent::append())
    }

    #[must_use]
    pub fn with_surface(mut self, surface: SurfaceIntent) -> Self {
        self.surface = Some(surface);
        self
    }

    #[must_use]
    pub fn replace(data: SessionEventData, start: EventSeq, end: EventSeq) -> Self {
        Self::new(data).with_surface(SurfaceIntent::replace(start, end))
    }

    #[must_use]
    pub fn ignorable(mut self) -> Self {
        self.ignorable = true;
        self
    }
}

fn redact_event_data(data: &mut SessionEventData) {
    use SessionEventData as Data;
    match data {
        Data::RequestHeader { header, .. } => redact_value(&mut header.params),
        Data::CompactionEnd { error, .. } => {
            if let Some(error) = error {
                *error = redact_secrets(error);
            }
        }
        Data::ApprovalAsked { request } => {
            request.reason = redact_secrets(&request.reason);
            if let Some(preview) = &mut request.input_preview {
                redact_value(preview);
            }
        }
        Data::TurnEnd { reason, .. } => match reason {
            TurnEndReason::Blocked { reason } => *reason = redact_secrets(reason),
            TurnEndReason::Error { message, .. } => *message = redact_secrets(message),
            _ => {}
        },
        // The rule is derived from tool input and may embed a command with a
        // credential, so it is not conversation content and must be redacted.
        Data::ApprovalDecided { rule, .. } => {
            if let Some(rule) = rule {
                *rule = redact_secrets(rule);
            }
        }
        Data::PolicyDecided {
            tool,
            rule: rule_opt,
            ..
        } => {
            *tool = redact_secrets(tool);
            if let Some(rule) = rule_opt {
                *rule = redact_secrets(rule);
            }
        }
        // Failed-attempt stream records are diagnostics; text and reasoning
        // records stay verbatim because they are model-visible.
        Data::AssistantAttempt { stream, .. } => {
            for record in stream {
                if record.kind == StreamRecordKind::Error {
                    redact_value(&mut record.data);
                }
            }
        }
        // Descriptions are host-facing text, not conversation content. Paths
        // stay verbatim because clients open them.
        Data::DeliverablePresented { files, .. } => {
            for file in files {
                if let Some(description) = &mut file.description {
                    *description = redact_secrets(description);
                }
            }
        }
        Data::Custom { payload, .. } => redact_value(payload),
        Data::TurnStart { .. }
        | Data::ContextSnapshot { .. }
        | Data::StepStart { .. }
        | Data::StepEnd { .. }
        | Data::RequestContext { .. }
        | Data::CompactionStart { .. }
        | Data::SessionEndSeed { .. }
        | Data::UserMessage { .. }
        | Data::DeveloperMessage { .. }
        | Data::SystemMessage { .. }
        | Data::AssistantMessage { .. }
        | Data::AssistantReplayState { .. }
        | Data::ToolCall { .. }
        | Data::ToolStarted { .. }
        | Data::ToolResult { .. }
        | Data::ToolResultPruned { .. }
        | Data::ToolResultReplaced { .. }
        | Data::TodoWrite { .. }
        | Data::InboxSpliced { .. }
        | Data::CompactionSummary { .. }
        | Data::WorkingDirectoryChanged { .. }
        | Data::AdditionalDirectoriesChanged { .. }
        | Data::GoalChange { .. }
        | Data::WorkspaceChanges { .. }
        | Data::PermissionModeChanged { .. }
        | Data::ModelSelectionChanged { .. } => {}
    }
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use aox_types::{Message, StepId, TurnId};

    fn developer(changes: Option<ToolSetChange>, header_seq: Option<EventSeq>) -> SessionEventData {
        SessionEventData::DeveloperMessage {
            turn: TurnId::new(1),
            step: StepId::new(2),
            message: Message::developer("tools changed"),
            header_seq,
            tool_changes: changes,
        }
    }

    #[test]
    fn developer_messages_round_trip_tool_changes() {
        let changes = ToolSetChange {
            added: vec!["fetch".to_string()],
            removed: vec!["search".to_string()],
        };
        let data = developer(Some(changes.clone()), Some(EventSeq::new(7)));
        let value = serde_json::to_value(&data).unwrap();
        let back: SessionEventData = serde_json::from_value(value).unwrap();
        let SessionEventData::DeveloperMessage {
            header_seq,
            tool_changes,
            ..
        } = back
        else {
            panic!("not a developer message");
        };
        assert_eq!(header_seq, Some(EventSeq::new(7)));
        assert_eq!(tool_changes, Some(changes));
    }

    #[test]
    fn earlier_developer_messages_without_changes_still_deserialize() {
        let data = developer(None, None);
        let mut value = serde_json::to_value(&data).unwrap();
        let object = value["data"].as_object_mut().unwrap();
        object.remove("header_seq");
        object.remove("tool_changes");
        let back: SessionEventData = serde_json::from_value(value).unwrap();
        let SessionEventData::DeveloperMessage {
            header_seq,
            tool_changes,
            ..
        } = back
        else {
            panic!("not a developer message");
        };
        assert_eq!(header_seq, None);
        assert_eq!(tool_changes, None);
    }

    #[test]
    fn schema_changes_to_a_retained_name_are_not_a_set_change() {
        let first = aox_types::ToolSchema::new("search", "one", serde_json::json!({}));
        let second = aox_types::ToolSchema::new("search", "two", serde_json::json!({}));
        assert_eq!(ToolSetChange::between(&[first], &[second]), None);
    }

    #[test]
    fn presentation_events_are_client_only_and_redact_descriptions() {
        let event = SessionEvent::materialize_at(
            NewSessionEvent::new(SessionEventData::DeliverablePresented {
                turn: TurnId::new(1),
                call_id: aox_types::ToolCallId::new("call-present").unwrap(),
                files: vec![aox_types::PresentedFile {
                    path: "E:/work/report.md".to_string(),
                    description: Some("token sk-abc123".to_string()),
                }],
            }),
            EventSeq::new(1),
            1,
        );
        assert!(event.surface.is_none());
        let SessionEventData::DeliverablePresented { files, .. } = &event.data else {
            panic!("not a delivery");
        };
        assert_eq!(files[0].path, "E:/work/report.md");
        assert!(!files[0].description.as_deref().unwrap().contains("abc123"));

        let summary = aox_types::WorkspaceChangesSummary {
            turn: TurnId::new(1),
            cwd: "E:/work".to_string(),
            files: vec![aox_types::WorkspaceChangedFile {
                path: "report.md".to_string(),
                display: "report.md".to_string(),
                added: 2,
                deleted: 1,
                binary: false,
                oversized: false,
            }],
            total: 1,
            added: 2,
            deleted: 1,
        };
        let event = SessionEvent::materialize_at(
            NewSessionEvent::new(SessionEventData::WorkspaceChanges {
                summary: summary.clone(),
            }),
            EventSeq::new(2),
            2,
        );
        assert!(event.surface.is_none());
        let value = serde_json::to_value(&event).unwrap();
        let back: SessionEvent = serde_json::from_value(value).unwrap();
        let SessionEventData::WorkspaceChanges { summary: back } = back.data else {
            panic!("not a change summary");
        };
        assert_eq!(back, summary);
    }
}
