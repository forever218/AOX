//! LLM stream protocol, block assembler, and mock adapter.
#![forbid(unsafe_code)]

mod collect;
mod mock;
pub mod sse;

pub use collect::{
    collect_stream, collect_stream_with, finalize_collected, ChunkObserver, CollectionFailure,
};
pub use mock::{MockAdapter, MockResponse};
pub use sse::{SseDecoder, SseFrame};

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use aox_types::{
    ApiErrorClass, ContentBlock, ErrorCode, Message, TokenUsage, ToolCallId, ToolSchema,
};
use futures_core::stream::BoxStream;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

pub use aox_types::MAX_MEDIA_PER_REQUEST;

/// Per-message block indices of images and documents that exceed the request
/// media cap, oldest first.
#[must_use]
pub fn excess_media(messages: &[Message]) -> BTreeMap<usize, BTreeSet<usize>> {
    let mut positions = Vec::new();
    for (message_index, message) in messages.iter().enumerate() {
        for (block_index, block) in message.content.iter().enumerate() {
            if block.is_image() || block.is_document() {
                positions.push((message_index, block_index));
            }
        }
    }
    let excess = positions.len().saturating_sub(MAX_MEDIA_PER_REQUEST);
    let mut omitted: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    for (message_index, block_index) in positions.into_iter().take(excess) {
        omitted
            .entry(message_index)
            .or_default()
            .insert(block_index);
    }
    omitted
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModelRequest {
    pub provider: String,
    pub model: String,
    pub system: Option<String>,
    /// Byte offset in `system` where the cached stable prefix ends.
    pub cache_boundary: Option<usize>,
    /// Shared assembled messages; cloning the request does not copy history.
    pub messages: std::sync::Arc<Vec<Message>>,
    pub tools: Vec<ToolSchema>,
    pub max_output_tokens: u32,
    pub reasoning_effort: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BlockType {
    Text,
    Reasoning,
    ToolCall,
}

#[derive(Clone, Debug, PartialEq)]
pub enum StreamChunk {
    BlockStart {
        index: u32,
        block_type: BlockType,
    },
    TextDelta {
        index: u32,
        text: String,
    },
    ReasoningDelta {
        index: u32,
        text: String,
    },
    ReasoningSignatureDelta {
        index: u32,
        signature: String,
    },
    ToolCallDelta {
        index: u32,
        id: Option<ToolCallId>,
        name: Option<String>,
        arguments_delta: String,
    },
    BlockEnd {
        index: u32,
        block: ContentBlock,
    },
    Usage(TokenUsage),
    /// Transport keep-alive with no model content; resets stream idle watchdogs.
    Heartbeat,
    Finish {
        reason: FinishReason,
        replay_state: Option<Value>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FinishReason {
    Stop,
    ToolCalls,
    Length,
    PauseTurn,
    Interrupted,
    Error,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolCall {
    pub id: ToolCallId,
    pub name: String,
    pub arguments: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AssistantOutput {
    pub content: Vec<ContentBlock>,
    pub usage: TokenUsage,
    pub finish: FinishReason,
    pub replay_state: Option<Value>,
}

impl AssistantOutput {
    #[must_use]
    pub fn tool_calls(&self) -> Vec<ToolCall> {
        self.content
            .iter()
            .filter_map(|block| match block {
                ContentBlock::ToolCall {
                    id,
                    name,
                    arguments,
                } => Some(ToolCall {
                    id: id.clone(),
                    name: name.clone(),
                    arguments: arguments.clone(),
                }),
                _ => None,
            })
            .collect()
    }

    #[must_use]
    pub fn text(&self) -> String {
        self.content
            .iter()
            .filter_map(ContentBlock::as_text)
            .collect::<Vec<_>>()
            .join("")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Collected {
    pub output: AssistantOutput,
    pub chunks: Vec<StreamChunk>,
    pub saw_finish: bool,
}

#[derive(Clone, Debug, thiserror::Error)]
#[error("{class:?}: {message}")]
pub struct LlmError {
    pub class: ApiErrorClass,
    pub code: ErrorCode,
    pub message: String,
    pub retry_after_ms: Option<u64>,
    pub status: Option<u16>,
    pub request_id: Option<String>,
}

impl LlmError {
    #[must_use]
    pub fn new(class: ApiErrorClass, message: impl Into<String>) -> Self {
        Self {
            class,
            code: ErrorCode::LlmError,
            message: message.into(),
            retry_after_ms: None,
            status: None,
            request_id: None,
        }
    }

    #[must_use]
    pub fn retryable(message: impl Into<String>) -> Self {
        Self::new(ApiErrorClass::Retryable, message)
    }

    #[must_use]
    pub fn fatal(message: impl Into<String>) -> Self {
        Self::new(ApiErrorClass::Fatal, message)
    }

    #[must_use]
    pub fn abort(message: impl Into<String>) -> Self {
        Self::new(ApiErrorClass::Abort, message)
    }

    #[must_use]
    pub fn with_code(mut self, code: ErrorCode) -> Self {
        self.code = code;
        self
    }

    #[must_use]
    pub fn with_retry_after(mut self, millis: u64) -> Self {
        self.retry_after_ms = Some(millis);
        self
    }

    #[must_use]
    pub fn with_status(mut self, status: u16) -> Self {
        self.status = Some(status);
        self
    }

    #[must_use]
    pub fn with_request_id(mut self, request_id: impl Into<String>) -> Self {
        self.request_id = Some(request_id.into());
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdapterTelemetryEvent {
    HttpResponse {
        provider: String,
        model: String,
        status: u16,
        request_id: Option<String>,
        retry_after_ms: Option<u64>,
        elapsed_ms: u64,
    },
    StreamRecovery {
        provider: String,
        model: String,
        code: ErrorCode,
        detail: String,
    },
    OAuthRefresh {
        provider: String,
        succeeded: bool,
        status: Option<u16>,
        retryable: bool,
        detail: Option<String>,
    },
}

pub trait LlmTelemetryObserver: Send + Sync {
    fn on_event(&self, event: AdapterTelemetryEvent);
}

pub trait LlmAdapter: Send + Sync {
    fn name(&self) -> &str;

    /// Whether the provider accepts image content blocks.
    fn supports_images(&self) -> bool {
        true
    }

    fn stream<'a>(
        &'a self,
        request: &'a ModelRequest,
        cancel: CancellationToken,
    ) -> BoxStream<'a, Result<StreamChunk, LlmError>>;
}

#[derive(Debug, Default)]
pub struct Assembler {
    partials: std::collections::BTreeMap<u32, PartialBlock>,
    order: Vec<u32>,
    usage: TokenUsage,
    finish: Option<FinishReason>,
    replay_state: Option<Value>,
}

#[derive(Debug, Default)]
struct PartialBlock {
    block_type: Option<BlockType>,
    text: String,
    reasoning_signature: Option<String>,
    tool_call_id: Option<ToolCallId>,
    tool_call_name: String,
    tool_call_arguments: String,
    block: Option<ContentBlock>,
}

impl Assembler {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, chunk: StreamChunk) -> Result<(), LlmError> {
        match chunk {
            StreamChunk::BlockStart { index, block_type } => {
                let partial = self.ensure(index, block_type);
                if partial.block_type.is_none() {
                    partial.block_type = Some(block_type);
                }
            }
            StreamChunk::TextDelta { index, text } => {
                let partial = self.ensure(index, BlockType::Text);
                if partial.block.is_none() {
                    partial.text.push_str(&text);
                }
            }
            StreamChunk::ReasoningDelta { index, text } => {
                let partial = self.ensure(index, BlockType::Reasoning);
                if partial.block.is_none() {
                    partial.text.push_str(&text);
                }
            }
            StreamChunk::ReasoningSignatureDelta { index, signature } => {
                let partial = self.ensure(index, BlockType::Reasoning);
                if partial.block.is_none() {
                    partial
                        .reasoning_signature
                        .get_or_insert_with(String::new)
                        .push_str(&signature);
                }
            }
            StreamChunk::ToolCallDelta {
                index,
                id,
                name,
                arguments_delta,
            } => {
                let partial = self.ensure(index, BlockType::ToolCall);
                if partial.block.is_none() {
                    if let Some(id) = id {
                        partial.tool_call_id = Some(id);
                    }
                    if let Some(name) = name {
                        partial.tool_call_name = name;
                    }
                    partial.tool_call_arguments.push_str(&arguments_delta);
                }
            }
            StreamChunk::BlockEnd { index, block } => {
                let block_type = block_type(&block);
                let partial = self.ensure(index, block_type);
                if partial.block.is_none() {
                    partial.block = Some(block);
                }
            }
            StreamChunk::Usage(usage) => self.usage = usage,
            StreamChunk::Heartbeat => {}
            StreamChunk::Finish {
                reason,
                replay_state,
            } => {
                self.finish = Some(reason);
                self.replay_state = replay_state;
            }
        }
        Ok(())
    }

    fn ensure(&mut self, index: u32, block_type: BlockType) -> &mut PartialBlock {
        if !self.partials.contains_key(&index) {
            self.order.push(index);
            self.partials.insert(
                index,
                PartialBlock {
                    block_type: Some(block_type),
                    ..PartialBlock::default()
                },
            );
        }
        self.partials.get_mut(&index).expect("inserted partial")
    }

    #[must_use]
    pub fn finish(self) -> AssistantOutput {
        let finish = self.finish.unwrap_or(FinishReason::Stop);
        let mut content = self.assemble_blocks();
        let dropped_tool_calls = finish == FinishReason::Length
            && content
                .iter()
                .any(|block| matches!(block, ContentBlock::ToolCall { .. }));
        if finish == FinishReason::Length {
            content.retain(|block| !matches!(block, ContentBlock::ToolCall { .. }));
        }
        AssistantOutput {
            content,
            usage: self.usage,
            finish,
            replay_state: if dropped_tool_calls {
                None
            } else {
                self.replay_state
            },
        }
    }

    #[must_use]
    pub fn finish_interrupted(self) -> AssistantOutput {
        let content = self
            .assemble_blocks()
            .into_iter()
            .filter(|block| match block {
                ContentBlock::Text { text } | ContentBlock::Reasoning { text, .. } => {
                    !text.trim().is_empty()
                }
                _ => false,
            })
            .collect();
        AssistantOutput {
            content,
            usage: self.usage,
            finish: FinishReason::Interrupted,
            replay_state: self.replay_state,
        }
    }

    fn assemble_blocks(&self) -> Vec<ContentBlock> {
        self.order
            .iter()
            .filter_map(|index| self.partials.get(index).map(|partial| (*index, partial)))
            .map(|(index, partial)| {
                if let Some(block) = &partial.block {
                    return block.clone();
                }
                match partial.block_type.unwrap_or(BlockType::Text) {
                    BlockType::Text => ContentBlock::Text {
                        text: partial.text.clone(),
                    },
                    BlockType::Reasoning => ContentBlock::Reasoning {
                        text: partial.text.clone(),
                        signature: partial.reasoning_signature.clone(),
                    },
                    BlockType::ToolCall => ContentBlock::ToolCall {
                        id: partial
                            .tool_call_id
                            .clone()
                            .or_else(|| ToolCallId::new(format!("call-{index}")).ok())
                            .expect("valid fallback id"),
                        name: partial.tool_call_name.clone(),
                        arguments: if partial.tool_call_arguments.trim().is_empty() {
                            "{}".to_string()
                        } else {
                            partial.tool_call_arguments.clone()
                        },
                    },
                }
            })
            .collect()
    }
}

fn block_type(block: &ContentBlock) -> BlockType {
    match block {
        ContentBlock::Text { .. } => BlockType::Text,
        ContentBlock::Reasoning { .. } => BlockType::Reasoning,
        ContentBlock::ToolCall { .. } => BlockType::ToolCall,
        ContentBlock::Image { .. }
        | ContentBlock::File { .. }
        | ContentBlock::ImageRef { .. }
        | ContentBlock::FileRef { .. }
        | ContentBlock::Document { .. } => BlockType::Text,
    }
}

impl fmt::Display for FinishReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let value = match self {
            Self::Stop => "stop",
            Self::ToolCalls => "tool_calls",
            Self::Length => "length",
            Self::PauseTurn => "pause_turn",
            Self::Interrupted => "interrupted",
            Self::Error => "error",
        };
        f.write_str(value)
    }
}
