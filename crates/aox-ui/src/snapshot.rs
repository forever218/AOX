//! One renderer-facing snapshot. The controller fills it from core getters,
//! projections, and the latest conversation view; renderers never read
//! mutable session state directly.

use std::collections::BTreeMap;

use aox_api::{
    AgentStatus, ConversationView, DiagnosticsView, GoalView, MetricsView, Notice,
    ProjectionSnapshot, ProviderCatalogView, QueueView, RecoveryReport, SelectionView,
};
use aox_types::{EventSeq, SessionId};

#[derive(Clone, Debug)]
pub struct UiSnapshot {
    pub as_of_seq: EventSeq,
    pub session_id: Option<SessionId>,
    pub conversation: Option<ConversationView>,
    pub projections: ProjectionSnapshot,
    pub diagnostics: DiagnosticsView,
    pub status: AgentStatus,
    pub metrics: MetricsView,
    pub queue: Option<QueueView>,
    pub goal: Option<GoalView>,
    pub recovery: RecoveryReport,
    pub catalog: Option<ProviderCatalogView>,
    pub selection: SelectionView,
    pub notices: Vec<Notice>,
}

impl Default for UiSnapshot {
    fn default() -> Self {
        Self {
            as_of_seq: EventSeq::default(),
            session_id: None,
            conversation: None,
            projections: ProjectionSnapshot {
                as_of_seq: EventSeq::default(),
                values: BTreeMap::new(),
            },
            diagnostics: DiagnosticsView::default(),
            status: AgentStatus::Idle,
            metrics: MetricsView::default(),
            queue: None,
            goal: None,
            recovery: RecoveryReport::default(),
            catalog: None,
            selection: SelectionView::default(),
            notices: Vec::new(),
        }
    }
}
