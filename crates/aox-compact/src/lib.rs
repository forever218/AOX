//! Token estimation, compaction planning, and checkpoint prompts.
#![forbid(unsafe_code)]

mod estimate;
mod plan;
mod policy;
mod prompt;
mod provider;

pub use provider::{CompactionProvider, StandardCompaction};

pub use estimate::{
    estimate_block, estimate_message, estimate_messages, estimate_text, estimate_tools,
    static_tokens, system_message_tokens,
};
pub use plan::{
    group_by_api_round, plan_compaction, prune_candidates, prune_content, prune_tool_results,
    CompactionPlan, PrunedToolResult, KEEP_RECENT_TOOL_RESULTS, PRUNE_HEAD_CHARS, PRUNE_MARKER,
    PRUNE_TAIL_CHARS, PRUNE_THRESHOLD_CHARS,
};
pub use policy::{
    context_tokens, last_usage_anchor, CompactionPolicy, ContextEstimate, ContextEstimator,
    AUTO_COMPACT_BUFFER_TOKENS, BLOCKING_BUFFER_TOKENS, MAX_CONSECUTIVE_FAILURES,
    MIN_SUMMARY_SHRINK_TOKENS, OUTPUT_RESERVE_TOKENS, SUMMARY_MAX_OUTPUT_TOKENS,
};
pub use prompt::{
    checkpoint_blocks, format_summary, summary_from_blocks, summary_request, COMPACT_PREAMBLE,
    SUMMARY_INSTRUCTION, SUMMARY_SYSTEM,
};
