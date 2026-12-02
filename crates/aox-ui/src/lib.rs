//! Renderer-free UI kernel.
//!
//! The kernel owns transient UI state shared by the TUI, a future GUI, and
//! headless adapters: the overlay stack, list and picker selection, composer
//! text, and shared preferences. It defines semantic intents but no rendering
//! types and no provider/model literals.
//!
//! Renderers own focus, hover, viewport, layout rectangles, hit maps, cursor
//! placement, and drawn cells.

#![forbid(unsafe_code)]

pub mod action;
pub mod activity;
pub mod component;
pub mod composer;
pub mod controller;
pub mod focus;
pub mod frontend;
pub mod headless;
pub mod host;
pub mod intent;
pub mod list;
pub mod model_picker;
pub mod notice;
pub mod overlay;
pub mod picker;
pub mod preferences;
pub mod snapshot;
pub mod surface;
pub mod view;

pub use action::{ActionDescriptor, ActionId, ActionPayload, ActionRef};
pub use activity::{ActivityTab, ExtensionTab};
pub use component::{
    ButtonModel, ConfirmModel, DialogModel, TableColumn, TableModel, TabsModel, ToastLevel,
    ToastModel,
};
pub use composer::{ComposerState, SubmitPriority};
pub use controller::{EventPoll, UiController};
pub use focus::{
    FocusChange, FocusError, FocusId, FocusManager, FocusRole, FocusScope, FocusScopeId,
    FocusScopeKind, FocusTarget, RestorePolicy,
};
pub use frontend::{FrontendError, FrontendLease, FrontendRegistry, FrontendRole};
pub use headless::{HeadlessSurface, SurfaceView};
pub use host::{Attention, ComposerDraft, SessionsView, UiHost};
pub use intent::{UiError, UiIntent, UiOutcome};
pub use list::{ListId, ListModel};
pub use notice::{NoticeCenter, NoticeItem, NoticeLevel};
pub use overlay::{OverlayEntry, OverlayId, OverlayKind, OverlayStack};
pub use picker::{PickerId, PickerModel};
pub use preferences::{RecentRoute, UiPreferences};
pub use snapshot::UiSnapshot;
pub use surface::Surface;
pub use view::ViewAction;
