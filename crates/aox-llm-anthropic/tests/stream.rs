use aox_llm::{collect_stream, FinishReason, LlmAdapter, ModelRequest, StreamChunk};
use aox_llm_anthropic::{AnthropicAdapter, AnthropicConfig};
use aox_types::{ApiErrorClass, ContentBlock, ErrorCode, Message, ToolCallId, ToolResult};
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn request() -> ModelRequest {
    ModelRequest {
        provider: "anthropic".to_string(),
        model: "claude-test".to_string(),
        system: Some("be concise".to_string()),
        cache_boundary: None,
        messages: vec![Message::user("hello")].into(),
        tools: Vec::new(),
        max_output_tokens: 128,
        reasoning_effort: None,
    }
}

fn adapter(server: &MockServer) -> AnthropicAdapter {
    AnthropicAdapter::new(AnthropicConfig::new("test-key").with_base_url(server.uri())).unwrap()
}

fn sse(body: &str) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(body.to_string())
}

#[tokio::test]
async fn maps_text_thinking_signature_and_cumulative_usage() {
    let server = MockServer::start().await;
    let body = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":10,\"cache_read_input_tokens\":2,\"output_tokens\":0}}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"why\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"sig-1\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"answer\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"input_tokens\":0,\"cache_read_input_tokens\":0,\"output_tokens\":4}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
    );
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse(body))
        .mount(&server)
        .await;

    let request = request();
    let cancel = CancellationToken::new();
    let adapter = adapter(&server);
    let stream = adapter.stream(&request, cancel.clone());
    let collected = collect_stream(stream, &cancel).await.unwrap();
    assert_eq!(collected.output.text(), "answer");
    assert!(collected.output.content.iter().any(|block| matches!(
        block,
        ContentBlock::Reasoning { text, signature: Some(signature) }
            if text == "why" && signature == "sig-1"
    )));
    assert_eq!(collected.output.finish, FinishReason::Stop);
    assert_eq!(collected.output.usage.input_tokens, 10);
    assert_eq!(collected.output.usage.cache_read_input_tokens, 2);
    assert_eq!(collected.output.usage.output_tokens, 4);

    let received = server.received_requests().await.unwrap();
    assert_eq!(received[0].headers.get("x-api-key").unwrap(), "test-key");
    assert_eq!(
        received[0].headers.get("anthropic-version").unwrap(),
        "2023-06-01"
    );
    let body: Value = serde_json::from_slice(&received[0].body).unwrap();
    assert_eq!(body["stream"], true);
    assert_eq!(body["system"][0]["type"], "text");
    assert_eq!(body["system"][0]["text"], "be concise");
}

#[tokio::test]
async fn maps_tool_use_input_deltas() {
    let server = MockServer::start().await;
    let body = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":3,\"output_tokens\":0}}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"read_file\",\"input\":{}}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"file_path\\\":\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"\\\"a.txt\\\"}\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":2}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
    );
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse(body))
        .mount(&server)
        .await;

    let request = request();
    let cancel = CancellationToken::new();
    let adapter = adapter(&server);
    let stream = adapter.stream(&request, cancel.clone());
    let collected = collect_stream(stream, &cancel).await.unwrap();
    let calls = collected.output.tool_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].id.as_str(), "toolu_1");
    assert_eq!(calls[0].name, "read_file");
    assert_eq!(calls[0].arguments, "{\"file_path\":\"a.txt\"}");
    assert_eq!(collected.output.finish, FinishReason::ToolCalls);
    let block_end = collected.chunks.iter().position(|chunk| {
        matches!(
            chunk,
            StreamChunk::BlockEnd {
                index: 0,
                block: ContentBlock::ToolCall { id, name, arguments }
            } if id.as_str() == "toolu_1"
                && name == "read_file"
                && arguments == "{\"file_path\":\"a.txt\"}"
        )
    });
    let finish = collected
        .chunks
        .iter()
        .position(|chunk| matches!(chunk, StreamChunk::Finish { .. }));
    assert!(
        block_end.is_some() && finish.is_some() && block_end < finish,
        "tool block end must precede the finish chunk: {:?}",
        collected.chunks
    );
}

#[tokio::test]
async fn tool_use_without_argument_deltas_gets_an_empty_object() {
    let server = MockServer::start().await;
    let body = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":3,\"output_tokens\":0}}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"todo_write\",\"input\":{}}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":1}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
    );
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse(body))
        .mount(&server)
        .await;

    let request = request();
    let cancel = CancellationToken::new();
    let adapter = adapter(&server);
    let stream = adapter.stream(&request, cancel.clone());
    let collected = collect_stream(stream, &cancel).await.unwrap();
    assert_eq!(collected.output.tool_calls()[0].arguments, "{}");
}

#[tokio::test]
async fn maps_tool_history_back_to_the_wire() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse(concat!(
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":1,\"output_tokens\":0}}}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"done\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":1}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
        )))
        .mount(&server)
        .await;

    let call_id = ToolCallId::new("toolu_1").unwrap();
    let mut assistant = Message::assistant("thinking", "anthropic", "claude-test");
    assistant.content.push(ContentBlock::Reasoning {
        text: "why".to_string(),
        signature: Some("sig".to_string()),
    });
    assistant.content.push(ContentBlock::ToolCall {
        id: call_id.clone(),
        name: "read_file".to_string(),
        arguments: "{\"file_path\":\"a.txt\"}".to_string(),
    });
    let tool = Message::tool_result(ToolResult {
        call_id: call_id.clone(),
        content: vec![ContentBlock::text("contents")],
        is_error: false,
        meta: None,
        error: None,
        canonical: None,
    });
    let mut request = request();
    request.messages = vec![Message::user("go"), assistant, tool].into();
    request.tools = vec![aox_types::ToolSchema::new(
        "read_file",
        "read",
        serde_json::json!({"type": "object"}),
    )];
    let cancel = CancellationToken::new();
    let adapter = adapter(&server);
    let stream = adapter.stream(&request, cancel.clone());
    collect_stream(stream, &cancel).await.unwrap();

    let received = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&received[0].body).unwrap();
    assert_eq!(body["tools"][0]["name"], "read_file");
    assert_eq!(body["messages"][1]["role"], "assistant");
    assert_eq!(body["messages"][1]["content"][1]["type"], "thinking");
    assert_eq!(body["messages"][1]["content"][1]["signature"], "sig");
    assert_eq!(body["messages"][1]["content"][2]["type"], "tool_use");
    assert_eq!(body["messages"][2]["content"][0]["type"], "tool_result");
    assert_eq!(body["messages"][2]["content"][0]["tool_use_id"], "toolu_1");
}

#[tokio::test]
async fn preserves_tool_result_images_and_marks_capped_media() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse(concat!(
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":1,\"output_tokens\":0}}}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"done\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":1}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
        )))
        .mount(&server)
        .await;

    let mut messages = Vec::new();
    for index in 0..21 {
        let mut message = Message::user(format!("image {index}"));
        message.content.push(ContentBlock::Image {
            source: format!("base64-{index}"),
            media_type: "image/png".to_string(),
        });
        messages.push(message);
    }
    let call_id = ToolCallId::new("toolu_1").unwrap();
    let mut assistant = Message::assistant("reading", "anthropic", "claude-test");
    assistant.content.push(ContentBlock::ToolCall {
        id: call_id.clone(),
        name: "screenshot".to_string(),
        arguments: "{}".to_string(),
    });
    messages.push(assistant);
    messages.push(Message::tool_result(ToolResult {
        call_id,
        content: vec![
            ContentBlock::text("shot"),
            ContentBlock::Image {
                source: "tool-image".to_string(),
                media_type: "image/png".to_string(),
            },
        ],
        is_error: false,
        meta: None,
        error: None,
        canonical: None,
    }));
    let mut request = request();
    request.messages = messages.into();
    let cancel = CancellationToken::new();
    let adapter = adapter(&server);
    let stream = adapter.stream(&request, cancel.clone());
    collect_stream(stream, &cancel).await.unwrap();

    let received = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&received[0].body).unwrap();
    let merged = body["messages"][0]["content"].as_array().unwrap();
    assert_eq!(
        merged
            .iter()
            .filter(|block| block["type"] == "text"
                && block["text"] == "[image omitted: request media limit reached]")
            .count(),
        2
    );
    assert_eq!(
        merged
            .iter()
            .filter(|block| block["type"] == "image")
            .count(),
        19
    );
    let tool_message = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["content"][0]["type"] == "tool_result")
        .expect("tool result message");
    let content = tool_message["content"][0]["content"].as_array().unwrap();
    assert_eq!(content[0]["type"], "text");
    assert_eq!(content[1]["type"], "image");
    assert_eq!(content[1]["source"]["data"], "tool-image");
}

#[tokio::test]
async fn maps_overloaded_errors_and_retry_after() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(529)
                .insert_header("retry-after", "3")
                .set_body_string(
                    "{\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}",
                ),
        )
        .mount(&server)
        .await;

    let request = request();
    let cancel = CancellationToken::new();
    let adapter = adapter(&server);
    let stream = adapter.stream(&request, cancel.clone());
    let failure = collect_stream(stream, &cancel).await.unwrap_err();
    assert_eq!(failure.error.class, ApiErrorClass::Retryable);
    assert_eq!(failure.error.code, ErrorCode::Overloaded);
    assert_eq!(failure.error.retry_after_ms, Some(3000));
}

#[tokio::test]
async fn maps_context_overflow_to_fallback() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(400).set_body_string(
            "{\"type\":\"error\",\"error\":{\"type\":\"invalid_request_error\",\"message\":\"prompt is too long: 250000 tokens > 200000 maximum\"}}",
        ))
        .mount(&server)
        .await;

    let request = request();
    let cancel = CancellationToken::new();
    let adapter = adapter(&server);
    let stream = adapter.stream(&request, cancel.clone());
    let failure = collect_stream(stream, &cancel).await.unwrap_err();
    assert_eq!(failure.error.class, ApiErrorClass::Fallback);
    assert_eq!(failure.error.code, ErrorCode::ContextWindowExceeded);
}

#[tokio::test]
async fn usage_only_message_delta_keeps_streaming() {
    let server = MockServer::start().await;
    let body = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":4,\"output_tokens\":0}}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hi\"}}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{},\"usage\":{\"output_tokens\":2}}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":3}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
    );
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse(body))
        .mount(&server)
        .await;

    let request = request();
    let cancel = CancellationToken::new();
    let adapter = adapter(&server);
    let stream = adapter.stream(&request, cancel.clone());
    let collected = collect_stream(stream, &cancel).await.unwrap();
    assert_eq!(collected.output.text(), "hi");
    assert_eq!(collected.output.finish, FinishReason::Stop);
    assert_eq!(collected.output.usage.output_tokens, 3);
}

#[tokio::test]
async fn empty_input_json_delta_falls_back_to_an_empty_object() {
    let server = MockServer::start().await;
    let body = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":3,\"output_tokens\":0}}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"todo_write\",\"input\":{}}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":1}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
    );
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse(body))
        .mount(&server)
        .await;

    let request = request();
    let cancel = CancellationToken::new();
    let adapter = adapter(&server);
    let stream = adapter.stream(&request, cancel.clone());
    let collected = collect_stream(stream, &cancel).await.unwrap();
    let calls = collected.output.tool_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].arguments, "{}");
}

#[tokio::test]
async fn maximum_context_length_wording_is_a_fallback() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(400).set_body_string(
            "{\"type\":\"error\",\"error\":{\"type\":\"invalid_request_error\",\"message\":\"maximum context length exceeded: 250000 tokens\"}}",
        ))
        .mount(&server)
        .await;

    let request = request();
    let cancel = CancellationToken::new();
    let adapter = adapter(&server);
    let stream = adapter.stream(&request, cancel.clone());
    let failure = collect_stream(stream, &cancel).await.unwrap_err();
    assert_eq!(failure.error.class, ApiErrorClass::Fallback);
    assert_eq!(failure.error.code, ErrorCode::ContextWindowExceeded);
}

#[tokio::test]
async fn rejects_a_missing_message_stop() {
    let server = MockServer::start().await;
    let body = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":1,\"output_tokens\":0}}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"cut\"}}\n\n",
    );
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse(body))
        .mount(&server)
        .await;

    let request = request();
    let cancel = CancellationToken::new();
    let adapter = adapter(&server);
    let stream = adapter.stream(&request, cancel.clone());
    let failure = collect_stream(stream, &cancel).await.unwrap_err();
    assert_eq!(failure.error.code, ErrorCode::StreamClosed);
    assert_eq!(failure.error.class, ApiErrorClass::Retryable);
}

#[tokio::test]
async fn refusal_keeps_usage_but_is_an_error() {
    let server = MockServer::start().await;
    let body = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":7,\"output_tokens\":0}}}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"refusal\"},\"usage\":{\"output_tokens\":3}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
    );
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse(body))
        .mount(&server)
        .await;

    let request = request();
    let cancel = CancellationToken::new();
    let adapter = adapter(&server);
    let stream = adapter.stream(&request, cancel.clone());
    let failure = collect_stream(stream, &cancel).await.unwrap_err();
    assert_eq!(failure.error.code, ErrorCode::ContentRefused);
    assert_eq!(failure.collected.output.usage.input_tokens, 7);
    assert_eq!(failure.collected.output.usage.output_tokens, 3);
}

#[tokio::test]
async fn the_stable_system_prefix_carries_cache_control() {
    let server = MockServer::start().await;
    let body = concat!(
        "event: message_start
data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":1,\"output_tokens\":0}}}

",
        "event: content_block_start
data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}

",
        "event: content_block_delta
data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}

",
        "event: content_block_stop
data: {\"type\":\"content_block_stop\",\"index\":0}

",
        "event: message_delta
data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":1}}

",
        "event: message_stop
data: {\"type\":\"message_stop\"}

",
    );
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse(body))
        .mount(&server)
        .await;

    let mut request = request();
    request.system = Some(
        "stable instructions

current environment"
            .to_string(),
    );
    request.cache_boundary = Some(
        "stable instructions

"
        .len(),
    );
    let cancel = CancellationToken::new();
    let adapter = adapter(&server);
    let stream = adapter.stream(&request, cancel.clone());
    let _ = collect_stream(stream, &cancel).await;

    let received = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&received[0].body).unwrap();
    assert_eq!(
        body["system"][0]["text"],
        "stable instructions

"
    );
    assert_eq!(body["system"][0]["cache_control"]["type"], "ephemeral");
    assert_eq!(body["system"][1]["text"], "current environment");
    assert!(body["system"][1].get("cache_control").is_none());
}

#[tokio::test]
async fn reasoning_effort_enables_adaptive_thinking_and_extra_headers_are_sent() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("x-extra", "1"))
        .respond_with(sse(concat!(
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":1,\"output_tokens\":0}}}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"done\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":1}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
        )))
        .mount(&server)
        .await;

    let mut request = request();
    request.max_output_tokens = 16_384;
    request.reasoning_effort = Some("high".to_string());
    let config = AnthropicConfig::new("test-key")
        .with_base_url(server.uri())
        .with_headers(
            [("x-extra".to_string(), "1".to_string())]
                .into_iter()
                .collect(),
        );
    let adapter = AnthropicAdapter::new(config).unwrap();
    let cancel = CancellationToken::new();
    let stream = adapter.stream(&request, cancel.clone());
    collect_stream(stream, &cancel).await.unwrap();

    let received = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&received[0].body).unwrap();
    assert_eq!(body["thinking"]["type"], "adaptive");
    assert!(body["thinking"].get("budget_tokens").is_none());
    assert_eq!(received[0].headers.get("x-extra").unwrap(), "1");
}

#[tokio::test]
async fn http_errors_carry_status_and_request_id() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(
            ResponseTemplate::new(529)
                .insert_header("x-request-id", "req-anthropic-1")
                .set_body_string(
                    "{\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}",
                ),
        )
        .mount(&server)
        .await;
    let cancel = CancellationToken::new();
    let adapter = adapter(&server);
    let request = request();
    let stream = adapter.stream(&request, cancel.clone());
    let failure = collect_stream(stream, &cancel).await.unwrap_err();
    let error = failure.error;
    assert_eq!(error.status, Some(529));
    assert_eq!(error.request_id.as_deref(), Some("req-anthropic-1"));
    assert!(error.message.contains("req-anthropic-1"));
}

fn ok_sse_response() -> ResponseTemplate {
    sse(concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":5,\"output_tokens\":0}}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
    ))
}

fn encode_eventstream_frame(event_type: &str, payload_json: &Value) -> Vec<u8> {
    use base64::Engine as _;
    let encoded_chunk =
        base64::engine::general_purpose::STANDARD.encode(serde_json::to_vec(payload_json).unwrap());
    let payload = serde_json::to_vec(&serde_json::json!({ "bytes": encoded_chunk })).unwrap();
    let mut headers = Vec::new();
    for (k, v) in [(":message-type", "event"), (":event-type", event_type)] {
        headers.push(k.len() as u8);
        headers.extend_from_slice(k.as_bytes());
        headers.push(7);
        headers.extend_from_slice(&(v.len() as u16).to_be_bytes());
        headers.extend_from_slice(v.as_bytes());
    }
    let headers_len = headers.len() as u32;
    let total_len = 12 + headers.len() + payload.len() + 4;
    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(&(total_len as u32).to_be_bytes());
    out.extend_from_slice(&headers_len.to_be_bytes());
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&headers);
    out.extend_from_slice(&payload);
    out.extend_from_slice(&0u32.to_be_bytes());
    out
}

#[tokio::test]
async fn f4_oauth_refreshes_expired_and_401_tokens_and_persists_grant() {
    use aox_credentials::{
        CredentialKey, CredentialProvider, MemoryCredentialStore, OAuthTokenGrant,
    };
    use aox_llm_anthropic::{OAuthTokenManager, OAUTH_BETA_HEADER};

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": "fresh-token",
            "refresh_token": "next-refresh",
            "expires_in": 3600,
            "scope": "user:inference"
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("authorization", "Bearer stale-token"))
        .respond_with(ResponseTemplate::new(401).set_body_string("expired"))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("authorization", "Bearer fresh-token"))
        .respond_with(ok_sse_response())
        .mount(&server)
        .await;

    let store = std::sync::Arc::new(MemoryCredentialStore::new());
    let key = CredentialKey::new("aox-oauth", "claude").unwrap();
    let initial = OAuthTokenGrant {
        access_token: "stale-token".to_string(),
        refresh_token: Some("seed-refresh".to_string()),
        expires_at_ms: Some(u64::MAX / 2),
        token_url: Some(format!("{}/oauth/token", server.uri())),
        client_id: Some("client-1".to_string()),
        scopes: vec!["user:inference".to_string()],
        token_type: Some("Bearer".to_string()),
    };
    store
        .modify_record(&key, &mut |_| Ok(Some(initial.to_record().unwrap())))
        .unwrap();

    let manager = OAuthTokenManager::from_credential_store(
        store.clone(),
        key.clone(),
        None,
        None,
        Vec::new(),
    )
    .unwrap();
    let config = AnthropicConfig::with_oauth(manager).with_base_url(server.uri());
    let adapter = AnthropicAdapter::new(config).unwrap();
    let cancel = CancellationToken::new();
    let req = request();
    let collected = collect_stream(adapter.stream(&req, cancel.clone()), &cancel)
        .await
        .unwrap();
    assert_eq!(collected.output.text(), "ok");

    let saved = store.read_record(&key).unwrap().unwrap();
    let updated = OAuthTokenGrant::from_record(&saved).unwrap();
    assert_eq!(updated.access_token, "fresh-token");
    assert_eq!(updated.refresh_token.as_deref(), Some("next-refresh"));

    let requests = server.received_requests().await.unwrap();
    let msg_req = requests.last().unwrap();
    assert!(msg_req.headers.get("x-api-key").is_none());
    assert!(msg_req
        .headers
        .get("anthropic-beta")
        .unwrap()
        .to_str()
        .unwrap()
        .contains(OAUTH_BETA_HEADER));
}

#[tokio::test]
async fn f4_bedrock_signs_sigv4_transforms_body_and_decodes_eventstream() {
    use aox_llm_anthropic::{BedrockConfig, BEDROCK_ANTHROPIC_VERSION};

    let server = MockServer::start().await;
    let mut stream_bytes = Vec::new();
    for (event_type, chunk) in [
        (
            "chunk",
            serde_json::json!({"type":"message_start","message":{"usage":{"input_tokens":7,"output_tokens":0}}}),
        ),
        (
            "chunk",
            serde_json::json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        ),
        (
            "chunk",
            serde_json::json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"bedrock-ok"}}),
        ),
        (
            "chunk",
            serde_json::json!({"type":"content_block_stop","index":0}),
        ),
        (
            "chunk",
            serde_json::json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":3}}),
        ),
        ("chunk", serde_json::json!({"type":"message_stop"})),
    ] {
        stream_bytes.extend(encode_eventstream_frame(event_type, &chunk));
    }

    Mock::given(method("POST"))
        .and(path(
            "/model/anthropic.claude-sonnet-4-v1%3A0/invoke-with-response-stream",
        ))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "application/vnd.amazon.eventstream")
                .set_body_bytes(stream_bytes),
        )
        .mount(&server)
        .await;

    let bedrock = BedrockConfig::with_aws_keys(
        "us-east-1",
        "AKIAIOSFODNN7EXAMPLE",
        "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
    )
    .with_session_token("session-tok");
    let config = AnthropicConfig::with_bedrock(bedrock)
        .with_base_url(server.uri())
        .with_beta("tool-search-tool-2025-12-01");
    let adapter = AnthropicAdapter::new(config).unwrap();
    let mut req = request();
    req.model = "anthropic.claude-sonnet-4-v1:0".to_string();
    let cancel = CancellationToken::new();
    let collected = collect_stream(adapter.stream(&req, cancel.clone()), &cancel)
        .await
        .unwrap();
    assert_eq!(collected.output.text(), "bedrock-ok");
    assert_eq!(collected.output.usage.input_tokens, 7);
    assert_eq!(collected.output.usage.output_tokens, 3);

    let received = server.received_requests().await.unwrap();
    let auth = received[0]
        .headers
        .get("authorization")
        .unwrap()
        .to_str()
        .unwrap();
    assert!(auth.starts_with("AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/"));
    assert!(auth.contains("/us-east-1/bedrock/aws4_request"));
    assert!(received[0].headers.get("x-amz-date").is_some());
    assert!(received[0].headers.get("x-amz-content-sha256").is_some());
    assert_eq!(
        received[0].headers.get("x-amz-security-token").unwrap(),
        "session-tok"
    );

    let body: Value = serde_json::from_slice(&received[0].body).unwrap();
    assert!(body.get("model").is_none());
    assert!(body.get("stream").is_none());
    assert_eq!(body["anthropic_version"], BEDROCK_ANTHROPIC_VERSION);
    assert_eq!(body["anthropic_beta"][0], "tool-search-tool-2025-12-01");
}

#[tokio::test]
async fn f4_vertex_uses_stream_raw_predict_bearer_and_vertex_version() {
    use aox_llm_anthropic::{StaticBearerTokenSource, VertexConfig, VERTEX_ANTHROPIC_VERSION};

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(
            "/v1/projects/proj-1/locations/us-east5/publishers/anthropic/models/claude-sonnet-4@20250514:streamRawPredict",
        ))
        .and(header("authorization", "Bearer gcp-token"))
        .respond_with(ok_sse_response())
        .mount(&server)
        .await;

    let vertex = VertexConfig::new(
        "proj-1",
        "us-east5",
        std::sync::Arc::new(StaticBearerTokenSource::new("gcp-token")),
    );
    let config = AnthropicConfig::with_vertex(vertex).with_base_url(server.uri());
    let adapter = AnthropicAdapter::new(config).unwrap();
    let mut req = request();
    req.model = "claude-sonnet-4@20250514".to_string();
    let cancel = CancellationToken::new();
    let collected = collect_stream(adapter.stream(&req, cancel.clone()), &cancel)
        .await
        .unwrap();
    assert_eq!(collected.output.text(), "ok");

    let received = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&received[0].body).unwrap();
    assert!(body.get("model").is_none());
    assert_eq!(body["stream"], true);
    assert_eq!(body["anthropic_version"], VERTEX_ANTHROPIC_VERSION);
}

#[tokio::test]
async fn truncated_sse_json_is_retryable_and_pause_turn_maps_to_pause_turn() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse(
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":1}\n\n",
        ))
        .mount(&server)
        .await;
    let cancel = CancellationToken::new();
    let req = request();
    let failure = collect_stream(adapter(&server).stream(&req, cancel.clone()), &cancel)
        .await
        .unwrap_err();
    assert_eq!(failure.error.class, ApiErrorClass::Retryable);
    assert_eq!(failure.error.code, ErrorCode::MalformedResponse);

    let pause_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse(concat!(
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":1,\"output_tokens\":0}}}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"paused\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"pause_turn\"},\"usage\":{\"output_tokens\":2}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
        )))
        .mount(&pause_server)
        .await;
    let collected = collect_stream(adapter(&pause_server).stream(&req, cancel.clone()), &cancel)
        .await
        .unwrap();
    assert_eq!(collected.output.finish, FinishReason::PauseTurn);
    assert_eq!(collected.output.text(), "paused");
}

#[tokio::test]
async fn accepts_redacted_thinking_and_server_tool_blocks_and_replays_redacted() {
    let server = MockServer::start().await;
    let body = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":4,\"output_tokens\":0}}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"redacted_thinking\",\"data\":\"opaque-blob\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"server_tool_use\",\"id\":\"srvtoolu_1\",\"name\":\"web_search\",\"input\":{}}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"query\\\":\\\"rust\\\"}\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"web_search_tool_result\",\"tool_use_id\":\"srvtoolu_1\",\"content\":[]}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":2}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":3,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":3,\"delta\":{\"type\":\"text_delta\",\"text\":\"found it\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":3}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":5}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
    );
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse(body))
        .mount(&server)
        .await;

    let req = request();
    let cancel = CancellationToken::new();
    let adapter = adapter(&server);
    let collected = collect_stream(adapter.stream(&req, cancel.clone()), &cancel)
        .await
        .unwrap();
    assert_eq!(collected.output.text(), "found it");
    assert!(collected.output.tool_calls().is_empty());
    assert!(collected.output.content.iter().any(|block| matches!(
        block,
        ContentBlock::Reasoning { text, signature: Some(sig) }
            if text.is_empty() && sig == "redacted:opaque-blob"
    )));

    // Replay the redacted_thinking block in the next turn.
    let mut next_req = request();
    let assistant = Message::new(
        aox_types::MessageRole::Assistant,
        aox_types::MessageSource::Model {
            provider: "anthropic".to_string(),
            model: "claude-test".to_string(),
        },
        collected.output.content,
    );
    next_req.messages = vec![Message::user("hi"), assistant, Message::user("more")].into();
    collect_stream(adapter.stream(&next_req, cancel.clone()), &cancel)
        .await
        .unwrap();

    let received = server.received_requests().await.unwrap();
    let replay_body: Value = serde_json::from_slice(&received[1].body).unwrap();
    assert_eq!(
        replay_body["messages"][1]["content"][0]["type"],
        "redacted_thinking"
    );
    assert_eq!(
        replay_body["messages"][1]["content"][0]["data"],
        "opaque-blob"
    );
}

#[tokio::test]
async fn unsigned_reasoning_serializes_cleanly_when_thinking_enabled() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ok_sse_response())
        .mount(&server)
        .await;

    let mut req = request();
    req.max_output_tokens = 8_192;
    req.reasoning_effort = Some("medium".to_string());
    let prior_assistant = Message::new(
        aox_types::MessageRole::Assistant,
        aox_types::MessageSource::Model {
            provider: "openai".to_string(),
            model: "deepseek-reasoner".to_string(),
        },
        vec![ContentBlock::Reasoning {
            text: "unsigned chain".to_string(),
            signature: None,
        }],
    );
    req.messages = vec![
        Message::user("first"),
        prior_assistant,
        Message::user("next"),
    ]
    .into();
    let cancel = CancellationToken::new();
    collect_stream(adapter(&server).stream(&req, cancel.clone()), &cancel)
        .await
        .unwrap();

    let received = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&received[0].body).unwrap();
    assert_eq!(body["thinking"]["type"], "adaptive");
    assert_eq!(body["messages"][1]["content"][0]["type"], "text");
    assert_eq!(body["messages"][1]["content"][0]["text"], "unsigned chain");
}

#[tokio::test]
async fn cache_policy_emits_merged_anthropic_beta_headers() {
    use aox_llm_anthropic::CachePolicy;

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ok_sse_response())
        .mount(&server)
        .await;

    let config = AnthropicConfig::new("test-key")
        .with_base_url(server.uri())
        .with_beta("custom-beta-2025-01-01")
        .with_cache(CachePolicy {
            enabled: true,
            ttl_1h: true,
            global_scope: true,
            message_breakpoint: true,
        });
    let adapter = AnthropicAdapter::new(config).unwrap();
    let req = request();
    let cancel = CancellationToken::new();
    collect_stream(adapter.stream(&req, cancel.clone()), &cancel)
        .await
        .unwrap();

    let received = server.received_requests().await.unwrap();
    let beta = received[0]
        .headers
        .get("anthropic-beta")
        .unwrap()
        .to_str()
        .unwrap();
    let parts = beta.split(',').collect::<Vec<_>>();
    assert!(parts.contains(&"custom-beta-2025-01-01"));
    assert!(parts.contains(&"extended-cache-ttl-2025-04-11"));
    assert!(parts.contains(&"prompt-caching-scope-2026-01-05"));
}

#[tokio::test]
async fn oauth_refresh_429_and_5xx_are_retryable_and_emit_telemetry() {
    use aox_credentials::OAuthTokenGrant;
    use aox_llm::{AdapterTelemetryEvent, LlmTelemetryObserver};
    use aox_llm_anthropic::OAuthTokenManager;
    use std::sync::{Arc, Mutex};

    struct Observer(Mutex<Vec<AdapterTelemetryEvent>>);
    impl LlmTelemetryObserver for Observer {
        fn on_event(&self, event: AdapterTelemetryEvent) {
            self.0.lock().unwrap().push(event);
        }
    }

    for (status, expected_code, expected_class) in [
        (429, ErrorCode::RateLimit, ApiErrorClass::Retryable),
        (529, ErrorCode::Overloaded, ApiErrorClass::Retryable),
        (503, ErrorCode::Server, ApiErrorClass::Retryable),
        (401, ErrorCode::Auth, ApiErrorClass::Fatal),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .respond_with(
                ResponseTemplate::new(status)
                    .insert_header("retry-after", "4")
                    .set_body_string("error"),
            )
            .mount(&server)
            .await;

        let observer = Arc::new(Observer(Mutex::new(Vec::new())));
        let grant = OAuthTokenGrant {
            access_token: String::new(),
            refresh_token: Some("refresh-1".to_string()),
            expires_at_ms: Some(0),
            token_url: Some(format!("{}/oauth/token", server.uri())),
            client_id: Some("client-1".to_string()),
            scopes: vec!["user:inference".to_string()],
            token_type: Some("Bearer".to_string()),
        };
        let manager = OAuthTokenManager::new(grant).unwrap();
        let config = AnthropicConfig::with_oauth(manager)
            .with_base_url(server.uri())
            .with_telemetry_observer(observer.clone());
        let adapter = AnthropicAdapter::new(config).unwrap();
        let req = request();
        let cancel = CancellationToken::new();
        let failure = collect_stream(adapter.stream(&req, cancel.clone()), &cancel)
            .await
            .unwrap_err();
        assert_eq!(failure.error.class, expected_class);
        assert_eq!(failure.error.code, expected_code);
        if status == 429 {
            assert_eq!(failure.error.retry_after_ms, Some(4000));
        }
        let events = observer.0.lock().unwrap();
        assert!(events.iter().any(|event| matches!(
            event,
            AdapterTelemetryEvent::OAuthRefresh {
                succeeded: false,
                status: Some(s),
                retryable,
                ..
            } if *s == status && *retryable == (expected_class == ApiErrorClass::Retryable)
        )));
    }
}

#[tokio::test]
async fn sse_comments_emit_heartbeat_and_per_chunk_timeout_allows_slow_stream() {
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = socket.read(&mut buf).await;
        let header = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
        socket.write_all(header.as_bytes()).await.unwrap();
        for part in [
            ": keep-alive\n\n",
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":1,\"output_tokens\":0}}}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":1}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
        ] {
            tokio::time::sleep(Duration::from_millis(35)).await;
            let chunk = format!("{:x}\r\n{part}\r\n", part.len());
            socket.write_all(chunk.as_bytes()).await.unwrap();
        }
        socket.write_all(b"0\r\n\r\n").await.unwrap();
    });

    let adapter = AnthropicAdapter::new(
        AnthropicConfig::new("test-key")
            .with_base_url(format!("http://{addr}"))
            .with_request_timeout(Duration::from_millis(90)),
    )
    .unwrap();
    let req = request();
    let cancel = CancellationToken::new();
    let collected = collect_stream(adapter.stream(&req, cancel.clone()), &cancel)
        .await
        .unwrap();
    assert_eq!(collected.output.text(), "ok");
    assert!(collected
        .chunks
        .iter()
        .any(|chunk| matches!(chunk, StreamChunk::Heartbeat)));
}

#[tokio::test]
async fn multi_chunk_signature_delta_appends_across_sse_events() {
    let server = MockServer::start().await;
    let body = concat!(
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":4,\"output_tokens\":0}}}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"step1\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"part-a-\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"part-b\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"done\"}}\n\n",
        "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
        "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\n",
        "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
    );
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse(body))
        .mount(&server)
        .await;

    let req = request();
    let cancel = CancellationToken::new();
    let collected = collect_stream(adapter(&server).stream(&req, cancel.clone()), &cancel)
        .await
        .unwrap();
    assert!(collected.output.content.iter().any(|block| matches!(
        block,
        ContentBlock::Reasoning { text, signature: Some(sig) }
            if text == "step1" && sig == "part-a-part-b"
    )));
}

#[tokio::test]
async fn trailing_unsigned_tool_turn_omits_thinking_and_emits_adapter_telemetry() {
    use aox_llm::{AdapterTelemetryEvent, LlmTelemetryObserver};
    use std::sync::{Arc, Mutex};

    struct Observer(Mutex<Vec<AdapterTelemetryEvent>>);
    impl LlmTelemetryObserver for Observer {
        fn on_event(&self, event: AdapterTelemetryEvent) {
            self.0.lock().unwrap().push(event);
        }
    }

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ok_sse_response())
        .mount(&server)
        .await;

    let observer = Arc::new(Observer(Mutex::new(Vec::new())));
    let adapter = AnthropicAdapter::new(
        AnthropicConfig::new("test-key")
            .with_base_url(server.uri())
            .with_telemetry_observer(observer.clone()),
    )
    .unwrap();

    let call_id = ToolCallId::new("toolu_unsigned").unwrap();
    let trailing_assistant = Message::new(
        aox_types::MessageRole::Assistant,
        aox_types::MessageSource::Model {
            provider: "openai".to_string(),
            model: "deepseek-reasoner".to_string(),
        },
        vec![
            ContentBlock::Reasoning {
                text: "unsigned thought".to_string(),
                signature: None,
            },
            ContentBlock::ToolCall {
                id: call_id.clone(),
                name: "read_file".to_string(),
                arguments: "{}".to_string(),
            },
        ],
    );
    let tool_result = Message::tool_result(ToolResult {
        call_id,
        content: vec![ContentBlock::text("ok")],
        is_error: false,
        meta: None,
        error: None,
        canonical: None,
    });
    let mut req = request();
    req.max_output_tokens = 8_192;
    req.reasoning_effort = Some("medium".to_string());
    req.messages = vec![Message::user("go"), trailing_assistant, tool_result].into();

    let cancel = CancellationToken::new();
    collect_stream(adapter.stream(&req, cancel.clone()), &cancel)
        .await
        .unwrap();

    let received = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&received[0].body).unwrap();
    assert!(body.get("thinking").is_none());

    let events = observer.0.lock().unwrap();
    assert!(events.iter().any(|event| matches!(
        event,
        AdapterTelemetryEvent::HttpResponse { status: 200, .. }
    )));
}

#[tokio::test]
async fn per_chunk_timeout_fires_retryable_timeout_on_stalled_chunk() {
    use aox_llm::{AdapterTelemetryEvent, LlmTelemetryObserver};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    struct Observer(Mutex<Vec<AdapterTelemetryEvent>>);
    impl LlmTelemetryObserver for Observer {
        fn on_event(&self, event: AdapterTelemetryEvent) {
            self.0.lock().unwrap().push(event);
        }
    }

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = socket.read(&mut buf).await;
        let header = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
        socket.write_all(header.as_bytes()).await.unwrap();
        let first = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":1,\"output_tokens\":0}}}\n\n";
        let chunk = format!("{:x}\r\n{first}\r\n", first.len());
        socket.write_all(chunk.as_bytes()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(250)).await;
    });

    let observer = Arc::new(Observer(Mutex::new(Vec::new())));
    let adapter = AnthropicAdapter::new(
        AnthropicConfig::new("test-key")
            .with_base_url(format!("http://{addr}"))
            .with_request_timeout(Duration::from_millis(60))
            .with_telemetry_observer(observer.clone()),
    )
    .unwrap();
    let req = request();
    let cancel = CancellationToken::new();
    let failure = collect_stream(adapter.stream(&req, cancel.clone()), &cancel)
        .await
        .unwrap_err();
    assert_eq!(failure.error.class, ApiErrorClass::Retryable);
    assert_eq!(failure.error.code, ErrorCode::Timeout);
    let events = observer.0.lock().unwrap();
    assert!(events.iter().any(|event| matches!(
        event,
        AdapterTelemetryEvent::StreamRecovery {
            code: ErrorCode::Timeout,
            ..
        }
    )));
}
