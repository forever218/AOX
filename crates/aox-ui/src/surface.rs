//! Named surfaces in one priority order. Renderers draw the top entry and
//! route input to the top blocking entry; the order is shared so render and
//! input cannot disagree.

use crate::overlay::{OverlayId, OverlayKind};

/// Listed from highest priority (top of the stack) to lowest.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum Surface {
    Approval,
    Question,
    DirectoryPicker,
    Sessions,
    ModelPicker,
    Providers,
    Palette,
    Queue,
    Discover,
    Mcp,
    Plugins,
    Settings,
    Diagnostics,
    Tasks,
    Jobs,
    Schedule,
    ErrorDetails,
    Search,
    Mention,
    InfoPanel,
    Help,
}

impl Surface {
    pub const ALL: &'static [Surface] = &[
        Self::Approval,
        Self::Question,
        Self::DirectoryPicker,
        Self::Sessions,
        Self::ModelPicker,
        Self::Providers,
        Self::Palette,
        Self::Queue,
        Self::Discover,
        Self::Mcp,
        Self::Plugins,
        Self::Settings,
        Self::Diagnostics,
        Self::Tasks,
        Self::Jobs,
        Self::Schedule,
        Self::ErrorDetails,
        Self::Search,
        Self::Mention,
        Self::InfoPanel,
        Self::Help,
    ];

    #[must_use]
    pub fn id(self) -> &'static str {
        match self {
            Self::Approval => "approval",
            Self::Question => "question",
            Self::DirectoryPicker => "directory_picker",
            Self::Sessions => "sessions",
            Self::ModelPicker => "model_picker",
            Self::Providers => "providers",
            Self::Palette => "palette",
            Self::Queue => "queue",
            Self::Discover => "discover",
            Self::Mcp => "mcp",
            Self::Plugins => "plugins",
            Self::Settings => "settings",
            Self::Diagnostics => "diagnostics",
            Self::Tasks => "tasks",
            Self::Jobs => "jobs",
            Self::Schedule => "schedule",
            Self::ErrorDetails => "error_details",
            Self::Search => "search",
            Self::Mention => "mention",
            Self::InfoPanel => "info_panel",
            Self::Help => "help",
        }
    }

    #[must_use]
    pub fn overlay_id(self) -> OverlayId {
        OverlayId::new(self.id())
    }

    #[must_use]
    pub fn kind(self) -> OverlayKind {
        match self {
            Self::Help => OverlayKind::Panel,
            Self::Search | Self::Mention | Self::InfoPanel => OverlayKind::Popup,
            _ => OverlayKind::Modal,
        }
    }

    #[must_use]
    pub fn label_key(self) -> &'static str {
        match self {
            Self::Approval => "surface-approval",
            Self::Question => "surface-question",
            Self::DirectoryPicker => "surface-directory-picker",
            Self::Sessions => "surface-sessions",
            Self::ModelPicker => "surface-model-picker",
            Self::Providers => "surface-providers",
            Self::Palette => "surface-palette",
            Self::Queue => "surface-queue",
            Self::Discover => "surface-discover",
            Self::Mcp => "surface-mcp",
            Self::Plugins => "surface-plugins",
            Self::Settings => "surface-settings",
            Self::Diagnostics => "surface-diagnostics",
            Self::Tasks => "surface-tasks",
            Self::Jobs => "surface-jobs",
            Self::Schedule => "surface-schedule",
            Self::ErrorDetails => "surface-error-details",
            Self::Search => "surface-search",
            Self::Mention => "surface-mention",
            Self::InfoPanel => "surface-info-panel",
            Self::Help => "surface-help",
        }
    }

    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|surface| surface.id() == id)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn every_surface_has_one_unique_id_and_kind() {
        let mut ids = BTreeSet::new();
        for surface in Surface::ALL {
            assert!(ids.insert(surface.id()), "duplicate {}", surface.id());
            assert_eq!(Surface::from_id(surface.id()), Some(*surface));
            assert!(!surface.label_key().is_empty());
        }
        assert_eq!(Surface::ALL.len(), 21);
        assert!(Surface::from_id("missing").is_none());
    }

    #[test]
    fn help_is_the_only_non_blocking_panel() {
        for surface in Surface::ALL {
            assert_eq!(
                !surface.kind().blocks_input(),
                *surface == Surface::Help,
                "{}",
                surface.id()
            );
        }
    }
}
