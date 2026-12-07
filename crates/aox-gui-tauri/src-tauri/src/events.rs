use std::sync::Mutex;

use aox_api::{
    AgentStatus, ConversationView, DiagnosticsView, Notice, ProviderCatalogView, QueueView,
    SelectionView, SubagentTaskView,
};
use aox_types::EventSeq;
use aox_ui::UiSnapshot;
use serde::Serialize;
use tauri::ipc::Channel;

#[derive(Clone, Debug, Serialize)]
pub struct McpOAuthView {
    pub id: String,
    pub phase: String,
    pub authorization_url: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SubagentView {
    pub id: String,
    pub name: String,
    pub prompt: String,
    pub status: String,
    pub output: String,
    pub tool_uses: usize,
    pub duration_ms: u64,
    pub tokens: u64,
    pub last_activity: Option<String>,
    pub recent_tools: Vec<String>,
    pub interrupted: bool,
}

impl SubagentView {
    #[must_use]
    pub fn from_task(task: &SubagentTaskView) -> Self {
        Self {
            id: task.id.to_string(),
            name: task.name.clone(),
            prompt: task.prompt.clone(),
            status: task.status.label().to_string(),
            output: task.output.clone(),
            tool_uses: task.tool_uses,
            duration_ms: u64::try_from(task.duration_ms).unwrap_or(u64::MAX),
            tokens: task.usage.total_tokens(),
            last_activity: task.last_activity.clone(),
            recent_tools: task.recent_tools.clone(),
            interrupted: task.interrupted,
        }
    }
}

/// The compact render snapshot sent to the webview. It contains only values a
/// frontend may render; the session JSONL log stays the source of truth.
#[derive(Clone, Debug, Serialize)]
pub struct GuiSnapshot {
    pub session_id: String,
    pub as_of_seq: EventSeq,
    pub status: AgentStatus,
    pub conversation: ConversationView,
    pub diagnostics: DiagnosticsView,
    pub metrics: aox_api::MetricsView,
    pub working_directory: String,
    pub additional_directories: Vec<String>,
    pub resume_state: String,
    pub queue: QueueView,
    pub selection: SelectionView,
    pub catalog: Option<ProviderCatalogView>,
    pub notices: Vec<Notice>,
    pub subagents: Vec<SubagentView>,
}

impl GuiSnapshot {
    #[must_use]
    pub fn from_ui(snapshot: &UiSnapshot, subagents: Vec<SubagentView>) -> Option<Self> {
        let conversation = snapshot.conversation.clone()?;
        Some(Self {
            session_id: conversation.session_id.to_string(),
            as_of_seq: snapshot.as_of_seq,
            status: snapshot.status,
            conversation,
            diagnostics: snapshot.diagnostics.clone(),
            metrics: snapshot.metrics.clone(),
            working_directory: String::new(),
            additional_directories: Vec::new(),
            resume_state: "balanced".to_string(),
            queue: snapshot.queue.clone().unwrap_or_default(),
            selection: snapshot.selection.clone(),
            catalog: snapshot.catalog.clone(),
            notices: snapshot.notices.clone(),
            subagents,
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
