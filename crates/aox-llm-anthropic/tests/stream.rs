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
    assert_eq!(failure.error.class, ApiErrorClass::Fatal);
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
async fn reasoning_effort_sets_thinking_budget_and_extra_headers_are_sent() {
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
    assert_eq!(body["thinking"]["type"], "enabled");
    assert_eq!(body["thinking"]["budget_tokens"], 8_192);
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
