//! Session event model, surface derivation, and projections.
#![forbid(unsafe_code)]

mod assembler;
mod chain;
mod derive;
mod digest;
mod event;
mod normalize;
mod projection;
mod resume;
mod store;
mod surface;

pub use assembler::{assemble_rows, RequestAssembler};
pub use chain::{ChainLink, SessionChain};
pub use derive::{
    derive_messages, try_derive_messages, try_derive_surface, DeriveError, SurfaceCache, SurfaceRow,
};
pub use digest::{system_digest, text_digest, tools_digest};
pub use event::{
    ContextItemKind, ContextItemRecord, InboxOutcome, InboxTarget, ModelRoute,
    ModelSelectionRecord, NewSessionEvent, PolicyOutcome, RequestContext, RequestHeader,
    RequestHeaderReason, SelectionReason, SelectionSource, SessionEvent, SessionEventData,
    StreamRecord, StreamRecordKind, ToolSetChange, TurnEndReason,
};
pub use normalize::normalize_for_request;
pub use projection::{
    EventCountProjection, InboxProjection, InboxState, LifecycleEntry, LifecycleProjection,
    MessageCountProjection, ModelSelectionProjection, PermissionProjection, PolicyAuditProjection,
    Projection, ProjectionRegistry, ProjectionSnapshot, RequestProjection, TodoProjection,
    TurnProjection, UsageProjection, WorkingDirectoryProjection,
};
pub use resume::{continuation_message, resume_state, ResumeState, CONTINUATION_TEXT};
pub use store::{
    Access, PrunePreview, SessionHandle, SessionHeader, SessionOrigin, SessionStore,
    SessionSummary, StoreError, CURRENT_FORMAT_VERSION,
};
pub use surface::{SurfaceIntent, SurfaceOp};

/// The latest durable route, falling back to the latest request header.
#[must_use]
pub fn session_model_selection(events: &[SessionEvent]) -> Option<ModelSelectionRecord> {
    events.iter().rev().find_map(|event| match &event.data {
        SessionEventData::ModelSelectionChanged { to, .. } => Some(to.clone()),
        SessionEventData::RequestHeader { header, .. } => {
            Some(ModelSelectionRecord::from_header(header))
        }
        _ => None,
    })
}

/// Returns the latest durable working directory, falling back to the origin.
#[must_use]
pub fn session_working_directory(header: &SessionHeader, events: &[SessionEvent]) -> String {
    events
        .iter()
        .rev()
        .find_map(|event| match &event.data {
            SessionEventData::WorkingDirectoryChanged { cwd } => Some(cwd.clone()),
            _ => None,
        })
        .unwrap_or_else(|| header.cwd.clone())
}

/// Returns the latest durable additional-directory list.
#[must_use]
pub fn session_additional_directories(events: &[SessionEvent]) -> Vec<String> {
    events
        .iter()
        .rev()
        .find_map(|event| match &event.data {
            SessionEventData::AdditionalDirectoriesChanged { roots } => Some(roots.clone()),
            _ => None,
        })
        .unwrap_or_default()
}
