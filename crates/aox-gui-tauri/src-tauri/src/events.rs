use std::sync::Mutex;

use aox_api::{
    AgentStatus, ConversationView, DiagnosticsView, Notice, ProviderCatalogView, QueueView,
    SelectionView,
};
use aox_types::EventSeq;
use aox_ui::UiSnapshot;
use serde::Serialize;
use tauri::ipc::Channel;

/// The compact render snapshot sent to the webview. It contains only values a
/// frontend may render; the session JSONL log stays the source of truth.
#[derive(Clone, Debug, Serialize)]
pub struct GuiSnapshot {
    pub session_id: String,
    pub as_of_seq: EventSeq,
    pub status: AgentStatus,
    pub conversation: ConversationView,
    pub diagnostics: DiagnosticsView,
    pub queue: QueueView,
    pub selection: SelectionView,
    pub catalog: Option<ProviderCatalogView>,
    pub notices: Vec<Notice>,
}

impl GuiSnapshot {
    #[must_use]
    pub fn from_ui(snapshot: &UiSnapshot) -> Option<Self> {
        let conversation = snapshot.conversation.clone()?;
        Some(Self {
            session_id: conversation.session_id.to_string(),
            as_of_seq: snapshot.as_of_seq,
            status: snapshot.status,
            conversation,
            diagnostics: snapshot.diagnostics.clone(),
            queue: snapshot.queue.clone().unwrap_or_default(),
            selection: snapshot.selection.clone(),
            catalog: snapshot.catalog.clone(),
            notices: snapshot.notices.clone(),
        })
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum GuiEvent {
    Snapshot {
        session_id: String,
        snapshot: Box<GuiSnapshot>,
    },
    Stream {
        session_id: String,
        text: String,
        reasoning: String,
        tool: Option<String>,
    },
    Pty {
        id: u64,
        data: String,
    },
    PtyExit {
        id: u64,
        code: Option<i32>,
    },
    Notice {
        level: String,
        text: String,
    },
}

/// One ordered channel shared by every open session. A Channel preserves
/// order, unlike a global event emit under concurrent producers.
pub struct EventSink {
    channel: Mutex<Option<Channel<GuiEvent>>>,
}

impl EventSink {
    #[must_use]
    pub fn new() -> Self {
        Self {
            channel: Mutex::new(None),
        }
    }

    pub fn set(&self, channel: Channel<GuiEvent>) {
        let mut slot = self
            .channel
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *slot = Some(channel);
    }

    pub fn emit(&self, event: GuiEvent) {
        let slot = self
            .channel
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(channel) = slot.as_ref() {
            let _ = channel.send(event);
        }
    }
}
