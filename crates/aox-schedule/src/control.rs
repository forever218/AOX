use std::sync::Arc;

use aox_tools::ScheduleControl;
use aox_types::{
    ScheduleCreateRequest, ScheduleError, ScheduleId, SchedulePatch, ScheduleView, SessionId,
};

use crate::service::ScheduleService;

impl ScheduleControl for ScheduleService {
    fn create(
        &self,
        request: ScheduleCreateRequest,
        actor: Option<SessionId>,
    ) -> Result<ScheduleView, ScheduleError> {
        ScheduleService::create(self, request, actor)
    }

    fn list(&self) -> Vec<ScheduleView> {
        ScheduleService::list(self)
    }

    fn list_result(&self) -> Result<Vec<ScheduleView>, ScheduleError> {
        ScheduleService::list_result(self)
    }

    fn view(&self, id: ScheduleId) -> Result<ScheduleView, ScheduleError> {
        ScheduleService::view(self, id)
    }

    fn edit(
        &self,
        id: ScheduleId,
        patch: SchedulePatch,
        expected_updated_at_ms: Option<i64>,
    ) -> Result<ScheduleView, ScheduleError> {
        ScheduleService::edit(self, id, patch, expected_updated_at_ms)
    }

    fn delete(
        &self,
        id: ScheduleId,
        expected_updated_at_ms: Option<i64>,
    ) -> Result<(), ScheduleError> {
        ScheduleService::delete(self, id, expected_updated_at_ms)
    }

    fn set_active(
        &self,
        id: ScheduleId,
        active: bool,
        expected_updated_at_ms: Option<i64>,
    ) -> Result<ScheduleView, ScheduleError> {
        ScheduleService::set_active(self, id, active, expected_updated_at_ms)
    }

    fn run_now(&self, id: ScheduleId) -> Result<ScheduleView, ScheduleError> {
        ScheduleService::run_now(self, id)
    }
}

/// Keeps `Arc<ScheduleService>` usable wherever a `ScheduleControl` is expected.
#[must_use]
pub fn control(service: Arc<ScheduleService>) -> Arc<dyn ScheduleControl> {
    service
}
