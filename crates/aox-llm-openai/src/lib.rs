//! OpenAI-compatible chat-completions adapter.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use aox_llm::{
    excess_media, AdapterTelemetryEvent, BlockType, FinishReason, LlmAdapter, LlmError,
    LlmTelemetryObserver, ModelRequest, SseDecoder, SseFrame, StreamChunk,
};
use aox_types::{
    ApiErrorClass, ContentBlock, ErrorCode, Message, MessageRole, MessageSource, TokenUsage,
    ToolCallId,
};
use async_stream::try_stream;
use futures_core::stream::BoxStream;
use futures_util::StreamExt;
use reqwest::header::{HeaderMap, RETRY_AFTER};
use reqwest::StatusCode;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

pub const DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";
const TOOL_BLOCK_BASE: u32 = 2;
const TEXT_BLOCK: u32 = 0;
const REASONING_BLOCK: u32 = 1;

#[derive(Clone)]
pub struct OpenAiConfig {
    pub base_url: String,
    pub api_key: String,
    pub organization: Option<String>,
    pub headers: std::collections::BTreeMap<String, String>,
    pub request_timeout: Option<Duration>,
    pub include_usage: Option<bool>,
    pub telemetry: Option<Arc<dyn LlmTelemetryObserver>>,
}

impl fmt::Debug for OpenAiConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OpenAiConfig")
            .field("base_url", &self.base_url)
            .field("api_key", &"[REDACTED]")
            .field("organization", &self.organization)
            .field("headers", &self.headers)
            .field("request_timeout", &self.request_timeout)
            .field("include_usage", &self.include_usage)
            .field("telemetry", &self.telemetry.is_some())
            .finish()
    }
}

impl OpenAiConfig {
    #[must_use]
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            base_url: DEFAULT_BASE_URL.to_string(),
            api_key: api_key.into(),
            organization: None,
            headers: std::collections::BTreeMap::new(),
            request_timeout: None,
            include_usage: None,
            telemetry: None,
        }
    }

    #[must_use]
    pub fn with_headers(mut self, headers: std::collections::BTreeMap<String, String>) -> Self {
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
    pub fn with_organization(mut self, organization: impl Into<String>) -> Self {
        self.organization = Some(organization.into());
        self
    }

    #[must_use]
    pub fn with_include_usage(mut self, include_usage: bool) -> Self {
        self.include_usage = Some(include_usage);
        self
    }

    #[must_use]
    pub fn with_telemetry_observer(mut self, observer: Arc<dyn LlmTelemetryObserver>) -> Self {
        self.telemetry = Some(observer);
        self
    }
}

pub struct OpenAiAdapter {
    client: reqwest::Client,
    config: OpenAiConfig,
    endpoint: reqwest::Url,
    headers: reqwest::header::HeaderMap,
}

impl OpenAiAdapter {
    pub fn new(config: OpenAiConfig) -> Result<Self, LlmError> {
        let base = config.base_url.trim_end_matches('/');
        let endpoint =
            reqwest::Url::parse(&format!("{base}/chat/completions")).map_err(|error| {
                LlmError::fatal(format!("invalid OpenAI base URL: {error}"))
                    .with_code(ErrorCode::InvalidBaseUrl)
            })?;
        let headers = extra_headers(&config.headers)?;
        let connect_timeout = config
            .request_timeout
            .filter(|timeout| !timeout.is_zero())
            .map_or(Duration::from_secs(15), |timeout| {
                timeout.min(Duration::from_secs(15))
            });
        let client = reqwest::Client::builder()
            .user_agent(format!("aox/{}", env!("CARGO_PKG_VERSION")))
            .connect_timeout(connect_timeout)
            .build()
            .map_err(|error| {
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

    #[must_use]
    pub fn with_telemetry_observer(mut self, observer: Arc<dyn LlmTelemetryObserver>) -> Self {
        self.config.telemetry = Some(observer);
        self
    }

    fn emit_telemetry(&self, event: AdapterTelemetryEvent) {
        if let Some(observer) = &self.config.telemetry {
            observer.on_event(event);
        }
    }

    fn emit_recovery(&self, model: &str, error: &LlmError) {
        if error.class == ApiErrorClass::Retryable {
            self.emit_telemetry(AdapterTelemetryEvent::StreamRecovery {
                provider: self.name().to_string(),
                model: model.to_string(),
                code: error.code,
                detail: error.message.clone(),
            });
        }
    }
}

impl LlmAdapter for OpenAiAdapter {
    fn name(&self) -> &str {
        "openai"
    }

    fn stream<'a>(
        &'a self,
        request: &'a ModelRequest,
        cancel: CancellationToken,
    ) -> BoxStream<'a, Result<StreamChunk, LlmError>> {
        Box::pin(try_stream! {
            let include_usage =
                resolve_include_usage(self.config.include_usage, &request.model, &self.endpoint);
            let body = request_body(request, include_usage);
            let mut builder = self
                .client
                .post(self.endpoint.clone())
                .headers(self.headers.clone())
                .json(&body);
            if !self.config.api_key.is_empty() {
                builder = builder.bearer_auth(&self.config.api_key);
            }
            if let Some(organization) = &self.config.organization {
                builder = builder.header("OpenAI-Organization", organization);
            }
            let started_at = Instant::now();
            let read_timeout = self
                .config
                .request_timeout
                .filter(|timeout| !timeout.is_zero());
            let response = tokio::select! {
                _ = cancel.cancelled() => return,
                response = timed(read_timeout, builder.send()) => response,
            };
            let response = match response {
                Ok(result) => result.map_err(|error| {
                    let err = transport_error(error);
                    self.emit_recovery(&request.model, &err);
                    err
                })?,
                Err(()) => {
                    let error = LlmError::retryable("OpenAI request timed out")
                        .with_code(ErrorCode::Timeout);
                    self.emit_recovery(&request.model, &error);
                    Err(error)?;
                    return;
                }
            };
            let elapsed_ms = u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
            let status = response.status();
            let headers = response.headers().clone();
            self.emit_telemetry(AdapterTelemetryEvent::HttpResponse {
                provider: self.name().to_string(),
                model: request.model.clone(),
                status: status.as_u16(),
                request_id: request_id(&headers),
                retry_after_ms: retry_after(&headers),
                elapsed_ms,
            });
            if !status.is_success() {
                let body = match timed(read_timeout, response.text()).await {
                    Ok(result) => result.unwrap_or_default(),
                    Err(()) => String::new(),
                };
                let error = http_error(status, &headers, &body);
                self.emit_recovery(&request.model, &error);
                Err(error)?;
                return;
            }

            let mut bytes_stream = response.bytes_stream();
            let mut decoder = SseDecoder::new();
            let mut text_started = false;
            let mut reasoning_started = false;
            let mut tool_starts = BTreeSet::new();
            let mut tool_meta: BTreeMap<u32, (Option<ToolCallId>, String)> = BTreeMap::new();
            let mut tool_arguments: BTreeMap<u32, String> = BTreeMap::new();
            let mut tool_json: BTreeMap<u32, JsonScan> = BTreeMap::new();
            let mut tool_closed = BTreeSet::new();
            let mut pending_finish = None;
            let mut saw_done = false;

            'stream: loop {
                let next_chunk = tokio::select! {
                    _ = cancel.cancelled() => return,
                    chunk = timed(read_timeout, bytes_stream.next()) => chunk,
                };
                let frames = match next_chunk {
                    Err(()) => {
                        let error = LlmError::retryable("OpenAI stream read timed out")
                            .with_code(ErrorCode::Timeout);
                        self.emit_recovery(&request.model, &error);
                        Err(error)?;
                        return;
                    }
                    Ok(None) => decoder.finish().map_err(|detail| {
                        let error = LlmError::retryable(detail).with_code(ErrorCode::SseError);
                        self.emit_recovery(&request.model, &error);
                        error
                    })?,
                    Ok(Some(Err(error))) => {
                        let err = LlmError::retryable(format!("OpenAI stream error: {error}"))
                            .with_code(ErrorCode::SseError);
                        self.emit_recovery(&request.model, &err);
                        Err(err)?;
                        return;
                    }
                    Ok(Some(Ok(ref bytes))) => decoder.push(bytes).map_err(|detail| {
                        let error = LlmError::retryable(detail).with_code(ErrorCode::SseError);
                        self.emit_recovery(&request.model, &error);
                        error
                    })?,
                };
                let eof = matches!(next_chunk, Ok(None));

                for frame in frames {
                    let event_data = match frame {
                        SseFrame::Comment(_) => {
                            yield StreamChunk::Heartbeat;
                            continue;
                        }
                        SseFrame::Event { data, .. } => data,
                    };
                    if event_data.trim() == "[DONE]" {
                        saw_done = true;
                        break 'stream;
                    }
                    let value: Value = match serde_json::from_str(&event_data) {
                        Ok(value) => value,
                        Err(error) => {
                            let err = LlmError::retryable(format!(
                                "invalid OpenAI stream JSON: {error}"
                            ))
                            .with_code(ErrorCode::MalformedResponse);
                            self.emit_recovery(&request.model, &err);
                            Err(err)?;
                            return;
                        }
                    };
                    if let Some(error) = value.get("error") {
                        let err = value_error(error);
                        self.emit_recovery(&request.model, &err);
                        Err(err)?;
                    }
                    let mut activity = false;
                    if let Some(usage) = value.get("usage").filter(|usage| !usage.is_null()) {
                        activity = true;
                        yield StreamChunk::Usage(parse_usage(usage));
                    }
                    let Some(choice) = value
                        .get("choices")
                        .and_then(Value::as_array)
                        .and_then(|choices| choices.first())
                    else {
                        if !activity {
                            yield StreamChunk::Heartbeat;
                        }
                        continue;
                    };
                    if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
                        match finish_reason(reason) {
                            Ok(mapped) => pending_finish = Some(mapped),
                            Err(err) => {
                                self.emit_recovery(&request.model, &err);
                                Err(err)?;
                            }
                        }
                    }
                    if let Some(delta) = choice.get("delta") {
                        if let Some(text) = delta.get("content").and_then(Value::as_str) {
                            if !text.is_empty() {
                                activity = true;
                                if !text_started {
                                    text_started = true;
                                    yield StreamChunk::BlockStart {
                                        index: TEXT_BLOCK,
                                        block_type: BlockType::Text,
                                    };
                                }
                                yield StreamChunk::TextDelta {
                                    index: TEXT_BLOCK,
                                    text: text.to_string(),
                                };
                            }
                        }
                        for key in ["reasoning_content", "reasoning"] {
                            if let Some(text) = delta.get(key).and_then(Value::as_str) {
                                if !text.is_empty() {
                                    activity = true;
                                    if !reasoning_started {
                                        reasoning_started = true;
                                        yield StreamChunk::BlockStart {
                                            index: REASONING_BLOCK,
                                            block_type: BlockType::Reasoning,
                                        };
                                    }
                                    yield StreamChunk::ReasoningDelta {
                                        index: REASONING_BLOCK,
                                        text: text.to_string(),
                                    };
                                }
                                break;
                            }
                        }
                        if let Some(tool_calls) = delta.get("tool_calls").and_then(Value::as_array)
                        {
                            for call in tool_calls {
                                activity = true;
                                let tool_index = call
                                    .get("index")
                                    .and_then(Value::as_u64)
                                    .unwrap_or(0) as u32;
                                let block_index = TOOL_BLOCK_BASE.saturating_add(tool_index);
                                if tool_starts.insert(block_index) {
                                    yield StreamChunk::BlockStart {
                                        index: block_index,
                                        block_type: BlockType::ToolCall,
                                    };
                                }
                                let id = call
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .filter(|id| !id.is_empty())
                                    .and_then(|id| ToolCallId::new(id).ok());
                                let name = call
                                    .pointer("/function/name")
                                    .and_then(Value::as_str)
                                    .filter(|name| !name.is_empty())
                                    .map(ToOwned::to_owned);
                                let arguments = call
                                    .pointer("/function/arguments")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default();
                                let meta = tool_meta.entry(block_index).or_default();
                                if let Some(id) = &id {
                                    meta.0 = Some(id.clone());
                                }
                                if let Some(name) = &name {
                                    meta.1 = name.clone();
                                }
                                tool_arguments
                                    .entry(block_index)
                                    .or_default()
                                    .push_str(arguments);
                                yield StreamChunk::ToolCallDelta {
                                    index: block_index,
                                    id,
                                    name,
                                    arguments_delta: arguments.to_string(),
                                };
                                // Suppress premature BlockEnd when finish_reason == "length"
                                // truncates tool calls in the response.
                                let complete = pending_finish != Some(FinishReason::Length)
                                    && !tool_closed.contains(&block_index)
                                    && scan_object_complete(
                                        tool_json.entry(block_index).or_default(),
                                        arguments,
                                    );
                                if complete {
                                    if let Some(chunk) = completed_tool_block(
                                        block_index,
                                        &tool_meta,
                                        &tool_arguments,
                                    ) {
                                        tool_closed.insert(block_index);
                                        yield chunk;
                                    }
                                }
                            }
                        }
                    }
                    if !activity {
                        yield StreamChunk::Heartbeat;
                    }
                }

                if eof {
                    break;
                }
            }

            if pending_finish.is_none() && !saw_done && !cancel.is_cancelled() {
                let err = LlmError::retryable("OpenAI stream ended before a terminal event")
                    .with_code(ErrorCode::StreamClosed);
                self.emit_recovery(&request.model, &err);
                Err(err)?;
            }
            if let Some(reason) = pending_finish {
                yield StreamChunk::Finish {
                    reason,
                    replay_state: None,
                };
            } else if saw_done {
                yield StreamChunk::Finish {
                    reason: if tool_starts.is_empty() {
                        FinishReason::Stop
                    } else {
                        FinishReason::ToolCalls
                    },
                    replay_state: None,
                };
            }
        })
    }
}

#[derive(Default)]
struct JsonScan {
    depth: i32,
    in_string: bool,
    escaped: bool,
    /// True only when the first top-level value is an object.
    top_level_object: Option<bool>,
}

/// Returns true when the fragment closes a top-level JSON object. Arrays and
/// scalars never complete early: tool arguments must be objects, and a late
/// inner brace must not look like the end of the value.
fn scan_object_complete(scan: &mut JsonScan, fragment: &str) -> bool {
    for character in fragment.chars() {
        if scan.in_string {
            if scan.escaped {
                scan.escaped = false;
            } else if character == '\\' {
                scan.escaped = true;
            } else if character == '"' {
                scan.in_string = false;
            }
            continue;
        }
        match character {
            '"' => scan.in_string = true,
            '{' | '[' => {
                if scan.depth == 0 && scan.top_level_object.is_none() {
                    scan.top_level_object = Some(character == '{');
                }
                scan.depth += 1;
            }
            '}' | ']' => {
                scan.depth -= 1;
                if scan.depth == 0 && scan.top_level_object == Some(true) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

async fn timed<F: std::future::Future>(
    limit: Option<Duration>,
    future: F,
) -> Result<F::Output, ()> {
    match limit {
        Some(duration) => tokio::time::timeout(duration, future).await.map_err(|_| ()),
        None => Ok(future.await),
    }
}

fn completed_tool_block(
    index: u32,
    meta: &BTreeMap<u32, (Option<ToolCallId>, String)>,
    arguments: &BTreeMap<u32, String>,
) -> Option<StreamChunk> {
    let (id, name) = meta.get(&index).cloned().unwrap_or_default();
    if name.is_empty() {
        return None;
    }
    let id = id.or_else(|| ToolCallId::new(format!("call-{index}")).ok())?;
    let arguments = arguments
        .get(&index)
        .cloned()
        .filter(|arguments| !arguments.trim().is_empty())
        .unwrap_or_else(|| "{}".to_string());
    Some(StreamChunk::BlockEnd {
        index,
        block: ContentBlock::ToolCall {
            id,
            name,
            arguments,
        },
    })
}

fn matches_prefix_boundary(value: &str, prefix: &str) -> bool {
    value == prefix
        || value
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with(['-', '_', '.']))
}

fn is_reasoning_or_gpt5_model(model: &str) -> bool {
    let name = model
        .rsplit('/')
        .next()
        .unwrap_or(model)
        .to_ascii_lowercase();
    matches_prefix_boundary(&name, "o1")
        || matches_prefix_boundary(&name, "o3")
        || matches_prefix_boundary(&name, "o4")
        || matches_prefix_boundary(&name, "gpt-5")
}

fn resolve_include_usage(configured: Option<bool>, model: &str, endpoint: &reqwest::Url) -> bool {
    if let Some(value) = configured {
        return value;
    }
    let name = model
        .rsplit('/')
        .next()
        .unwrap_or(model)
        .to_ascii_lowercase();
    if matches_prefix_boundary(&name, "o1-preview") || matches_prefix_boundary(&name, "o1-mini") {
        return false;
    }
    let Some(host) = endpoint.host_str() else {
        return false;
    };
    let host = host.to_ascii_lowercase();
    matches!(
        host.as_str(),
        "api.openai.com"
            | "api.deepseek.com"
            | "openrouter.ai"
            | "api.groq.com"
            | "api.together.xyz"
            | "generativelanguage.googleapis.com"
            | "127.0.0.1"
            | "localhost"
            | "::1"
            | "[::1]"
    ) || host.ends_with(".openai.azure.com")
}

fn request_body(request: &ModelRequest, include_usage: bool) -> Value {
    let mut messages = Vec::new();
    if let Some(system) = request.system.as_deref().filter(|text| !text.is_empty()) {
        messages.push(json!({"role": "system", "content": system}));
    }
    let omitted = excess_media(&request.messages);
    let mut pending_images: Vec<Value> = Vec::new();
    for (index, message) in request.messages.iter().enumerate() {
        let skipped = omitted.get(&index);
        if message.role == MessageRole::Tool {
            messages.push(tool_value(message, skipped));
            let mut parts = tool_image_parts(message, skipped);
            pending_images.append(&mut parts);
            continue;
        }
        if !pending_images.is_empty() {
            messages.push(json!({"role": "user", "content": std::mem::take(&mut pending_images)}));
        }
        if let Some(mapped) = message_value(message, skipped, &request.provider, &request.model) {
            messages.push(mapped);
        }
    }
    if !pending_images.is_empty() {
        messages.push(json!({"role": "user", "content": pending_images}));
    }
    let tools = request
        .tools
        .iter()
        .map(|tool| {
            json!({
                "type": "function",
                "function": {
                    "name": tool.name,
                    "description": tool.description,
                    "parameters": tool.parameters,
                }
            })
        })
        .collect::<Vec<_>>();
    let mut body = json!({
        "model": request.model,
        "messages": messages,
        "stream": true,
    });
    if is_reasoning_or_gpt5_model(&request.model) {
        body["max_completion_tokens"] = json!(request.max_output_tokens);
    } else {
        body["max_tokens"] = json!(request.max_output_tokens);
    }
    if include_usage {
        body["stream_options"] = json!({"include_usage": true});
    }
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools);
    }
    if let Some(effort) = request.reasoning_effort.as_deref() {
        let effort = match effort.trim().to_ascii_lowercase().as_str() {
            "low" => Some("low"),
            "medium" => Some("medium"),
            "high" => Some("high"),
            "xhigh" | "extra" => Some("xhigh"),
            "max" => Some("high"),
            _ => None,
        };
        if let Some(effort) = effort {
            body["reasoning_effort"] = Value::String(effort.to_string());
        }
    }
    body
}

fn extra_headers(
    headers: &std::collections::BTreeMap<String, String>,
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

fn message_value(
    message: &Message,
    skipped: Option<&BTreeSet<usize>>,
    request_provider: &str,
    request_model: &str,
) -> Option<Value> {
    match message.role {
        MessageRole::System | MessageRole::Developer => {
            let text = text_content(&message.content);
            (!text.is_empty()).then(|| json!({"role": "system", "content": text}))
        }
        MessageRole::User => {
            let content = user_content(&message.content, skipped);
            let empty = match &content {
                Value::String(text) => text.trim().is_empty(),
                Value::Array(parts) => parts.is_empty(),
                _ => false,
            };
            (!empty).then(|| json!({"role": "user", "content": content}))
        }
        MessageRole::Assistant => {
            assistant_value(message, skipped, request_provider, request_model)
        }
        MessageRole::Tool => None,
    }
}

fn assistant_value(
    message: &Message,
    _skipped: Option<&BTreeSet<usize>>,
    request_provider: &str,
    request_model: &str,
) -> Option<Value> {
    let replay_reasoning = same_reasoning_route(message, request_provider, request_model);
    let mut text = text_content(&message.content);
    let mut reasoning = String::new();
    for block in &message.content {
        match block {
            ContentBlock::Reasoning { text: thought, .. }
                if replay_reasoning && !thought.is_empty() =>
            {
                reasoning.push_str(thought);
            }
            ContentBlock::Image { .. } => {
                text.push('\n');
                text.push_str("[image omitted from assistant history]");
            }
            ContentBlock::File { path, .. } => {
                text.push('\n');
                text.push_str(&format!("[file: {path}]"));
            }
            ContentBlock::ImageRef { .. } => {
                text.push('\n');
                text.push_str("[image omitted from assistant history]");
            }
            ContentBlock::FileRef { attachment } => {
                text.push('\n');
                text.push_str(&format!("[file: {}]", attachment.name));
            }
            ContentBlock::Document {
                name, media_type, ..
            } => {
                text.push('\n');
                text.push_str(&format!(
                    "[document: {} ({media_type})]",
                    name.as_deref().unwrap_or("document")
                ));
            }
            _ => {}
        }
    }
    let tool_calls = message
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::ToolCall {
                id,
                name,
                arguments,
            } => Some(json!({
                "id": id.as_str(),
                "type": "function",
                "function": {
                    "name": name,
                    "arguments": if arguments.trim().is_empty() { "{}" } else { arguments.as_str() },
                }
            })),
            _ => None,
        })
        .collect::<Vec<_>>();
    if text.is_empty() && tool_calls.is_empty() && reasoning.is_empty() {
        return None;
    }
    let mut value = json!({"role": "assistant"});
    value["content"] = if text.is_empty() {
        Value::Null
    } else {
        Value::String(text)
    };
    let has_tool_calls = !tool_calls.is_empty();
    if replay_reasoning && (!reasoning.is_empty() || has_tool_calls) {
        // DeepSeek thinking-mode tool turns require the field back on the
        // same route. Other providers reject the unknown field, and a model
        // switch must not replay another model's chain of thought.
        value["reasoning_content"] = Value::String(reasoning);
    }
    if has_tool_calls {
        value["tool_calls"] = Value::Array(tool_calls);
    }
    Some(value)
}

fn same_reasoning_route(message: &Message, request_provider: &str, request_model: &str) -> bool {
    let MessageSource::Model { provider, model } = &message.source else {
        return false;
    };
    provider.as_str() == request_provider
        && model.as_str() == request_model
        && request_model.to_ascii_lowercase().contains("deepseek")
}

fn tool_value(message: &Message, skipped: Option<&BTreeSet<usize>>) -> Value {
    let call_id = match &message.source {
        MessageSource::Tool { call_id } => call_id.as_str().to_string(),
        _ => String::new(),
    };
    let mut text = text_content(&message.content);
    let mut omitted = false;
    for (index, block) in message.content.iter().enumerate() {
        match block {
            ContentBlock::Image { .. }
                if skipped.is_some_and(|skipped| skipped.contains(&index)) =>
            {
                omitted = true;
            }
            ContentBlock::Image { .. } => {}
            ContentBlock::ImageRef { attachment } => {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&format!(
                    "[image: {}]",
                    attachment.name.as_deref().unwrap_or("attachment")
                ));
            }
            ContentBlock::File { path, .. } => {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&format!("[file: {path}]"));
            }
            ContentBlock::FileRef { attachment } => {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&format!("[file: {}]", attachment.name));
            }
            ContentBlock::Document {
                name, media_type, ..
            } => {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&format!(
                    "[document: {} ({media_type})]",
                    name.as_deref().unwrap_or("document")
                ));
            }
            _ => {}
        }
    }
    if omitted {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str("[image omitted: request media limit reached]");
    }
    if text.trim().is_empty() {
        text.clear();
        text.push_str("(no output)");
    }
    json!({
        "role": "tool",
        "tool_call_id": call_id,
        "content": text,
    })
}

fn tool_image_parts(message: &Message, skipped: Option<&BTreeSet<usize>>) -> Vec<Value> {
    let mut parts = Vec::new();
    for (index, block) in message.content.iter().enumerate() {
        if let ContentBlock::Image { source, media_type } = block {
            if skipped.is_some_and(|skipped| skipped.contains(&index)) {
                continue;
            }
            if parts.is_empty() {
                parts.push(json!({
                    "type": "text",
                    "text": "Images returned by the preceding tool result:",
                }));
            }
            parts.push(image_part(source, media_type));
        }
    }
    parts
}

fn image_part(source: &str, media_type: &str) -> Value {
    json!({
        "type": "image_url",
        "image_url": {"url": image_url(source, media_type)},
    })
}

fn user_content(content: &[ContentBlock], skipped: Option<&BTreeSet<usize>>) -> Value {
    if content.iter().all(ContentBlock::is_text) {
        return Value::String(text_content(content));
    }
    let parts = content
        .iter()
        .enumerate()
        .filter_map(|(index, block)| match block {
            ContentBlock::Text { text } => {
                (!text.trim().is_empty()).then(|| json!({"type": "text", "text": text}))
            }
            ContentBlock::Image { source, media_type } => {
                Some(if skipped.is_some_and(|skipped| skipped.contains(&index)) {
                    json!({"type": "text", "text": "[image omitted: request media limit reached]"})
                } else {
                    image_part(source, media_type)
                })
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
            ContentBlock::Document {
                name, media_type, ..
            } => Some(json!({
                "type": "text",
                "text": format!(
                    "[document: {} ({media_type})]",
                    name.as_deref().unwrap_or("document")
                ),
            })),
            ContentBlock::Reasoning { text, .. } => Some(json!({"type": "text", "text": text})),
            ContentBlock::ToolCall { .. } => None,
        })
        .collect::<Vec<_>>();
    Value::Array(parts)
}

fn image_url(source: &str, media_type: &str) -> String {
    if source.starts_with("http://")
        || source.starts_with("https://")
        || source.starts_with("data:")
    {
        source.to_string()
    } else {
        format!("data:{media_type};base64,{source}")
    }
}

fn text_content(content: &[ContentBlock]) -> String {
    content
        .iter()
        .filter_map(ContentBlock::as_text)
        .collect::<Vec<_>>()
        .join("")
}

fn parse_usage(usage: &Value) -> TokenUsage {
    let cache_hit = usage.get("prompt_cache_hit_tokens").and_then(Value::as_u64);
    let prompt = usage
        .get("prompt_tokens")
        .and_then(Value::as_u64)
        .or_else(|| usage.get("input_tokens").and_then(Value::as_u64))
        .or_else(|| {
            cache_hit.map(|hit| {
                hit.saturating_add(
                    usage
                        .get("prompt_cache_miss_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                )
            })
        })
        .unwrap_or(0);
    let cached = usage
        .pointer("/prompt_tokens_details/cached_tokens")
        .and_then(Value::as_u64)
        .or_else(|| {
            usage
                .pointer("/input_tokens_details/cached_tokens")
                .and_then(Value::as_u64)
        })
        .or(cache_hit)
        .unwrap_or(0);
    TokenUsage {
        input_tokens: prompt.saturating_sub(cached),
        output_tokens: usage
            .get("completion_tokens")
            .and_then(Value::as_u64)
            .or_else(|| usage.get("output_tokens").and_then(Value::as_u64))
            .unwrap_or(0),
        cache_creation_input_tokens: 0,
        cache_read_input_tokens: cached,
        reasoning_tokens: usage
            .pointer("/completion_tokens_details/reasoning_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0),
    }
}

fn finish_reason(reason: &str) -> Result<FinishReason, LlmError> {
    match reason {
        "stop" => Ok(FinishReason::Stop),
        "length" => Ok(FinishReason::Length),
        "tool_calls" | "function_call" => Ok(FinishReason::ToolCalls),
        "pause_turn" => Ok(FinishReason::PauseTurn),
        "content_filter" => Err(LlmError::new(
            ApiErrorClass::Fatal,
            "OpenAI stopped the response with a content filter",
        )
        .with_code(ErrorCode::ContentFilter)),
        "insufficient_system_resource" | "network_error" | "" => Err(LlmError::retryable(format!(
            "transient OpenAI finish reason: {reason}"
        ))
        .with_code(ErrorCode::MalformedResponse)),
        other => Err(LlmError::new(
            ApiErrorClass::Fatal,
            format!("unknown OpenAI finish reason: {other}"),
        )
        .with_code(ErrorCode::MalformedResponse)),
    }
}

fn http_error(status: StatusCode, headers: &HeaderMap, body: &str) -> LlmError {
    let value = serde_json::from_str::<Value>(body).unwrap_or(Value::Null);
    let error = value.get("error").unwrap_or(&value);
    let error_type = error
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let error_code = error
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .filter(|message| !message.is_empty())
        .map_or_else(
            || format!("OpenAI HTTP {status}: {}", truncate(body)),
            ToOwned::to_owned,
        );
    let quota_exhausted = error_code == "insufficient_quota" || error_type == "insufficient_quota";
    let class = match status.as_u16() {
        429 if quota_exhausted => ApiErrorClass::Fatal,
        408 | 409 | 429 => ApiErrorClass::Retryable,
        500..=599 => ApiErrorClass::Retryable,
        401 | 403 => ApiErrorClass::Fatal,
        404 => ApiErrorClass::Fallback,
        413 => ApiErrorClass::Fallback,
        400 if is_media_too_large(&message) => ApiErrorClass::Fallback,
        400 if is_context_overflow(error_type, error_code, &message) => ApiErrorClass::Fallback,
        _ => ApiErrorClass::Fatal,
    };
    let code = match status.as_u16() {
        401 | 403 => ErrorCode::Auth,
        404 => ErrorCode::ModelNotFound,
        408 => ErrorCode::Timeout,
        409 => ErrorCode::Conflict,
        413 if is_media_too_large(&message) => ErrorCode::MediaTooLarge,
        413 => ErrorCode::ContextWindowExceeded,
        429 if quota_exhausted => ErrorCode::QuotaExhausted,
        429 => ErrorCode::RateLimit,
        529 => ErrorCode::Overloaded,
        500..=599 => ErrorCode::Server,
        400 if is_media_too_large(&message) => ErrorCode::MediaTooLarge,
        400 if is_context_overflow(error_type, error_code, &message) => {
            ErrorCode::ContextWindowExceeded
        }
        400 => ErrorCode::InvalidRequest,
        _ => ErrorCode::HttpError,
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

fn value_error(error: &Value) -> LlmError {
    let error_type = error
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let error_code = error
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("OpenAI stream error");
    let quota_exhausted = error_code == "insufficient_quota" || error_type == "insufficient_quota";
    let rate_limited = error_type.contains("rate_limit") || error_code.contains("rate_limit");
    let overloaded = error_type.contains("overloaded");
    let auth = error_type.contains("authentication")
        || error_type.contains("permission")
        || error_code == "invalid_api_key";
    let content_filtered = error_type.contains("content_filter") || error_code == "content_filter";
    let server = error_type.contains("server") || error_code == "server_error";
    let overflow = is_context_overflow(error_type, error_code, message);
    let missing_model = error_type.contains("model_not_found") || error_code == "model_not_found";
    let class = if quota_exhausted || auth || content_filtered {
        ApiErrorClass::Fatal
    } else if rate_limited || overloaded || server {
        ApiErrorClass::Retryable
    } else if overflow || missing_model {
        ApiErrorClass::Fallback
    } else {
        ApiErrorClass::Fatal
    };
    let code = if quota_exhausted {
        ErrorCode::QuotaExhausted
    } else if rate_limited {
        ErrorCode::RateLimit
    } else if overloaded {
        ErrorCode::Overloaded
    } else if auth {
        ErrorCode::Auth
    } else if content_filtered {
        ErrorCode::ContentFilter
    } else if overflow {
        ErrorCode::ContextWindowExceeded
    } else if missing_model {
        ErrorCode::ModelNotFound
    } else if server {
        ErrorCode::Server
    } else {
        ErrorCode::LlmError
    };
    LlmError::new(class, message.to_string()).with_code(code)
}

fn is_media_too_large(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    (message.contains("image")
        || message.contains("media")
        || message.contains("pdf")
        || message.contains("document"))
        && (message.contains("too large")
            || message.contains("exceeds")
            || message.contains("maximum")
            || message.contains("invalid_image")
            || message.contains("not valid"))
}

fn is_context_overflow(error_type: &str, error_code: &str, message: &str) -> bool {
    let combined = format!("{error_type} {error_code} {message}").to_ascii_lowercase();
    combined.contains("context_length")
        || combined.contains("context window")
        || combined.contains("maximum context")
        || combined.contains("too many tokens")
}

fn transport_error(error: reqwest::Error) -> LlmError {
    if error.is_timeout() {
        LlmError::retryable(format!("OpenAI request timed out: {error}"))
            .with_code(ErrorCode::Timeout)
    } else {
        LlmError::retryable(format!("OpenAI transport error: {error}"))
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
    fn reasoning_content_is_replayed_only_on_the_same_deepseek_route() {
        let mut deepseek = Message::assistant("", "legacy-openai", "deepseek-flash");
        deepseek.content = vec![
            ContentBlock::Reasoning {
                text: "prior thought".to_string(),
                signature: None,
            },
            ContentBlock::ToolCall {
                id: ToolCallId::new("call-1").unwrap(),
                name: "read_file".to_string(),
                arguments: "{}".to_string(),
            },
        ];
        let same = message_value(&deepseek, None, "legacy-openai", "deepseek-flash").unwrap();
        assert_eq!(same["reasoning_content"].as_str(), Some("prior thought"));
        let switched = message_value(&deepseek, None, "openai", "gpt-5").unwrap();
        assert!(switched.get("reasoning_content").is_none());

        let mut openai = Message::assistant("", "openai", "gpt-5");
        openai.content = vec![
            ContentBlock::Reasoning {
                text: "openai thought".to_string(),
                signature: None,
            },
            ContentBlock::ToolCall {
                id: ToolCallId::new("call-2").unwrap(),
                name: "read_file".to_string(),
                arguments: "{}".to_string(),
            },
        ];
        let same_openai = message_value(&openai, None, "openai", "gpt-5").unwrap();
        assert!(same_openai.get("reasoning_content").is_none());
    }

    #[test]
    fn empty_tool_output_gets_a_placeholder() {
        let call_id = ToolCallId::new("call-empty").unwrap();
        let tool = Message::new(
            MessageRole::Tool,
            MessageSource::Tool { call_id },
            vec![ContentBlock::text("   ")],
        );
        let value = tool_value(&tool, None);
        assert_eq!(value["content"].as_str(), Some("(no output)"));
    }

    #[test]
    fn empty_user_text_is_not_sent_as_an_empty_message() {
        let message = Message::new(
            MessageRole::User,
            MessageSource::User,
            vec![ContentBlock::text("  ")],
        );
        assert!(message_value(&message, None, "openai", "gpt-5").is_none());
    }

    #[test]
    fn forbidden_provider_headers_are_rejected() {
        let config = OpenAiConfig::new("test-key").with_headers(
            [("host".to_string(), "example.com".to_string())]
                .into_iter()
                .collect(),
        );
        let error = OpenAiAdapter::new(config)
            .err()
            .expect("host must be rejected");
        assert!(error.message.contains("not allowed"), "{}", error.message);
    }

    #[test]
    fn reasoning_effort_maps_xhigh_and_extra_alias() {
        for (input, expected) in [
            ("low", "low"),
            ("medium", "medium"),
            ("high", "high"),
            ("xhigh", "xhigh"),
            ("extra", "xhigh"),
            ("max", "high"),
        ] {
            let request = ModelRequest {
                provider: "openai".to_string(),
                model: "o3-mini".to_string(),
                system: None,
                cache_boundary: None,
                messages: std::sync::Arc::new(vec![Message::user("hello")]),
                tools: Vec::new(),
                max_output_tokens: 4096,
                reasoning_effort: Some(input.to_string()),
            };
            let body = request_body(&request, false);
            assert_eq!(body["reasoning_effort"].as_str(), Some(expected), "{input}");
        }
    }
}
