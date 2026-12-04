//! Bounded token-budget continuation. The policy is deliberately small and
//! deterministic: continue until 90% of the budget, then stop; stop early when
//! the last two continuations added fewer than 500 tokens each.

pub const DIMINISHING_DELTA_TOKENS: u64 = 500;
pub const DIMINISHING_STREAK: u32 = 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BudgetDecision {
    Continue { percent: u32, count: u32 },
    Stop,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BudgetTracker {
    continuations: u32,
    last_total: u64,
    low_deltas: u32,
}

impl BudgetTracker {
    #[must_use]
    pub fn decide(&mut self, total_tokens: u64, budget: u64) -> BudgetDecision {
        if budget == 0 {
            return BudgetDecision::Stop;
        }
        let percent = total_tokens.saturating_mul(100) / budget;
        if total_tokens.saturating_mul(10) >= budget.saturating_mul(9) {
            return BudgetDecision::Stop;
        }
        let delta = total_tokens.saturating_sub(self.last_total);
        self.last_total = total_tokens;
        if delta < DIMINISHING_DELTA_TOKENS {
            self.low_deltas = self.low_deltas.saturating_add(1);
        } else {
            self.low_deltas = 0;
        }
        if self.continuations >= DIMINISHING_STREAK && self.low_deltas >= 2 {
            return BudgetDecision::Stop;
        }
        self.continuations = self.continuations.saturating_add(1);
        BudgetDecision::Continue {
            percent: u32::try_from(percent).unwrap_or(u32::MAX),
            count: self.continuations,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_stops_at_ninety_percent() {
        let mut tracker = BudgetTracker::default();
        assert!(matches!(
            tracker.decide(5_000, 10_000),
            BudgetDecision::Continue { .. }
        ));
        assert_eq!(tracker.decide(9_000, 10_000), BudgetDecision::Stop);
    }

    #[test]
    fn diminishing_continuations_stop_after_three() {
        let mut tracker = BudgetTracker::default();
        for total in [1_000, 1_200, 1_400] {
            assert!(matches!(
                tracker.decide(total, 100_000),
                BudgetDecision::Continue { .. }
            ));
        }
        assert_eq!(tracker.decide(1_500, 100_000), BudgetDecision::Stop);
    }

    #[test]
    fn a_zero_budget_never_continues() {
        assert_eq!(BudgetTracker::default().decide(0, 0), BudgetDecision::Stop);
    }
}
