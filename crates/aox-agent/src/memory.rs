use aox_session::{NewSessionEvent, SessionEvent, SessionHeader};

use crate::{AgentError, AgentSession};

#[derive(Clone, Debug)]
pub struct MemorySession {
    header: SessionHeader,
    events: Vec<SessionEvent>,
}

impl MemorySession {
    #[must_use]
    pub fn new(cwd: impl Into<String>) -> Self {
        Self {
            header: SessionHeader::new(cwd),
            events: Vec::new(),
        }
    }

    #[must_use]
    pub fn from_events(header: SessionHeader, events: Vec<SessionEvent>) -> Self {
        Self { header, events }
    }

    #[must_use]
    pub fn events_snapshot(&self) -> &[SessionEvent] {
        &self.events
    }
}

impl AgentSession for MemorySession {
    fn header(&self) -> &SessionHeader {
        &self.header
    }

    fn events(&mut self) -> Result<Vec<SessionEvent>, AgentError> {
        Ok(self.events.clone())
    }

    fn working_directory(&self) -> String {
        aox_session::session_working_directory(&self.header, &self.events)
    }

    fn additional_directories(&self) -> Vec<String> {
        aox_session::session_additional_directories(&self.events)
    }

    fn append(&mut self, events: &[NewSessionEvent]) -> Result<Vec<SessionEvent>, AgentError> {
        let mut next = self
            .events
            .last()
            .map_or(0, |event| event.seq.get().saturating_add(1));
        let mut out = Vec::with_capacity(events.len());
        for input in events {
            let event = SessionEvent::materialize(input.clone(), aox_types::EventSeq::new(next));
            next = next.saturating_add(1);
            out.push(event.clone());
            self.events.push(event);
        }
        Ok(out)
    }

    fn flush(&mut self) -> Result<(), AgentError> {
        Ok(())
    }
}
