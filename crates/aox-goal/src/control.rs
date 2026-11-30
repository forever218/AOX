//! `GoalControl` implementation used by model-facing goal tools.

use aox_tools::GoalControl;
use aox_types::{GoalBlockReason, GoalError, GoalMutation, GoalRef, GoalView};

use crate::service::GoalService;

impl GoalControl for GoalService {
    fn view(&self) -> Option<GoalView> {
        GoalService::view(self)
    }

    fn create(
        &self,
        objective: &str,
        max_goal_rounds: Option<u32>,
    ) -> Result<GoalMutation, GoalError> {
        GoalService::create(self, objective, max_goal_rounds)
    }

    fn edit(
        &self,
        reference: GoalRef,
        objective: Option<&str>,
        max_goal_rounds: Option<u32>,
    ) -> Result<GoalMutation, GoalError> {
        GoalService::edit(self, reference, objective, max_goal_rounds)
    }

    fn pause(&self, reference: GoalRef) -> Result<GoalMutation, GoalError> {
        GoalService::pause(self, reference)
    }

    fn resume(&self, reference: GoalRef) -> Result<GoalMutation, GoalError> {
        GoalService::resume(self, reference)
    }

    fn complete(&self, reference: GoalRef) -> Result<GoalMutation, GoalError> {
        GoalService::complete(self, reference)
    }

    fn block(
        &self,
        reference: GoalRef,
        reason: GoalBlockReason,
    ) -> Result<GoalMutation, GoalError> {
        GoalService::block(self, reference, reason)
    }

    fn clear(&self, reference: GoalRef) -> Result<GoalMutation, GoalError> {
        GoalService::clear(self, reference)
    }
}
