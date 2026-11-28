//! Session event model, surface derivation, and projections.
#![forbid(unsafe_code)]

mod derive;
mod digest;
mod event;
mod projection;
mod store;
mod surface;

pub use derive::{
    derive_messages, try_derive_messages, try_derive_surface, DeriveError, SurfaceCache, SurfaceRow,
};
pub use digest::{system_digest, tools_digest};
pub use event::{
    InboxOutcome, InboxTarget, NewSessionEvent, RequestContext, RequestHeader, RequestHeaderReason,
    SessionEvent, SessionEventData, StreamRecord, StreamRecordKind, TurnEndReason,
};
pub use projection::{
    EventCountProjection, InboxProjection, InboxState, MessageCountProjection,
    PermissionProjection, Projection, ProjectionRegistry, ProjectionSnapshot, RequestProjection,
    TodoProjection, TurnProjection, UsageProjection,
};
pub use store::{
    Access, PrunePreview, SessionHandle, SessionHeader, SessionOrigin, SessionStore,
    SessionSummary, StoreError, CURRENT_FORMAT_VERSION,
};
pub use surface::{SurfaceIntent, SurfaceOp};
