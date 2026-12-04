//! Anthropic Messages streaming adapter.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, SystemTime};

use aox_llm::{
    excess_media, BlockType, FinishReason, LlmAdapter, LlmError, ModelRequest, StreamChunk,
};
use aox_types::{
    ApiErrorClass, ContentBlock, ErrorCode, Message, MessageRole, MessageSource, TokenUsage,
    ToolCallId,
};
use async_stream::try_stream;
use eventsource_stream::Eventsource;
use futures_core::stream::BoxStream;
use futures_util::StreamExt;
use reqwest::header::{HeaderMap, RETRY_AFTER};
use reqwest::StatusCode;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

pub const DEFAULT_BASE_URL: &str = "https://api.anthropic.com";
pub const DEFAULT_VERSION: &str = "2023-06-01";

#[derive(Clone, Debug)]
pub struct AnthropicConfig {
    pub base_url: String,
    pub api_key: String,
    pub version: String,
    pub beta: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub request_timeout: Option<Duration>,
    pub cache: CachePolicy,
}

/// Provider-side prompt-cache behavior. `ttl_1h` requests Anthropic's extended
/// cache TTL; the scope is recorded for future providers but is not sent today.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CachePolicy {
    pub enabled: bool,
    pub ttl_1h: bool,
    /// Anthropic's `scope: "global"` is only valid for first-party global
    /// caching; org scope degrades to a plain ephemeral marker.
    pub global_scope: bool,
    pub message_breakpoint: bool,
}

impl Default for CachePolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            ttl_1h: false,
            global_scope: false,
            message_breakpoint: true,
        }
    }
}

impl AnthropicConfig {
    #[must_use]
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            base_url: DEFAULT_BASE_URL.to_string(),
            api_key: api_key.into(),
            version: DEFAULT_VERSION.to_string(),
            beta: None,
            headers: BTreeMap::new(),
            request_timeout: None,
            cache: CachePolicy::default(),
        }
    }

    #[must_use]
    pub fn with_cache(mut self, cache: CachePolicy) -> Self {
        self.cache = cache;
        self
    }

    #[must_use]
    pub fn with_headers(mut self, headers: BTreeMap<String, String>) -> Self {
        self.headers = headers;
        self
    }

    #[must_use]
    pub fn with_request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = Some(timeout);
        self
    }

    #[must_use]
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into();
        self
    }

    #[must_use]
    pub fn with_version(mut self, version: impl Into<String>) -> Self {
        self.version = version.into();
        self
    }

    #[must_use]
    pub fn with_beta(mut self, beta: impl Into<String>) -> Self {
        self.beta = Some(beta.into());
        self
    }
}

pub struct AnthropicAdapter {
    client: reqwest::Client,
    config: AnthropicConfig,
    endpoint: reqwest::Url,
    headers: reqwest::header::HeaderMap,
}

impl AnthropicAdapter {
    pub fn new(config: AnthropicConfig) -> Result<Self, LlmError> {
        let base = config.base_url.trim_end_matches('/');
        let endpoint = if base.ends_with("/v1") {
            format!("{base}/messages")
        } else {
            format!("{base}/v1/messages")
        };
        let endpoint = reqwest::Url::parse(&endpoint).map_err(|error| {
            LlmError::fatal(format!("invalid Anthropic base URL: {error}"))
                .with_code(ErrorCode::InvalidBaseUrl)
        })?;
        let headers = extra_headers(&config.headers)?;
        let mut builder = reqwest::Client::builder()
            .user_agent(format!("aox/{}", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(15));
        if let Some(timeout) = config.request_timeout {
            builder = builder.timeout(timeout);
        }
        let client = builder.build().map_err(|error| {
            LlmError::fatal(format!("failed to build HTTP client: {error}"))
                .with_code(ErrorCode::HttpClient)
        })?;
        Ok(Self {
            client,
            config,
            endpoint,
            headers,
        })
    }
}

impl LlmAdapter for AnthropicAdapter {
    fn name(&self) -> &str {
        "anthropic"
    }

    fn stream<'a>(
        &'a self,
        request: &'a ModelRequest,
        cancel: CancellationToken,
    ) -> BoxStream<'a, Result<StreamChunk, LlmError>> {
        Box::pin(try_stream! {
            let body = request_body(request, &self.config.cache);
            let mut builder = self
                .client
                .post(self.endpoint.clone())
                .header("x-api-key", &self.config.api_key)
                .header("anthropic-version", &self.config.version)
                .headers(self.headers.clone())
                .json(&body);
            if let Some(beta) = &self.config.beta {
                builder = builder.header("anthropic-beta", beta);
            }
            let response = tokio::select! {
                _ = cancel.cancelled() => return,
                response = builder.send() => response,
            };
            let response = response.map_err(transport_error)?;
            let status = response.status();
            let headers = response.headers().clone();
            if !status.is_success() {
                let body = response.text().await.unwrap_or_default();
                Err(http_error(status, &headers, &body))?;
                return;
            }

            let mut events = response.bytes_stream().eventsource();
            let mut blocks: BTreeMap<u32, BlockType> = BTreeMap::new();
            let mut tool_inputs: BTreeMap<u32, String> = BTreeMap::new();
            let mut tool_arguments: BTreeMap<u32, String> = BTreeMap::new();
            let mut tool_meta: BTreeMap<u32, (ToolCallId, String)> = BTreeMap::new();
            let mut tool_args_seen: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
            let mut usage = TokenUsage::default();
            let mut started = false;
            let mut pending_finish = None;
            let mut stopped = false;

            loop {
                let event = tokio::select! {
                    _ = cancel.cancelled() => return,
                    event = events.next() => event,
                };
                let Some(event) = event else {
                    break;
                };
                let event = event.map_err(|error| {
                    LlmError::retryable(format!("Anthropic stream error: {error}"))
                        .with_code(ErrorCode::SseError)
                })?;
                let value: Value = serde_json::from_str(&event.data).map_err(|error| {
                    LlmError::new(
                        ApiErrorClass::Fatal,
                        format!("invalid Anthropic stream JSON: {error}"),
                    )
                    .with_code(ErrorCode::MalformedResponse)
                })?;
                let kind = value
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or(event.event.as_str());
                match kind {
                    "message_start" => {
                        if started {
                            Err(malformed("duplicate message_start"))?;
                        }
                        started = true;
                        if let Some(incoming) = value.pointer("/message/usage") {
                            merge_usage(&mut usage, incoming);
                        }
                    }
                    "content_block_start" => {
                        if !started {
                            Err(malformed("content block before message_start"))?;
                        }
                        let index = block_index(&value)?;
                        if blocks.contains_key(&index) {
                            Err(malformed("duplicate content block index"))?;
                        }
                        let block = value
                            .get("content_block")
                            .ok_or_else(|| malformed("missing content_block"))?;
                        let block_type = block
                            .get("type")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        match block_type {
                            "text" => {
                                blocks.insert(index, BlockType::Text);
                                yield StreamChunk::BlockStart {
                                    index,
                                    block_type: BlockType::Text,
                                };
                            }
                            "thinking" => {
                                blocks.insert(index, BlockType::Reasoning);
                                yield StreamChunk::BlockStart {
                                    index,
                                    block_type: BlockType::Reasoning,
                                };
                            }
                            "tool_use" => {
                                blocks.insert(index, BlockType::ToolCall);
                                let id = block
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .filter(|id| !id.is_empty())
                                    .and_then(|id| ToolCallId::new(id).ok())
                                    .ok_or_else(|| malformed("tool_use is missing an id"))?;
                                let name = block
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .filter(|name| !name.is_empty())
                                    .ok_or_else(|| malformed("tool_use is missing a name"))?;
                                let initial = block
                                    .get("input")
                                    .filter(|input| input.is_object())
                                    .map_or_else(String::new, Value::to_string);
                                let initial = if initial.is_empty() || initial == "{}" {
                                    "{}".to_string()
                                } else {
                                    initial
                                };
                                tool_inputs.insert(index, initial.clone());
                                tool_arguments.insert(index, initial);
                                tool_meta.insert(index, (id.clone(), name.to_string()));
                                yield StreamChunk::BlockStart {
                                    index,
                                    block_type: BlockType::ToolCall,
                                };
                                yield StreamChunk::ToolCallDelta {
                                    index,
                                    id: Some(id),
                                    name: Some(name.to_string()),
                                    arguments_delta: String::new(),
                                };
                            }
                            other => {
                                Err(LlmError::new(
                                    ApiErrorClass::Fatal,
                                    format!("unsupported Anthropic content block: {other}"),
                                )
                                .with_code(ErrorCode::UnsupportedContent))?;
                            }
                        }
                    }
                    "content_block_delta" => {
                        let index = block_index(&value)?;
                        let block_type = *blocks
                            .get(&index)
                            .ok_or_else(|| malformed("delta for an unknown content block"))?;
                        let delta = value
                            .get("delta")
                            .ok_or_else(|| malformed("missing content block delta"))?;
                        match delta
                            .get("type")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                        {
                            "text_delta" if block_type == BlockType::Text => {
                                let text = delta.get("text").and_then(Value::as_str).unwrap_or("");
                                yield StreamChunk::TextDelta {
                                    index,
                                    text: text.to_string(),
                                };
                            }
                            "thinking_delta" if block_type == BlockType::Reasoning => {
                                let text = delta
                                    .get("thinking")
                                    .and_then(Value::as_str)
                                    .unwrap_or("");
                                yield StreamChunk::ReasoningDelta {
                                    index,
                                    text: text.to_string(),
                                };
                            }
                            "signature_delta" if block_type == BlockType::Reasoning => {
                                let signature = delta
                                    .get("signature")
                                    .and_then(Value::as_str)
                                    .unwrap_or("");
                                yield StreamChunk::ReasoningSignatureDelta {
                                    index,
                                    signature: signature.to_string(),
                                };
                            }
                            "input_json_delta" if block_type == BlockType::ToolCall => {
                                let partial = delta
                                    .get("partial_json")
                                    .and_then(Value::as_str)
                                    .unwrap_or("");
                                if partial.is_empty() {
                                    yield StreamChunk::Heartbeat;
                                } else {
                                    if tool_args_seen.insert(index) {
                                        tool_arguments.insert(index, String::new());
                                    }
                                    tool_arguments
                                        .entry(index)
                                        .or_default()
                                        .push_str(partial);
                                    yield StreamChunk::ToolCallDelta {
                                        index,
                                        id: None,
                                        name: None,
                                        arguments_delta: partial.to_string(),
                                    };
                                }
                            }
                            "citations_delta" => {}
                            _ => {}
                        }
                    }
                    "content_block_stop" => {
                        let index = block_index(&value)?;
                        let block_type = *blocks
                            .get(&index)
                            .ok_or_else(|| malformed("stop for an unknown content block"))?;
                        if block_type == BlockType::ToolCall {
                            let seen = tool_args_seen.contains(&index);
                            let arguments = if seen {
                                tool_arguments.get(&index).cloned().unwrap_or_default()
                            } else {
                                tool_inputs.get(&index).cloned().unwrap_or_default()
                            };
                            let arguments = if arguments.is_empty() {
                                "{}".to_string()
                            } else {
                                arguments
                            };
                            if !seen {
                                yield StreamChunk::ToolCallDelta {
                                    index,
                                    id: None,
                                    name: None,
                                    arguments_delta: arguments.clone(),
                                };
                            }
                            if let Some((id, name)) = tool_meta.get(&index) {
                                yield StreamChunk::BlockEnd {
                                    index,
                                    block: ContentBlock::ToolCall {
                                        id: id.clone(),
                                        name: name.clone(),
                                        arguments,
                                    },
                                };
                            }
                        }
                    }
                    "message_delta" => {
                        if !started {
                            Err(malformed("message_delta before message_start"))?;
                        }
                        if let Some(incoming) = value.get("usage") {
                            merge_usage(&mut usage, incoming);
                        }
                        yield StreamChunk::Usage(usage);
                        let stop_reason = value.pointer("/delta/stop_reason").and_then(Value::as_str);
                        if let Some(stop_reason) = stop_reason {
                            match stop_reason {
                                "end_turn" | "stop_sequence" | "pause_turn" => {
                                    pending_finish = Some(FinishReason::Stop);
                                }
                                "max_tokens" => pending_finish = Some(FinishReason::Length),
                                "tool_use" => pending_finish = Some(FinishReason::ToolCalls),
                                "refusal" => {
                                    Err(LlmError::new(
                                        ApiErrorClass::Fatal,
                                        "Anthropic refused the request",
                                    )
                                    .with_code(ErrorCode::ContentRefused))?;
                                }
                                "model_context_window_exceeded" => {
                                    Err(LlmError::new(
                                        ApiErrorClass::Fallback,
                                        "Anthropic context window was exceeded",
                                    )
                                    .with_code(ErrorCode::ContextWindowExceeded))?;
                                }
                                other => {
                                    Err(LlmError::new(
                                        ApiErrorClass::Fatal,
                                        format!("unknown Anthropic stop reason: {other}"),
                                    )
                                    .with_code(ErrorCode::MalformedResponse))?;
                                }
                            }
                        }
                    }
                    "message_stop" => {
                        if !started {
                            Err(malformed("message_stop before message_start"))?;
                        }
                        stopped = true;
                        yield StreamChunk::Finish {
                            reason: pending_finish.unwrap_or(FinishReason::Stop),
                            replay_state: None,
                        };
                        break;
                    }
                    "ping" => {
                        yield StreamChunk::Heartbeat;
                    }
                    "error" => {
                        let error = value.get("error").unwrap_or(&value);
                        Err(api_error(error))?;
                    }
                    _ => {}
                }
            }

            if !stopped && !cancel.is_cancelled() {
                Err(LlmError::new(
                    ApiErrorClass::Fatal,
                    "Anthropic stream ended before message_stop",
                )
                .with_code(ErrorCode::StreamClosed))?;
            }
        })
    }
}

fn request_body(request: &ModelRequest, cache: &CachePolicy) -> Value {
    let mut system_parts: Vec<Value> = Vec::new();
    if let Some(system) = request.system.as_deref().filter(|text| !text.is_empty()) {
        match request
            .cache_boundary
            .filter(|boundary| *boundary > 0 && *boundary < system.len())
        {
            Some(boundary) => {
                let (stable, dynamic) = system.split_at(boundary);
                let mut stable = json!({"type": "text", "text": stable});
                if cache.enabled {
                    stable["cache_control"] = cache_control(cache);
                }
                system_parts.push(stable);
                if !dynamic.trim().is_empty() {
                    system_parts.push(json!({"type": "text", "text": dynamic}));
                }
            }
            None => {
                let mut block = json!({"type": "text", "text": system});
                if cache.enabled {
                    block["cache_control"] = cache_control(cache);
                }
                system_parts.push(block);
            }
        }
    }
    let mut extra_system = Vec::new();
    for message in request.messages.iter() {
        if matches!(message.role, MessageRole::System | MessageRole::Developer) {
            let text = text_content(&message.content);
            if !text.is_empty() {
                extra_system.push(text);
            }
        }
    }
    if !extra_system.is_empty() {
        system_parts.push(json!({"type": "text", "text": extra_system.join("\n\n")}));
    }
    let messages = api_messages(&request.messages, &excess_media(&request.messages), cache);
    let tools = request
        .tools
        .iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "description": tool.description,
                "input_schema": tool.parameters,
            })
        })
        .collect::<Vec<_>>();
    let mut body = json!({
        "model": request.model,
        "max_tokens": request.max_output_tokens,
        "messages": messages,
        "stream": true,
    });
    if !system_parts.is_empty() {
        body["system"] = Value::Array(system_parts);
    }
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools);
    }
    if let Some(budget) = thinking_budget(request) {
        body["thinking"] = json!({"type": "enabled", "budget_tokens": budget});
    }
    body
}

fn thinking_budget(request: &ModelRequest) -> Option<u32> {
    let effort = request.reasoning_effort.as_deref()?;
    let budget = match effort {
        "low" => 2_048,
        "medium" => 4_096,
        "high" => 8_192,
        "max" => 16_384,
        _ => return None,
    };
    let budget = budget.min(request.max_output_tokens.saturating_sub(1_024));
    (budget >= 1_024 && budget < request.max_output_tokens).then_some(budget)
}

fn extra_headers(
    headers: &BTreeMap<String, String>,
) -> Result<reqwest::header::HeaderMap, LlmError> {
    let mut result = reqwest::header::HeaderMap::new();
    for (name, value) in headers {
        let header_name =
            reqwest::header::HeaderName::from_bytes(name.as_bytes()).map_err(|error| {
                LlmError::fatal(format!("invalid provider header name: {error}"))
                    .with_code(ErrorCode::ConfigError)
            })?;
        if matches!(
            header_name.as_str(),
            "host" | "content-length" | "transfer-encoding" | "connection"
        ) {
            return Err(
                LlmError::fatal(format!("provider header '{header_name}' is not allowed"))
                    .with_code(ErrorCode::ConfigError),
            );
        }
        let header_value = reqwest::header::HeaderValue::from_str(value).map_err(|error| {
            LlmError::fatal(format!("invalid provider header value: {error}"))
                .with_code(ErrorCode::ConfigError)
        })?;
        result.insert(header_name, header_value);
    }
    Ok(result)
}

fn api_messages(
    messages: &[Message],
    omitted: &BTreeMap<usize, BTreeSet<usize>>,
    cache: &CachePolicy,
) -> Vec<Value> {
    let mut out: Vec<(String, Vec<Value>)> = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        let skipped = omitted.get(&index);
        let (role, blocks) = match message.role {
            MessageRole::System | MessageRole::Developer => continue,
            MessageRole::User => ("user", user_blocks(&message.content, skipped)),
            MessageRole::Tool => ("user", vec![tool_result_block(message, skipped)]),
            MessageRole::Assistant => {
                let blocks = assistant_blocks(&message.content, skipped);
                if blocks.is_empty() {
                    continue;
                }
                ("assistant", blocks)
            }
        };
        if blocks.is_empty() {
            continue;
        }
        match out.last_mut() {
            Some((last_role, last_blocks)) if last_role == role => {
                last_blocks.extend(blocks);
            }
            _ => out.push((role.to_string(), blocks)),
        }
    }
    if cache.enabled && cache.message_breakpoint {
        if let Some((_, blocks)) = out.last_mut() {
            mark_message_cache(blocks, cache);
        }
    }
    out.into_iter()
        .map(|(role, content)| json!({"role": role, "content": content}))
        .collect()
}

/// Marks the conversation prefix with one message-level cache breakpoint.
/// Anthropic caches everything before the breakpoint, so the next turn reuses
/// the conversation instead of only the system/tool prefix.
fn mark_message_cache(blocks: &mut [Value], cache: &CachePolicy) {
    let Some(last) = blocks.last_mut() else {
        return;
    };
    let control = cache_control(cache);
    if last.get("type").and_then(Value::as_str) == Some("tool_result") {
        match last.get_mut("content") {
            Some(Value::String(text)) => {
                let text = text.clone();
                last["content"] = json!([{
                    "type": "text",
                    "text": text,
                    "cache_control": control,
                }]);
            }
            Some(Value::Array(content)) => {
                if let Some(inner) = content.last_mut() {
                    inner["cache_control"] = control;
                }
            }
            _ => {}
        }
    } else {
        last["cache_control"] = control;
    }
}

fn cache_control(cache: &CachePolicy) -> Value {
    let mut control = json!({"type": "ephemeral"});
    if cache.ttl_1h {
        control["ttl"] = json!("1h");
    }
    if cache.global_scope {
        control["scope"] = json!("global");
    }
    control
}

fn user_blocks(content: &[ContentBlock], skipped: Option<&BTreeSet<usize>>) -> Vec<Value> {
    content
        .iter()
        .enumerate()
        .filter_map(|(index, block)| match block {
            ContentBlock::Text { text } => Some(json!({"type": "text", "text": text})),
            ContentBlock::Image { source, media_type } => {
                if skipped.is_some_and(|skipped| skipped.contains(&index)) {
                    Some(media_limit_block())
                } else {
                    Some(image_block(source, media_type))
                }
            }
            ContentBlock::File { path, .. } => {
                Some(json!({"type": "text", "text": format!("[file: {path}]")}))
            }
            ContentBlock::ImageRef { attachment } => Some(json!({
                "type": "text",
                "text": format!("[image: {}]", attachment.name.as_deref().unwrap_or("attachment")),
            })),
            ContentBlock::FileRef { attachment } => Some(json!({
                "type": "text",
                "text": format!("[file: {}]", attachment.name),
            })),
            ContentBlock::Reasoning { text, .. } => Some(json!({"type": "text", "text": text})),
            ContentBlock::ToolCall { .. } => None,
        })
        .collect()
}

fn assistant_blocks(content: &[ContentBlock], _skipped: Option<&BTreeSet<usize>>) -> Vec<Value> {
    content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(json!({"type": "text", "text": text})),
            ContentBlock::Reasoning {
                text,
                signature: Some(signature),
            } => Some(json!({
                "type": "thinking",
                "thinking": text,
                "signature": signature,
            })),
            ContentBlock::Reasoning { .. } => None,
            ContentBlock::ToolCall {
                id,
                name,
                arguments,
            } => {
                let input = serde_json::from_str::<Value>(arguments)
                    .ok()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                Some(json!({
                    "type": "tool_use",
                    "id": id.as_str(),
                    "name": name,
                    "input": input,
                }))
            }
            ContentBlock::Image { .. } => {
                Some(json!({"type": "text", "text": "[image omitted from assistant history]"}))
            }
            ContentBlock::File { path, .. } => {
                Some(json!({"type": "text", "text": format!("[file: {path}]")}))
            }
            ContentBlock::ImageRef { .. } => Some(json!({
                "type": "text",
                "text": "[image omitted from assistant history]",
            })),
            ContentBlock::FileRef { attachment } => Some(json!({
                "type": "text",
                "text": format!("[file: {}]", attachment.name),
            })),
        })
        .collect()
}

fn tool_result_block(message: &Message, skipped: Option<&BTreeSet<usize>>) -> Value {
    let call_id = match &message.source {
        MessageSource::Tool { call_id } => call_id.as_str().to_string(),
        _ => String::new(),
    };
    let has_media = message
        .content
        .iter()
        .any(|block| block.is_image() || block.is_file());
    let content = if has_media {
        Value::Array(tool_result_content(&message.content, skipped))
    } else {
        Value::String(text_content(&message.content))
    };
    let mut block = json!({
        "type": "tool_result",
        "tool_use_id": call_id,
        "content": content,
    });
    if message.is_error {
        block["is_error"] = Value::Bool(true);
    }
    block
}

fn tool_result_content(content: &[ContentBlock], skipped: Option<&BTreeSet<usize>>) -> Vec<Value> {
    content
        .iter()
        .enumerate()
        .filter_map(|(index, block)| match block {
            ContentBlock::Text { text } => Some(json!({"type": "text", "text": text})),
            ContentBlock::Image { source, media_type } => {
                if skipped.is_some_and(|skipped| skipped.contains(&index)) {
                    Some(media_limit_block())
                } else {
                    Some(image_block(source, media_type))
                }
            }
            ContentBlock::File { path, .. } => {
                Some(json!({"type": "text", "text": format!("[file: {path}]")}))
            }
            ContentBlock::ImageRef { attachment } => Some(json!({
                "type": "text",
                "text": format!("[image: {}]", attachment.name.as_deref().unwrap_or("attachment")),
            })),
            ContentBlock::FileRef { attachment } => Some(json!({
                "type": "text",
                "text": format!("[file: {}]", attachment.name),
            })),
            _ => None,
        })
        .collect()
}

fn media_limit_block() -> Value {
    json!({"type": "text", "text": "[image omitted: request media limit reached]"})
}

fn image_block(source: &str, media_type: &str) -> Value {
    if source.starts_with("http://") || source.starts_with("https://") {
        return json!({
            "type": "image",
            "source": {"type": "url", "url": source},
        });
    }
    let data = source
        .strip_prefix("data:")
        .and_then(|rest| rest.split_once(";base64,"))
        .map_or(source, |(_, data)| data);
    json!({
        "type": "image",
        "source": {
            "type": "base64",
            "media_type": media_type,
            "data": data,
        },
    })
}

fn text_content(content: &[ContentBlock]) -> String {
    content
        .iter()
        .filter_map(ContentBlock::as_text)
        .collect::<Vec<_>>()
        .join("")
}

fn block_index(value: &Value) -> Result<u32, LlmError> {
    value
        .get("index")
        .and_then(Value::as_u64)
        .and_then(|index| u32::try_from(index).ok())
        .ok_or_else(|| malformed("missing content block index"))
}

fn merge_usage(usage: &mut TokenUsage, incoming: &Value) {
    if let Some(value) = incoming.get("input_tokens").and_then(Value::as_u64) {
        if value > 0 {
            usage.input_tokens = value;
        }
    }
    if let Some(value) = incoming
        .get("cache_creation_input_tokens")
        .and_then(Value::as_u64)
    {
        if value > 0 {
            usage.cache_creation_input_tokens = value;
        }
    }
    if let Some(value) = incoming
        .get("cache_read_input_tokens")
        .and_then(Value::as_u64)
    {
        if value > 0 {
            usage.cache_read_input_tokens = value;
        }
    }
    if let Some(value) = incoming.get("output_tokens").and_then(Value::as_u64) {
        usage.output_tokens = value;
    }
}

fn malformed(message: &str) -> LlmError {
    LlmError::new(ApiErrorClass::Fatal, message.to_string()).with_code(ErrorCode::MalformedResponse)
}

fn api_error(error: &Value) -> LlmError {
    let error_type = error
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("Anthropic stream error");
    let (class, code) = match error_type {
        "overloaded_error" => (ApiErrorClass::Retryable, ErrorCode::Overloaded),
        "rate_limit_error" => (ApiErrorClass::Retryable, ErrorCode::RateLimit),
        "api_error" => (ApiErrorClass::Retryable, ErrorCode::Server),
        "authentication_error" | "permission_error" => (ApiErrorClass::Fatal, ErrorCode::Auth),
        "not_found_error" => (ApiErrorClass::Fallback, ErrorCode::ModelNotFound),
        "request_too_large" => (ApiErrorClass::Fallback, ErrorCode::ContextWindowExceeded),
        "invalid_request_error" if is_media_too_large(message) => {
            (ApiErrorClass::Fallback, ErrorCode::MediaTooLarge)
        }
        "invalid_request_error" if is_context_overflow(message) => {
            (ApiErrorClass::Fallback, ErrorCode::ContextWindowExceeded)
        }
        "invalid_request_error" => (ApiErrorClass::Fatal, ErrorCode::InvalidRequest),
        _ => (ApiErrorClass::Fatal, ErrorCode::LlmError),
    };
    LlmError::new(class, message.to_string()).with_code(code)
}

fn is_media_too_large(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    (message.contains("image") || message.contains("media"))
        && (message.contains("too large")
            || message.contains("exceeds")
            || message.contains("maximum")
            || message.contains("invalid_image"))
}

fn http_error(status: StatusCode, headers: &HeaderMap, body: &str) -> LlmError {
    let value = serde_json::from_str::<Value>(body).unwrap_or(Value::Null);
    let error = value.get("error").unwrap_or(&value);
    let error_type = error
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .filter(|message| !message.is_empty())
        .map_or_else(
            || format!("Anthropic HTTP {status}: {}", truncate(body)),
            ToOwned::to_owned,
        );
    let (class, code) = match status.as_u16() {
        400 | 413 if is_media_too_large(&message) => {
            (ApiErrorClass::Fallback, ErrorCode::MediaTooLarge)
        }
        408 => (ApiErrorClass::Retryable, ErrorCode::Timeout),
        409 => (ApiErrorClass::Retryable, ErrorCode::Conflict),
        429 => (ApiErrorClass::Retryable, ErrorCode::RateLimit),
        529 => (ApiErrorClass::Retryable, ErrorCode::Overloaded),
        500..=599 => (ApiErrorClass::Retryable, ErrorCode::Server),
        401 | 403 => (ApiErrorClass::Fatal, ErrorCode::Auth),
        404 => (ApiErrorClass::Fallback, ErrorCode::ModelNotFound),
        413 => (ApiErrorClass::Fallback, ErrorCode::ContextWindowExceeded),
        400 if is_context_overflow(&message) => {
            (ApiErrorClass::Fallback, ErrorCode::ContextWindowExceeded)
        }
        400 => (ApiErrorClass::Fatal, ErrorCode::InvalidRequest),
        _ if error_type == "overloaded_error" => (ApiErrorClass::Retryable, ErrorCode::Overloaded),
        _ if error_type == "rate_limit_error" => (ApiErrorClass::Retryable, ErrorCode::RateLimit),
        _ if error_type == "api_error" => (ApiErrorClass::Retryable, ErrorCode::Server),
        _ => (ApiErrorClass::Fatal, ErrorCode::HttpError),
    };
    let request_id = request_id(headers);
    let message = match &request_id {
        Some(id) => format!("{message} (request id: {id})"),
        None => message,
    };
    let mut error = LlmError::new(class, message)
        .with_code(code)
        .with_status(status.as_u16());
    if let Some(id) = request_id {
        error = error.with_request_id(id);
    }
    if let Some(delay) = retry_after(headers) {
        error = error.with_retry_after(delay);
    }
    error
}

fn request_id(headers: &HeaderMap) -> Option<String> {
    ["x-request-id", "request-id", "x-amzn-requestid"]
        .iter()
        .find_map(|name| {
            headers
                .get(*name)
                .and_then(|value| value.to_str().ok())
                .filter(|value| !value.is_empty())
                .map(ToOwned::to_owned)
        })
}

fn is_context_overflow(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    message.contains("prompt is too long")
        || message.contains("context window")
        || message.contains("maximum context length")
        || message.contains("too many tokens")
        || message.contains("input length")
        || message.contains("input is too long")
        || message.contains("reduce the length of the messages")
}

fn transport_error(error: reqwest::Error) -> LlmError {
    if error.is_timeout() {
        LlmError::retryable(format!("Anthropic request timed out: {error}"))
            .with_code(ErrorCode::Timeout)
    } else {
        LlmError::retryable(format!("Anthropic transport error: {error}"))
            .with_code(ErrorCode::Transport)
    }
}

fn retry_after(headers: &HeaderMap) -> Option<u64> {
    let value = headers
        .get(RETRY_AFTER)
        .and_then(|value| value.to_str().ok())?;
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(seconds.saturating_mul(1000));
    }
    let date = httpdate::parse_http_date(value).ok()?;
    let now = SystemTime::now();
    date.duration_since(now)
        .ok()
        .map(|duration| duration.as_millis() as u64)
}

fn truncate(text: &str) -> String {
    text.chars().take(2000).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_message_carries_one_cache_breakpoint() {
        let messages = vec![
            Message::user("first"),
            Message::assistant("answer", "anthropic", "claude-sonnet-5-5"),
        ];
        let api = api_messages(
            &messages,
            &std::collections::BTreeMap::new(),
            &CachePolicy::default(),
        );
        let last = api.last().expect("message");
        assert_eq!(
            last["content"][0]["cache_control"]["type"].as_str(),
            Some("ephemeral")
        );
    }

    #[test]
    fn a_string_tool_result_gets_a_nested_cache_breakpoint() {
        let call_id = ToolCallId::new("call-1").unwrap();
        let mut message = Message::new(
            MessageRole::Tool,
            MessageSource::Tool { call_id },
            vec![ContentBlock::text("tool output")],
        );
        message.is_error = false;
        let api = api_messages(
            &[message],
            &std::collections::BTreeMap::new(),
            &CachePolicy::default(),
        );
        assert_eq!(
            api[0]["content"][0]["content"][0]["cache_control"]["type"].as_str(),
            Some("ephemeral")
        );
    }

    #[test]
    fn disabled_cache_emits_no_breakpoints() {
        let messages = vec![Message::user("hello")];
        let policy = CachePolicy {
            enabled: false,
            ..CachePolicy::default()
        };
        let api = api_messages(&messages, &std::collections::BTreeMap::new(), &policy);
        assert!(api[0]["content"][0].get("cache_control").is_none());
    }

    #[test]
    fn the_system_block_is_marked_without_a_cache_boundary() {
        let request = ModelRequest {
            provider: "anthropic".to_string(),
            model: "claude-sonnet-5-5".to_string(),
            system: Some("stable system text".to_string()),
            cache_boundary: None,
            messages: std::sync::Arc::new(Vec::new()),
            tools: Vec::new(),
            max_output_tokens: 1024,
            reasoning_effort: None,
        };
        let body = request_body(&request, &CachePolicy::default());
        assert_eq!(
            body["system"][0]["cache_control"]["type"].as_str(),
            Some("ephemeral")
        );
        let body = request_body(
            &request,
            &CachePolicy {
                ttl_1h: true,
                global_scope: true,
                ..CachePolicy::default()
            },
        );
        assert_eq!(
            body["system"][0]["cache_control"]["ttl"].as_str(),
            Some("1h")
        );
        assert_eq!(
            body["system"][0]["cache_control"]["scope"].as_str(),
            Some("global")
        );
    }

    #[test]
    fn extra_system_messages_merge_into_one_block() {
        let request = ModelRequest {
            provider: "anthropic".to_string(),
            model: "claude-sonnet-5-5".to_string(),
            system: Some("stable system text".to_string()),
            cache_boundary: None,
            messages: std::sync::Arc::new(vec![Message::system("one"), Message::system("two")]),
            tools: Vec::new(),
            max_output_tokens: 1024,
            reasoning_effort: None,
        };
        let body = request_body(&request, &CachePolicy::default());
        assert_eq!(body["system"].as_array().unwrap().len(), 2);
        assert_eq!(body["system"][1]["text"].as_str(), Some("one\n\ntwo"));
    }

    #[test]
    fn forbidden_provider_headers_are_rejected() {
        let config = AnthropicConfig::new("test-key").with_headers(
            [("host".to_string(), "example.com".to_string())]
                .into_iter()
                .collect(),
        );
        let error = AnthropicAdapter::new(config)
            .err()
            .expect("host must be rejected");
        assert!(error.message.contains("not allowed"), "{}", error.message);
    }
}
