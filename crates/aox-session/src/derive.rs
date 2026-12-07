use aox_types::{ContentBlock, EventSeq, Message, MessageId};

use crate::event::{SessionEvent, SessionEventData};
use crate::surface::SurfaceOp;

#[derive(Clone, Debug, PartialEq)]
pub struct SurfaceRow {
    pub seq: EventSeq,
    pub message: Message,
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum DeriveError {
    #[error("surface op on non-message event {0}")]
    NonMessageSurface(EventSeq),
    #[error("replacement start {0} is missing")]
    MissingStart(EventSeq),
    #[error("replacement end {0} is missing")]
    MissingEnd(EventSeq),
    #[error("replacement end {0} precedes its start")]
    InvalidRange(EventSeq),
}

/// Incremental surface fold over a session log.
///
/// Mirrors [`try_derive_surface`]. Appending one event is O(message size); a
/// replacement locates its endpoints and splices the current rows, and is the
/// only operation that bumps a generation. An append bumps neither generation,
/// so a consumer keyed on [`SurfaceCache::content_generation`] can keep a
/// materialized message list and extend it by the new nodes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SurfaceCache {
    rows: Vec<SurfaceRow>,
    seen: usize,
    last_seq: Option<EventSeq>,
    replace_generation: u64,
    content_generation: u64,
    rebuild_generation: u64,
}

impl SurfaceCache {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_events(events: &[SessionEvent]) -> Result<Self, DeriveError> {
        let mut cache = Self::new();
        cache.apply_all(events)?;
        Ok(cache)
    }

    /// Applies one event at the end of the tracked log prefix. A rejected
    /// event leaves the rows, generations, and watermark unchanged.
    pub fn apply(&mut self, event: &SessionEvent) -> Result<(), DeriveError> {
        self.apply_untracked(event)?;
        self.seen = self.seen.saturating_add(1);
        self.last_seq = Some(event.seq);
        Ok(())
    }

    /// Applies events in order at the end of the tracked prefix. Events before
    /// a rejected one stay applied and counted.
    pub fn apply_all(&mut self, events: &[SessionEvent]) -> Result<(), DeriveError> {
        for event in events {
            self.apply(event)?;
        }
        Ok(())
    }

    /// Applies events appended to the same log prefix since the last sync.
    /// A shorter slice or sequence-watermark mismatch (such as an interleaved
    /// out-of-band log append) resets and rebuilds from the full slice. Events
    /// applied before an error stay applied, so the failed event is the next
    /// one retried.
    pub fn sync(&mut self, events: &[SessionEvent]) -> Result<(), DeriveError> {
        let prefix_matches = events.len() >= self.seen
            && (self.seen == 0
                || self
                    .last_seq
                    .is_some_and(|seq| events[self.seen - 1].seq == seq));
        if !prefix_matches {
            let next_rebuild = self.rebuild_generation.saturating_add(1);
            *self = Self {
                rebuild_generation: next_rebuild,
                ..Self::default()
            };
        }
        while self.seen < events.len() {
            let event = &events[self.seen];
            self.apply_untracked(event)?;
            self.seen = self.seen.saturating_add(1);
            self.last_seq = Some(event.seq);
        }
        Ok(())
    }

    fn apply_untracked(&mut self, event: &SessionEvent) -> Result<(), DeriveError> {
        let Some(intent) = &event.surface else {
            return Ok(());
        };
        let message = match message_for_event(event) {
            EventMessage::Some(message) => message,
            EventMessage::Skip => return Ok(()),
            EventMessage::NonMessage => return Err(DeriveError::NonMessageSurface(event.seq)),
        };
        match &intent.op {
            SurfaceOp::Append => self.rows.push(SurfaceRow {
                seq: event.seq,
                message,
            }),
            SurfaceOp::Replace { start, end } => {
                let Some(start_index) = self.rows.iter().position(|row| row.seq == *start) else {
                    return Err(DeriveError::MissingStart(*start));
                };
                let Some(end_index) = self.rows.iter().position(|row| row.seq == *end) else {
                    return Err(DeriveError::MissingEnd(*end));
                };
                if end_index < start_index {
                    return Err(DeriveError::InvalidRange(*end));
                }
                self.rows.splice(
                    start_index..=end_index,
                    std::iter::once(SurfaceRow {
                        seq: event.seq,
                        message,
                    }),
                );
                self.replace_generation = self.replace_generation.saturating_add(1);
                self.content_generation = self.content_generation.saturating_add(1);
            }
        }
        Ok(())
    }

    #[must_use]
    pub fn rows(&self) -> &[SurfaceRow] {
        &self.rows
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    #[must_use]
    pub fn messages(&self) -> Vec<Message> {
        self.rows.iter().map(|row| row.message.clone()).collect()
    }

    /// Monotonic count of positional replacements. Appends do not bump it.
    #[must_use]
    pub fn replace_generation(&self) -> u64 {
        self.replace_generation
    }

    /// Monotonic count of changes to existing model-visible content. AOX has no
    /// message projections, so a replacement is the only bump; appends do not
    /// bump it. A consumer keyed on this can extend its materialized messages
    /// by the surface tail.
    #[must_use]
    pub fn content_generation(&self) -> u64 {
        self.content_generation
    }

    /// Monotonic count of cache resets triggered by prefix/watermark mismatches.
    #[must_use]
    pub fn rebuild_generation(&self) -> u64 {
        self.rebuild_generation
    }

    pub(crate) fn into_rows(self) -> Vec<SurfaceRow> {
        self.rows
    }
}

pub fn try_derive_surface(events: &[SessionEvent]) -> Result<Vec<SurfaceRow>, DeriveError> {
    Ok(SurfaceCache::from_events(events)?.into_rows())
}

pub fn try_derive_messages(events: &[SessionEvent]) -> Result<Vec<Message>, DeriveError> {
    Ok(try_derive_surface(events)?
        .into_iter()
        .map(|row| row.message)
        .collect())
}

#[must_use]
pub fn derive_messages(events: &[SessionEvent]) -> Vec<Message> {
    try_derive_messages(events).unwrap_or_default()
}

enum EventMessage {
    Some(Message),
    Skip,
    NonMessage,
}

fn message_for_event(event: &SessionEvent) -> EventMessage {
    match &event.data {
        SessionEventData::UserMessage { message }
        | SessionEventData::DeveloperMessage { message, .. }
        | SessionEventData::SystemMessage { message, .. } => EventMessage::Some(message.clone()),
        SessionEventData::AssistantMessage {
            message,
            interrupted,
            ..
        } => {
            if *interrupted {
                let mut message = message.clone();
                message
                    .content
                    .retain(|block| !matches!(block, ContentBlock::ToolCall { .. }));
                EventMessage::Some(message)
            } else if message.is_empty() {
                EventMessage::Skip
            } else {
                EventMessage::Some(message.clone())
            }
        }
        SessionEventData::ToolResult { result, .. }
        | SessionEventData::ToolResultPruned { result, .. }
        | SessionEventData::ToolResultReplaced { result, .. } => {
            let mut message = Message::tool_result(result.clone());
            message.id = MessageId::from_seed(format!("tool-result:{}", event.seq));
            message.created_at = event.time;
            EventMessage::Some(message)
        }
        SessionEventData::ContextSnapshot { message, .. } => EventMessage::Some(message.clone()),
        SessionEventData::CompactionSummary { summary, .. } => {
            let mut message = compaction_message(summary);
            message.id = MessageId::from_seed(format!("compaction-summary:{}", event.seq));
            message.created_at = event.time;
            EventMessage::Some(message)
        }
        _ => EventMessage::NonMessage,
    }
}

// Compaction summaries are rendered as a compact-checkpoint user message.
fn compaction_message(summary: &[ContentBlock]) -> Message {
    let mut message = Message::new(
        aox_types::MessageRole::User,
        aox_types::MessageSource::CompactCheckpoint,
        Vec::new(),
    );
    message.content = summary.to_vec();
    message
}
