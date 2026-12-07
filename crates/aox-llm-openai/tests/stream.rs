use aox_llm::{collect_stream, FinishReason, LlmAdapter, ModelRequest, StreamChunk};
use aox_llm_openai::{OpenAiAdapter, OpenAiConfig};
use aox_types::{ApiErrorClass, ContentBlock, ErrorCode, Message, ToolCallId, ToolResult};
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn request() -> ModelRequest {
    ModelRequest {
        provider: "openai".to_string(),
        model: "gpt-test".to_string(),
        system: Some("be concise".to_string()),
        cache_boundary: None,
        messages: vec![Message::user("hello")].into(),
        tools: Vec::new(),
        max_output_tokens: 128,
        reasoning_effort: None,
    }
}

fn adapter(server: &MockServer) -> OpenAiAdapter {
    OpenAiAdapter::new(OpenAiConfig::new("test-key").with_base_url(format!("{}/v1", server.uri())))
        .unwrap()
}

fn sse(body: &str) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(body.to_string())
}

#[tokio::test]
async fn maps_streamed_text_usage_and_finish() {
    let server = MockServer::start().await;
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hel\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"lo\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3,\"completion_tokens_details\":{\"reasoning_tokens\":1},\"prompt_tokens_details\":{\"cached_tokens\":2}}}\n\n",
        "data: [DONE]\n\n",
    );
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse(body))
        .mount(&server)
        .await;

    let request = request();
    let cancel = CancellationToken::new();
    let adapter = adapter(&server);
    let stream = adapter.stream(&request, cancel.clone());
    let collected = collect_stream(stream, &cancel).await.unwrap();
    assert_eq!(collected.output.text(), "Hello");
    assert_eq!(collected.output.finish, FinishReason::Stop);
    assert_eq!(collected.output.usage.input_tokens, 3);
    assert_eq!(collected.output.usage.output_tokens, 3);
    assert_eq!(collected.output.usage.cache_read_input_tokens, 2);
    assert_eq!(collected.output.usage.reasoning_tokens, 1);
}

#[tokio::test]
async fn maps_tool_call_arguments_and_request_shape() {
    let server = MockServer::start().await;
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"file_path\\\":\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"a.txt\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":4,\"completion_tokens\":2}}\n\n",
        "data: [DONE]\n\n",
    );
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse(body))
        .mount(&server)
        .await;

    let mut request = request();
    request.messages = vec![Message::user("read a.txt")].into();
    let cancel = CancellationToken::new();
    let adapter = adapter(&server);
    let stream = adapter.stream(&request, cancel.clone());
    let collected = collect_stream(stream, &cancel).await.unwrap();
    let calls = collected.output.tool_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].name, "read_file");
    assert_eq!(calls[0].arguments, "{\"file_path\":\"a.txt\"}");
    let block_end = collected.chunks.iter().position(|chunk| {
        matches!(
            chunk,
            StreamChunk::BlockEnd {
                index: 2,
                block: ContentBlock::ToolCall { id, name, arguments }
            } if id.as_str() == "call-1"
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

    let received = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&received[0].body).unwrap();
    assert_eq!(body["stream"], true);
    assert_eq!(body["stream_options"]["include_usage"], true);
    assert_eq!(body["messages"][0]["role"], "system");
    assert_eq!(body["messages"][1]["role"], "user");
    assert_eq!(
        received[0].headers.get("authorization").unwrap(),
        "Bearer test-key"
    );
}

#[tokio::test]
async fn maps_assistant_tool_calls_and_tool_results_back_to_the_wire() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse("data: [DONE]\n\n"))
        .mount(&server)
        .await;

    let call_id = ToolCallId::new("call-1").unwrap();
    let mut assistant = Message::assistant("thinking", "openai", "gpt-test");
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
    let cancel = CancellationToken::new();
    let adapter = adapter(&server);
    let stream = adapter.stream(&request, cancel.clone());
    let failure = collect_stream(stream, &cancel).await.unwrap_err();
    assert_eq!(failure.error.code, ErrorCode::EmptyResponse);

    let received = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&received[0].body).unwrap();
    assert_eq!(body["messages"][2]["tool_calls"][0]["id"], "call-1");
    assert_eq!(
        body["messages"][2]["tool_calls"][0]["function"]["name"],
        "read_file"
    );
    assert_eq!(body["messages"][3]["role"], "tool");
    assert_eq!(body["messages"][3]["tool_call_id"], "call-1");
}

#[tokio::test]
async fn maps_retry_after_and_rate_limit_errors() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "2")
                .set_body_string(
                    "{\"error\":{\"message\":\"Rate limit reached\",\"type\":\"rate_limit_error\",\"code\":\"rate_limit_exceeded\"}}",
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
    assert_eq!(failure.error.code, ErrorCode::RateLimit);
    assert_eq!(failure.error.retry_after_ms, Some(2000));
}

#[tokio::test]
async fn insufficient_quota_is_terminal() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(429).set_body_string(
            "{\"error\":{\"message\":\"You exceeded your current quota\",\"type\":\"insufficient_quota\",\"code\":\"insufficient_quota\"}}",
        ))
        .mount(&server)
        .await;

    let request = request();
    let cancel = CancellationToken::new();
    let adapter = adapter(&server);
    let stream = adapter.stream(&request, cancel.clone());
    let failure = collect_stream(stream, &cancel).await.unwrap_err();
    assert_eq!(failure.error.class, ApiErrorClass::Fatal);
    assert_eq!(failure.error.code, ErrorCode::QuotaExhausted);
}

#[tokio::test]
async fn preserves_tool_result_images_and_marks_capped_media() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse(concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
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
    let call_id = ToolCallId::new("call_1").unwrap();
    let mut assistant = Message::assistant("reading", "openai", "gpt-test");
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
    let messages = body["messages"].as_array().unwrap();
    assert_eq!(
        body.to_string()
            .matches("[image omitted: request media limit reached]")
            .count(),
        2
    );
    let user_messages = messages
        .iter()
        .filter(|message| message["role"] == "user")
        .collect::<Vec<_>>();
    for message in &user_messages[..2] {
        let parts = message["content"].as_array().unwrap();
        assert_eq!(parts[1]["type"], "text");
        assert!(parts[1]["text"].as_str().unwrap().contains("media limit"));
    }
    let kept = user_messages[2]["content"].as_array().unwrap();
    assert_eq!(kept[1]["type"], "image_url");
    let tool_index = messages
        .iter()
        .position(|message| message["role"] == "tool")
        .expect("tool message");
    assert_eq!(messages[tool_index]["content"], "shot");
    let follow_up = &messages[tool_index + 1];
    assert_eq!(follow_up["role"], "user");
    let follow_parts = follow_up["content"].as_array().unwrap();
    assert!(follow_parts[0]["text"]
        .as_str()
        .unwrap()
        .contains("Images returned"));
    assert_eq!(follow_parts[1]["type"], "image_url");
    assert!(follow_parts[1]["image_url"]["url"]
        .as_str()
        .unwrap()
        .ends_with("base64,tool-image"));
}

#[tokio::test]
async fn rejects_a_stream_without_a_terminal_event() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"cut\"},\"finish_reason\":null}]}\n\n",
        ))
        .mount(&server)
        .await;

    let request = request();
    let cancel = CancellationToken::new();
    let adapter = adapter(&server);
    let stream = adapter.stream(&request, cancel.clone());
    let failure = collect_stream(stream, &cancel).await.unwrap_err();
    assert_eq!(failure.error.code, ErrorCode::StreamClosed);
    assert_eq!(failure.error.class, ApiErrorClass::Retryable);
    assert!(failure.collected.chunks.iter().any(|chunk| matches!(
        chunk,
        aox_llm::StreamChunk::TextDelta { text, .. } if text == "cut"
    )));
}

#[tokio::test]
async fn maps_reasoning_content() {
    let server = MockServer::start().await;
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"why\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"answer\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse(body))
        .mount(&server)
        .await;

    let request = request();
    let cancel = CancellationToken::new();
    let adapter = adapter(&server);
    let stream = adapter.stream(&request, cancel.clone());
    let collected = collect_stream(stream, &cancel).await.unwrap();
    assert!(collected.output.content.iter().any(|block| matches!(
        block,
        ContentBlock::Reasoning { text, .. } if text == "why"
    )));
    assert_eq!(collected.output.text(), "answer");
}

#[tokio::test]
async fn maps_context_overflow_to_fallback() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(400).set_body_string(
            "{\"error\":{\"message\":\"Your input exceeds the context window of this model\",\"type\":\"invalid_request_error\",\"code\":\"context_length_exceeded\"}}",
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
async fn in_stream_conditions_keep_their_codes() {
    for (frame, class, code) in [
        (
            "data: {\"error\":{\"message\":\"Rate limit reached\",\"type\":\"rate_limit_error\",\"code\":\"rate_limit_exceeded\"}}

",
            ApiErrorClass::Retryable,
            ErrorCode::RateLimit,
        ),
        (
            "data: {\"error\":{\"message\":\"Overloaded\",\"type\":\"overloaded_error\"}}

",
            ApiErrorClass::Retryable,
            ErrorCode::Overloaded,
        ),
        (
            "data: {\"error\":{\"message\":\"Bad key\",\"type\":\"authentication_error\"}}

",
            ApiErrorClass::Fatal,
            ErrorCode::Auth,
        ),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(sse(frame))
            .mount(&server)
            .await;
        let request = request();
        let cancel = CancellationToken::new();
        let adapter = adapter(&server);
        let stream = adapter.stream(&request, cancel.clone());
        let failure = collect_stream(stream, &cancel).await.unwrap_err();
        assert_eq!(failure.error.class, class);
        assert_eq!(failure.error.code, code);
    }
}

#[tokio::test]
async fn deepseek_cache_usage_maps_to_cache_read_tokens() {
    let server = MockServer::start().await;
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"x\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_cache_hit_tokens\":30,\"prompt_cache_miss_tokens\":70,\"completion_tokens\":5}}\n\n",
        "data: [DONE]\n\n",
    );
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse(body))
        .mount(&server)
        .await;
    let cancel = CancellationToken::new();
    let adapter = adapter(&server);
    let request = request();
    let stream = adapter.stream(&request, cancel.clone());
    let collected = collect_stream(stream, &cancel).await.unwrap();
    assert_eq!(collected.output.usage.input_tokens, 70);
    assert_eq!(collected.output.usage.cache_read_input_tokens, 30);
    assert_eq!(collected.output.usage.output_tokens, 5);
}

#[tokio::test]
async fn reasoning_effort_and_extra_headers_reach_the_wire() {
    let server = MockServer::start().await;
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"x\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(header("x-extra", "1"))
        .respond_with(sse(body))
        .mount(&server)
        .await;
    let mut request = request();
    request.reasoning_effort = Some("max".to_string());
    let config = OpenAiConfig::new("test-key")
        .with_base_url(format!("{}/v1", server.uri()))
        .with_headers(
            [("x-extra".to_string(), "1".to_string())]
                .into_iter()
                .collect(),
        );
    let adapter = OpenAiAdapter::new(config).unwrap();
    let cancel = CancellationToken::new();
    let stream = adapter.stream(&request, cancel.clone());
    collect_stream(stream, &cancel).await.unwrap();
    let received = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&received[0].body).unwrap();
    assert_eq!(body["reasoning_effort"], "high");
    assert_eq!(received[0].headers.get("x-extra").unwrap(), "1");
}

#[tokio::test]
async fn http_errors_carry_status_and_request_id() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("x-request-id", "req-openai-1")
                .set_body_string(
                    "{\"error\":{\"type\":\"rate_limit_error\",\"code\":\"rate_limit\",\"message\":\"slow down\"}}",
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
    assert_eq!(error.status, Some(429));
    assert_eq!(error.request_id.as_deref(), Some("req-openai-1"));
    assert!(error.message.contains("req-openai-1"));
}

#[tokio::test]
async fn a_complete_tool_object_ends_its_block_before_the_stream() {
    let server = MockServer::start().await;
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"file_path\\\":\\\"a.txt\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse(body))
        .mount(&server)
        .await;

    let cancel = CancellationToken::new();
    let adapter = adapter(&server);
    let request = request();
    let stream = adapter.stream(&request, cancel.clone());
    let collected = collect_stream(stream, &cancel).await.unwrap();
    let positions = collected
        .chunks
        .iter()
        .enumerate()
        .filter_map(|(index, chunk)| match chunk {
            StreamChunk::ToolCallDelta { .. } => Some(("delta", index)),
            StreamChunk::BlockEnd { .. } => Some(("end", index)),
            StreamChunk::Finish { .. } => Some(("finish", index)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        positions,
        [("delta", 1), ("end", 2), ("finish", 4)],
        "{:?}",
        collected.chunks
    );
}

#[tokio::test]
async fn batched_tool_headers_do_not_close_unfinished_arguments() {
    let server = MockServer::start().await;
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-0\",\"function\":{\"name\":\"read_file\",\"arguments\":\"\"}},{\"index\":1,\"id\":\"call-1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"file_path\\\":\\\"a.txt\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":1,\"function\":{\"arguments\":\"{\\\"file_path\\\":\\\"b.txt\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse(body))
        .mount(&server)
        .await;

    let cancel = CancellationToken::new();
    let adapter = adapter(&server);
    let request = request();
    let stream = adapter.stream(&request, cancel.clone());
    let collected = collect_stream(stream, &cancel).await.unwrap();
    let calls = collected.output.tool_calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].arguments, "{\"file_path\":\"a.txt\"}");
    assert_eq!(calls[1].arguments, "{\"file_path\":\"b.txt\"}");
    for chunk in &collected.chunks {
        if let StreamChunk::BlockEnd {
            block: ContentBlock::ToolCall { arguments, .. },
            ..
        } = chunk
        {
            assert_ne!(arguments, "{}", "a header-only call was closed early");
        }
    }
    let end_a = collected.chunks.iter().position(|chunk| {
        matches!(
            chunk,
            StreamChunk::BlockEnd {
                block: ContentBlock::ToolCall { arguments, .. },
                ..
            } if arguments == "{\"file_path\":\"a.txt\"}"
        )
    });
    let delta_b = collected.chunks.iter().position(|chunk| {
        matches!(
            chunk,
            StreamChunk::ToolCallDelta { arguments_delta, .. } if arguments_delta.contains("b.txt")
        )
    });
    assert!(
        end_a.is_some() && delta_b.is_some() && end_a < delta_b,
        "call 0 must close before call 1's arguments finish: {:?}",
        collected.chunks
    );
}

#[tokio::test]
async fn array_tool_arguments_are_not_closed_early() {
    let server = MockServer::start().await;
    let body = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-1\",\"function\":{\"name\":\"batch\",\"arguments\":\"[{\\\"path\\\":\\\"a\\\"},\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"path\\\":\\\"b\\\"}]\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n",
    );
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse(body))
        .mount(&server)
        .await;

    let cancel = CancellationToken::new();
    let adapter = adapter(&server);
    let request = request();
    let stream = adapter.stream(&request, cancel.clone());
    let collected = collect_stream(stream, &cancel).await.unwrap();
    assert_eq!(
        collected.output.tool_calls()[0].arguments,
        "[{\"path\":\"a\"},{\"path\":\"b\"}]"
    );
    assert!(!collected
        .chunks
        .iter()
        .any(|chunk| matches!(chunk, StreamChunk::BlockEnd { .. })));
}

#[tokio::test]
async fn truncated_sse_json_and_transient_finish_reasons_are_retryable() {
    for body in [
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"}}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"},\"finish_reason\":\"insufficient_system_resource\"}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"},\"finish_reason\":\"network_error\"}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"},\"finish_reason\":\"\"}]}\n\n",
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(sse(body))
            .mount(&server)
            .await;

        let cancel = CancellationToken::new();
        let adapter = adapter(&server);
        let request = request();
        let failure = collect_stream(adapter.stream(&request, cancel.clone()), &cancel)
            .await
            .unwrap_err();
        assert_eq!(failure.error.class, ApiErrorClass::Retryable);
        assert_eq!(failure.error.code, ErrorCode::MalformedResponse);
    }
}

#[tokio::test]
async fn maps_pause_turn_and_http_529_overloaded() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse(concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"step\"},\"finish_reason\":\"pause_turn\"}]}\n\n",
            "data: [DONE]\n\n",
        )))
        .mount(&server)
        .await;
    let cancel = CancellationToken::new();
    let adapter_ok = adapter(&server);
    let req = request();
    let collected = collect_stream(adapter_ok.stream(&req, cancel.clone()), &cancel)
        .await
        .unwrap();
    assert_eq!(collected.output.finish, FinishReason::PauseTurn);

    let err_server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(529).set_body_string("overloaded"))
        .mount(&err_server)
        .await;
    let adapter_err = adapter(&err_server);
    let failure = collect_stream(adapter_err.stream(&req, cancel.clone()), &cancel)
        .await
        .unwrap_err();
    assert_eq!(failure.error.class, ApiErrorClass::Retryable);
    assert_eq!(failure.error.code, ErrorCode::Overloaded);
}

#[tokio::test]
async fn serializes_reasoning_content_and_zero_arg_tool_calls() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse(concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call-empty\",\"function\":{\"name\":\"ping\",\"arguments\":\"\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n",
        )))
        .mount(&server)
        .await;

    let mut assistant = Message::assistant("done", "openai", "deepseek-reasoner");
    assistant.content.insert(
        0,
        ContentBlock::Reasoning {
            text: "step-by-step".to_string(),
            signature: None,
        },
    );
    let mut req = request();
    req.model = "deepseek-reasoner".to_string();
    req.messages = vec![Message::user("go"), assistant, Message::user("next")].into();
    let cancel = CancellationToken::new();
    let adapter = adapter(&server);
    let collected = collect_stream(adapter.stream(&req, cancel.clone()), &cancel)
        .await
        .unwrap();
    assert_eq!(collected.output.tool_calls()[0].arguments, "{}");

    let received = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&received[0].body).unwrap();
    assert_eq!(body["messages"][2]["reasoning_content"], "step-by-step");
}

#[tokio::test]
async fn length_finish_suppresses_block_end_and_gating_handles_o_series() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse(concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"cut\",\"tool_calls\":[{\"index\":0,\"id\":\"call-1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{}\"}}]},\"finish_reason\":\"length\"}]}\n\n",
            "data: [DONE]\n\n",
        )))
        .mount(&server)
        .await;

    let mut req = request();
    req.model = "gpt-5".to_string();
    let cancel = CancellationToken::new();
    let adapter = OpenAiAdapter::new(
        OpenAiConfig::new("test-key")
            .with_base_url(format!("{}/v1", server.uri()))
            .with_include_usage(false),
    )
    .unwrap();
    let collected = collect_stream(adapter.stream(&req, cancel.clone()), &cancel)
        .await
        .unwrap();
    assert_eq!(collected.output.finish, FinishReason::Length);
    assert!(!collected
        .chunks
        .iter()
        .any(|chunk| matches!(chunk, StreamChunk::BlockEnd { .. })));

    let received = server.received_requests().await.unwrap();
    let body: Value = serde_json::from_slice(&received[0].body).unwrap();
    assert!(body.get("max_tokens").is_none());
    assert_eq!(body["max_completion_tokens"], 128);
    assert!(body.get("stream_options").is_none());
}

#[tokio::test]
async fn sse_comments_emit_heartbeat_and_telemetry_observer_receives_events() {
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
        .and(path("/v1/chat/completions"))
        .respond_with(sse(concat!(
            ": keep-alive\n\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":null}]}\n\n",
        )))
        .mount(&server)
        .await;

    let observer = Arc::new(Observer(Mutex::new(Vec::new())));
    let adapter = OpenAiAdapter::new(
        OpenAiConfig::new("test-key").with_base_url(format!("{}/v1", server.uri())),
    )
    .unwrap()
    .with_telemetry_observer(observer.clone());
    let req = request();
    let cancel = CancellationToken::new();
    let failure = collect_stream(adapter.stream(&req, cancel.clone()), &cancel)
        .await
        .unwrap_err();
    assert_eq!(failure.error.code, ErrorCode::StreamClosed);
    assert!(failure
        .collected
        .chunks
        .iter()
        .any(|chunk| matches!(chunk, StreamChunk::Heartbeat)));

    let events = observer.0.lock().unwrap();
    assert!(events.iter().any(|event| matches!(
        event,
        AdapterTelemetryEvent::HttpResponse { status: 200, .. }
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        AdapterTelemetryEvent::StreamRecovery {
            code: ErrorCode::StreamClosed,
            ..
        }
    )));
}

#[tokio::test]
async fn per_chunk_timeout_allows_slow_total_stream_with_active_chunks() {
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
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"a\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"b\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
        ] {
            tokio::time::sleep(Duration::from_millis(45)).await;
            let chunk = format!("{:x}\r\n{part}\r\n", part.len());
            socket.write_all(chunk.as_bytes()).await.unwrap();
        }
        socket.write_all(b"0\r\n\r\n").await.unwrap();
    });

    let adapter = OpenAiAdapter::new(
        OpenAiConfig::new("test-key")
            .with_base_url(format!("http://{addr}/v1"))
            .with_request_timeout(Duration::from_millis(90)),
    )
    .unwrap();
    let req = request();
    let cancel = CancellationToken::new();
    let collected = collect_stream(adapter.stream(&req, cancel.clone()), &cancel)
        .await
        .unwrap();
    assert_eq!(collected.output.text(), "ab");
    assert!(collected
        .chunks
        .iter()
        .any(|chunk| matches!(chunk, StreamChunk::Heartbeat)));
}

#[tokio::test]
async fn per_chunk_timeout_fires_retryable_timeout_on_stalled_chunk() {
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
        let first = "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"a\"},\"finish_reason\":null}]}\n\n";
        let chunk = format!("{:x}\r\n{first}\r\n", first.len());
        socket.write_all(chunk.as_bytes()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(250)).await;
    });

    let adapter = OpenAiAdapter::new(
        OpenAiConfig::new("test-key")
            .with_base_url(format!("http://{addr}/v1"))
            .with_request_timeout(Duration::from_millis(60)),
    )
    .unwrap();
    let req = request();
    let cancel = CancellationToken::new();
    let failure = collect_stream(adapter.stream(&req, cancel.clone()), &cancel)
        .await
        .unwrap_err();
    assert_eq!(failure.error.class, ApiErrorClass::Retryable);
    assert_eq!(failure.error.code, ErrorCode::Timeout);
}

#[tokio::test]
async fn o1_mini_and_o3_gate_max_tokens_and_include_usage_defaults() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse(concat!(
            "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n",
        )))
        .mount(&server)
        .await;

    let cancel = CancellationToken::new();
    let adapter = adapter(&server);

    let mut req_o1 = request();
    req_o1.model = "o1-mini".to_string();
    collect_stream(adapter.stream(&req_o1, cancel.clone()), &cancel)
        .await
        .unwrap();

    let mut req_o3 = request();
    req_o3.model = "o3-mini".to_string();
    collect_stream(adapter.stream(&req_o3, cancel.clone()), &cancel)
        .await
        .unwrap();

    let received = server.received_requests().await.unwrap();
    let body_o1: Value = serde_json::from_slice(&received[0].body).unwrap();
    assert!(body_o1.get("max_tokens").is_none());
    assert_eq!(body_o1["max_completion_tokens"], 128);
    assert!(body_o1.get("stream_options").is_none());

    let body_o3: Value = serde_json::from_slice(&received[1].body).unwrap();
    assert!(body_o3.get("max_tokens").is_none());
    assert_eq!(body_o3["max_completion_tokens"], 128);
    assert_eq!(body_o3["stream_options"]["include_usage"], true);
}
