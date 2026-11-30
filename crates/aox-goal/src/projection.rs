//! Session projection of the durable goal state.

use std::any::Any;

use aox_session::{Projection, SessionEvent};
use serde_json::{json, Value};

use crate::fold::GoalState;

/// Strict goal projection: the current durable goal, admitted rounds, and the
/// first replay failure. Process-local activation is deliberately absent.
#[derive(Debug, Default)]
pub struct GoalProjection {
    state: GoalState,
}

impl GoalProjection {
    #[must_use]
    pub fn from_events(events: &[SessionEvent]) -> Self {
        Self {
            state: GoalState::from_events(events),
        }
    }

    #[must_use]
    pub fn state(&self) -> &GoalState {
        &self.state
    }
}

impl Projection for GoalProjection {
    fn key(&self) -> &str {
        "goal"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn apply(&mut self, event: &SessionEvent) {
        self.state.apply(event);
    }

    fn snapshot(&self) -> Value {
        json!({
            "goal": self.state.goal(),
            "rounds_started": self.state.rounds_started(),
            "created_at": self.state.created_at(),
            "updated_at": self.state.updated_at(),
            "failure": self.state.failure(),
        })
    }
}
