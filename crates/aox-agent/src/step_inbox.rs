use std::collections::VecDeque;
use std::sync::Mutex;

use aox_types::{Message, MessageId};

/// Input that is waiting for the next step boundary. The core supplies a
/// durable implementation backed by the session log; direct agent users get
/// the process-local default.
pub trait StepInbox: Send + Sync {
    fn push(&self, message: Message) -> Result<(), String>;
    fn claim(&self) -> Result<Vec<Message>, String>;
    fn replace(&self, id: MessageId, message: Message) -> Result<bool, String>;
    fn remove(&self, id: MessageId) -> Result<bool, String>;
    fn len(&self) -> usize;

    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Default)]
pub struct LocalStepInbox {
    messages: Mutex<VecDeque<Message>>,
}

impl LocalStepInbox {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, VecDeque<Message>> {
        self.messages
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl StepInbox for LocalStepInbox {
    fn push(&self, message: Message) -> Result<(), String> {
        self.lock().push_back(message);
        Ok(())
    }

    fn claim(&self) -> Result<Vec<Message>, String> {
        Ok(self.lock().drain(..).collect())
    }

    fn replace(&self, id: MessageId, message: Message) -> Result<bool, String> {
        let mut messages = self.lock();
        let Some(index) = messages.iter().position(|pending| pending.id == id) else {
            return Ok(false);
        };
        if let Some(slot) = messages.get_mut(index) {
            *slot = message;
        }
        Ok(true)
    }

    fn remove(&self, id: MessageId) -> Result<bool, String> {
        let mut messages = self.lock();
        let Some(index) = messages.iter().position(|pending| pending.id == id) else {
            return Ok(false);
        };
        messages.remove(index);
        Ok(true)
    }

    fn len(&self) -> usize {
        self.lock().len()
    }
}
