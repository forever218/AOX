use std::sync::Arc;

use aox_types::{ApprovalOutcome, ApprovalRequest};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ApprovalPolicy {
    Ask,
    Never,
}

pub trait Answerer: Send + Sync {
    fn decide(&self, request: &ApprovalRequest) -> ApprovalOutcome;
}

#[derive(Clone)]
pub struct ApprovalService {
    policy: ApprovalPolicy,
    answerer: Option<Arc<dyn Answerer>>,
}

impl ApprovalService {
    #[must_use]
    pub fn new(policy: ApprovalPolicy, answerer: Option<Arc<dyn Answerer>>) -> Self {
        Self { policy, answerer }
    }

    #[must_use]
    pub fn decide(&self, request: &ApprovalRequest) -> ApprovalOutcome {
        match self.policy {
            ApprovalPolicy::Never => ApprovalOutcome::Rejected,
            ApprovalPolicy::Ask => self
                .answerer
                .as_ref()
                .map_or(ApprovalOutcome::Unavailable, |answerer| {
                    answerer.decide(request)
                }),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct AutoAnswerer {
    outcome: ApprovalOutcome,
}

impl AutoAnswerer {
    #[must_use]
    pub fn new(outcome: ApprovalOutcome) -> Self {
        Self { outcome }
    }
}

impl Answerer for AutoAnswerer {
    fn decide(&self, _request: &ApprovalRequest) -> ApprovalOutcome {
        self.outcome
    }
}
