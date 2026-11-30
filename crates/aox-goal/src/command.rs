//! Frontend-neutral `/goal` commands.

/// One human goal command. The core resolves the current compare-and-set ref.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum GoalCommand {
    Show,
    Create {
        objective: String,
        max_goal_rounds: Option<u32>,
    },
    Edit {
        objective: Option<String>,
        max_goal_rounds: Option<u32>,
    },
    Pause,
    Resume,
    Clear,
}

/// Renders the model-visible continuation prompt for one goal round. The
/// objective is JSON-quoted so multiline or tag-like text stays one data value.
#[must_use]
pub fn render_goal_round_prompt(goal: &aox_types::GoalView, round: u32) -> String {
    let objective = serde_json::to_string(&goal.objective).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        "<goal_round>\nObjective: {objective}\nRound: {round}/{}\n\nContinue working toward the objective in this same session. Treat the current workspace, tool results, and durable session state as authoritative; inspect them instead of assuming earlier narration is still current. Make concrete progress and verify the result. Before claiming completion, gather evidence that the whole objective is achieved, read the current goal, and mark it complete. If work remains, leave the goal active for the next round. Follow the goal-tool policy before reporting a blocker.\n</goal_round>",
        goal.max_goal_rounds
    )
}
