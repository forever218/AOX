//! Strict replay of durable goal facts.

use std::collections::BTreeSet;

use aox_session::{SessionEvent, SessionEventData};
use aox_types::{
    GoalChange, GoalId, GoalOperation, GoalPhase, GoalRef, GoalSnapshot, MessageSource,
};

/// Durable goal projection derived only from `GoalChange` events and
/// goal-sourced user messages.
#[derive(Clone, Debug, Default)]
pub struct GoalState {
    goal: Option<GoalSnapshot>,
    rounds_started: u32,
    created_at: Option<i64>,
    updated_at: Option<i64>,
    last_ref: Option<GoalRef>,
    seen_goal_ids: BTreeSet<GoalId>,
    failure: Option<String>,
}

impl GoalState {
    #[must_use]
    pub fn from_events(events: &[SessionEvent]) -> Self {
        let mut state = Self::default();
        for event in events {
            state.apply(event);
            if state.failure.is_some() {
                break;
            }
        }
        state
    }

    /// Applies one event, retaining the first replay failure and ignoring
    /// everything after it.
    pub fn apply(&mut self, event: &SessionEvent) {
        if self.failure.is_some() {
            return;
        }
        if let Err(error) = self.apply_strict(event) {
            self.failure = Some(format!(
                "goal replay failed at session event {}: {error}",
                event.seq
            ));
        }
    }

    fn apply_strict(&mut self, event: &SessionEvent) -> Result<(), String> {
        match &event.data {
            SessionEventData::GoalChange { change } => self.apply_change(change),
            SessionEventData::UserMessage { message } => {
                if let MessageSource::Goal {
                    goal_id,
                    revision,
                    round,
                } = &message.source
                {
                    self.apply_round(*goal_id, *revision, *round)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    pub(crate) fn apply_change(&mut self, change: &GoalChange) -> Result<(), String> {
        match change {
            GoalChange::Snapshot {
                operation,
                goal,
                rounds_started,
                created_at,
                updated_at,
            } => {
                if *operation == GoalOperation::Clear {
                    return Err("a snapshot change cannot carry the clear operation".to_string());
                }
                validate_snapshot(goal)?;
                if *rounds_started > goal.max_goal_rounds {
                    return Err("goal rounds exceed max_goal_rounds".to_string());
                }
                if *created_at < 0 || *updated_at < *created_at {
                    return Err("goal change timestamps are invalid".to_string());
                }
                if *operation == GoalOperation::Create {
                    if goal.revision != 1
                        || goal.phase != GoalPhase::Active
                        || goal.blocked_reason.is_some()
                        || *rounds_started != 0
                    {
                        return Err(
                            "goal create requires a fresh active revision-one goal with zero rounds"
                                .to_string(),
                        );
                    }
                    if self
                        .goal
                        .as_ref()
                        .is_some_and(|current| current.phase != GoalPhase::Complete)
                    {
                        return Err("goal create requires no non-complete current goal".to_string());
                    }
                    if self.seen_goal_ids.contains(&goal.id) {
                        return Err("goal create reuses an earlier goal id".to_string());
                    }
                    self.seen_goal_ids.insert(goal.id);
                } else {
                    let current = self.goal.as_ref().ok_or_else(|| {
                        format!("goal {} requires a current goal", operation.as_str())
                    })?;
                    self.validate_transition(
                        current,
                        *operation,
                        goal,
                        *rounds_started,
                        *created_at,
                        *updated_at,
                    )?;
                }
                self.goal = Some(goal.clone());
                self.rounds_started = *rounds_started;
                self.created_at = Some(*created_at);
                self.updated_at = Some(*updated_at);
                self.last_ref = Some(goal.reference());
                Ok(())
            }
            GoalChange::Clear {
                cleared,
                cleared_at,
            } => {
                let current = self
                    .goal
                    .as_ref()
                    .ok_or_else(|| "goal clear requires a current goal".to_string())?;
                require_next_revision(current, *cleared, GoalOperation::Clear)?;
                let updated_at = self
                    .updated_at
                    .ok_or_else(|| "current goal lacks updated_at".to_string())?;
                if *cleared_at < updated_at {
                    return Err("goal clear cannot precede the current update".to_string());
                }
                self.goal = None;
                self.rounds_started = 0;
                self.created_at = None;
                self.updated_at = None;
                self.last_ref = Some(*cleared);
                Ok(())
            }
        }
    }

    fn validate_transition(
        &self,
        current: &GoalSnapshot,
        operation: GoalOperation,
        next: &GoalSnapshot,
        rounds_started: u32,
        created_at: i64,
        updated_at: i64,
    ) -> Result<(), String> {
        require_next_revision(current, next.reference(), operation)?;
        if Some(created_at) != self.created_at
            || updated_at < self.updated_at.unwrap_or(updated_at)
            || rounds_started != self.rounds_started
        {
            return Err(format!(
                "goal {} does not preserve the current counters and timestamps",
                operation.as_str()
            ));
        }
        match operation {
            GoalOperation::Edit => {
                if next.phase != current.phase || next.blocked_reason != current.blocked_reason {
                    return Err("goal edit cannot change phase or blocked reason".to_string());
                }
            }
            GoalOperation::Pause => {
                require_same_definition(current, next, operation)?;
                if current.phase != GoalPhase::Active || next.phase != GoalPhase::Paused {
                    return Err("goal pause has an invalid phase transition".to_string());
                }
            }
            GoalOperation::Resume => {
                require_same_definition(current, next, operation)?;
                if !matches!(
                    current.phase,
                    GoalPhase::Active | GoalPhase::Paused | GoalPhase::Blocked
                ) || next.phase != GoalPhase::Active
                    || rounds_started >= next.max_goal_rounds
                {
                    return Err(
                        "goal resume has an invalid phase transition or exhausted round budget"
                            .to_string(),
                    );
                }
            }
            GoalOperation::Complete => {
                require_same_definition(current, next, operation)?;
                if current.phase == GoalPhase::Complete || next.phase != GoalPhase::Complete {
                    return Err("goal complete has an invalid phase transition".to_string());
                }
            }
            GoalOperation::Block => {
                require_same_definition(current, next, operation)?;
                if current.phase != GoalPhase::Active
                    || next.phase != GoalPhase::Blocked
                    || next.blocked_reason.is_none()
                {
                    return Err("goal block has an invalid phase transition".to_string());
                }
            }
            GoalOperation::Create | GoalOperation::Clear => {
                return Err(format!("goal {} is not a transition", operation.as_str()));
            }
        }
        Ok(())
    }

    pub(crate) fn apply_round(
        &mut self,
        goal_id: GoalId,
        revision: u32,
        round: u32,
    ) -> Result<(), String> {
        let current = self
            .goal
            .as_ref()
            .ok_or_else(|| "goal round requires a current goal".to_string())?;
        if current.phase != GoalPhase::Active
            || current.id != goal_id
            || current.revision != revision
            || round != self.rounds_started + 1
            || round > current.max_goal_rounds
        {
            return Err("goal round is not the next admitted round of the active goal".to_string());
        }
        self.rounds_started = round;
        Ok(())
    }

    #[must_use]
    pub fn goal(&self) -> Option<&GoalSnapshot> {
        self.goal.as_ref()
    }

    #[must_use]
    pub fn rounds_started(&self) -> u32 {
        self.rounds_started
    }

    #[must_use]
    pub fn created_at(&self) -> Option<i64> {
        self.created_at
    }

    #[must_use]
    pub fn updated_at(&self) -> Option<i64> {
        self.updated_at
    }

    #[must_use]
    pub fn last_ref(&self) -> Option<GoalRef> {
        self.last_ref
    }

    #[must_use]
    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    pub(crate) fn mark_failure(&mut self, failure: String) {
        self.failure = Some(failure);
    }
}

fn validate_snapshot(goal: &GoalSnapshot) -> Result<(), String> {
    if goal.objective.trim().is_empty() || goal.objective != goal.objective.trim() {
        return Err("goal objective must be non-empty and normalized".to_string());
    }
    if goal.revision == 0 || goal.max_goal_rounds == 0 {
        return Err("goal revision and max_goal_rounds must be positive".to_string());
    }
    match goal.phase {
        GoalPhase::Blocked => {
            let reason = goal
                .blocked_reason
                .as_ref()
                .ok_or_else(|| "a blocked goal requires a reason".to_string())?;
            if reason.code.is_empty()
                || !reason
                    .code
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
                || reason.message.trim().is_empty()
                || reason.message != reason.message.trim()
            {
                return Err("goal blocked reason is invalid".to_string());
            }
        }
        GoalPhase::Active | GoalPhase::Paused | GoalPhase::Complete => {
            if goal.blocked_reason.is_some() {
                return Err("only a blocked goal may carry a blocked reason".to_string());
            }
        }
    }
    Ok(())
}

fn require_next_revision(
    current: &GoalSnapshot,
    next: GoalRef,
    operation: GoalOperation,
) -> Result<(), String> {
    if next.id != current.id || next.revision != current.revision + 1 {
        return Err(format!(
            "goal {} must advance the current goal by one revision",
            operation.as_str()
        ));
    }
    Ok(())
}

fn require_same_definition(
    current: &GoalSnapshot,
    next: &GoalSnapshot,
    operation: GoalOperation,
) -> Result<(), String> {
    if next.objective != current.objective || next.max_goal_rounds != current.max_goal_rounds {
        return Err(format!(
            "goal {} cannot change objective or max_goal_rounds",
            operation.as_str()
        ));
    }
    Ok(())
}
