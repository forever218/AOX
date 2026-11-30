use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use aox_types::{ApiErrorClass, ContentBlock, MessageRole, TokenUsage, ToolCallId};
use futures_core::stream::BoxStream;
use tokio_util::sync::CancellationToken;

use crate::{BlockType, FinishReason, LlmAdapter, LlmError, ModelRequest, StreamChunk};

#[derive(Clone, Debug)]
pub struct MockResponse {
    items: Vec<Result<StreamChunk, LlmError>>,
}

impl MockResponse {
    #[must_use]
    pub fn from_chunks(chunks: Vec<StreamChunk>) -> Self {
        Self {
            items: chunks.into_iter().map(Ok).collect(),
        }
    }

    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self::from_chunks(vec![
            StreamChunk::BlockStart {
                index: 0,
                block_type: BlockType::Text,
            },
            StreamChunk::TextDelta {
                index: 0,
                text: text.into(),
            },
            StreamChunk::Usage(TokenUsage::default()),
            StreamChunk::Finish {
                reason: FinishReason::Stop,
                replay_state: None,
            },
        ])
    }

    #[must_use]
    pub fn reasoning(text: impl Into<String>, answer: impl Into<String>) -> Self {
        Self::from_chunks(vec![
            StreamChunk::BlockStart {
                index: 0,
                block_type: BlockType::Reasoning,
            },
            StreamChunk::ReasoningDelta {
                index: 0,
                text: text.into(),
            },
            StreamChunk::BlockStart {
                index: 1,
                block_type: BlockType::Text,
            },
            StreamChunk::TextDelta {
                index: 1,
                text: answer.into(),
            },
            StreamChunk::Usage(TokenUsage::default()),
            StreamChunk::Finish {
                reason: FinishReason::Stop,
                replay_state: None,
            },
        ])
    }

    #[must_use]
    pub fn tool_call(
        id: ToolCallId,
        name: impl Into<String>,
        arguments: impl Into<String>,
    ) -> Self {
        let name = name.into();
        let arguments = arguments.into();
        Self::from_chunks(vec![
            StreamChunk::BlockStart {
                index: 0,
                block_type: BlockType::ToolCall,
            },
            StreamChunk::ToolCallDelta {
                index: 0,
                id: Some(id.clone()),
                name: Some(name.clone()),
                arguments_delta: arguments.clone(),
            },
            StreamChunk::BlockEnd {
                index: 0,
                block: ContentBlock::ToolCall {
                    id,
                    name,
                    arguments,
                },
            },
            StreamChunk::Usage(TokenUsage::default()),
            StreamChunk::Finish {
                reason: FinishReason::ToolCalls,
                replay_state: None,
            },
        ])
    }

    #[must_use]
    pub fn error(class: ApiErrorClass, message: impl Into<String>) -> Self {
        Self {
            items: vec![Err(LlmError::new(class, message))],
        }
    }

    #[must_use]
    pub fn failure(error: LlmError) -> Self {
        Self {
            items: vec![Err(error)],
        }
    }

    #[must_use]
    pub fn block(index: u32, block: ContentBlock) -> Self {
        Self::from_chunks(vec![StreamChunk::BlockEnd { index, block }])
    }
}

pub struct MockAdapter {
    responses: Mutex<VecDeque<MockResponse>>,
    delay: Duration,
    echo: bool,
    requests: Mutex<Vec<ModelRequest>>,
}

impl MockAdapter {
    #[must_use]
    pub fn new(responses: Vec<MockResponse>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            delay: Duration::ZERO,
            echo: false,
            requests: Mutex::new(Vec::new()),
        }
    }

    #[must_use]
    pub fn echo() -> Self {
        Self {
            responses: Mutex::new(VecDeque::new()),
            delay: Duration::ZERO,
            echo: true,
            requests: Mutex::new(Vec::new()),
        }
    }

    #[must_use]
    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    #[must_use]
    pub fn requests(&self) -> Vec<ModelRequest> {
        self.requests
            .lock()
            .expect("mock request log poisoned")
            .clone()
    }

    pub fn push(&self, response: MockResponse) {
        self.responses
            .lock()
            .expect("mock response queue poisoned")
            .push_back(response);
    }

    fn next_response(&self, request: &ModelRequest) -> Option<MockResponse> {
        let mut responses = self.responses.lock().expect("mock response queue poisoned");
        if let Some(response) = responses.pop_front() {
            return Some(response);
        }
        self.echo
            .then(|| MockResponse::text(format!("Mock reply: {}", last_user_text(request))))
    }
}

impl LlmAdapter for MockAdapter {
    fn name(&self) -> &str {
        "mock"
    }

    fn stream<'a>(
        &'a self,
        request: &'a ModelRequest,
        cancel: CancellationToken,
    ) -> BoxStream<'a, Result<StreamChunk, LlmError>> {
        self.requests
            .lock()
            .expect("mock request log poisoned")
            .push(request.clone());
        let Some(response) = self.next_response(request) else {
            return Box::pin(async_stream::stream! {
                yield Err(LlmError::retryable("mock script exhausted"));
            });
        };
        let delay = self.delay;
        Box::pin(async_stream::stream! {
            for item in response.items {
                if cancel.is_cancelled() {
                    break;
                }
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                if cancel.is_cancelled() {
                    break;
                }
                yield item;
            }
        })
    }
}

fn last_user_text(request: &ModelRequest) -> String {
    request
        .messages
        .iter()
        .rev()
        .find(|message| message.role == MessageRole::User)
        .map_or_else(|| "hello".to_string(), aox_types::Message::text)
}
