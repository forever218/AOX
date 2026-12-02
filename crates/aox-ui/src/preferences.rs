//! Shared, configuration-backed UI preferences. The kernel keeps a bounded
//! in-memory view; persistence stays in `aox-config`.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

pub const MAX_RECENTS: usize = 10;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RecentRoute {
    pub provider: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct UiPreferences {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    #[serde(default = "default_mouse_capture")]
    pub mouse_capture: bool,
    #[serde(default)]
    pub recent_routes: Vec<RecentRoute>,
    #[serde(default)]
    pub recent_providers: Vec<String>,
    #[serde(default)]
    pub dismissed_hints: BTreeSet<String>,
}

fn default_mouse_capture() -> bool {
    true
}

impl Default for UiPreferences {
    fn default() -> Self {
        Self {
            theme: None,
            locale: None,
            mouse_capture: true,
            recent_routes: Vec::new(),
            recent_providers: Vec::new(),
            dismissed_hints: BTreeSet::new(),
        }
    }
}

impl UiPreferences {
    /// Records a route, most recent first, without duplicates.
    pub fn note_route(&mut self, route: RecentRoute) {
        self.recent_routes.retain(|recent| {
            !(recent.provider == route.provider
                && recent.model == route.model
                && recent.reasoning_effort == route.reasoning_effort)
        });
        self.recent_routes.insert(0, route);
        self.recent_routes.truncate(MAX_RECENTS);
    }

    pub fn note_provider(&mut self, provider: impl Into<String>) {
        let provider = provider.into();
        self.recent_providers.retain(|recent| recent != &provider);
        self.recent_providers.insert(0, provider);
        self.recent_providers.truncate(MAX_RECENTS);
    }

    pub fn dismiss_hint(&mut self, hint: impl Into<String>) {
        self.dismissed_hints.insert(hint.into());
    }

    #[must_use]
    pub fn hint_dismissed(&self, hint: &str) -> bool {
        self.dismissed_hints.contains(hint)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(model: &str) -> RecentRoute {
        RecentRoute {
            provider: "work".to_string(),
            model: model.to_string(),
            reasoning_effort: None,
        }
    }

    #[test]
    fn recents_are_ordered_bounded_and_unique() {
        let mut preferences = UiPreferences::default();
        for index in 0..MAX_RECENTS + 3 {
            preferences.note_route(route(&format!("model-{index}")));
        }
        assert_eq!(preferences.recent_routes.len(), MAX_RECENTS);
        assert_eq!(preferences.recent_routes[0].model, "model-12");
        preferences.note_route(route("model-12"));
        assert_eq!(preferences.recent_routes.len(), MAX_RECENTS);
        assert_eq!(preferences.recent_routes[0].model, "model-12");
    }

    #[test]
    fn dismissed_hints_are_remembered() {
        let mut preferences = UiPreferences::default();
        assert!(!preferences.hint_dismissed("mouse"));
        preferences.dismiss_hint("mouse");
        assert!(preferences.hint_dismissed("mouse"));
    }
}
