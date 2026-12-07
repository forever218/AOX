//! Forwards a teammate's approval request to its parent/lead through the team board.

use std::sync::Arc;
use std::time::{Duration, Instant};

use aox_agent::ApprovalFuture;
use aox_team::TeamHandle;
use aox_types::{ApprovalOutcome, ApprovalRequest};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

pub type InteractiveCheck = Arc<dyn Fn() -> bool + Send + Sync>;

pub struct TeamApprovalGate {
    team: TeamHandle,
    requester: String,
    target: String,
    timeout: Duration,
    notify: Option<Arc<Notify>>,
    interactive: Option<InteractiveCheck>,
}

impl TeamApprovalGate {
    #[must_use]
    pub fn new(team: TeamHandle, requester: impl Into<String>) -> Self {
        Self {
            team,
            requester: requester.into(),
            target: "parent".to_string(),
            timeout: Duration::from_secs(120),
            notify: None,
            interactive: None,
        }
    }

    #[must_use]
    pub fn with_target(mut self, target: impl Into<String>) -> Self {
        let target = target.into();
        if !target.trim().is_empty() {
            self.target = target;
        }
        self
    }

    #[must_use]
    pub fn with_notify(mut self, notify: Arc<Notify>) -> Self {
        self.notify = Some(notify);
        self
    }

    #[must_use]
    pub fn with_interactive(mut self, check: InteractiveCheck) -> Self {
        self.interactive = Some(check);
        self
    }
}

impl aox_agent::ApprovalGate for TeamApprovalGate {
    fn request<'a>(
        &'a self,
        request: &'a ApprovalRequest,
        cancel: &'a CancellationToken,
    ) -> ApprovalFuture<'a> {
        Box::pin(async move {
            if self.interactive.as_ref().is_some_and(|check| !check()) {
                return ApprovalOutcome::Unavailable;
            }
            let Ok(message_id) = self.team.request_permission_with_preview(
                &self.requester,
                &self.target,
                &request.tool_name,
                &request.reason,
                request.input_preview.as_ref(),
            ) else {
                return ApprovalOutcome::Unavailable;
            };
            let deadline = Instant::now() + self.timeout;
            loop {
                if let Some(allowed) = self.team.permission_decision(message_id) {
                    return if allowed {
                        ApprovalOutcome::AllowedOnce
                    } else {
                        ApprovalOutcome::Rejected
                    };
                }
                if cancel.is_cancelled() {
                    return ApprovalOutcome::Cancelled;
                }
                if Instant::now() >= deadline {
                    return ApprovalOutcome::Rejected;
                }
                match &self.notify {
                    Some(notify) => {
                        let notified = notify.notified();
                        tokio::select! {
                            _ = cancel.cancelled() => return ApprovalOutcome::Cancelled,
                            _ = notified => {}
                            _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                        }
                    }
                    None => {
                        tokio::select! {
                            _ = cancel.cancelled() => return ApprovalOutcome::Cancelled,
                            _ = tokio::time::sleep(Duration::from_millis(50)) => {}
                        }
                    }
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aox_agent::ApprovalGate;
    use aox_types::ToolCallId;

    #[tokio::test]
    async fn a_teammate_request_reaches_the_lead_and_returns_the_decision() {
        let team = TeamHandle::new();
        let gate = TeamApprovalGate::new(team.clone(), "child");
        let request = ApprovalRequest::new(
            ToolCallId::new("call-1").unwrap(),
            "write_file",
            "needs a write",
        );
        let answer = {
            let team = team.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(100)).await;
                let request = team.inbox("parent")[0].id;
                team.answer_permission(request, "parent", true).unwrap();
            })
        };
        let outcome = gate.request(&request, &CancellationToken::new()).await;
        answer.await.unwrap();
        assert_eq!(outcome, ApprovalOutcome::AllowedOnce);
    }

    #[tokio::test]
    async fn cancellation_ends_the_relay_wait() {
        let team = TeamHandle::new();
        let gate = TeamApprovalGate::new(team, "child");
        let request = ApprovalRequest::new(
            ToolCallId::new("call-1").unwrap(),
            "write_file",
            "needs a write",
        );
        let cancel = CancellationToken::new();
        let trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(120)).await;
            trigger.cancel();
        });
        let outcome = gate.request(&request, &cancel).await;
        assert_eq!(outcome, ApprovalOutcome::Cancelled);
    }
}
