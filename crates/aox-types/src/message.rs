use serde::{Deserialize, Serialize};

use crate::content::{ContentBlock, ToolResult};
use crate::id::{GoalId, MessageId, ScheduleId, ToolCallId};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    System,
    Developer,
    User,
    Assistant,
    Tool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum MessageSource {
    User,
    Model {
        provider: String,
        model: String,
    },
    Tool {
        call_id: ToolCallId,
    },
    System,
    Plugin {
        name: String,
    },
    CompactCheckpoint,
    /// A model-visible notice about a committed runtime change, such as a
    /// working-directory move.
    WorkingDirectory,
    /// One admitted automatic goal round.
    Goal {
        goal_id: GoalId,
        revision: u32,
        round: u32,
    },
    /// One delivered scheduled occurrence.
    Schedule {
        schedule_id: ScheduleId,
        occurrence_at_ms: i64,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub id: MessageId,
    pub role: MessageRole,
    pub source: MessageSource,
    pub content: Vec<ContentBlock>,
    pub created_at: i64,
    #[serde(default)]
    pub is_error: bool,
}

impl Message {
    #[must_use]
    pub fn new(role: MessageRole, source: MessageSource, content: Vec<ContentBlock>) -> Self {
        Self {
            id: MessageId::new(),
            role,
            source,
            content,
            created_at: now_millis(),
            is_error: false,
        }
    }

    #[must_use]
    pub fn user(text: impl Into<String>) -> Self {
        Self::new(
            MessageRole::User,
            MessageSource::User,
            vec![ContentBlock::text(text)],
        )
    }

    #[must_use]
    pub fn system(text: impl Into<String>) -> Self {
        Self::new(
            MessageRole::System,
            MessageSource::System,
            vec![ContentBlock::text(text)],
        )
    }

    #[must_use]
    pub fn developer(text: impl Into<String>) -> Self {
        Self::new(
            MessageRole::Developer,
            MessageSource::System,
            vec![ContentBlock::text(text)],
        )
    }

    #[must_use]
    pub fn assistant(
        text: impl Into<String>,
        provider: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        Self::new(
            MessageRole::Assistant,
            MessageSource::Model {
                provider: provider.into(),
                model: model.into(),
            },
            vec![ContentBlock::text(text)],
        )
    }

    #[must_use]
    pub fn tool_result(result: ToolResult) -> Self {
        Self {
            id: MessageId::new(),
            role: MessageRole::Tool,
            source: MessageSource::Tool {
                call_id: result.call_id.clone(),
            },
            content: result.content,
            created_at: now_millis(),
            is_error: result.is_error,
        }
    }

    #[must_use]
    pub fn text(&self) -> String {
        self.content
            .iter()
            .filter_map(ContentBlock::as_text)
            .collect::<Vec<_>>()
            .join("")
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.content.is_empty()
    }

    #[must_use]
    pub fn with_error(mut self, is_error: bool) -> Self {
        self.is_error = is_error;
        self
    }
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or_default()
}
