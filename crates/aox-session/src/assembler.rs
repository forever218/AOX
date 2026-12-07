//! Incremental request messages over a surface cache.
//!
//! Appends extend one shared message vector in place; only a positional
//! replacement or a normalization fix rebuilds it. Request builders clone the
//! `Arc`, so a step that adds one message does not copy the history.

use std::collections::BTreeSet;
use std::sync::Arc;

use aox_types::{ContentBlock, Message, MessageId, MessageRole, MessageSource, ToolCallId};

use crate::{normalize_for_request, SurfaceCache, SurfaceRow};

#[derive(Clone, Default)]
pub struct RequestAssembler {
    messages: Arc<Vec<Message>>,
    rows: usize,
    replace_generation: u64,
    rebuild_generation: u64,
    last_seq: Option<aox_types::EventSeq>,
    last_id: Option<MessageId>,
}

impl RequestAssembler {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of surface rows reflected in the assembled messages.
    #[must_use]
    pub fn row_count(&self) -> usize {
        self.rows
    }

    /// Applies rows appended since the last sync. A replacement generation,
    /// rebuild generation, shorter surface, or boundary mismatch rebuilds the
    /// merged vector.
    pub fn sync(&mut self, surface: &SurfaceCache) {
        let prefix_matches = self.rows == 0
            || surface.rows().get(self.rows - 1).is_some_and(|row| {
                Some(row.seq) == self.last_seq && Some(row.message.id) == self.last_id
            });
        if surface.replace_generation() != self.replace_generation
            || surface.rebuild_generation() != self.rebuild_generation
            || surface.len() < self.rows
            || !prefix_matches
        {
            let mut messages = Vec::with_capacity(surface.len());
            for row in surface.rows() {
                merge_fragment(&mut messages, row.message.clone());
            }
            self.messages = Arc::new(messages);
        } else if surface.len() > self.rows {
            let messages = Arc::make_mut(&mut self.messages);
            for row in &surface.rows()[self.rows..] {
                merge_fragment(messages, row.message.clone());
            }
        }
        self.rows = surface.len();
        self.replace_generation = surface.replace_generation();
        self.rebuild_generation = surface.rebuild_generation();
        let last = surface.rows().last();
        self.last_seq = last.map(|row| row.seq);
        self.last_id = last.map(|row| row.message.id);
    }

    /// Messages for one provider request. The common case shares the assembled
    /// vector; only histories that need a normalization fix allocate a copy.
    #[must_use]
    pub fn messages(&self) -> Arc<Vec<Message>> {
        if needs_fixes(&self.messages) {
            Arc::new(normalize_for_request((*self.messages).clone()))
        } else {
            Arc::clone(&self.messages)
        }
    }
}

/// Assembles a slice of surface rows using the exact same fragment merging and
/// normalization path as [`RequestAssembler::messages`].
#[must_use]
pub fn assemble_rows(rows: &[SurfaceRow]) -> Vec<Message> {
    let mut messages = Vec::with_capacity(rows.len());
    for row in rows {
        merge_fragment(&mut messages, row.message.clone());
    }
    if needs_fixes(&messages) {
        normalize_for_request(messages)
    } else {
        messages
    }
}

fn merge_fragment(out: &mut Vec<Message>, message: Message) {
    if message.role == MessageRole::Assistant {
        if let Some(index) = fragment_partner(out, message.id) {
            out[index].content.extend(message.content);
            return;
        }
    }
    out.push(message);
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

fn needs_fixes(messages: &[Message]) -> bool {
    if let Some(last) = messages.last() {
        if last.role == MessageRole::Assistant
            && last
                .content
                .last()
                .is_some_and(|block| matches!(block, ContentBlock::Reasoning { .. }))
        {
            return true;
        }
    }
    let content_ids = messages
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
    if messages.iter().any(|message| {
        message.role == MessageRole::Assistant
            && reasoning_only(message)
            && !content_ids.contains(&message.id)
    }) {
        return true;
    }
    let mut pending: Vec<ToolCallId> = Vec::new();
    for message in messages {
        match message.role {
            MessageRole::Assistant => {
                if !pending.is_empty() {
                    return true;
                }
                for block in &message.content {
                    if let ContentBlock::ToolCall { id, .. } = block {
                        if !pending.contains(id) {
                            pending.push(id.clone());
                        }
                    }
                }
                if empty(message) {
                    return true;
                }
            }
            MessageRole::Tool => {
                if let MessageSource::Tool { call_id } = &message.source {
                    if let Some(index) = pending.iter().position(|pending| pending == call_id) {
                        pending.remove(index);
                    } else {
                        return true;
                    }
                } else if empty(message) {
                    return true;
                }
            }
            _ => {
                if !pending.is_empty() {
                    return true;
                }
                if message.role == MessageRole::User && empty(message) {
                    return true;
                }
            }
        }
    }
    !pending.is_empty()
}

fn reasoning_only(message: &Message) -> bool {
    !message.content.is_empty()
        && message
            .content
            .iter()
            .all(|block| matches!(block, ContentBlock::Reasoning { .. }))
}

fn empty(message: &Message) -> bool {
    message.content.is_empty()
        || message
            .content
            .iter()
            .all(|block| block.as_text().is_some_and(|text| text.trim().is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NewSessionEvent, SessionEventData, SurfaceCache};
    use aox_types::{ToolResult, TurnId};

    fn assistant(blocks: Vec<ContentBlock>) -> Message {
        let mut message = Message::assistant("", "mock", "mock-1");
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

    fn surface(events: &[crate::SessionEvent]) -> SurfaceCache {
        SurfaceCache::from_events(events).unwrap()
    }

    #[test]
    fn appends_match_a_full_normalization() {
        let call_id = ToolCallId::new("call-1").unwrap();
        let events = vec![
            crate::SessionEvent::materialize(
                NewSessionEvent::visible(SessionEventData::UserMessage {
                    message: Message::user("go"),
                }),
                aox_types::EventSeq::new(1),
            ),
            crate::SessionEvent::materialize(
                NewSessionEvent::visible(SessionEventData::AssistantMessage {
                    turn: TurnId::new(1),
                    step: aox_types::StepId::new(1),
                    message: assistant(vec![call("call-1")]),
                    usage: None,
                    interrupted: false,
                }),
                aox_types::EventSeq::new(2),
            ),
            crate::SessionEvent::materialize(
                NewSessionEvent::visible(SessionEventData::ToolResult {
                    turn: TurnId::new(1),
                    step: aox_types::StepId::new(1),
                    result: ToolResult::text(call_id, "done", false),
                }),
                aox_types::EventSeq::new(3),
            ),
        ];
        let surface = surface(&events);
        let mut assembler = RequestAssembler::new();
        assembler.sync(&surface);
        assert_eq!(
            *assembler.messages(),
            normalize_for_request(surface.messages())
        );
        assert_eq!(assembler.row_count(), 3);
    }

    #[test]
    fn an_append_reuses_the_shared_vector() {
        let first = crate::SessionEvent::materialize(
            NewSessionEvent::visible(SessionEventData::UserMessage {
                message: Message::user("one"),
            }),
            aox_types::EventSeq::new(1),
        );
        let mut surface = surface(&[first]);
        let mut assembler = RequestAssembler::new();
        assembler.sync(&surface);
        let before = Arc::as_ptr(&assembler.messages());
        drop(assembler.messages());
        let second = crate::SessionEvent::materialize(
            NewSessionEvent::visible(SessionEventData::UserMessage {
                message: Message::user("two"),
            }),
            aox_types::EventSeq::new(2),
        );
        surface.apply(&second).unwrap();
        assembler.sync(&surface);
        let after = Arc::as_ptr(&assembler.messages());
        assert_eq!(before, after);
        assert_eq!(assembler.messages().len(), 2);
    }

    #[test]
    fn a_replacement_rebuilds_the_assembled_messages() {
        let first = crate::SessionEvent::materialize(
            NewSessionEvent::visible(SessionEventData::UserMessage {
                message: Message::user("old"),
            }),
            aox_types::EventSeq::new(1),
        );
        let mut surface = surface(&[first]);
        let mut assembler = RequestAssembler::new();
        assembler.sync(&surface);
        let replacement = crate::SessionEvent::materialize(
            NewSessionEvent::replace(
                SessionEventData::UserMessage {
                    message: Message::user("new"),
                },
                aox_types::EventSeq::new(1),
                aox_types::EventSeq::new(1),
            ),
            aox_types::EventSeq::new(2),
        );
        surface.apply(&replacement).unwrap();
        assembler.sync(&surface);
        assert_eq!(assembler.messages()[0].text(), "new");
        assert_eq!(assembler.row_count(), 1);
    }

    #[test]
    fn a_history_needing_repair_falls_back_to_normalization() {
        let mut malformed = assistant(vec![call("missing")]);
        malformed.content.push(ContentBlock::text(""));
        let events = vec![crate::SessionEvent::materialize(
            NewSessionEvent::visible(SessionEventData::AssistantMessage {
                turn: TurnId::new(1),
                step: aox_types::StepId::new(1),
                message: malformed,
                usage: None,
                interrupted: false,
            }),
            aox_types::EventSeq::new(1),
        )];
        let surface = surface(&events);
        let mut assembler = RequestAssembler::new();
        assembler.sync(&surface);
        let assembled = assembler.messages();
        let expected = normalize_for_request(surface.messages());
        assert_eq!(assembled.len(), expected.len());
        for (left, right) in assembled.iter().zip(&expected) {
            assert_eq!(left.role, right.role);
            assert_eq!(left.content, right.content);
        }
        assert!(assembled.len() >= 2);
    }
}
