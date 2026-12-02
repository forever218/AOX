//! One coherent, sequenced view of a session for frontends.
//!
//! Capture order is fixed: the conversation view lock, then the projection
//! registry (catching the registry up from the view), then release both before
//! reading the queue. Reverse or extend this order and the live observer
//! callback can deadlock against `InboxWriter`.

use std::sync::Arc;

use aox_session::{
    ModelSelectionProjection, PermissionProjection, ProjectionRegistry, ProjectionSnapshot,
    RequestHeader, RequestProjection, TodoProjection, TurnEndReason, TurnProjection,
    UsageProjection, WorkingDirectoryProjection,
};
use aox_types::{
    DeliverableView, EventSeq, Message, PermissionMode, TodoItem, TokenUsage,
    WorkspaceChangesSummary,
};

use crate::{
    AgentStatus, ApprovalProjection, ApprovalView, ConversationView, CoreHandle,
    DeliverablesProjection, DiagnosticsView, GoalView, MetricsView, Notice, ProviderCatalogView,
    QuestionProjection, QuestionView, QueueView, RecoveryReport, SelectionView, StatusProjection,
    ToolCardView, WorkspaceChangesProjection,
};

/// Typed projection values captured under the same view/projection locks as
/// the conversation snapshot.
#[derive(Clone, Debug)]
pub struct TypedProjections {
    pub approvals: Vec<ApprovalView>,
    pub pending_approval: Option<ApprovalView>,
    pub question: Option<QuestionView>,
    pub permission: PermissionMode,
    pub working_directory: Option<String>,
    pub todos: Vec<TodoItem>,
    pub deliverables: Vec<DeliverableView>,
    pub workspace_changes: Vec<WorkspaceChangesSummary>,
    pub request: Option<RequestHeader>,
    pub model_selected: Option<aox_session::ModelSelectionRecord>,
    pub model_last_used: Option<aox_session::ModelSelectionRecord>,
    pub model_pending: bool,
    pub usage: TokenUsage,
    pub last_turn_end: Option<TurnEndReason>,
    pub last_error: Option<Notice>,
}

impl Default for TypedProjections {
    fn default() -> Self {
        Self {
            approvals: Vec::new(),
            pending_approval: None,
            question: None,
            permission: PermissionMode::Default,
            working_directory: None,
            todos: Vec::new(),
            deliverables: Vec::new(),
            workspace_changes: Vec::new(),
            request: None,
            model_selected: None,
            model_last_used: None,
            model_pending: false,
            usage: TokenUsage::default(),
            last_turn_end: None,
            last_error: None,
        }
    }
}

impl TypedProjections {
    fn capture(registry: &ProjectionRegistry) -> Self {
        let approvals = registry
            .projection::<ApprovalProjection>("approvals")
            .map_or_else(Vec::new, ApprovalProjection::views);
        let pending_approval = registry
            .projection::<ApprovalProjection>("approvals")
            .and_then(ApprovalProjection::last);
        let question = registry
            .projection::<QuestionProjection>("questions")
            .and_then(QuestionProjection::pending);
        let permission = registry
            .projection::<PermissionProjection>("permission")
            .map_or(PermissionMode::Default, PermissionProjection::mode);
        let working_directory = registry
            .projection::<WorkingDirectoryProjection>("working_directory")
            .map(|projection| projection.cwd().to_string());
        let todos = registry
            .projection::<TodoProjection>("todos")
            .map_or_else(Vec::new, |projection| projection.todos().to_vec());
        let deliverables = registry
            .projection::<DeliverablesProjection>("deliverables")
            .map_or_else(Vec::new, |projection| projection.deliveries().to_vec());
        let workspace_changes = registry
            .projection::<WorkspaceChangesProjection>("workspace_changes")
            .map_or_else(Vec::new, |projection| projection.turns().to_vec());
        let request = registry
            .projection::<RequestProjection>("request")
            .and_then(|projection| projection.header().cloned());
        let model = registry.projection::<ModelSelectionProjection>("model_selection");
        let model_selected = model.and_then(|projection| projection.selected().cloned());
        let model_last_used = model.and_then(|projection| projection.last_used().cloned());
        let model_pending = model.is_some_and(ModelSelectionProjection::pending);
        let usage = registry
            .projection::<UsageProjection>("usage")
            .map_or_else(TokenUsage::default, UsageProjection::total);
        let last_turn_end = registry
            .projection::<TurnProjection>("turn")
            .and_then(|projection| projection.last_end().cloned());
        let last_error = registry
            .projection::<StatusProjection>("status")
            .and_then(|projection| projection.last_error().cloned());
        Self {
            approvals,
            pending_approval,
            question,
            permission,
            working_directory,
            todos,
            deliverables,
            workspace_changes,
            request,
            model_selected,
            model_last_used,
            model_pending,
            usage,
            last_turn_end,
            last_error,
        }
    }
}

#[derive(Clone, Debug)]
pub struct CoreSnapshot {
    pub as_of_seq: EventSeq,
    pub conversation: ConversationView,
    pub projections: ProjectionSnapshot,
    pub typed: TypedProjections,
    pub diagnostics: DiagnosticsView,
    pub metrics: MetricsView,
    pub queue: QueueView,
    pub status: AgentStatus,
    pub goal: Option<GoalView>,
    pub selection: SelectionView,
    pub catalog: Option<ProviderCatalogView>,
    pub recovery: RecoveryReport,
    /// Set when the live conversation view is poisoned; the rest of the
    /// snapshot remains readable.
    pub broken: Option<Notice>,
}

impl CoreHandle {
    /// Captures one coherent snapshot. The conversation and projection
    /// registry are read under the documented view -> projections order and
    /// released before queue or status reads.
    #[must_use]
    pub fn snapshot(&self) -> CoreSnapshot {
        let (as_of_seq, typed, projections, messages, tool_cards, last_turn_end, broken) = {
            let mut slot = self
                .view
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut registry = self
                .projections
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Ok(session_view) = &*slot {
                crate::catch_up_projections(session_view, &mut registry);
            }
            let typed = TypedProjections::capture(&registry);
            let (messages, tool_cards) = match &mut *slot {
                Ok(session_view) => (session_view.messages(), session_view.cards()),
                Err(_) => (
                    Arc::new(Vec::<Message>::new()),
                    Arc::new(Vec::<ToolCardView>::new()),
                ),
            };
            let broken = match &*slot {
                Ok(_) => None,
                Err(notice) => Some(notice.clone()),
            };
            let last_turn_end = typed.last_turn_end.clone();
            (
                registry.as_of_seq(),
                typed,
                registry.snapshot(),
                messages,
                tool_cards,
                last_turn_end,
                broken,
            )
        };
        let queue = self.queue().unwrap_or_default();
        let status = self.status();
        let goal = self.goal();
        let pending_value = self
            .pending_selection
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let degraded = self
            .selection
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .degraded
            .clone();
        let selection = SelectionView {
            selected: pending_value
                .clone()
                .or_else(|| typed.model_selected.clone()),
            last_used: typed.model_last_used.clone(),
            pending: typed.model_pending
                || pending_value
                    .as_ref()
                    .is_some_and(|value| typed.model_selected.as_ref() != Some(value)),
            degraded,
        };
        let conversation = ConversationView {
            session_id: self.session_id,
            messages,
            status,
            last_error: typed.last_error.clone(),
            last_turn_end,
            queued_inputs: queue.len(),
            usage: typed.usage,
            tool_cards,
            pending_approval: typed.pending_approval.clone(),
            pending_question: typed.question.clone(),
            goal: goal.clone(),
        };
        CoreSnapshot {
            as_of_seq,
            conversation,
            projections,
            typed,
            diagnostics: self.diagnostics(),
            metrics: self.metrics(),
            queue,
            status,
            goal,
            selection,
            catalog: self.provider_catalog(),
            recovery: self.initial_recovery(),
            broken,
        }
    }
}
