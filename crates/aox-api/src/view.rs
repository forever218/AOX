//! Incremental session view: surface messages plus tool cards.

use std::sync::Arc;

use aox_session::{DeriveError, SessionEvent, SurfaceCache};
use aox_types::Message;

use crate::cards::{ToolCardState, ToolCardView};

pub(crate) struct SessionView {
    events: Vec<SessionEvent>,
    surface: SurfaceCache,
    cards: ToolCardState,
    messages: Option<Arc<Vec<Message>>>,
    messages_key: (u64, usize),
    cards_snapshot: Option<Arc<Vec<ToolCardView>>>,
    cards_key: (u64, u64),
}

impl SessionView {
    pub(crate) fn rebuild(events: Vec<SessionEvent>) -> Result<Self, DeriveError> {
        let surface = SurfaceCache::from_events(&events)?;
        let cards = ToolCardState::rebuild(&events, surface.rows());
        Ok(Self {
            events,
            surface,
            cards,
            messages: None,
            messages_key: (0, 0),
            cards_snapshot: None,
            cards_key: (0, 0),
        })
    }

    pub(crate) fn apply(&mut self, event: &SessionEvent) -> Result<(), DeriveError> {
        let out_of_order = self.events.last().is_some_and(|last| event.seq <= last.seq);
        if out_of_order {
            let index = self.events.partition_point(|seen| seen.seq < event.seq);
            if self
                .events
                .get(index)
                .is_some_and(|seen| seen.seq == event.seq)
            {
                return Ok(());
            }
            let mut next = self.events.clone();
            next.insert(index, event.clone());
            *self = Self::rebuild(next)?;
            return Ok(());
        }
        let event_index = self.events.len();
        let before = self.surface.replace_generation();
        self.surface.apply(event)?;
        let replaced = self.surface.replace_generation() != before;
        self.events.push(event.clone());
        if replaced {
            self.cards = ToolCardState::rebuild(&self.events, self.surface.rows());
        } else {
            let row = if event.surface.is_some() {
                self.surface
                    .rows()
                    .last()
                    .filter(|row| row.seq == event.seq)
            } else {
                None
            };
            let row_index = self.surface.rows().len().saturating_sub(1);
            self.cards.apply(event, row, event_index, row_index);
        }
        Ok(())
    }

    /// The materialized message list is rebuilt only when the surface content
    /// changes; card-only events reuse the same `Arc`.
    pub(crate) fn messages(&mut self) -> Arc<Vec<Message>> {
        let key = (self.surface.content_generation(), self.surface.len());
        if self.messages.is_none() || self.messages_key != key {
            self.messages = Some(Arc::new(self.surface.messages()));
            self.messages_key = key;
        }
        Arc::clone(self.messages.as_ref().expect("message cache was filled"))
    }

    /// The card list is rebuilt only when the card fold changed; message-only
    /// events reuse the same `Arc`.
    pub(crate) fn cards(&mut self) -> Arc<Vec<ToolCardView>> {
        let key = (self.cards.generation(), self.surface.content_generation());
        if self.cards_snapshot.is_none() || self.cards_key != key {
            self.cards_snapshot = Some(Arc::new(self.cards.visible()));
            self.cards_key = key;
        }
        Arc::clone(self.cards_snapshot.as_ref().expect("card cache was filled"))
    }

    /// Records a log-only event (an inbox splice) in sequence order without
    /// touching the surface or card fold. Inbox writes can interleave with the
    /// agent's appends from another thread, so a plain push could unsort the
    /// event list used for projection catch-up.
    pub(crate) fn apply_ordered(&mut self, event: &SessionEvent) {
        let index = self.events.partition_point(|seen| seen.seq < event.seq);
        if self
            .events
            .get(index)
            .is_some_and(|seen| seen.seq == event.seq)
        {
            return;
        }
        self.events.insert(index, event.clone());
    }

    pub(crate) fn events(&self) -> &[SessionEvent] {
        &self.events
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aox_session::{
        derive_messages, try_derive_messages, NewSessionEvent, SessionEventData, SurfaceIntent,
        TurnEndReason,
    };
    use aox_types::{
        ContentBlock, EventSeq, Message, MessageRole, StepId, ToolCallId, ToolResult, TurnId,
    };

    use crate::cards::derive_tool_cards;

    fn event(seq: u64, data: SessionEventData, surface: Option<SurfaceIntent>) -> SessionEvent {
        let mut input = NewSessionEvent::new(data);
        input.surface = surface;
        SessionEvent::materialize_at(input, EventSeq::new(seq), 1_700_000_000_000)
    }

    fn append(seq: u64, data: SessionEventData) -> SessionEvent {
        event(seq, data, Some(SurfaceIntent::append()))
    }

    fn replace(seq: u64, data: SessionEventData, start: u64, end: u64) -> SessionEvent {
        event(
            seq,
            data,
            Some(SurfaceIntent::replace(
                EventSeq::new(start),
                EventSeq::new(end),
            )),
        )
    }

    fn call(seq: u64, id: &str, name: &str, arguments: serde_json::Value) -> SessionEvent {
        event(
            seq,
            SessionEventData::ToolCall {
                turn: TurnId::new(1),
                step: StepId::new(1),
                call_id: ToolCallId::new(id).unwrap(),
                name: name.to_string(),
                arguments: arguments.to_string(),
            },
            None,
        )
    }

    fn result(seq: u64, id: &str, text: &str) -> SessionEvent {
        append(
            seq,
            SessionEventData::ToolResult {
                turn: TurnId::new(1),
                step: StepId::new(1),
                result: ToolResult::text(ToolCallId::new(id).unwrap(), text, false),
            },
        )
    }

    fn mixed_events() -> Vec<SessionEvent> {
        let mut assistant = Message::assistant("assistant", "mock", "mock-1");
        assistant.content.push(ContentBlock::ToolCall {
            id: ToolCallId::new("row-call").unwrap(),
            name: "read_file".to_string(),
            arguments: "{\"file_path\":\"b.txt\"}".to_string(),
        });
        vec![
            event(
                0,
                SessionEventData::TurnStart {
                    turn: TurnId::new(1),
                },
                None,
            ),
            append(
                1,
                SessionEventData::UserMessage {
                    message: Message::user("go"),
                },
            ),
            call(
                2,
                "call-1",
                "read_file",
                serde_json::json!({"file_path": "a.txt"}),
            ),
            result(3, "call-1", "contents"),
            append(
                4,
                SessionEventData::AssistantMessage {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    message: assistant,
                    usage: None,
                    interrupted: false,
                },
            ),
            replace(
                5,
                SessionEventData::CompactionSummary {
                    summary: vec![ContentBlock::text("summary")],
                    shadowed: vec![EventSeq::new(1), EventSeq::new(3)],
                    tokens: 2,
                    preserved_range: Vec::new(),
                    discovered_tools: Vec::new(),
                },
                1,
                3,
            ),
            call(6, "call-2", "shell", serde_json::json!({"command": "ls"})),
            result(7, "call-2", "files"),
            event(
                8,
                SessionEventData::TurnEnd {
                    turn: TurnId::new(1),
                    reason: TurnEndReason::Completed,
                },
                None,
            ),
        ]
    }

    #[test]
    fn incremental_view_matches_full_derivation_at_every_prefix() {
        let events = mixed_events();
        let mut view = SessionView::rebuild(Vec::new()).unwrap();
        for (index, event) in events.iter().enumerate() {
            view.apply(event).unwrap();
            let prefix = &events[..=index];
            assert_eq!(
                view.messages().as_slice(),
                try_derive_messages(prefix).unwrap().as_slice()
            );
            assert_eq!(
                view.cards().as_slice(),
                derive_tool_cards(prefix).as_slice()
            );
        }
    }

    #[test]
    fn snapshots_reuse_unchanged_parts() {
        let events = mixed_events();
        let mut view = SessionView::rebuild(events).unwrap();
        let messages = view.messages();
        let cards = view.cards();
        assert!(Arc::ptr_eq(&messages, &view.messages()));
        assert!(Arc::ptr_eq(&cards, &view.cards()));

        let user = event(
            50,
            SessionEventData::UserMessage {
                message: Message::user("next"),
            },
            Some(SurfaceIntent::append()),
        );
        view.apply(&user).unwrap();
        assert!(!Arc::ptr_eq(&messages, &view.messages()));
        assert!(Arc::ptr_eq(&cards, &view.cards()));

        let messages = view.messages();
        let result = event(
            51,
            SessionEventData::ToolResult {
                turn: TurnId::new(1),
                step: StepId::new(1),
                result: ToolResult::text(ToolCallId::new("call-1").unwrap(), "done", false),
            },
            None,
        );
        view.apply(&result).unwrap();
        assert!(Arc::ptr_eq(&messages, &view.messages()));
        assert!(!Arc::ptr_eq(&cards, &view.cards()));
    }

    #[test]
    fn rebuilt_view_matches_incremental_view() {
        let events = mixed_events();
        let mut rebuilt = SessionView::rebuild(events.clone()).unwrap();
        let mut incremental = SessionView::rebuild(Vec::new()).unwrap();
        for event in &events {
            incremental.apply(event).unwrap();
        }
        assert_eq!(
            rebuilt.messages().as_slice(),
            incremental.messages().as_slice()
        );
        assert_eq!(rebuilt.cards().as_slice(), incremental.cards().as_slice());
    }

    #[test]
    fn a_rejected_event_leaves_the_view_usable() {
        let events = mixed_events();
        let mut view = SessionView::rebuild(events[..4].to_vec()).unwrap();
        let before = view.messages();
        let bad = replace(
            9,
            SessionEventData::UserMessage {
                message: Message::user("bad"),
            },
            1,
            99,
        );
        assert!(view.apply(&bad).is_err());
        assert_eq!(view.messages().as_slice(), before.as_slice());
        view.apply(&events[4]).unwrap();
        assert_eq!(
            view.messages().as_slice(),
            derive_messages(&events[..5]).as_slice()
        );
    }

    #[test]
    fn a_late_tool_call_event_promotes_the_row_card_in_full_fold_order() {
        let mut assistant = Message::assistant("assistant", "mock", "mock-1");
        assistant.content.push(ContentBlock::ToolCall {
            id: ToolCallId::new("c1").unwrap(),
            name: "read_file".to_string(),
            arguments: "{\"file_path\":\"b.txt\"}".to_string(),
        });
        let events = vec![
            call(
                0,
                "c0",
                "read_file",
                serde_json::json!({"file_path": "a.txt"}),
            ),
            append(
                1,
                SessionEventData::AssistantMessage {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    message: assistant,
                    usage: None,
                    interrupted: false,
                },
            ),
            call(
                2,
                "c1",
                "read_file",
                serde_json::json!({"file_path": "b.txt"}),
            ),
            result(3, "c0", "a contents"),
            result(4, "c1", "b contents"),
        ];
        let mut view = SessionView::rebuild(Vec::new()).unwrap();
        for (index, event) in events.iter().enumerate() {
            view.apply(event).unwrap();
            assert_eq!(
                view.cards().as_slice(),
                derive_tool_cards(&events[..=index]).as_slice()
            );
        }
        let cards = view.cards();
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0].call_id.as_str(), "c0");
        assert_eq!(cards[1].call_id.as_str(), "c1");
        assert_eq!(cards[1].output, "b contents");
    }

    #[test]
    fn assistant_row_calls_become_cards_without_tool_call_events() {
        let message = Message::new(
            MessageRole::Assistant,
            aox_types::MessageSource::Model {
                provider: "mock".to_string(),
                model: "mock-1".to_string(),
            },
            vec![ContentBlock::ToolCall {
                id: ToolCallId::new("row-only").unwrap(),
                name: "shell".to_string(),
                arguments: "{\"command\":\"ls\"}".to_string(),
            }],
        );
        let events = vec![
            append(
                0,
                SessionEventData::AssistantMessage {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    message,
                    usage: None,
                    interrupted: false,
                },
            ),
            result(1, "row-only", "done"),
        ];
        let mut view = SessionView::rebuild(Vec::new()).unwrap();
        for event in &events {
            view.apply(event).unwrap();
        }
        assert_eq!(
            view.cards().as_slice(),
            derive_tool_cards(&events).as_slice()
        );
        assert_eq!(view.cards().len(), 1);
        assert_eq!(view.cards()[0].output, "done");
    }
}
