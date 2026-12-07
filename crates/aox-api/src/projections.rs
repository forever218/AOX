//! API-level projections shared by the live core and a replay.

use std::any::Any;
use std::collections::{BTreeMap, BTreeSet};

use aox_policy::suggest_rule;
use aox_session::{Projection, SessionEvent, SessionEventData};
use aox_types::{
    ApprovalId, ApprovalRequest, DeliverableView, QuestionIntent, ToolCallId, UserQuestion,
    WorkspaceChangesSummary,
};
use serde_json::{json, Value};

/// Successful `present` calls in log order, newest last. The TUI shows them
/// after the turn that declared them ends.
#[derive(Default)]
pub struct DeliverablesProjection {
    deliveries: Vec<DeliverableView>,
}

impl DeliverablesProjection {
    #[must_use]
    pub fn deliveries(&self) -> &[DeliverableView] {
        &self.deliveries
    }
}

impl Projection for DeliverablesProjection {
    fn key(&self) -> &str {
        "deliverables"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn apply(&mut self, event: &SessionEvent) {
        if let SessionEventData::DeliverablePresented {
            turn,
            call_id,
            files,
        } = &event.data
        {
            self.deliveries.push(DeliverableView {
                turn: *turn,
                call_id: call_id.clone(),
                files: files.clone(),
            });
            if self.deliveries.len() > 100 {
                self.deliveries.remove(0);
            }
        }
    }

    fn snapshot(&self) -> Value {
        json!({"deliveries": self.deliveries})
    }
}

/// Per-turn changed-file summaries. A later summary for the same turn
/// replaces the earlier one.
#[derive(Default)]
pub struct WorkspaceChangesProjection {
    turns: Vec<WorkspaceChangesSummary>,
}

impl WorkspaceChangesProjection {
    #[must_use]
    pub fn turns(&self) -> &[WorkspaceChangesSummary] {
        &self.turns
    }
}

impl Projection for WorkspaceChangesProjection {
    fn key(&self) -> &str {
        "workspace_changes"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn apply(&mut self, event: &SessionEvent) {
        let SessionEventData::WorkspaceChanges { summary } = &event.data else {
            return;
        };
        match self.turns.iter_mut().find(|turn| turn.turn == summary.turn) {
            Some(existing) => *existing = summary.clone(),
            None => self.turns.push(summary.clone()),
        }
        if self.turns.len() > 50 {
            self.turns.remove(0);
        }
    }

    fn snapshot(&self) -> Value {
        json!({"turns": self.turns})
    }
}

use crate::{AgentStatus, ApprovalView, Notice, QuestionView};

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
                let input = request
                    .input_preview
                    .clone()
                    .or_else(|| self.inputs.get(&request.call_id).cloned())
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

    pub(crate) fn insert_pending(&mut self, request: ApprovalRequest) {
        self.pending.insert(request.id, request);
    }

    pub(crate) fn remove_pending(&mut self, id: ApprovalId) {
        self.pending.remove(&id);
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

/// Pending and settled questions, derived only from the durable tool call,
/// start, and result events. A call becomes visible once its tool starts and
/// disappears when its result (answered, cancelled, or unavailable) lands.
/// `ask_user` carries its own questions; `exit_plan_mode` carries a Markdown
/// plan and the single review question.
#[derive(Default)]
pub struct QuestionProjection {
    order: Vec<ToolCallId>,
    questions: BTreeMap<ToolCallId, PendingQuestion>,
    started: BTreeSet<ToolCallId>,
    finished: BTreeSet<ToolCallId>,
}

struct PendingQuestion {
    intent: QuestionIntent,
    detail: Option<String>,
    questions: Vec<UserQuestion>,
}

impl QuestionProjection {
    #[must_use]
    pub fn views(&self) -> Vec<QuestionView> {
        self.order
            .iter()
            .filter(|call_id| self.started.contains(*call_id) && !self.finished.contains(*call_id))
            .filter_map(|call_id| {
                self.questions.get(call_id).map(|pending| QuestionView {
                    call_id: call_id.clone(),
                    intent: pending.intent,
                    detail: pending.detail.clone(),
                    questions: pending.questions.clone(),
                })
            })
            .collect()
    }

    /// The first pending question, matching the single slot in the view.
    #[must_use]
    pub fn pending(&self) -> Option<QuestionView> {
        self.views().into_iter().next()
    }

    fn reset(&mut self, call_id: &ToolCallId) {
        // A reused tool-call id starts a new question occurrence.
        self.started.remove(call_id);
        self.finished.remove(call_id);
        self.questions.remove(call_id);
        self.order.retain(|existing| existing != call_id);
    }

    fn push(&mut self, call_id: &ToolCallId, question: PendingQuestion) {
        self.order.push(call_id.clone());
        self.questions.insert(call_id.clone(), question);
    }

    pub(crate) fn insert_pending(
        &mut self,
        call_id: ToolCallId,
        intent: QuestionIntent,
        detail: Option<String>,
        questions: Vec<UserQuestion>,
    ) {
        self.reset(&call_id);
        self.started.insert(call_id.clone());
        self.push(
            &call_id,
            PendingQuestion {
                intent,
                detail,
                questions,
            },
        );
    }

    pub(crate) fn finish_pending(&mut self, call_id: &ToolCallId) {
        self.finished.insert(call_id.clone());
    }
}

fn parse_questions(arguments: &str) -> Option<Vec<UserQuestion>> {
    let value: Value = serde_json::from_str(arguments).ok()?;
    aox_types::parse_user_questions(&value).ok()
}

fn parse_plan(arguments: &str) -> Option<String> {
    let value: Value = serde_json::from_str(arguments).ok()?;
    aox_types::parse_plan_argument(&value).ok()
}

fn blocked_goal_reason(arguments: &str) -> Option<String> {
    let value: Value = serde_json::from_str(arguments).ok()?;
    if value.get("action")?.as_str()? != "blocked" {
        return None;
    }
    value
        .get("blocked_reason")?
        .as_str()
        .map(str::trim)
        .filter(|reason| !reason.is_empty())
        .map(str::to_string)
}

impl Projection for QuestionProjection {
    fn key(&self) -> &str {
        "questions"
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
                call_id,
                name,
                arguments,
                ..
            } if name == "ask_user" => {
                self.reset(call_id);
                if let Some(questions) = parse_questions(arguments) {
                    self.push(
                        call_id,
                        PendingQuestion {
                            intent: QuestionIntent::Plain,
                            detail: None,
                            questions,
                        },
                    );
                }
            }
            SessionEventData::ToolCall {
                call_id,
                name,
                arguments,
                ..
            } if name == aox_types::EXIT_PLAN_MODE_TOOL => {
                self.reset(call_id);
                if let Some(plan) = parse_plan(arguments) {
                    self.push(
                        call_id,
                        PendingQuestion {
                            intent: QuestionIntent::PlanReview,
                            detail: Some(plan),
                            questions: vec![aox_types::plan_review_question()],
                        },
                    );
                }
            }
            SessionEventData::ToolCall {
                call_id,
                name,
                arguments,
                ..
            } if name == "update_goal" => {
                self.reset(call_id);
                if let Some(reason) = blocked_goal_reason(arguments) {
                    self.push(
                        call_id,
                        PendingQuestion {
                            intent: QuestionIntent::Approval,
                            detail: Some(reason.clone()),
                            questions: vec![aox_types::goal_block_question(&reason)],
                        },
                    );
                }
            }
            SessionEventData::ToolStarted { call_id, .. } => {
                self.started.insert(call_id.clone());
            }
            SessionEventData::ToolResult { result, .. } => {
                self.finished.insert(result.call_id.clone());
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
    fn question_projection_tracks_start_and_result() {
        let call = ToolCallId::new("call-q").unwrap();
        let mut projection = QuestionProjection::default();
        projection.apply(&event(
            0,
            SessionEventData::ToolCall {
                turn: TurnId::new(1),
                step: StepId::new(1),
                call_id: call.clone(),
                name: "ask_user".to_string(),
                arguments: json!({
                    "questions": [{
                        "id": "q1",
                        "header": "Pick",
                        "question": "Which?",
                        "options": [
                            {"label": "A", "description": "first"},
                            {"label": "B", "description": "second"}
                        ]
                    }]
                })
                .to_string(),
            },
        ));
        assert!(
            projection.pending().is_none(),
            "not visible before it starts"
        );
        projection.apply(&event(
            1,
            SessionEventData::ToolStarted {
                turn: TurnId::new(1),
                step: StepId::new(1),
                call_id: call.clone(),
            },
        ));
        let pending = projection.pending().expect("pending question");
        assert_eq!(pending.questions[0].id, "q1");
        assert_eq!(pending.questions[0].options.len(), 2);
        projection.apply(&event(
            2,
            SessionEventData::ToolResult {
                turn: TurnId::new(1),
                step: StepId::new(1),
                result: aox_types::ToolResult::text(call, "answered", false),
            },
        ));
        assert!(projection.pending().is_none());
    }

    #[test]
    fn a_reused_call_id_starts_a_new_question() {
        let call = ToolCallId::new("call-0").unwrap();
        let arguments = |id: &str| {
            json!({
                "questions": [{
                    "id": id,
                    "header": "Pick",
                    "question": "Which?",
                    "options": [
                        {"label": "A", "description": "first"},
                        {"label": "B", "description": "second"}
                    ]
                }]
            })
            .to_string()
        };
        let call_event = |seq: u64, id: &str| {
            event(
                seq,
                SessionEventData::ToolCall {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    call_id: call.clone(),
                    name: "ask_user".to_string(),
                    arguments: arguments(id),
                },
            )
        };
        let started = |seq: u64| {
            event(
                seq,
                SessionEventData::ToolStarted {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    call_id: call.clone(),
                },
            )
        };
        let mut projection = QuestionProjection::default();
        projection.apply(&call_event(0, "q1"));
        projection.apply(&started(1));
        assert_eq!(projection.pending().unwrap().questions[0].id, "q1");
        projection.apply(&event(
            2,
            SessionEventData::ToolResult {
                turn: TurnId::new(1),
                step: StepId::new(1),
                result: aox_types::ToolResult::text(call.clone(), "done", false),
            },
        ));
        assert!(projection.pending().is_none());
        projection.apply(&call_event(3, "q2"));
        projection.apply(&started(4));
        assert_eq!(projection.pending().unwrap().questions[0].id, "q2");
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

    #[test]
    fn presentation_projections_keep_client_only_records() {
        let call = ToolCallId::new("call-present").unwrap();
        let mut deliveries = DeliverablesProjection::default();
        deliveries.apply(&event(
            0,
            SessionEventData::DeliverablePresented {
                turn: TurnId::new(1),
                call_id: call,
                files: vec![aox_types::PresentedFile {
                    path: "E:/work/report.md".to_string(),
                    description: Some("final".to_string()),
                }],
            },
        ));
        let snapshot = deliveries.snapshot();
        assert_eq!(snapshot["deliveries"][0]["turn"], 1);
        assert_eq!(
            snapshot["deliveries"][0]["files"][0]["path"],
            "E:/work/report.md"
        );

        let mut changes = WorkspaceChangesProjection::default();
        let summary = |turn: u32, added: u64| aox_types::WorkspaceChangesSummary {
            turn: TurnId::new(turn),
            cwd: "E:/work".to_string(),
            files: vec![aox_types::WorkspaceChangedFile {
                path: "report.md".to_string(),
                display: "report.md".to_string(),
                added,
                deleted: 0,
                binary: false,
                oversized: false,
            }],
            total: 1,
            added,
            deleted: 0,
        };
        changes.apply(&event(
            1,
            SessionEventData::WorkspaceChanges {
                summary: summary(1, 2),
            },
        ));
        changes.apply(&event(
            2,
            SessionEventData::WorkspaceChanges {
                summary: summary(1, 3),
            },
        ));
        changes.apply(&event(
            3,
            SessionEventData::WorkspaceChanges {
                summary: summary(2, 4),
            },
        ));
        let snapshot = changes.snapshot();
        assert_eq!(snapshot["turns"].as_array().unwrap().len(), 2);
        assert_eq!(snapshot["turns"][0]["added"], 3);
        assert_eq!(snapshot["turns"][1]["turn"], 2);
    }
}
