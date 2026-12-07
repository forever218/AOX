use aox_types::{ContentBlock, Message, MessageRole, ToolSchema};

const BLOCK_OVERHEAD: u64 = 4;
const MESSAGE_OVERHEAD: u64 = 4;
const IMAGE_TOKENS: u64 = 2_000;

/// ASCII text is estimated at four characters per token; non-ASCII text
/// (CJK, emoji, accented scripts) is estimated at one token per character so
/// localized sessions do not compact four times too late.
#[must_use]
pub fn estimate_text(text: &str) -> u64 {
    let mut ascii = 0u64;
    let mut other = 0u64;
    for character in text.chars() {
        if character.is_ascii() {
            ascii = ascii.saturating_add(1);
        } else {
            other = other.saturating_add(1);
        }
    }
    ascii
        .div_ceil(4)
        .saturating_add(other)
        .saturating_add(BLOCK_OVERHEAD)
}

const MAX_INLINE_FILE_ESTIMATE_BYTES: u64 = 64 * 1024;
const MAX_DOCUMENT_ESTIMATE_TOKENS: u64 = 64_000;

#[must_use]
pub fn estimate_block(block: &ContentBlock) -> u64 {
    match block {
        ContentBlock::Text { text } | ContentBlock::Reasoning { text, .. } => estimate_text(text),
        ContentBlock::Image { .. } | ContentBlock::ImageRef { .. } => IMAGE_TOKENS,
        ContentBlock::File { path, .. } => estimate_text(&format!("[file: {path}]")),
        ContentBlock::FileRef { attachment } => {
            if attachment.bytes <= MAX_INLINE_FILE_ESTIMATE_BYTES {
                attachment.bytes.div_ceil(4).saturating_add(BLOCK_OVERHEAD)
            } else {
                estimate_text(&format!(
                    "[file {} ({} bytes)]",
                    attachment.name, attachment.bytes
                ))
            }
        }
        ContentBlock::Document { data, .. } => {
            let decoded_bytes = (data.len() as u64).saturating_mul(3) / 4;
            let scaled = decoded_bytes.div_ceil(32_768).saturating_mul(IMAGE_TOKENS);
            scaled.clamp(IMAGE_TOKENS, MAX_DOCUMENT_ESTIMATE_TOKENS)
        }
        ContentBlock::ToolCall {
            name, arguments, ..
        } => (name.chars().count() as u64)
            .div_ceil(4)
            .saturating_add(estimate_text(arguments)),
    }
}

#[must_use]
pub fn estimate_message(message: &Message) -> u64 {
    message
        .content
        .iter()
        .map(estimate_block)
        .fold(MESSAGE_OVERHEAD, u64::saturating_add)
}

#[must_use]
pub fn estimate_messages(messages: &[Message]) -> u64 {
    messages
        .iter()
        .map(estimate_message)
        .fold(0, u64::saturating_add)
}

#[must_use]
pub fn estimate_tools(tools: &[ToolSchema]) -> u64 {
    tools.iter().fold(0, |total, tool| {
        let value = serde_json::json!({
            "name": tool.name,
            "description": tool.description,
            "parameters": tool.parameters,
        });
        let chars = value.to_string().chars().count() as u64;
        total.saturating_add(chars.div_ceil(4).saturating_add(BLOCK_OVERHEAD))
    })
}

#[must_use]
pub fn static_tokens(system: Option<&str>, tools: &[ToolSchema]) -> u64 {
    system
        .filter(|text| !text.is_empty())
        .map_or(0, estimate_text)
        .saturating_add(estimate_tools(tools))
}

#[must_use]
pub fn system_message_tokens(messages: &[Message]) -> u64 {
    messages
        .iter()
        .filter(|message| matches!(message.role, MessageRole::System | MessageRole::Developer))
        .map(estimate_message)
        .fold(0, u64::saturating_add)
}
