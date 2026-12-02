//! Headless surface adapter for a future GUI and for contract tests. It owns
//! no geometry: renderers consume `SurfaceView` and send `UiIntent`s.

use serde::{Deserialize, Serialize};

use crate::focus::{scope_for_overlay, FocusId, FocusManager, FocusRole, FocusScope, FocusTarget};
use crate::overlay::OverlayStack;
use crate::surface::Surface;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SurfaceView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<Surface>,
    pub stack: Vec<Surface>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused: Option<FocusId>,
    pub unread_notices: usize,
    pub pending_approval: bool,
    pub pending_question: bool,
}

impl SurfaceView {
    #[must_use]
    pub fn from_parts(
        overlays: &OverlayStack,
        focus: Option<&FocusManager>,
        unread_notices: usize,
        pending_approval: bool,
        pending_question: bool,
    ) -> Self {
        let stack = overlays
            .iter()
            .filter_map(|entry| Surface::from_id(entry.id.as_str()))
            .collect();
        let active = overlays
            .top()
            .and_then(|entry| Surface::from_id(entry.id.as_str()));
        Self {
            active,
            stack,
            focused: focus.and_then(|focus| focus.active().cloned()),
            unread_notices,
            pending_approval,
            pending_question,
        }
    }
}

/// An overlay and focus model without a renderer. Opening a surface mirrors
/// the TUI: the surface enters the shared priority stack and opens a modal
/// focus scope with one pane target.
pub struct HeadlessSurface {
    overlays: OverlayStack,
    focus: FocusManager,
}

impl HeadlessSurface {
    #[must_use]
    pub fn new(shell: FocusScope) -> Self {
        let initial = shell.initial.clone();
        let mut focus = FocusManager::new(shell);
        if let Some(initial) = initial {
            let _ = focus.focus(&initial);
        }
        Self {
            overlays: OverlayStack::new(),
            focus,
        }
    }

    pub fn open(&mut self, surface: Surface) {
        self.overlays.open(surface.id(), surface.kind());
        let scope_id = scope_for_overlay(&surface.overlay_id());
        if self.focus.scope(&scope_id).is_some() {
            return;
        }
        let target = FocusTarget::new(format!("{}.main", surface.id()), FocusRole::Pane);
        let _ = self.focus.open_scope(
            FocusScope::new(scope_id, crate::focus::FocusScopeKind::Modal)
                .with_targets(vec![target]),
        );
    }

    pub fn close(&mut self, surface: Surface) {
        self.overlays.close(&surface.overlay_id());
        let scope_id = scope_for_overlay(&surface.overlay_id());
        if self.focus.scope(&scope_id).is_some() {
            self.focus.close_scope(&scope_id);
        }
    }

    #[must_use]
    pub fn view(
        &self,
        unread_notices: usize,
        pending_approval: bool,
        pending_question: bool,
    ) -> SurfaceView {
        SurfaceView::from_parts(
            &self.overlays,
            Some(&self.focus),
            unread_notices,
            pending_approval,
            pending_question,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::focus::FocusScopeKind;

    fn shell() -> FocusScope {
        FocusScope::new("shell", FocusScopeKind::Shell)
            .with_targets(vec![FocusTarget::new("shell.composer", FocusRole::Editor)])
            .with_initial("shell.composer")
    }

    #[test]
    fn opening_and_closing_mirror_the_stack_and_focus() {
        let mut headless = HeadlessSurface::new(shell());
        headless.open(Surface::Settings);
        let view = headless.view(0, false, false);
        assert_eq!(view.active, Some(Surface::Settings));
        assert_eq!(view.stack, vec![Surface::Settings]);
        assert_eq!(
            view.focused.as_ref().map(FocusId::as_str),
            Some("settings.main")
        );
        headless.open(Surface::Activity);
        let view = headless.view(0, false, false);
        assert_eq!(view.active, Some(Surface::Activity));
        headless.close(Surface::Activity);
        let view = headless.view(0, false, false);
        assert_eq!(view.active, Some(Surface::Settings));
        assert_eq!(
            view.focused.as_ref().map(FocusId::as_str),
            Some("settings.main")
        );
        headless.close(Surface::Settings);
        assert_eq!(
            headless
                .view(0, false, false)
                .focused
                .as_ref()
                .map(FocusId::as_str),
            Some("shell.composer")
        );
    }
}
