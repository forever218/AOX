use std::sync::{Arc, Mutex};

use aox_tools::{ScheduleControl, Tool, ToolContext, ToolScopeContext};
use aox_types::{
    ErrorCode, ScheduleCreateRequest, ScheduleError, ScheduleId, SchedulePatch, ScheduleStatus,
    ScheduleTarget, ScheduleTargetRequest, ScheduleTiming, ScheduleView, SessionId, ToolCallId,
};
use serde_json::json;

use super::{ScheduleCreateTool, ScheduleEditTool, ScheduleListTool};

#[derive(Default)]
struct FakeSchedules {
    created: Mutex<Vec<(ScheduleCreateRequest, Option<SessionId>)>>,
    views: Mutex<Vec<ScheduleView>>,
    deleted: Mutex<Vec<ScheduleId>>,
}

impl std::fmt::Debug for FakeSchedules {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("FakeSchedules").finish()
    }
}

fn view_from(request: &ScheduleCreateRequest, actor: Option<SessionId>) -> ScheduleView {
    let target = match &request.target {
        Some(ScheduleTargetRequest::Session { session_id }) => ScheduleTarget::Session {
            session_id: *session_id,
        },
        Some(ScheduleTargetRequest::NewOnce { cwd }) => ScheduleTarget::NewOnce {
            session_id: SessionId::new(),
            cwd: cwd.clone(),
        },
        Some(ScheduleTargetRequest::New { cwd }) => ScheduleTarget::New { cwd: cwd.clone() },
        None => ScheduleTarget::Session {
            session_id: actor.unwrap_or_default(),
        },
    };
    ScheduleView {
        id: ScheduleId::new(),
        title: request.title.clone(),
        prompt: request.prompt.clone(),
        timing: request.timing.clone(),
        target,
        status: ScheduleStatus::Active,
        scheduled_at_ms: 1000,
        scheduled_at: "1970-01-01T00:00:01Z".to_string(),
        created_at_ms: 0,
        updated_at_ms: 0,
        last_delivery: None,
        delivery_count: 0,
        last_error: None,
    }
}

impl ScheduleControl for FakeSchedules {
    fn create(
        &self,
        request: ScheduleCreateRequest,
        actor: Option<SessionId>,
    ) -> Result<ScheduleView, ScheduleError> {
        self.created.lock().unwrap().push((request.clone(), actor));
        let view = view_from(&request, actor);
        self.views.lock().unwrap().push(view.clone());
        Ok(view)
    }

    fn list(&self) -> Vec<ScheduleView> {
        self.views.lock().unwrap().clone()
    }

    fn view(&self, id: ScheduleId) -> Result<ScheduleView, ScheduleError> {
        self.views
            .lock()
            .unwrap()
            .iter()
            .find(|view| view.id == id)
            .cloned()
            .ok_or_else(|| ScheduleError::new(ErrorCode::ScheduleNotFound, "missing"))
    }

    fn edit(
        &self,
        id: ScheduleId,
        patch: SchedulePatch,
        _expected_updated_at_ms: Option<i64>,
    ) -> Result<ScheduleView, ScheduleError> {
        let mut views = self.views.lock().unwrap();
        let view = views
            .iter_mut()
            .find(|view| view.id == id)
            .ok_or_else(|| ScheduleError::new(ErrorCode::ScheduleNotFound, "missing"))?;
        if let Some(title) = patch.title {
            view.title = title;
        }
        if let Some(active) = patch.active {
            view.status = if active {
                ScheduleStatus::Active
            } else {
                ScheduleStatus::Paused
            };
        }
        Ok(view.clone())
    }

    fn delete(
        &self,
        id: ScheduleId,
        _expected_updated_at_ms: Option<i64>,
    ) -> Result<(), ScheduleError> {
        self.deleted.lock().unwrap().push(id);
        self.views.lock().unwrap().retain(|view| view.id != id);
        Ok(())
    }

    fn set_active(
        &self,
        id: ScheduleId,
        active: bool,
        expected: Option<i64>,
    ) -> Result<ScheduleView, ScheduleError> {
        self.edit(
            id,
            SchedulePatch {
                active: Some(active),
                ..SchedulePatch::default()
            },
            expected,
        )
    }

    fn run_now(&self, id: ScheduleId) -> Result<ScheduleView, ScheduleError> {
        self.view(id)
    }
}

fn context(control: Option<Arc<FakeSchedules>>, session: Option<SessionId>) -> ToolContext {
    let mut context = ToolContext::new(ToolCallId::new("call-schedule").unwrap(), ".");
    if let Some(control) = control {
        context = context.with_schedule_control(control);
    }
    if let Some(session) = session {
        context = context.with_session_id(session);
    }
    context
}

#[tokio::test]
async fn create_parses_the_timing_and_defaults_to_the_current_session() {
    let control = Arc::new(FakeSchedules::default());
    let session = SessionId::new();
    let result = ScheduleCreateTool
        .execute(
            json!({
                "title": "Check deploy",
                "prompt": "Check the deployment.",
                "timing": {"kind": "every", "every_seconds": 60}
            }),
            context(Some(control.clone()), Some(session)),
        )
        .await
        .unwrap();
    assert!(!result.is_error, "{}", result.text_content());
    assert!(result.text_content().contains("created scheduled task"));
    let created = control.created.lock().unwrap();
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].1, Some(session));
    assert_eq!(
        created[0].0.timing,
        ScheduleTiming::Every { every_seconds: 60 }
    );
}

#[tokio::test]
async fn invalid_timing_is_an_argument_error() {
    let control = Arc::new(FakeSchedules::default());
    let result = ScheduleCreateTool
        .execute(
            json!({
                "title": "Bad",
                "prompt": "Bad.",
                "timing": {"kind": "daily"}
            }),
            context(Some(control), Some(SessionId::new())),
        )
        .await
        .unwrap();
    assert!(result.is_error);
    assert_eq!(
        result.error.as_ref().and_then(|error| error.error_code()),
        Some(ErrorCode::InvalidArguments)
    );
}

#[tokio::test]
async fn list_and_edit_cover_update_and_delete() {
    let control = Arc::new(FakeSchedules::default());
    let session = SessionId::new();
    let created = ScheduleCreateTool
        .execute(
            json!({
                "title": "Check deploy",
                "prompt": "Check the deployment.",
                "timing": {"kind": "after", "after_seconds": 60}
            }),
            context(Some(control.clone()), Some(session)),
        )
        .await
        .unwrap();
    assert!(!created.is_error);
    let id = control.views.lock().unwrap()[0].id;

    let listed = ScheduleListTool
        .execute(json!({}), context(Some(control.clone()), Some(session)))
        .await
        .unwrap();
    assert!(listed.text_content().contains("Check deploy"));
    assert!(listed.text_content().contains("next 1970-01-01T00:00:01Z"));

    let updated = ScheduleEditTool
        .execute(
            json!({
                "schedule_id": id.to_string(),
                "action": "update",
                "title": "Renamed",
                "active": false
            }),
            context(Some(control.clone()), Some(session)),
        )
        .await
        .unwrap();
    assert!(updated.text_content().contains("updated scheduled task"));
    assert_eq!(control.views.lock().unwrap()[0].title, "Renamed");
    assert_eq!(
        control.views.lock().unwrap()[0].status,
        ScheduleStatus::Paused
    );

    let deleted = ScheduleEditTool
        .execute(
            json!({"schedule_id": id.to_string(), "action": "delete"}),
            context(Some(control.clone()), Some(session)),
        )
        .await
        .unwrap();
    assert!(deleted.text_content().contains("deleted scheduled task"));
    assert!(control.views.lock().unwrap().is_empty());
}

#[tokio::test]
async fn schedule_tools_fail_closed_without_a_service() {
    let result = ScheduleListTool
        .execute(json!({}), context(None, None))
        .await
        .unwrap();
    assert!(result.is_error);
    assert_eq!(
        result.error.as_ref().and_then(|error| error.error_code()),
        Some(ErrorCode::ScheduleUnavailable)
    );
    let scope = ToolScopeContext::new(".");
    assert!(!ScheduleListTool.is_active(&scope));
    assert!(ScheduleListTool.is_active(&scope.with_schedules_available(true)));
}
