//! Tab identity for the merged Activity and Extensions surfaces. Tabs are
//! semantic views; renderers decide their geometry and input mapping.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityTab {
    Tasks,
    Jobs,
    Schedules,
    Queue,
    Timeline,
}

impl ActivityTab {
    pub const ALL: [Self; 5] = [
        Self::Tasks,
        Self::Jobs,
        Self::Schedules,
        Self::Queue,
        Self::Timeline,
    ];

    #[must_use]
    pub fn id(self) -> &'static str {
        match self {
            Self::Tasks => "tasks",
            Self::Jobs => "jobs",
            Self::Schedules => "schedules",
            Self::Queue => "queue",
            Self::Timeline => "timeline",
        }
    }

    #[must_use]
    pub fn label_key(self) -> &'static str {
        match self {
            Self::Tasks => "activity-tab-tasks",
            Self::Jobs => "activity-tab-jobs",
            Self::Schedules => "activity-tab-schedules",
            Self::Queue => "activity-tab-queue",
            Self::Timeline => "activity-tab-timeline",
        }
    }

    #[must_use]
    pub fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|tab| *tab == self)
            .expect("every tab is listed")
    }

    #[must_use]
    pub fn from_index(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }

    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|tab| tab.id() == id)
    }

    #[must_use]
    pub fn next(self) -> Self {
        Self::ALL[(self.index() + 1) % Self::ALL.len()]
    }

    #[must_use]
    pub fn prev(self) -> Self {
        Self::ALL[(self.index() + Self::ALL.len() - 1) % Self::ALL.len()]
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExtensionTab {
    Mcp,
    Plugins,
    Market,
}

impl ExtensionTab {
    pub const ALL: [Self; 3] = [Self::Mcp, Self::Plugins, Self::Market];

    #[must_use]
    pub fn id(self) -> &'static str {
        match self {
            Self::Mcp => "mcp",
            Self::Plugins => "plugins",
            Self::Market => "market",
        }
    }

    #[must_use]
    pub fn label_key(self) -> &'static str {
        match self {
            Self::Mcp => "extensions-tab-mcp",
            Self::Plugins => "extensions-tab-plugins",
            Self::Market => "extensions-tab-market",
        }
    }

    #[must_use]
    pub fn index(self) -> usize {
        Self::ALL
            .iter()
            .position(|tab| *tab == self)
            .expect("every tab is listed")
    }

    #[must_use]
    pub fn from_index(index: usize) -> Option<Self> {
        Self::ALL.get(index).copied()
    }

    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|tab| tab.id() == id)
    }

    #[must_use]
    pub fn next(self) -> Self {
        Self::ALL[(self.index() + 1) % Self::ALL.len()]
    }

    #[must_use]
    pub fn prev(self) -> Self {
        Self::ALL[(self.index() + Self::ALL.len() - 1) % Self::ALL.len()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_round_trip_and_wrap() {
        for tab in ActivityTab::ALL {
            assert_eq!(ActivityTab::from_id(tab.id()), Some(tab));
            assert_eq!(ActivityTab::from_index(tab.index()), Some(tab));
            assert_eq!(tab.next().prev(), tab);
            assert!(!tab.label_key().is_empty());
        }
        assert_eq!(ActivityTab::Queue.next(), ActivityTab::Timeline);
        assert_eq!(ActivityTab::Timeline.next(), ActivityTab::Tasks);
        for tab in ExtensionTab::ALL {
            assert_eq!(ExtensionTab::from_id(tab.id()), Some(tab));
            assert_eq!(tab.next().prev(), tab);
        }
        assert_eq!(ExtensionTab::Market.next(), ExtensionTab::Mcp);
        assert_eq!(ActivityTab::from_id("missing"), None);
    }
}
