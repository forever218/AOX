use aox_session::{SessionEvent, SurfaceRow};

use crate::plan::{plan_compaction, prune_candidates, CompactionPlan, PrunedToolResult};
use crate::policy::CompactionPolicy;

/// Compaction policy and planning decisions. The default delegates to the
/// arithmetic trigger/retain rules and the prune-first planner in this crate;
/// a host may replace the decisions without changing how a summary is
/// requested or persisted.
pub trait CompactionProvider: Send + Sync {
    fn is_enabled(&self, policy: &CompactionPolicy) -> bool {
        policy.enabled
    }

    fn should_compact(
        &self,
        policy: &CompactionPolicy,
        tokens: u64,
        context_window: u64,
        max_output_tokens: u64,
    ) -> bool {
        policy.should_compact(tokens, context_window, max_output_tokens)
    }

    fn is_blocking(
        &self,
        policy: &CompactionPolicy,
        tokens: u64,
        context_window: u64,
        max_output_tokens: u64,
    ) -> bool {
        policy.is_blocking(tokens, context_window, max_output_tokens)
    }

    fn trigger_tokens(
        &self,
        policy: &CompactionPolicy,
        context_window: u64,
        max_output_tokens: u64,
    ) -> u64 {
        policy.trigger_tokens(context_window, max_output_tokens)
    }

    fn retain_tokens(
        &self,
        policy: &CompactionPolicy,
        context_window: u64,
        max_output_tokens: u64,
    ) -> u64 {
        policy.retain_tokens(context_window, max_output_tokens)
    }

    fn plan(&self, rows: &[SurfaceRow], retain_tokens: u64) -> Option<CompactionPlan> {
        plan_compaction(rows, retain_tokens)
    }

    fn prune_candidates(
        &self,
        events: &[SessionEvent],
        rows: &[SurfaceRow],
    ) -> Vec<PrunedToolResult> {
        prune_candidates(events, rows)
    }
}

/// The built-in strategy: arithmetic thresholds plus a prune-first plan.
#[derive(Clone, Copy, Debug, Default)]
pub struct StandardCompaction;

impl CompactionProvider for StandardCompaction {}
