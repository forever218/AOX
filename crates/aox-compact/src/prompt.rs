use aox_llm::ModelRequest;
use aox_types::{ContentBlock, Message};

use crate::policy::SUMMARY_MAX_OUTPUT_TOKENS;

pub const COMPACT_PREAMBLE: &str = "This session is being continued from a previous conversation that ran out of context. The summary below covers the earlier portion of the conversation.";

pub const SUMMARY_SYSTEM: &str = "You summarize coding-agent conversations so work can continue after context compaction. Respond with text only and do not call tools.";

pub const SUMMARY_INSTRUCTION: &str = r#"Analyze the conversation in <analysis>...</analysis>, then write the checkpoint in <summary>...</summary>.
Use terse English. Preserve exact user requests, decisions, file paths, commands, error strings, identifiers, numbers, and signatures. Treat user feedback as authoritative.
Include these sections inside <summary>:
1. Primary Request and Intent
2. Key Technical Concepts
3. Files and Code
4. Errors and Fixes
5. Problem Solving
6. All User Messages
7. Pending Tasks
8. Current Work
9. Next Step
10. Critical Context
Do not mention compaction. Do not acknowledge this instruction. Output only the checkpoint text: do not call any tool or take any other action. If a prior <compacted-summary> exists, merge it instead of copying it."#;

#[must_use]
pub fn summary_request(base: &ModelRequest, prefix: &[Message]) -> ModelRequest {
    let mut messages = prefix.to_vec();
    messages.push(Message::user(SUMMARY_INSTRUCTION));
    // The system, tools, and cache boundary are byte-identical to the main
    // request so the summary reuses its cached prefix; only the final
    // instruction message is new. Tool calls are not executed by this path.
    ModelRequest {
        provider: base.provider.clone(),
        model: base.model.clone(),
        system: base.system.clone(),
        cache_boundary: base.cache_boundary,
        messages: messages.into(),
        tools: base.tools.clone(),
        max_output_tokens: SUMMARY_MAX_OUTPUT_TOKENS,
        reasoning_effort: None,
    }
}

#[must_use]
pub fn format_summary(text: &str) -> String {
    let mut text = remove_first_tag(text, "analysis");
    if let Some((start, end)) = tag_bounds(&text, "summary") {
        let open = "<summary>".len();
        let close = "</summary>".len();
        let inner = text[start + open..end - close].trim();
        text.replace_range(start..end, &format!("Summary: {inner}"));
    }
    let mut output = String::with_capacity(text.len());
    let mut blank_run = 0;
    for line in text.lines() {
        if line.trim().is_empty() {
            blank_run += 1;
            if blank_run > 1 {
                continue;
            }
        } else {
            blank_run = 0;
        }
        if !output.is_empty() {
            output.push('\n');
        }
        output.push_str(line.trim_end());
    }
    output.trim().to_string()
}

#[must_use]
pub fn summary_from_blocks(blocks: &[ContentBlock]) -> Option<String> {
    let text = blocks
        .iter()
        .filter_map(ContentBlock::as_text)
        .collect::<Vec<_>>()
        .join("");
    let formatted = format_summary(&text);
    (!formatted.trim().is_empty()).then_some(formatted)
}

#[must_use]
pub fn checkpoint_blocks(summary: &str) -> Vec<ContentBlock> {
    vec![ContentBlock::text(format!(
        "{COMPACT_PREAMBLE}\n\n<compacted-summary>\n{summary}\n</compacted-summary>"
    ))]
}

fn remove_first_tag(text: &str, tag: &str) -> String {
    let Some((start, end)) = tag_bounds(text, tag) else {
        return text.to_string();
    };
    let mut output = String::with_capacity(text.len());
    output.push_str(text[..start].trim_end());
    output.push_str(text[end..].trim_start());
    output
}

fn tag_bounds(text: &str, tag: &str) -> Option<(usize, usize)> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = text.find(&open)?;
    let inner_start = start + open.len();
    let inner_end = text[inner_start..].find(&close)? + inner_start;
    Some((start, inner_end + close.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aox_types::{Message, ToolSchema};

    #[test]
    fn the_summary_request_reuses_the_cached_prefix_contract() {
        let tool = ToolSchema::new("echo", "echo", serde_json::json!({"type": "object"}));
        let base = ModelRequest {
            provider: "anthropic".to_string(),
            model: "claude-sonnet-5-5".to_string(),
            system: Some("system prompt".to_string()),
            cache_boundary: Some(12),
            messages: Vec::new().into(),
            tools: vec![tool.clone()],
            max_output_tokens: 1_234,
            reasoning_effort: Some("high".to_string()),
        };
        let prefix = vec![Message::user("one"), Message::assistant("two", "p", "m")];
        let request = summary_request(&base, &prefix);
        assert_eq!(request.provider, base.provider);
        assert_eq!(request.model, base.model);
        assert_eq!(request.system, base.system);
        assert_eq!(request.cache_boundary, base.cache_boundary);
        assert_eq!(request.tools, base.tools);
        assert_eq!(request.max_output_tokens, SUMMARY_MAX_OUTPUT_TOKENS);
        assert_eq!(&request.messages[..2], prefix.as_slice());
        assert_eq!(request.messages.len(), 3);
        assert_eq!(request.messages[2].text(), SUMMARY_INSTRUCTION);
    }
}
