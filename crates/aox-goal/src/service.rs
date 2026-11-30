//! Live goal service: compare-and-set mutations over the durable fold.

use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use aox_session::SessionEvent;
use aox_types::{
    normalize_goal_block_reason, normalize_goal_objective, validate_goal_max_rounds, ErrorCode,
    GoalActivation, GoalBlockReason, GoalChange, GoalError, GoalId, GoalMutation, GoalOperation,
    GoalPhase, GoalRef, GoalSnapshot, GoalView, DEFAULT_MAX_GOAL_ROUNDS,
};

use crate::fold::GoalState;

#[derive(Debug)]
struct Inner {
    state: GoalState,
    activation: GoalActivation,
}

/// Durable goal service backed by the owning session log.
#[derive(Debug)]
pub struct GoalService {
    inner: Mutex<Inner>,
    default_max_rounds: u32,
}

impl GoalService {
    #[must_use]
    pub fn from_events(events: &[SessionEvent], default_max_rounds: u32) -> Self {
        let default_max_rounds = default_max_rounds.max(1);
        Self {
            inner: Mutex::new(Inner {
                state: GoalState::from_events(events),
                activation: GoalActivation::Disarmed,
            }),
            default_max_rounds,
        }
    }

    #[must_use]
    pub fn empty() -> Self {
        Self::from_events(&[], DEFAULT_MAX_GOAL_ROUNDS)
    }

    #[must_use]
    pub fn default_max_rounds(&self) -> u32 {
        self.default_max_rounds
    }

    #[must_use]
    pub fn failure(&self) -> Option<String> {
        self.lock().state.failure().map(str::to_string)
    }

    #[must_use]
    pub fn view(&self) -> Option<GoalView> {
        let inner = self.lock();
        inner.state.goal().map(|goal| {
            GoalView::from_parts(
                goal,
                inner.state.rounds_started(),
                inner.state.created_at().unwrap_or_default(),
                inner.state.updated_at().unwrap_or_default(),
                inner.activation,
            )
        })
    }

    /// Removes process-local continuation authority without a durable change.
    pub fn disarm(&self) {
        self.lock().activation = GoalActivation::Disarmed;
    }

    /// Rebuilds the durable state from the session log after a turn or an
    /// append failure. Activation survives only while the goal is active.
    pub fn resync(&self, events: &[SessionEvent]) {
        let state = GoalState::from_events(events);
        let mut inner = self.lock();
        if state.failure().is_some()
            || state
                .goal()
                .is_none_or(|goal| goal.phase != GoalPhase::Active)
        {
            inner.activation = GoalActivation::Disarmed;
        }
        inner.state = state;
    }

    /// Advances the admitted round. Idempotent for a round the service has
    /// already observed.
    pub fn record_round(
        &self,
        goal_id: GoalId,
        revision: u32,
        round: u32,
    ) -> Result<(), GoalError> {
        let mut inner = self.lock();
        Self::ensure_not_corrupt(&inner)?;
        let current = inner
            .state
            .goal()
            .ok_or_else(|| GoalError::new(ErrorCode::GoalNotFound, "no current goal"))?;
        if current.id == goal_id
            && current.revision == revision
            && inner.state.rounds_started() == round
        {
            return Ok(());
        }
        inner
            .state
            .apply_round(goal_id, revision, round)
            .map_err(|error| {
                inner
                    .state
                    .mark_failure(format!("goal round rejected: {error}"));
                GoalError::new(ErrorCode::GoalStateCorrupt, error)
            })
    }

    pub fn create(
        &self,
        objective: &str,
        max_goal_rounds: Option<u32>,
    ) -> Result<GoalMutation, GoalError> {
        let objective = normalize_goal_objective(objective)?;
        let max_goal_rounds =
            validate_goal_max_rounds(max_goal_rounds.unwrap_or(self.default_max_rounds))?;
        let mut inner = self.lock();
        Self::ensure_not_corrupt(&inner)?;
        if let Some(current) = inner.state.goal() {
            if current.phase != GoalPhase::Complete {
                return Err(GoalError::new(
                    ErrorCode::GoalAlreadyExists,
                    format!(
                        "goal \"{}\" already exists with phase \"{}\"",
                        current.id,
                        current.phase.as_str()
                    ),
                ));
            }
        }
        let now = now_millis();
        let goal = GoalSnapshot {
            id: GoalId::new(),
            revision: 1,
            objective,
            phase: GoalPhase::Active,
            blocked_reason: None,
            max_goal_rounds,
        };
        let change = GoalChange::Snapshot {
            operation: GoalOperation::Create,
            goal,
            rounds_started: 0,
            created_at: now,
            updated_at: now,
        };
        Self::commit(&mut inner, change, GoalActivation::Armed)
    }

    pub fn edit(
        &self,
        reference: GoalRef,
        objective: Option<&str>,
        max_goal_rounds: Option<u32>,
    ) -> Result<GoalMutation, GoalError> {
        if objective.is_none() && max_goal_rounds.is_none() {
            return Err(GoalError::new(
                ErrorCode::GoalInvalid,
                "goal edit requires objective and/or max_goal_rounds",
            ));
        }
        let objective = objective.map(normalize_goal_objective).transpose()?;
        let max_goal_rounds = max_goal_rounds.map(validate_goal_max_rounds).transpose()?;
        let mut inner = self.lock();
        Self::ensure_not_corrupt(&inner)?;
        let current = Self::current(&inner)?;
        Self::expect_ref(current, reference)?;
        if max_goal_rounds.is_some_and(|max| inner.state.rounds_started() > max) {
            return Err(GoalError::new(
                ErrorCode::GoalInvalid,
                "max_goal_rounds cannot be below the rounds already started",
            ));
        }
        let mut goal = current.clone();
        goal.revision = current.revision + 1;
        if let Some(objective) = objective {
            goal.objective = objective;
        }
        if let Some(max_goal_rounds) = max_goal_rounds {
            goal.max_goal_rounds = max_goal_rounds;
        }
        let change = Self::change(&inner, GoalOperation::Edit, goal)?;
        let activation = inner.activation;
        Self::commit(&mut inner, change, activation)
    }

    pub fn pause(&self, reference: GoalRef) -> Result<GoalMutation, GoalError> {
        let mut inner = self.lock();
        Self::ensure_not_corrupt(&inner)?;
        let current = Self::current(&inner)?;
        Self::expect_ref(current, reference)?;
        if current.phase != GoalPhase::Active {
            return Err(Self::transition_error(
                current,
                GoalOperation::Pause,
                "active",
            ));
        }
        let goal = Self::with_phase(current, GoalPhase::Paused, None);
        let change = Self::change(&inner, GoalOperation::Pause, goal)?;
        Self::commit(&mut inner, change, GoalActivation::Disarmed)
    }

    pub fn resume(&self, reference: GoalRef) -> Result<GoalMutation, GoalError> {
        let mut inner = self.lock();
        Self::ensure_not_corrupt(&inner)?;
        let current = Self::current(&inner)?;
        Self::expect_ref(current, reference)?;
        if current.phase == GoalPhase::Complete {
            return Err(Self::transition_error(
                current,
                GoalOperation::Resume,
                "active, paused or blocked",
            ));
        }
        if current.phase == GoalPhase::Active && inner.activation == GoalActivation::Armed {
            return Err(GoalError::new(
                ErrorCode::GoalInvalid,
                format!("goal \"{}\" is already active and armed", current.id),
            ));
        }
        if inner.state.rounds_started() >= current.max_goal_rounds {
            return Err(GoalError::new(
                ErrorCode::GoalInvalid,
                format!(
                    "goal \"{}\" exhausted {} goal rounds; increase max_goal_rounds before resuming",
                    current.id, current.max_goal_rounds
                ),
            ));
        }
        let goal = Self::with_phase(current, GoalPhase::Active, None);
        let change = Self::change(&inner, GoalOperation::Resume, goal)?;
        Self::commit(&mut inner, change, GoalActivation::Armed)
    }

    pub fn complete(&self, reference: GoalRef) -> Result<GoalMutation, GoalError> {
        let mut inner = self.lock();
        Self::ensure_not_corrupt(&inner)?;
        let current = Self::current(&inner)?;
        Self::expect_ref(current, reference)?;
        if current.phase == GoalPhase::Complete {
            return Err(Self::transition_error(
                current,
                GoalOperation::Complete,
                "active, paused or blocked",
            ));
        }
        let goal = Self::with_phase(current, GoalPhase::Complete, None);
        let change = Self::change(&inner, GoalOperation::Complete, goal)?;
        Self::commit(&mut inner, change, GoalActivation::Disarmed)
    }

    pub fn block(
        &self,
        reference: GoalRef,
        reason: GoalBlockReason,
    ) -> Result<GoalMutation, GoalError> {
        let reason = normalize_goal_block_reason(&reason.code, &reason.message)?;
        let mut inner = self.lock();
        Self::ensure_not_corrupt(&inner)?;
        let current = Self::current(&inner)?;
        Self::expect_ref(current, reference)?;
        if current.phase != GoalPhase::Active {
            return Err(Self::transition_error(
                current,
                GoalOperation::Block,
                "active",
            ));
        }
        let goal = Self::with_phase(current, GoalPhase::Blocked, Some(reason));
        let change = Self::change(&inner, GoalOperation::Block, goal)?;
        Self::commit(&mut inner, change, GoalActivation::Disarmed)
    }

    pub fn clear(&self, reference: GoalRef) -> Result<GoalMutation, GoalError> {
        let mut inner = self.lock();
        Self::ensure_not_corrupt(&inner)?;
        let current = Self::current(&inner)?;
        Self::expect_ref(current, reference)?;
        let cleared = GoalRef {
            id: current.id,
            revision: current.revision + 1,
        };
        let cleared_at = Self::next_time(&inner);
        let change = GoalChange::Clear {
            cleared,
            cleared_at,
        };
        inner
            .state
            .apply_change(&change)
            .map_err(|error| GoalError::new(ErrorCode::GoalInvalid, error))?;
        inner.activation = GoalActivation::Disarmed;
        Ok(GoalMutation { change, view: None })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn ensure_not_corrupt(inner: &Inner) -> Result<(), GoalError> {
        if let Some(failure) = inner.state.failure() {
            return Err(GoalError::new(ErrorCode::GoalStateCorrupt, failure));
        }
        Ok(())
    }

    fn current(inner: &Inner) -> Result<&GoalSnapshot, GoalError> {
        inner
            .state
            .goal()
            .ok_or_else(|| GoalError::new(ErrorCode::GoalNotFound, "no current goal"))
    }

    fn expect_ref(current: &GoalSnapshot, reference: GoalRef) -> Result<(), GoalError> {
        if reference.id != current.id || reference.revision != current.revision {
            return Err(GoalError::new(
                ErrorCode::GoalStaleRevision,
                format!(
                    "stale goal ref \"{}\" revision {}; current is \"{}\" revision {}",
                    reference.id, reference.revision, current.id, current.revision
                ),
            ));
        }
        Ok(())
    }

    fn transition_error(
        current: &GoalSnapshot,
        operation: GoalOperation,
        expected: &str,
    ) -> GoalError {
        GoalError::new(
            ErrorCode::GoalInvalid,
            format!(
                "cannot {} goal \"{}\" from phase \"{}\"; expected {}",
                operation.as_str(),
                current.id,
                current.phase.as_str(),
                expected
            ),
        )
    }

    fn with_phase(
        current: &GoalSnapshot,
        phase: GoalPhase,
        blocked_reason: Option<GoalBlockReason>,
    ) -> GoalSnapshot {
        GoalSnapshot {
            id: current.id,
            revision: current.revision + 1,
            objective: current.objective.clone(),
            phase,
            blocked_reason,
            max_goal_rounds: current.max_goal_rounds,
        }
    }

    fn change(
        inner: &Inner,
        operation: GoalOperation,
        goal: GoalSnapshot,
    ) -> Result<GoalChange, GoalError> {
        let created_at = inner.state.created_at().ok_or_else(|| {
            GoalError::new(ErrorCode::GoalStateCorrupt, "current goal lacks createdAt")
        })?;
        let updated_at = Self::next_time(inner);
        if created_at < 0 {
            return Err(GoalError::new(
                ErrorCode::GoalStateCorrupt,
                "current goal creation time is invalid",
            ));
        }
        Ok(GoalChange::Snapshot {
            operation,
            goal,
            rounds_started: inner.state.rounds_started(),
            created_at,
            updated_at,
        })
    }

    fn next_time(inner: &Inner) -> i64 {
        now_millis().max(inner.state.updated_at().unwrap_or(0))
    }

    fn commit(
        inner: &mut Inner,
        change: GoalChange,
        activation: GoalActivation,
    ) -> Result<GoalMutation, GoalError> {
        inner
            .state
            .apply_change(&change)
            .map_err(|error| GoalError::new(ErrorCode::GoalInvalid, error))?;
        inner.activation = activation;
        let view = inner.state.goal().map(|goal| {
            GoalView::from_parts(
                goal,
                inner.state.rounds_started(),
                inner.state.created_at().unwrap_or_default(),
                inner.state.updated_at().unwrap_or_default(),
                inner.activation,
            )
        });
        Ok(GoalMutation { change, view })
    }
}

impl Default for GoalService {
    fn default() -> Self {
        Self::empty()
    }
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
        })
}
