//! Native egui GUI skeleton (P6)
#![forbid(unsafe_code)]

/// The future GUI consumes only the shared kernel and core API. Rendering,
/// windowing, and platform integration stay outside this crate for now.
pub use aox_api::CoreHandle;
pub use aox_ui::{HeadlessSurface, SurfaceView, UiSnapshot};
