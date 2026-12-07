//! Request-time message normalization.
//!
//! The session log is the source of truth and is never modified here. These
//! passes repair a materialized surface for one provider request: streamed
//! assistant fragments are merged, reasoning-only orphans and whitespace-only
//! messages are dropped, and every tool call is paired with a result.

use std::collections::BTreeSet;

use aox_types::{ContentBlock, Message, MessageId, MessageRole, MessageSource, ToolCallId};

const UNKNOWN_OUTCOME: &str = "No result was recorded for tool call {id} before the next request. Its outcome is unknown; verify external state before retrying a non-idempotent operation.";
const NO_CONTENT: &str = "[No message content]";

/// Applies every repair pass in order. The input order is preserved.
#[must_use]
pub fn normalize_for_request(messages: Vec<Message>) -> Vec<Message> {
    let messages = merge_assistant_fragments(messages);
    let messages = drop_orphan_reasoning(messages);
    let messages = strip_trailing_reasoning(messages);
    repair_tool_pairs(messages)
}

/// Merges assistant blocks that share a message id into the first fragment.
///
/// Streamed responses can be recorded block by block under one message id.
/// A partner can be behind interleaved tool results or another response, but
/// never behind a user, system, or developer turn. Content is appended in
/// stream order and the first fragment keeps its identity and metadata.
#[must_use]
fn merge_assistant_fragments(messages: Vec<Message>) -> Vec<Message> {
    let mut out: Vec<Message> = Vec::with_capacity(messages.len());
    for message in messages {
        if message.role == MessageRole::Assistant {
            if let Some(index) = fragment_partner(&out, message.id) {
                out[index].content.extend(message.content);
                continue;
            }
        }
        out.push(message);
    }
    out
}

fn fragment_partner(out: &[Message], id: MessageId) -> Option<usize> {
    for index in (0..out.len()).rev() {
        match out[index].role {
            MessageRole::Assistant if out[index].id == id => return Some(index),
            MessageRole::Assistant | MessageRole::Tool => {}
            _ => break,
        }
    }
    None
}

/// Drops a reasoning-only assistant message when no message with the same id
/// carries non-reasoning content. Such a message cannot be merged and would be
/// sent as a lone thinking block.
#[must_use]
fn drop_orphan_reasoning(messages: Vec<Message>) -> Vec<Message> {
    let ids_with_content = messages
        .iter()
        .filter(|message| {
            message.role == MessageRole::Assistant
                && message
                    .content
                    .iter()
                    .any(|block| !matches!(block, ContentBlock::Reasoning { .. }))
        })
        .map(|message| message.id)
        .collect::<BTreeSet<_>>();
    messages
        .into_iter()
        .filter(|message| {
            message.role != MessageRole::Assistant
                || !reasoning_only(message)
                || ids_with_content.contains(&message.id)
        })
        .collect()
}

fn reasoning_only(message: &Message) -> bool {
    !message.content.is_empty()
        && message
            .content
            .iter()
            .all(|block| matches!(block, ContentBlock::Reasoning { .. }))
}

/// Removes the trailing run of reasoning blocks from the final assistant
/// message, which the API does not accept as the last blocks of a turn.
#[must_use]
fn strip_trailing_reasoning(mut messages: Vec<Message>) -> Vec<Message> {
    let Some(last) = messages.last_mut() else {
        return messages;
    };
    if last.role != MessageRole::Assistant {
        return messages;
    }
    let keep = last
        .content
        .iter()
        .rposition(|block| !matches!(block, ContentBlock::Reasoning { .. }))
        .map_or(0, |index| index + 1);
    if keep == last.content.len() {
        return messages;
    }
    if keep == 0 {
        last.content = vec![ContentBlock::text(NO_CONTENT)];
    } else {
        last.content.truncate(keep);
    }
    messages
}

/// Gives every assistant tool call a result when none is present, drops tool
/// results whose call was never declared, and removes whitespace-only user and
/// assistant messages. Missing results are flushed before the next turn or
/// assistant message, in declaration order.
#[must_use]
fn repair_tool_pairs(messages: Vec<Message>) -> Vec<Message> {
    fn empty(message: &Message) -> bool {
        message.content.is_empty()
            || message
                .content
                .iter()
                .all(|block| block.as_text().is_some_and(|text| text.trim().is_empty()))
    }

    fn flush(out: &mut Vec<Message>, pending: &mut Vec<ToolCallId>) {
        for id in pending.drain(..) {
            out.push(
                Message::new(
                    MessageRole::Tool,
                    MessageSource::Tool {
                        call_id: id.clone(),
                    },
                    vec![ContentBlock::text(
                        UNKNOWN_OUTCOME.replace("{id}", &id.to_string()),
                    )],
                )
                .with_error(true),
            );
        }
    }

    let mut out = Vec::with_capacity(messages.len());
    let mut pending: Vec<ToolCallId> = Vec::new();
    for message in messages {
        match message.role {
            MessageRole::Assistant => {
                flush(&mut out, &mut pending);
                for block in &message.content {
                    if let ContentBlock::ToolCall { id, .. } = block {
                        if !pending.contains(id) {
                            pending.push(id.clone());
                        }
                    }
                }
                if !empty(&message) {
                    out.push(message);
                }
            }
            MessageRole::Tool => {
                if let MessageSource::Tool { call_id } = &message.source {
                    if let Some(index) = pending.iter().position(|pending| pending == call_id) {
                        pending.remove(index);
                        out.push(message);
                    }
                } else if !empty(&message) {
                    out.push(message);
                }
            }
            _ => {
                flush(&mut out, &mut pending);
                if message.role == MessageRole::User && empty(&message) {
                    continue;
                }
                out.push(message);
            }
        }
    }
    flush(&mut out, &mut pending);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use aox_types::{ToolCallId, ToolResult};

    fn assistant_with(id: MessageId, blocks: Vec<ContentBlock>) -> Message {
        let mut message = Message::assistant("", "mock", "mock-1");
        message.id = id;
        message.content = blocks;
        message
    }

    fn call(id: &str) -> ContentBlock {
        ContentBlock::ToolCall {
            id: ToolCallId::new(id).unwrap(),
            name: "echo".to_string(),
            arguments: "{}".to_string(),
        }
    }

    fn result(id: &str, text: &str) -> Message {
        Message::tool_result(ToolResult::text(ToolCallId::new(id).unwrap(), text, false))
    }

    #[test]
    fn fragments_merge_across_tool_results_into_the_first_fragment() {
        let id = MessageId::new();
        let first = assistant_with(id, vec![ContentBlock::text("thinking out loud")]);
        let tool = result("call-1", "done");
        let second = assistant_with(id, vec![call("call-1")]);
        let merged = merge_assistant_fragments(vec![first, tool, second]);
        assert_eq!(merged.len(), 2);
        assert!(matches!(merged[0].content[0], ContentBlock::Text { .. }));
        assert!(matches!(
            merged[0].content[1],
            ContentBlock::ToolCall { .. }
        ));
    }

    #[test]
    fn a_different_response_between_fragments_is_skipped() {
        let id = MessageId::new();
        let first = assistant_with(id, vec![ContentBlock::text("a")]);
        let other = assistant_with(MessageId::new(), vec![ContentBlock::text("other")]);
        let last = assistant_with(id, vec![ContentBlock::text("b")]);
        let merged = merge_assistant_fragments(vec![first, other, last]);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].text(), "ab");
        assert_eq!(merged[1].text(), "other");
    }

    #[test]
    fn a_user_turn_ends_the_fragment_search() {
        let id = MessageId::new();
        let first = assistant_with(id, vec![ContentBlock::text("a")]);
        let second = assistant_with(id, vec![ContentBlock::text("b")]);
        let merged = merge_assistant_fragments(vec![first, Message::user("hi"), second]);
        assert_eq!(merged.len(), 3);
    }

    #[test]
    fn a_reasoning_only_fragment_without_a_content_partner_is_dropped() {
        let id = MessageId::new();
        let thinking = assistant_with(
            id,
            vec![ContentBlock::Reasoning {
                text: "hmm".to_string(),
                signature: Some("sig".to_string()),
            }],
        );
        assert!(drop_orphan_reasoning(vec![thinking]).is_empty());
    }

    #[test]
    fn a_reasoning_only_message_with_a_content_partner_survives_for_merging() {
        let id = MessageId::new();
        let thinking = assistant_with(
            id,
            vec![ContentBlock::Reasoning {
                text: "hmm".to_string(),
                signature: Some("sig".to_string()),
            }],
        );
        let answer = assistant_with(id, vec![ContentBlock::text("answer")]);
        let merged = normalize_for_request(vec![thinking, answer]);
        assert_eq!(merged.len(), 1);
        assert!(matches!(
            merged[0].content[0],
            ContentBlock::Reasoning { .. }
        ));
        assert_eq!(merged[0].text(), "answer");
    }

    #[test]
    fn trailing_reasoning_is_stripped_from_the_final_assistant() {
        let id = MessageId::new();
        let message = assistant_with(
            id,
            vec![
                ContentBlock::text("answer"),
                ContentBlock::Reasoning {
                    text: "more".to_string(),
                    signature: None,
                },
            ],
        );
        let stripped = strip_trailing_reasoning(vec![message]);
        assert_eq!(stripped[0].content.len(), 1);
        assert_eq!(stripped[0].text(), "answer");
    }

    #[test]
    fn missing_results_are_flushed_in_declaration_order() {
        let mut assistant = Message::assistant("", "mock", "mock-1");
        assistant.content = vec![call("call-b"), call("call-a")];
        let repaired = repair_tool_pairs(vec![assistant]);
        let ids = repaired[1..]
            .iter()
            .map(|message| match &message.source {
                MessageSource::Tool { call_id } => call_id.to_string(),
                _ => String::new(),
            })
            .collect::<Vec<_>>();
        assert_eq!(ids, ["call-b", "call-a"]);
        assert!(repaired[1].is_error);
        assert!(repaired[2].is_error);
    }

    #[test]
    fn orphan_results_and_blank_turns_are_dropped() {
        let mut assistant = Message::assistant("", "mock", "mock-1");
        assistant.content = vec![call("kept")];
        let kept = result("kept", "ok");
        let orphan = result("orphan", "unexpected");
        let blank = Message::user("   \n");
        let repaired = repair_tool_pairs(vec![blank, assistant, kept, orphan]);
        assert_eq!(repaired.len(), 2);
        assert_eq!(repaired[0].role, MessageRole::Assistant);
        assert_eq!(repaired[1].role, MessageRole::Tool);
    }
}
