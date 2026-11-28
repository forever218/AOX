//! API-level projections shared by the live core and a replay.

use std::any::Any;
use std::collections::BTreeMap;

use aox_policy::suggest_rule;
use aox_session::{Projection, SessionEvent, SessionEventData};
use aox_types::{ApprovalId, ApprovalRequest, ToolCallId};
use serde_json::{json, Value};

use crate::{AgentStatus, ApprovalView, Notice};

#[derive(Default)]
pub struct ApprovalProjection {
    pending: BTreeMap<ApprovalId, ApprovalRequest>,
    inputs: BTreeMap<ToolCallId, Value>,
}

impl ApprovalProjection {
    #[must_use]
    pub fn views(&self) -> Vec<ApprovalView> {
        self.pending
            .values()
            .map(|request| {
                let input = self
                    .inputs
                    .get(&request.call_id)
                    .cloned()
                    .or_else(|| request.input_preview.clone())
                    .unwrap_or(Value::Null);
                ApprovalView {
                    id: request.id,
                    call_id: request.call_id.clone(),
                    tool_name: request.tool_name.clone(),
                    reason: request.reason.clone(),
                    rule_preview: suggest_rule(&request.tool_name, &input),
                    input,
                }
            })
            .collect()
    }

    #[must_use]
    pub fn last(&self) -> Option<ApprovalView> {
        self.views().into_iter().next_back()
    }
}

impl Projection for ApprovalProjection {
    fn key(&self) -> &str {
        "approvals"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn apply(&mut self, event: &SessionEvent) {
        match &event.data {
            SessionEventData::ToolCall {
                call_id, arguments, ..
            } => {
                if let Ok(input) = serde_json::from_str::<Value>(arguments) {
                    self.inputs.insert(call_id.clone(), input);
                }
            }
            SessionEventData::ApprovalAsked { request } => {
                self.pending.insert(request.id, request.clone());
            }
            SessionEventData::ApprovalDecided { id, .. } => {
                self.pending.remove(id);
            }
            _ => {}
        }
    }

    fn snapshot(&self) -> Value {
        json!({"pending": self.views()})
    }
}

pub struct StatusProjection {
    status: AgentStatus,
    last_error: Option<Notice>,
}

impl Default for StatusProjection {
    fn default() -> Self {
        Self {
            status: AgentStatus::Idle,
            last_error: None,
        }
    }
}

impl StatusProjection {
    pub fn set(&mut self, status: AgentStatus, last_error: Option<Notice>) {
        self.status = status;
        self.last_error = last_error;
    }

    #[must_use]
    pub fn status(&self) -> AgentStatus {
        self.status
    }

    #[must_use]
    pub fn last_error(&self) -> Option<&Notice> {
        self.last_error.as_ref()
    }
}

impl Projection for StatusProjection {
    fn key(&self) -> &str {
        "status"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn apply(&mut self, _event: &SessionEvent) {}

    fn snapshot(&self) -> Value {
        json!({"status": self.status, "last_error": self.last_error})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aox_session::NewSessionEvent;
    use aox_types::{ApprovalOutcome, ErrorCode, EventSeq, StepId, TurnId};

    fn event(seq: u64, data: SessionEventData) -> SessionEvent {
        SessionEvent::materialize_at(NewSessionEvent::new(data), EventSeq::new(seq), 1)
    }

    #[test]
    fn approval_projection_tracks_the_queue() {
        let call_a = ToolCallId::new("call-a").unwrap();
        let call_b = ToolCallId::new("call-b").unwrap();
        let request_a = ApprovalRequest::new(call_a.clone(), "shell", "one");
        let request_b = ApprovalRequest::new(call_b.clone(), "shell", "two");
        let mut projection = ApprovalProjection::default();
        projection.apply(&event(
            0,
            SessionEventData::ToolCall {
                turn: TurnId::new(1),
                step: StepId::new(1),
                call_id: call_a,
                name: "shell".to_string(),
                arguments: "{\"command\":\"ls\"}".to_string(),
            },
        ));
        projection.apply(&event(
            1,
            SessionEventData::ApprovalAsked {
                request: request_a.clone(),
            },
        ));
        projection.apply(&event(
            2,
            SessionEventData::ApprovalAsked { request: request_b },
        ));
        let views = projection.views();
        assert_eq!(views.len(), 2);
        assert_eq!(views[0].input["command"], "ls");
        assert_eq!(views[1].reason, "two");

        projection.apply(&event(
            3,
            SessionEventData::ApprovalDecided {
                id: request_a.id,
                outcome: ApprovalOutcome::Rejected,
                rule: None,
            },
        ));
        assert_eq!(projection.views().len(), 1);
        assert_eq!(projection.last().unwrap().reason, "two");
    }

    #[test]
    fn status_projection_serializes_runtime_state() {
        let mut projection = StatusProjection::default();
        projection.set(
            AgentStatus::Running,
            Some(Notice::new(ErrorCode::CorePanic, "bad")),
        );
        assert_eq!(projection.status(), AgentStatus::Running);
        let snapshot = projection.snapshot();
        assert_eq!(snapshot["status"], "running");
        assert_eq!(snapshot["last_error"]["code"], "CORE_PANIC");
        assert_eq!(snapshot["last_error"]["message_key"], "error-core-panic");
        assert_eq!(snapshot["last_error"]["detail"], "bad");
    }
}
