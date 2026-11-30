//! Conversation chain derived from the session log.
//!
//! The chain records which model-visible event each surface row continues. The
//! log is linear and surface intents are explicit, so links are derived rather
//! than stored: appends continue the previous row, tool results continue the
//! assistant message that declared their call, and a replacement continues its
//! replaced row. A compaction checkpoint starts a new chain (its parent is
//! absent, its logical parent is the last summarized row) and relinks the
//! preserved tail's head to the checkpoint.

use std::collections::BTreeMap;

use aox_types::{ContentBlock, EventSeq, ToolCallId};

use crate::event::{SessionEvent, SessionEventData};
use crate::surface::SurfaceOp;

#[derive(Clone, Debug, PartialEq)]
pub struct ChainLink {
    pub seq: EventSeq,
    /// The row this one continues in the chain.
    pub parent: Option<EventSeq>,
    /// The pre-break predecessor recorded when a checkpoint starts a new chain.
    pub logical_parent: Option<EventSeq>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionChain {
    links: Vec<ChainLink>,
    declared: BTreeMap<ToolCallId, EventSeq>,
}

impl SessionChain {
    #[must_use]
    pub fn from_events(events: &[SessionEvent]) -> Self {
        let mut chain = Self::default();
        for event in events {
            chain.apply(event);
        }
        chain
    }

    /// Applies one event. A replacement whose endpoints are no longer present
    /// is ignored: the chain is a derived view and never fails a resume.
    pub fn apply(&mut self, event: &SessionEvent) {
        let Some(intent) = &event.surface else {
            return;
        };
        match &intent.op {
            SurfaceOp::Append => {
                let parent = self.append_parent(event);
                if let SessionEventData::AssistantMessage {
                    message,
                    interrupted: false,
                    ..
                } = &event.data
                {
                    for block in &message.content {
                        if let ContentBlock::ToolCall { id, .. } = block {
                            self.declared.insert(id.clone(), event.seq);
                        }
                    }
                }
                self.links.push(ChainLink {
                    seq: event.seq,
                    parent,
                    logical_parent: None,
                });
            }
            SurfaceOp::Replace { start, end } => {
                let Some(start_index) = self.links.iter().position(|link| link.seq == *start)
                else {
                    return;
                };
                let Some(end_index) = self.links.iter().position(|link| link.seq == *end) else {
                    return;
                };
                if end_index < start_index {
                    return;
                }
                let checkpoint = matches!(event.data, SessionEventData::CompactionSummary { .. });
                let link = if checkpoint {
                    ChainLink {
                        seq: event.seq,
                        parent: None,
                        logical_parent: Some(*end),
                    }
                } else {
                    ChainLink {
                        seq: event.seq,
                        parent: self.links[start_index].parent,
                        logical_parent: None,
                    }
                };
                self.links
                    .splice(start_index..=end_index, std::iter::once(link));
                if let SessionEventData::CompactionSummary {
                    preserved_range, ..
                } = &event.data
                {
                    let Some(&head) = preserved_range.first() else {
                        return;
                    };
                    if let Some(link) = self.links.iter_mut().find(|link| link.seq == head) {
                        link.parent = Some(event.seq);
                    }
                }
            }
        }
    }

    fn append_parent(&self, event: &SessionEvent) -> Option<EventSeq> {
        if let SessionEventData::ToolResult { result, .. } = &event.data {
            if let Some(declared) = self.declared.get(&result.call_id) {
                return Some(*declared);
            }
        }
        self.links.last().map(|link| link.seq)
    }

    #[must_use]
    pub fn link(&self, seq: EventSeq) -> Option<&ChainLink> {
        self.links.iter().find(|link| link.seq == seq)
    }

    /// Links in surface order.
    #[must_use]
    pub fn links(&self) -> &[ChainLink] {
        &self.links
    }
}
