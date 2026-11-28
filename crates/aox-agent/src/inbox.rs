use std::collections::VecDeque;
use std::sync::Arc;

use aox_types::Message;
use tokio::sync::Notify;

/// Process-local notices (subagent completions, plugin output). User input is
/// held by the step inbox and the durable next-turn queue, not here.
#[derive(Default)]
pub struct Inbox {
    messages: VecDeque<Message>,
    notify: Arc<Notify>,
}

impl Inbox {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn submit_notice(&mut self, message: Message) {
        self.messages.push_back(message);
        self.notify.notify_one();
    }

    pub fn take_next_message(&mut self) -> Option<Message> {
        self.messages.pop_front()
    }

    #[must_use]
    pub fn notifier(&self) -> Arc<Notify> {
        self.notify.clone()
    }

    pub fn clear(&mut self) {
        self.messages.clear();
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.messages.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }
}
