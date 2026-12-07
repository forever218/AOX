use std::time::Duration;

use aox_llm::{
    collect_stream, collect_stream_with, Assembler, BlockType, FinishReason, LlmAdapter,
    MockAdapter, MockResponse, ModelRequest, StreamChunk,
};
use aox_types::{ApiErrorClass, ContentBlock, ErrorCode, Message, ToolCallId};
use tokio_util::sync::CancellationToken;

fn request() -> ModelRequest {
    ModelRequest {
        provider: "mock".to_string(),
        model: "mock-1".to_string(),
        system: None,
        cache_boundary: None,
        messages: vec![Message::user("hello")].into(),
        tools: Vec::new(),
        max_output_tokens: 128,
        reasoning_effort: None,
    }
}

#[test]
fn assembler_folds_text_and_tool_calls() {
    let id = ToolCallId::new("call-1").unwrap();
    let mut assembler = Assembler::new();
    assembler
        .push(StreamChunk::BlockStart {
            index: 0,
            block_type: BlockType::Text,
        })
        .unwrap();
    assembler
        .push(StreamChunk::TextDelta {
            index: 0,
            text: "Hello".to_string(),
        })
        .unwrap();
    assembler
        .push(StreamChunk::BlockStart {
            index: 1,
            block_type: BlockType::ToolCall,
        })
        .unwrap();
    assembler
        .push(StreamChunk::ToolCallDelta {
            index: 1,
            id: Some(id.clone()),
            name: Some("echo".to_string()),
            arguments_delta: "{\"text\":\"hi\"}".to_string(),
        })
        .unwrap();
    assembler
        .push(StreamChunk::Finish {
            reason: FinishReason::ToolCalls,
            replay_state: None,
        })
        .unwrap();
    let output = assembler.finish();
    assert_eq!(output.text(), "Hello");
    assert_eq!(output.tool_calls().len(), 1);
    assert_eq!(output.tool_calls()[0].id, id);
}

#[test]
fn reasoning_signature_survives_assembly() {
    let mut assembler = Assembler::new();
    assembler
        .push(StreamChunk::BlockStart {
            index: 0,
            block_type: BlockType::Reasoning,
        })
        .unwrap();
    assembler
        .push(StreamChunk::ReasoningDelta {
            index: 0,
            text: "thinking".to_string(),
        })
        .unwrap();
    assembler
        .push(StreamChunk::ReasoningSignatureDelta {
            index: 0,
            signature: "sig-1".to_string(),
        })
        .unwrap();
    let output = assembler.finish();
    assert_eq!(
        output.content,
        vec![ContentBlock::Reasoning {
            text: "thinking".to_string(),
            signature: Some("sig-1".to_string()),
        }]
    );
}

#[test]
fn missing_tool_id_uses_the_block_index() {
    let mut assembler = Assembler::new();
    assembler
        .push(StreamChunk::BlockStart {
            index: 4,
            block_type: BlockType::ToolCall,
        })
        .unwrap();
    assembler
        .push(StreamChunk::ToolCallDelta {
            index: 4,
            id: None,
            name: Some("echo".to_string()),
            arguments_delta: "{}".to_string(),
        })
        .unwrap();
    let output = assembler.finish();
    assert_eq!(
        output.tool_calls()[0].id,
        ToolCallId::new("call-4").unwrap()
    );
}

#[test]
fn length_finish_drops_replay_state_with_tool_calls() {
    let mut assembler = Assembler::new();
    assembler
        .push(StreamChunk::ToolCallDelta {
            index: 0,
            id: Some(ToolCallId::new("call-1").unwrap()),
            name: Some("echo".to_string()),
            arguments_delta: "{}".to_string(),
        })
        .unwrap();
    assembler
        .push(StreamChunk::Finish {
            reason: FinishReason::Length,
            replay_state: Some(serde_json::json!({"blocks": [{"type": "tool"}]})),
        })
        .unwrap();
    let output = assembler.finish();
    assert!(output.tool_calls().is_empty());
    assert!(output.replay_state.is_none());
}

#[test]
fn length_finish_with_only_truncated_tools_is_not_empty() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let adapter = MockAdapter::new(vec![MockResponse::from_chunks(vec![
            StreamChunk::ToolCallDelta {
                index: 0,
                id: Some(ToolCallId::new("call-1").unwrap()),
                name: Some("echo".to_string()),
                arguments_delta: "{\"text\":".to_string(),
            },
            StreamChunk::Finish {
                reason: FinishReason::Length,
                replay_state: None,
            },
        ])]);
        let cancel = CancellationToken::new();
        let request = request();
        let stream = adapter.stream(&request, cancel.clone());
        let collected = collect_stream(stream, &cancel).await.unwrap();
        assert_eq!(collected.output.finish, FinishReason::Length);
        assert!(collected.output.content.is_empty());
    });
}

#[test]
fn length_finish_drops_tool_calls() {
    let id = ToolCallId::new("call-1").unwrap();
    let mut assembler = Assembler::new();
    assembler
        .push(StreamChunk::TextDelta {
            index: 0,
            text: "cut".to_string(),
        })
        .unwrap();
    assembler
        .push(StreamChunk::ToolCallDelta {
            index: 1,
            id: Some(id),
            name: Some("echo".to_string()),
            arguments_delta: "{\"text\":\"partial\"}".to_string(),
        })
        .unwrap();
    assembler
        .push(StreamChunk::Finish {
            reason: FinishReason::Length,
            replay_state: None,
        })
        .unwrap();
    let output = assembler.finish();
    assert_eq!(output.finish, FinishReason::Length);
    assert!(output.tool_calls().is_empty());
    assert_eq!(output.text(), "cut");
}

#[test]
fn interrupted_output_drops_tool_calls_and_blank_text() {
    let mut assembler = Assembler::new();
    assembler
        .push(StreamChunk::TextDelta {
            index: 0,
            text: "visible".to_string(),
        })
        .unwrap();
    assembler
        .push(StreamChunk::ToolCallDelta {
            index: 1,
            id: Some(ToolCallId::new("call-1").unwrap()),
            name: Some("echo".to_string()),
            arguments_delta: "{}".to_string(),
        })
        .unwrap();
    let output = assembler.finish_interrupted();
    assert_eq!(output.finish, FinishReason::Interrupted);
    assert!(output.tool_calls().is_empty());
    assert_eq!(output.content, vec![ContentBlock::text("visible")]);
}

#[tokio::test]
async fn empty_stream_is_a_retryable_failure() {
    let adapter = MockAdapter::new(vec![MockResponse::from_chunks(vec![StreamChunk::Finish {
        reason: FinishReason::Stop,
        replay_state: None,
    }])]);
    let cancel = CancellationToken::new();
    let request = request();
    let stream = adapter.stream(&request, cancel.clone());
    let failure = collect_stream(stream, &cancel).await.unwrap_err();
    assert_eq!(failure.error.class, ApiErrorClass::Retryable);
    assert_eq!(failure.error.code, ErrorCode::EmptyResponse);
}

#[tokio::test]
async fn unterminated_stream_is_a_retryable_failure() {
    let adapter = MockAdapter::new(vec![MockResponse::from_chunks(vec![
        StreamChunk::TextDelta {
            index: 0,
            text: "partial".to_string(),
        },
    ])]);
    let cancel = CancellationToken::new();
    let request = request();
    let stream = adapter.stream(&request, cancel.clone());
    let failure = collect_stream(stream, &cancel).await.unwrap_err();
    assert_eq!(failure.error.code, ErrorCode::UnterminatedStream);
}

#[tokio::test]
async fn chunk_observer_receives_stream_chunks() {
    use std::sync::{Arc, Mutex};
    let seen = Arc::new(Mutex::new(Vec::new()));
    let observer: aox_llm::ChunkObserver = {
        let seen = seen.clone();
        Arc::new(move |chunk: &StreamChunk| {
            seen.lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(chunk.clone());
        })
    };
    let adapter = MockAdapter::new(vec![MockResponse::text("hi")]);
    let cancel = CancellationToken::new();
    let request = request();
    let stream = adapter.stream(&request, cancel.clone());
    collect_stream_with(stream, &cancel, None, Some(&observer))
        .await
        .unwrap();
    let seen = seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    assert!(seen
        .iter()
        .any(|chunk| matches!(chunk, StreamChunk::TextDelta { .. })));
    assert!(seen
        .iter()
        .any(|chunk| matches!(chunk, StreamChunk::Finish { .. })));
}

#[tokio::test]
async fn idle_stream_is_a_retryable_timeout() {
    let adapter =
        MockAdapter::new(vec![MockResponse::text("slow")]).with_delay(Duration::from_millis(80));
    let cancel = CancellationToken::new();
    let request = request();
    let stream = adapter.stream(&request, cancel.clone());
    let failure = collect_stream_with(stream, &cancel, Some(Duration::from_millis(10)), None)
        .await
        .unwrap_err();
    assert_eq!(failure.error.class, ApiErrorClass::Retryable);
    assert_eq!(failure.error.code, ErrorCode::IdleTimeout);
}

#[tokio::test]
async fn heartbeats_keep_the_idle_watchdog_alive() {
    let stream: futures_util::stream::BoxStream<'_, Result<StreamChunk, aox_llm::LlmError>> =
        Box::pin(async_stream::stream! {
            for _ in 0..6 {
                tokio::time::sleep(Duration::from_millis(40)).await;
                yield Ok(StreamChunk::Heartbeat);
            }
            yield Ok(StreamChunk::BlockStart {
                index: 0,
                block_type: BlockType::Text,
            });
            yield Ok(StreamChunk::TextDelta {
                index: 0,
                text: "alive".to_string(),
            });
            yield Ok(StreamChunk::Finish {
                reason: FinishReason::Stop,
                replay_state: None,
            });
        });
    let cancel = CancellationToken::new();
    let collected = collect_stream_with(stream, &cancel, Some(Duration::from_millis(150)), None)
        .await
        .unwrap();
    assert_eq!(collected.output.text(), "alive");
    assert_eq!(collected.output.finish, FinishReason::Stop);
}

#[tokio::test]
async fn cancellation_returns_an_interrupted_prefix() {
    let adapter =
        MockAdapter::new(vec![MockResponse::text("slow")]).with_delay(Duration::from_millis(30));
    let cancel = CancellationToken::new();
    let task_cancel = cancel.clone();
    let adapter = std::sync::Arc::new(adapter);
    let task = tokio::spawn(async move {
        let request = request();
        let stream = adapter.stream(&request, task_cancel.clone());
        collect_stream(stream, &task_cancel).await
    });
    tokio::time::sleep(Duration::from_millis(5)).await;
    cancel.cancel();
    let collected = task.await.unwrap().unwrap();
    assert_eq!(collected.output.finish, FinishReason::Interrupted);
}

#[test]
fn reasoning_signature_deltas_append_across_chunks() {
    let mut assembler = Assembler::new();
    assembler
        .push(StreamChunk::BlockStart {
            index: 0,
            block_type: BlockType::Reasoning,
        })
        .unwrap();
    assembler
        .push(StreamChunk::ReasoningDelta {
            index: 0,
            text: "thinking".to_string(),
        })
        .unwrap();
    assembler
        .push(StreamChunk::ReasoningSignatureDelta {
            index: 0,
            signature: "sig-part-1-".to_string(),
        })
        .unwrap();
    assembler
        .push(StreamChunk::ReasoningSignatureDelta {
            index: 0,
            signature: "sig-part-2".to_string(),
        })
        .unwrap();
    let output = assembler.finish();
    assert_eq!(
        output.content,
        vec![ContentBlock::Reasoning {
            text: "thinking".to_string(),
            signature: Some("sig-part-1-sig-part-2".to_string()),
        }]
    );
}

#[test]
fn pause_turn_finish_reason_displays_wire_value() {
    assert_eq!(FinishReason::PauseTurn.to_string(), "pause_turn");
}

#[test]
fn empty_tool_call_arguments_materialize_as_empty_object() {
    let mut assembler = Assembler::new();
    assembler
        .push(StreamChunk::ToolCallDelta {
            index: 0,
            id: Some(ToolCallId::new("call-1").unwrap()),
            name: Some("ping".to_string()),
            arguments_delta: String::new(),
        })
        .unwrap();
    assembler
        .push(StreamChunk::Finish {
            reason: FinishReason::ToolCalls,
            replay_state: None,
        })
        .unwrap();
    let output = assembler.finish();
    assert_eq!(output.tool_calls()[0].arguments, "{}");
}

#[tokio::test]
async fn whitespace_only_stop_response_is_retryable_empty_response() {
    let adapter = MockAdapter::new(vec![MockResponse::from_chunks(vec![
        StreamChunk::BlockStart {
            index: 0,
            block_type: BlockType::Text,
        },
        StreamChunk::TextDelta {
            index: 0,
            text: "  \n\t ".to_string(),
        },
        StreamChunk::Finish {
            reason: FinishReason::Stop,
            replay_state: None,
        },
    ])]);
    let cancel = CancellationToken::new();
    let request = request();
    let stream = adapter.stream(&request, cancel.clone());
    let failure = collect_stream(stream, &cancel).await.unwrap_err();
    assert_eq!(failure.error.class, ApiErrorClass::Retryable);
    assert_eq!(failure.error.code, ErrorCode::EmptyResponse);
}
