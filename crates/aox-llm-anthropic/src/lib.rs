//! Anthropic Messages streaming adapter, with OAuth bearer, AWS Bedrock,
//! and Google Vertex AI transport support.
#![forbid(unsafe_code)]

pub mod cloud;
pub mod oauth;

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
use aws_lc_rs::digest::{Context as DigestContext, SHA256};
use futures_core::stream::BoxStream;
use futures_util::StreamExt;
use reqwest::header::{HeaderMap, RETRY_AFTER};
use reqwest::StatusCode;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

pub use cloud::{BedrockConfig, VertexConfig, BEDROCK_ANTHROPIC_VERSION, VERTEX_ANTHROPIC_VERSION};
pub use oauth::{
    BearerTokenSource, OAuthTokenManager, StaticBearerTokenSource, DEFAULT_OAUTH_TOKEN_URL,
    OAUTH_BETA_HEADER,
};

pub const DEFAULT_BASE_URL: &str = "https://api.anthropic.com";
pub const DEFAULT_VERSION: &str = "2023-06-01";
const CACHE_TTL_1H_BETA_HEADER: &str = "extended-cache-ttl-2025-04-11";
const CACHE_SCOPE_BETA_HEADER: &str = "prompt-caching-scope-2026-01-05";

#[derive(Clone, Debug)]
pub enum AnthropicAuth {
    ApiKey(String),
    Bearer {
        source: Arc<dyn BearerTokenSource>,
        oauth_beta: bool,
    },
    Bedrock(BedrockConfig),
    Vertex(VertexConfig),
}

#[derive(Clone)]
pub struct AnthropicConfig {
    pub base_url: String,
    pub api_key: String,
    pub version: String,
    pub beta: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub request_timeout: Option<Duration>,
    pub cache: CachePolicy,
    pub auth: Option<AnthropicAuth>,
    pub telemetry: Option<Arc<dyn LlmTelemetryObserver>>,
}

impl fmt::Debug for AnthropicConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AnthropicConfig")
            .field("base_url", &self.base_url)
            .field("api_key", &"[REDACTED]")
            .field("version", &self.version)
            .field("beta", &self.beta)
            .field("headers", &self.headers)
            .field("request_timeout", &self.request_timeout)
            .field("cache", &self.cache)
            .field("auth", &self.auth)
            .field("telemetry", &self.telemetry.is_some())
            .finish()
    }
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
            auth: None,
            telemetry: None,
        }
    }

    #[must_use]
    pub fn with_bearer(source: Arc<dyn BearerTokenSource>, oauth_beta: bool) -> Self {
        let mut config = Self::new("");
        config.auth = Some(AnthropicAuth::Bearer { source, oauth_beta });
        config
    }

    #[must_use]
    pub fn with_oauth(oauth: OAuthTokenManager) -> Self {
        Self::with_bearer(Arc::new(oauth), true)
    }

    #[must_use]
    pub fn with_bedrock(bedrock: BedrockConfig) -> Self {
        let mut config = Self::new("");
        config.base_url = cloud::bedrock_base_url("", &bedrock.region);
        config.auth = Some(AnthropicAuth::Bedrock(bedrock));
        config
    }

    #[must_use]
    pub fn with_vertex(vertex: VertexConfig) -> Self {
        let mut config = Self::new("");
        config.base_url = cloud::vertex_base_url("", &vertex.region);
        config.auth = Some(AnthropicAuth::Vertex(vertex));
        config
    }

    #[must_use]
    pub fn with_auth(mut self, auth: AnthropicAuth) -> Self {
        self.auth = Some(auth);
        self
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

    #[must_use]
    pub fn with_telemetry_observer(mut self, observer: Arc<dyn LlmTelemetryObserver>) -> Self {
        self.telemetry = Some(observer);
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
    pub fn new(mut config: AnthropicConfig) -> Result<Self, LlmError> {
        let endpoint = match &config.auth {
            Some(AnthropicAuth::Bedrock(bedrock)) => {
                config.base_url = cloud::bedrock_base_url(&config.base_url, &bedrock.region);
                reqwest::Url::parse(&config.base_url).map_err(|error| {
                    LlmError::fatal(format!("invalid Bedrock base URL: {error}"))
                        .with_code(ErrorCode::InvalidBaseUrl)
                })?
            }
            Some(AnthropicAuth::Vertex(vertex)) => {
                config.base_url = cloud::vertex_base_url(&config.base_url, &vertex.region);
                reqwest::Url::parse(&config.base_url).map_err(|error| {
                    LlmError::fatal(format!("invalid Vertex base URL: {error}"))
                        .with_code(ErrorCode::InvalidBaseUrl)
                })?
            }
            Some(AnthropicAuth::ApiKey(_) | AnthropicAuth::Bearer { .. }) | None => {
                let base = config.base_url.trim_end_matches('/');
                let endpoint = if base.ends_with("/v1") {
                    format!("{base}/messages")
                } else {
                    format!("{base}/v1/messages")
                };
                reqwest::Url::parse(&endpoint).map_err(|error| {
                    LlmError::fatal(format!("invalid Anthropic base URL: {error}"))
                        .with_code(ErrorCode::InvalidBaseUrl)
                })?
            }
        };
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
        let adapter = Self {
            client,
            config,
            endpoint,
            headers,
        };
        adapter.attach_auth_observer();
        Ok(adapter)
    }

    #[must_use]
    pub fn with_telemetry_observer(mut self, observer: Arc<dyn LlmTelemetryObserver>) -> Self {
        self.config.telemetry = Some(observer);
        self.attach_auth_observer();
        self
    }

    fn attach_auth_observer(&self) {
        let Some(observer) = &self.config.telemetry else {
            return;
        };
        match &self.config.auth {
            Some(AnthropicAuth::Bearer { source, .. }) => {
                source.set_telemetry_observer(observer.clone());
            }
            Some(AnthropicAuth::Bedrock(bedrock)) => {
                if let Some(source) = &bedrock.bearer_token {
                    source.set_telemetry_observer(observer.clone());
                }
            }
            Some(AnthropicAuth::Vertex(vertex)) => {
                if let Some(source) = &vertex.bearer_token {
                    source.set_telemetry_observer(observer.clone());
                }
            }
            Some(AnthropicAuth::ApiKey(_)) | None => {}
        }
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

    fn effective_auth(&self) -> AnthropicAuth {
        self.config
            .auth
            .clone()
            .unwrap_or_else(|| AnthropicAuth::ApiKey(self.config.api_key.clone()))
    }

    async fn send_request(
        &self,
        request: &ModelRequest,
        force_refresh: bool,
    ) -> Result<(reqwest::Response, bool), LlmError> {
        let auth = self.effective_auth();
        let mut cache = self.config.cache;
        if matches!(auth, AnthropicAuth::Bedrock(_) | AnthropicAuth::Vertex(_)) {
            // Only direct 1P Anthropic API accepts global cache scope.
            cache.global_scope = false;
        }
        let base_body = request_body(request, &cache);
        let read_timeout = self
            .config
            .request_timeout
            .filter(|timeout| !timeout.is_zero());

        let (url, body_value, beta_header, auth_header, sigv4_headers, can_retry_401) = match auth {
            AnthropicAuth::ApiKey(key) => (
                self.endpoint.clone(),
                base_body,
                effective_beta_header(self.config.beta.as_deref(), &cache, false),
                Some(("x-api-key", key)),
                BTreeMap::<&'static str, String>::new(),
                false,
            ),
            AnthropicAuth::Bearer { source, oauth_beta } => {
                let token = source.current_token(force_refresh).await?;
                let beta = effective_beta_header(self.config.beta.as_deref(), &cache, oauth_beta);
                (
                    self.endpoint.clone(),
                    base_body,
                    beta,
                    Some(("authorization", format!("Bearer {token}"))),
                    BTreeMap::new(),
                    !force_refresh,
                )
            }
            AnthropicAuth::Bedrock(bedrock) => {
                let url = cloud::bedrock_endpoint(&self.config.base_url, &request.model)?;
                let beta = effective_beta_header(self.config.beta.as_deref(), &cache, false);
                let body =
                    cloud::bedrock_body(base_body, &bedrock.anthropic_version, beta.as_deref());
                let body_bytes = serde_json::to_vec(&body).map_err(|error| {
                    LlmError::fatal(format!("failed to encode Bedrock request JSON: {error}"))
                        .with_code(ErrorCode::InvalidRequest)
                })?;
                let (bearer, sigv4, can_retry) = if let Some(source) = &bedrock.bearer_token {
                    let token = source.current_token(force_refresh).await?;
                    (
                        Some(("authorization", format!("Bearer {token}"))),
                        BTreeMap::new(),
                        !force_refresh,
                    )
                } else if bedrock.skip_auth {
                    (None, BTreeMap::new(), false)
                } else {
                    let sigv4 = cloud::sign_bedrock_request(
                        &url,
                        &body_bytes,
                        &bedrock,
                        SystemTime::now(),
                    )?;
                    (None, sigv4, false)
                };
                let mut builder = self
                    .client
                    .post(url)
                    .header("content-type", "application/json")
                    .headers(self.headers.clone());
                if let Some((name, value)) = bearer {
                    builder = builder.header(name, value);
                }
                for (name, value) in sigv4 {
                    builder = builder.header(name, value);
                }
                let response = timed(read_timeout, builder.body(body_bytes).send())
                    .await
                    .map_err(|()| {
                        LlmError::retryable("Anthropic Bedrock request timed out")
                            .with_code(ErrorCode::Timeout)
                    })?
                    .map_err(transport_error)?;
                return Ok((response, can_retry));
            }
            AnthropicAuth::Vertex(vertex) => {
                let url = cloud::vertex_endpoint(
                    &self.config.base_url,
                    &vertex.project_id,
                    &vertex.region,
                    &request.model,
                )?;
                let body = cloud::vertex_body(base_body, &vertex.anthropic_version);
                let (bearer, can_retry) = if let Some(source) = &vertex.bearer_token {
                    let token = source.current_token(force_refresh).await?;
                    (
                        Some(("authorization", format!("Bearer {token}"))),
                        !force_refresh,
                    )
                } else if vertex.skip_auth {
                    (None, false)
                } else {
                    return Err(LlmError::fatal("Vertex AI bearer token is not configured")
                        .with_code(ErrorCode::Auth));
                };
                (
                    url,
                    body,
                    effective_beta_header(self.config.beta.as_deref(), &cache, false),
                    bearer,
                    BTreeMap::new(),
                    can_retry,
                )
            }
        };

        let mut builder = self
            .client
            .post(url)
            .headers(self.headers.clone())
            .json(&body_value);
        if !matches!(
            self.effective_auth(),
            AnthropicAuth::Bedrock(_) | AnthropicAuth::Vertex(_)
        ) {
            builder = builder.header("anthropic-version", &self.config.version);
        }
        if let Some((name, value)) = auth_header {
            builder = builder.header(name, value);
        }
        if let Some(beta) = &beta_header {
            builder = builder.header("anthropic-beta", beta);
        }
        for (name, value) in sigv4_headers {
            builder = builder.header(name, value);
        }
        let response = timed(read_timeout, builder.send())
            .await
            .map_err(|()| {
                LlmError::retryable("Anthropic request timed out").with_code(ErrorCode::Timeout)
            })?
            .map_err(transport_error)?;
        Ok((response, can_retry_401))
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum AnthropicBlockKind {
    Text,
    Reasoning,
    RedactedThinking,
    ToolCall,
    ServerTool,
}

#[derive(Default)]
struct AnthropicStreamState {
    blocks: BTreeMap<u32, AnthropicBlockKind>,
    tool_inputs: BTreeMap<u32, String>,
    tool_arguments: BTreeMap<u32, String>,
    tool_meta: BTreeMap<u32, (ToolCallId, String)>,
    tool_args_seen: BTreeSet<u32>,
    reasoning_texts: BTreeMap<u32, String>,
    reasoning_signatures: BTreeMap<u32, String>,
    usage: TokenUsage,
    started: bool,
    pending_finish: Option<FinishReason>,
    stopped: bool,
}

impl AnthropicStreamState {
    fn apply_event(
        &mut self,
        value: &Value,
        fallback_event: &str,
        chunks: &mut Vec<StreamChunk>,
    ) -> Result<(), LlmError> {
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or(fallback_event);
        match kind {
            "message_start" => {
                if self.started {
                    return Err(malformed("duplicate message_start"));
                }
                self.started = true;
                if let Some(incoming) = value.pointer("/message/usage") {
                    merge_usage(&mut self.usage, incoming);
                }
            }
            "content_block_start" => {
                if !self.started {
                    return Err(malformed("content block before message_start"));
                }
                let index = block_index(value)?;
                if self.blocks.contains_key(&index) {
                    return Err(malformed("duplicate content block index"));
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
                        self.blocks.insert(index, AnthropicBlockKind::Text);
                        chunks.push(StreamChunk::BlockStart {
                            index,
                            block_type: BlockType::Text,
                        });
                    }
                    "thinking" => {
                        self.blocks.insert(index, AnthropicBlockKind::Reasoning);
                        chunks.push(StreamChunk::BlockStart {
                            index,
                            block_type: BlockType::Reasoning,
                        });
                    }
                    "redacted_thinking" => {
                        self.blocks
                            .insert(index, AnthropicBlockKind::RedactedThinking);
                        chunks.push(StreamChunk::BlockStart {
                            index,
                            block_type: BlockType::Reasoning,
                        });
                        if let Some(data) = block
                            .get("data")
                            .and_then(Value::as_str)
                            .filter(|data| !data.is_empty())
                        {
                            let signature = format!("redacted:{data}");
                            self.reasoning_signatures.insert(index, signature.clone());
                            chunks.push(StreamChunk::ReasoningSignatureDelta { index, signature });
                        }
                    }
                    "tool_use" => {
                        self.blocks.insert(index, AnthropicBlockKind::ToolCall);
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
                        self.tool_inputs.insert(index, initial.clone());
                        self.tool_arguments.insert(index, initial);
                        self.tool_meta.insert(index, (id.clone(), name.to_string()));
                        chunks.push(StreamChunk::BlockStart {
                            index,
                            block_type: BlockType::ToolCall,
                        });
                        chunks.push(StreamChunk::ToolCallDelta {
                            index,
                            id: Some(id),
                            name: Some(name.to_string()),
                            arguments_delta: String::new(),
                        });
                    }
                    "server_tool_use"
                    | "web_search_tool_result"
                    | "web_fetch_tool_result"
                    | "code_execution_tool_result"
                    | "bash_code_execution_tool_result"
                    | "text_editor_code_execution_tool_result"
                    | "tool_search_tool_result"
                    | "mcp_tool_use"
                    | "mcp_tool_result"
                    | "container_upload"
                    | "compaction" => {
                        self.blocks.insert(index, AnthropicBlockKind::ServerTool);
                        chunks.push(StreamChunk::Heartbeat);
                    }
                    other => {
                        return Err(LlmError::new(
                            ApiErrorClass::Fatal,
                            format!("unsupported Anthropic content block: {other}"),
                        )
                        .with_code(ErrorCode::UnsupportedContent));
                    }
                }
            }
            "content_block_delta" => {
                let index = block_index(value)?;
                let block_kind = *self
                    .blocks
                    .get(&index)
                    .ok_or_else(|| malformed("delta for an unknown content block"))?;
                if matches!(
                    block_kind,
                    AnthropicBlockKind::ServerTool | AnthropicBlockKind::RedactedThinking
                ) {
                    chunks.push(StreamChunk::Heartbeat);
                    return Ok(());
                }
                let delta = value
                    .get("delta")
                    .ok_or_else(|| malformed("missing content block delta"))?;
                match delta
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                {
                    "text_delta" if block_kind == AnthropicBlockKind::Text => {
                        let text = delta.get("text").and_then(Value::as_str).unwrap_or("");
                        chunks.push(StreamChunk::TextDelta {
                            index,
                            text: text.to_string(),
                        });
                    }
                    "thinking_delta" if block_kind == AnthropicBlockKind::Reasoning => {
                        let text = delta.get("thinking").and_then(Value::as_str).unwrap_or("");
                        self.reasoning_texts
                            .entry(index)
                            .or_default()
                            .push_str(text);
                        chunks.push(StreamChunk::ReasoningDelta {
                            index,
                            text: text.to_string(),
                        });
                    }
                    "signature_delta" if block_kind == AnthropicBlockKind::Reasoning => {
                        let signature =
                            delta.get("signature").and_then(Value::as_str).unwrap_or("");
                        self.reasoning_signatures
                            .entry(index)
                            .or_default()
                            .push_str(signature);
                        chunks.push(StreamChunk::ReasoningSignatureDelta {
                            index,
                            signature: signature.to_string(),
                        });
                    }
                    "input_json_delta" if block_kind == AnthropicBlockKind::ToolCall => {
                        let partial = delta
                            .get("partial_json")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if partial.is_empty() {
                            chunks.push(StreamChunk::Heartbeat);
                        } else {
                            if self.tool_args_seen.insert(index) {
                                self.tool_arguments.insert(index, String::new());
                            }
                            self.tool_arguments
                                .entry(index)
                                .or_default()
                                .push_str(partial);
                            chunks.push(StreamChunk::ToolCallDelta {
                                index,
                                id: None,
                                name: None,
                                arguments_delta: partial.to_string(),
                            });
                        }
                    }
                    "citations_delta" => {}
                    _ => {}
                }
            }
            "content_block_stop" => {
                let index = block_index(value)?;
                let block_kind = *self
                    .blocks
                    .get(&index)
                    .ok_or_else(|| malformed("stop for an unknown content block"))?;
                if block_kind == AnthropicBlockKind::ToolCall {
                    let seen = self.tool_args_seen.contains(&index);
                    let arguments = if seen {
                        self.tool_arguments.get(&index).cloned().unwrap_or_default()
                    } else {
                        self.tool_inputs.get(&index).cloned().unwrap_or_default()
                    };
                    let arguments = if arguments.is_empty() {
                        "{}".to_string()
                    } else {
                        arguments
                    };
                    if !seen {
                        chunks.push(StreamChunk::ToolCallDelta {
                            index,
                            id: None,
                            name: None,
                            arguments_delta: arguments.clone(),
                        });
                    }
                    if let Some((id, name)) = self.tool_meta.get(&index) {
                        chunks.push(StreamChunk::BlockEnd {
                            index,
                            block: ContentBlock::ToolCall {
                                id: id.clone(),
                                name: name.clone(),
                                arguments,
                            },
                        });
                    }
                }
            }
            "message_delta" => {
                if !self.started {
                    return Err(malformed("message_delta before message_start"));
                }
                if let Some(incoming) = value.get("usage") {
                    merge_usage(&mut self.usage, incoming);
                }
                chunks.push(StreamChunk::Usage(self.usage));
                let stop_reason = value.pointer("/delta/stop_reason").and_then(Value::as_str);
                if let Some(stop_reason) = stop_reason {
                    match stop_reason {
                        "end_turn" | "stop_sequence" => {
                            self.pending_finish = Some(FinishReason::Stop);
                        }
                        "pause_turn" => {
                            self.pending_finish = Some(FinishReason::PauseTurn);
                        }
                        "max_tokens" => self.pending_finish = Some(FinishReason::Length),
                        "tool_use" => self.pending_finish = Some(FinishReason::ToolCalls),
                        "refusal" => {
                            return Err(LlmError::new(
                                ApiErrorClass::Fatal,
                                "Anthropic refused the request",
                            )
                            .with_code(ErrorCode::ContentRefused));
                        }
                        "model_context_window_exceeded" => {
                            return Err(LlmError::new(
                                ApiErrorClass::Fallback,
                                "Anthropic context window was exceeded",
                            )
                            .with_code(ErrorCode::ContextWindowExceeded));
                        }
                        "" => {
                            return Err(LlmError::retryable(
                                "empty Anthropic stop reason in message_delta",
                            )
                            .with_code(ErrorCode::MalformedResponse));
                        }
                        other => {
                            return Err(LlmError::new(
                                ApiErrorClass::Fatal,
                                format!("unknown Anthropic stop reason: {other}"),
                            )
                            .with_code(ErrorCode::MalformedResponse));
                        }
                    }
                }
            }
            "message_stop" => {
                if !self.started {
                    return Err(malformed("message_stop before message_start"));
                }
                self.stopped = true;
                let replay_state =
                    thinking_digest(&self.reasoning_texts, &self.reasoning_signatures)
                        .map(|digest| json!({"thinking_digest": digest}));
                chunks.push(StreamChunk::Finish {
                    reason: self.pending_finish.unwrap_or(FinishReason::Stop),
                    replay_state,
                });
            }
            "ping" => chunks.push(StreamChunk::Heartbeat),
            "error" => {
                let error = value.get("error").unwrap_or(value);
                return Err(api_error(error));
            }
            _ => {}
        }
        Ok(())
    }
}

impl LlmAdapter for AnthropicAdapter {
    fn name(&self) -> &str {
        match &self.config.auth {
            Some(AnthropicAuth::Bedrock(_)) => "bedrock",
            Some(AnthropicAuth::Vertex(_)) => "vertex",
            Some(AnthropicAuth::Bearer { .. } | AnthropicAuth::ApiKey(_)) | None => "anthropic",
        }
    }

    fn stream<'a>(
        &'a self,
        request: &'a ModelRequest,
        cancel: CancellationToken,
    ) -> BoxStream<'a, Result<StreamChunk, LlmError>> {
        Box::pin(try_stream! {
            let read_timeout = self
                .config
                .request_timeout
                .filter(|timeout| !timeout.is_zero());
            let mut started_at = Instant::now();
            let (mut response, can_retry_401) = tokio::select! {
                _ = cancel.cancelled() => return,
                result = self.send_request(request, false) => result,
            }.map_err(|error| {
                self.emit_recovery(&request.model, &error);
                error
            })?;
            if response.status() == StatusCode::UNAUTHORIZED && can_retry_401 {
                let first_elapsed = u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX);
                let first_headers = response.headers().clone();
                self.emit_telemetry(AdapterTelemetryEvent::HttpResponse {
                    provider: self.name().to_string(),
                    model: request.model.clone(),
                    status: StatusCode::UNAUTHORIZED.as_u16(),
                    request_id: request_id(&first_headers),
                    retry_after_ms: retry_after(&first_headers),
                    elapsed_ms: first_elapsed,
                });
                started_at = Instant::now();
                let (retried, _) = tokio::select! {
                    _ = cancel.cancelled() => return,
                    result = self.send_request(request, true) => result,
                }.map_err(|error| {
                    self.emit_recovery(&request.model, &error);
                    error
                })?;
                response = retried;
            }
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

            let content_type = headers
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .to_ascii_lowercase();
            let use_eventstream = matches!(self.effective_auth(), AnthropicAuth::Bedrock(_))
                && !content_type.contains("text/event-stream");
            let mut state = AnthropicStreamState::default();

            if use_eventstream {
                let mut decoder = cloud::BedrockEventStreamDecoder::default();
                let mut bytes_stream = response.bytes_stream();
                while !state.stopped {
                    let next = tokio::select! {
                        _ = cancel.cancelled() => return,
                        chunk = timed(read_timeout, bytes_stream.next()) => chunk,
                    };
                    let raw = match next {
                        Err(()) => {
                            let error = LlmError::retryable("Bedrock stream read timed out")
                                .with_code(ErrorCode::Timeout);
                            self.emit_recovery(&request.model, &error);
                            Err(error)?;
                            return;
                        }
                        Ok(None) => break,
                        Ok(Some(result)) => result.map_err(|error| {
                            let err = LlmError::retryable(format!("Bedrock stream error: {error}"))
                                .with_code(ErrorCode::SseError);
                            self.emit_recovery(&request.model, &err);
                            err
                        })?,
                    };
                    for value in decoder.push(&raw).inspect_err(|error| {
                        self.emit_recovery(&request.model, error);
                    })? {
                        let mut emitted = Vec::new();
                        let outcome = state.apply_event(&value, "", &mut emitted);
                        for out in emitted {
                            yield out;
                        }
                        if let Err(error) = outcome {
                            self.emit_recovery(&request.model, &error);
                            Err(error)?;
                        }
                        if state.stopped {
                            break;
                        }
                    }
                }
                if !decoder.is_empty() && !cancel.is_cancelled() {
                    let error = LlmError::retryable("truncated AWS EventStream frame")
                        .with_code(ErrorCode::StreamClosed);
                    self.emit_recovery(&request.model, &error);
                    Err(error)?;
                }
            } else {
                let mut bytes_stream = response.bytes_stream();
                let mut decoder = SseDecoder::new();
                'sse: while !state.stopped {
                    let next_chunk = tokio::select! {
                        _ = cancel.cancelled() => return,
                        chunk = timed(read_timeout, bytes_stream.next()) => chunk,
                    };
                    let frames = match next_chunk {
                        Err(()) => {
                            let error = LlmError::retryable("Anthropic stream read timed out")
                                .with_code(ErrorCode::Timeout);
                            self.emit_recovery(&request.model, &error);
                            Err(error)?;
                            return;
                        }
                        Ok(None) => decoder.finish().map_err(|detail| {
                            let err = LlmError::retryable(detail).with_code(ErrorCode::SseError);
                            self.emit_recovery(&request.model, &err);
                            err
                        })?,
                        Ok(Some(Err(error))) => {
                            let err = LlmError::retryable(format!(
                                "Anthropic stream error: {error}"
                            ))
                            .with_code(ErrorCode::SseError);
                            self.emit_recovery(&request.model, &err);
                            Err(err)?;
                            return;
                        }
                        Ok(Some(Ok(ref bytes))) => decoder.push(bytes).map_err(|detail| {
                            let err = LlmError::retryable(detail).with_code(ErrorCode::SseError);
                            self.emit_recovery(&request.model, &err);
                            err
                        })?,
                    };
                    let eof = matches!(next_chunk, Ok(None));
                    for frame in frames {
                        let (event_name, event_data) = match frame {
                            SseFrame::Comment(_) => {
                                yield StreamChunk::Heartbeat;
                                continue;
                            }
                            SseFrame::Event { event, data } => (event, data),
                        };
                        let value: Value = match serde_json::from_str(&event_data) {
                            Ok(value) => value,
                            Err(error) => {
                                let err = LlmError::retryable(format!(
                                    "invalid Anthropic stream JSON: {error}"
                                ))
                                .with_code(ErrorCode::MalformedResponse);
                                self.emit_recovery(&request.model, &err);
                                Err(err)?;
                                return;
                            }
                        };
                        let mut emitted = Vec::new();
                        let outcome = state.apply_event(&value, event_name.as_str(), &mut emitted);
                        for out in emitted {
                            yield out;
                        }
                        if let Err(error) = outcome {
                            self.emit_recovery(&request.model, &error);
                            Err(error)?;
                        }
                        if state.stopped {
                            break 'sse;
                        }
                    }
                    if eof {
                        break;
                    }
                }
            }

            if !state.stopped && !cancel.is_cancelled() {
                let error = LlmError::retryable("Anthropic stream ended before message_stop")
                    .with_code(ErrorCode::StreamClosed);
                self.emit_recovery(&request.model, &error);
                Err(error)?;
            }
        })
    }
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

fn effective_beta_header(
    base: Option<&str>,
    cache: &CachePolicy,
    oauth_beta: bool,
) -> Option<String> {
    let mut merged = base.unwrap_or_default().to_string();
    if cache.enabled && cache.ttl_1h {
        merged = oauth::merge_beta_header(Some(&merged), CACHE_TTL_1H_BETA_HEADER);
    }
    if cache.enabled && cache.global_scope {
        merged = oauth::merge_beta_header(Some(&merged), CACHE_SCOPE_BETA_HEADER);
    }
    if oauth_beta {
        merged = oauth::merge_beta_header(Some(&merged), OAUTH_BETA_HEADER);
    }
    (!merged.is_empty()).then_some(merged)
}

fn trailing_tool_turn_lacks_thinking(messages: &[Message]) -> bool {
    for message in messages.iter().rev() {
        if message.role == MessageRole::User {
            break;
        }
        if message.role == MessageRole::Assistant {
            let has_tool_call = message
                .content
                .iter()
                .any(|block| matches!(block, ContentBlock::ToolCall { .. }));
            let has_signed_thinking = message.content.iter().any(|block| {
                matches!(
                    block,
                    ContentBlock::Reasoning {
                        signature: Some(sig),
                        ..
                    } if !sig.is_empty()
                )
            });
            if has_tool_call && !has_signed_thinking {
                return true;
            }
        }
    }
    false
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
    if !trailing_tool_turn_lacks_thinking(&request.messages) {
        if let Some(thinking) = thinking_value(request) {
            let is_adaptive = thinking.get("type").and_then(Value::as_str) == Some("adaptive");
            body["thinking"] = thinking;
            if is_adaptive {
                if let Some(effort) = request.reasoning_effort.as_deref().and_then(|effort| {
                    let normalized = effort.trim().to_ascii_lowercase();
                    let normalized = if normalized == "extra" {
                        "xhigh".to_string()
                    } else {
                        normalized
                    };
                    matches!(
                        normalized.as_str(),
                        "low" | "medium" | "high" | "xhigh" | "max"
                    )
                    .then_some(normalized)
                }) {
                    body["output_config"] = json!({"effort": effort});
                }
            }
        }
    }
    body
}

fn thinking_digest(
    texts: &BTreeMap<u32, String>,
    signatures: &BTreeMap<u32, String>,
) -> Option<String> {
    if signatures.values().all(String::is_empty) {
        return None;
    }
    let mut ctx = DigestContext::new(&SHA256);
    for (index, signature) in signatures {
        if signature.is_empty() {
            continue;
        }
        ctx.update(&index.to_le_bytes());
        if let Some(text) = texts.get(index) {
            ctx.update(text.as_bytes());
        }
        ctx.update(&[0]);
        ctx.update(signature.as_bytes());
        ctx.update(&[0xff]);
    }
    let digest = ctx.finish();
    let mut hex = String::with_capacity(digest.as_ref().len() * 2);
    for byte in digest.as_ref() {
        use fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Some(hex)
}

/// Current Claude models use adaptive thinking; the legacy `enabled` shape
/// with `budget_tokens` is rejected by 5.x models. Non-Claude routes reached
/// through an Anthropic-compatible gateway get no thinking block at all.
fn thinking_value(request: &ModelRequest) -> Option<Value> {
    let effort = request.reasoning_effort.as_deref()?;
    let model = request.model.to_ascii_lowercase();
    if !model.contains("claude") {
        return None;
    }
    if model.contains("-3-") || model.contains("claude-2") || model.contains("claude-instant") {
        return None;
    }
    let adaptive = model.contains("-4-6")
        || model.contains("-5-")
        || model.contains("-5.")
        || model.contains("fable-5")
        || !(model.contains("-3-") || model.contains("-4-"));
    if adaptive {
        return Some(json!({"type": "adaptive"}));
    }
    let budget = match effort {
        "low" => 2_048,
        "medium" => 4_096,
        "high" => 8_192,
        "xhigh" | "extra" => 12_288,
        "max" => 16_384,
        _ => return None,
    };
    let budget = budget.min(request.max_output_tokens.saturating_sub(1_024));
    (budget >= 1_024 && budget < request.max_output_tokens)
        .then(|| json!({"type": "enabled", "budget_tokens": budget}))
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
            ContentBlock::Text { text } => {
                (!text.trim().is_empty()).then(|| json!({"type": "text", "text": text}))
            }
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
            ContentBlock::Document {
                data, media_type, ..
            } => {
                if skipped.is_some_and(|skipped| skipped.contains(&index)) {
                    Some(media_limit_block())
                } else {
                    Some(document_block(data, media_type))
                }
            }
            ContentBlock::Reasoning { text, .. } => Some(json!({"type": "text", "text": text})),
            ContentBlock::ToolCall { .. } => None,
        })
        .collect()
}

fn assistant_blocks(content: &[ContentBlock], _skipped: Option<&BTreeSet<usize>>) -> Vec<Value> {
    content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => {
                (!text.trim().is_empty()).then(|| json!({"type": "text", "text": text}))
            }
            ContentBlock::Reasoning {
                text,
                signature: Some(signature),
            } if !signature.is_empty() => {
                if text.is_empty() {
                    if let Some(data) = signature.strip_prefix("redacted:") {
                        return Some(json!({
                            "type": "redacted_thinking",
                            "data": data,
                        }));
                    }
                }
                Some(json!({
                    "type": "thinking",
                    "thinking": text,
                    "signature": signature,
                }))
            }
            ContentBlock::Reasoning { text, .. } => {
                (!text.trim().is_empty()).then(|| json!({"type": "text", "text": text}))
            }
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
            ContentBlock::Document { name, .. } => Some(json!({
                "type": "text",
                "text": format!("[document: {}]", name.as_deref().unwrap_or("document")),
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
        .any(|block| block.is_image() || block.is_file() || block.is_document());
    let content = if has_media {
        let blocks = tool_result_content(&message.content, skipped);
        if blocks.is_empty() {
            Value::String("(no output)".to_string())
        } else {
            Value::Array(blocks)
        }
    } else {
        let text = text_content(&message.content);
        if text.trim().is_empty() {
            Value::String("(no output)".to_string())
        } else {
            Value::String(text)
        }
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
            ContentBlock::Text { text } => {
                (!text.trim().is_empty()).then(|| json!({"type": "text", "text": text}))
            }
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
            ContentBlock::Document {
                data, media_type, ..
            } => {
                if skipped.is_some_and(|skipped| skipped.contains(&index)) {
                    Some(media_limit_block())
                } else {
                    Some(document_block(data, media_type))
                }
            }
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

fn document_block(data: &str, media_type: &str) -> Value {
    let data = data
        .strip_prefix("data:")
        .and_then(|rest| rest.split_once(";base64,"))
        .map_or(data, |(_, data)| data);
    json!({
        "type": "document",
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
        413 if is_media_too_large(&message) => (ApiErrorClass::Fallback, ErrorCode::MediaTooLarge),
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

    #[test]
    fn current_claude_models_use_adaptive_thinking() {
        let request = ModelRequest {
            provider: "anthropic".to_string(),
            model: "claude-sonnet-5-5".to_string(),
            system: None,
            cache_boundary: None,
            messages: std::sync::Arc::new(Vec::new()),
            tools: Vec::new(),
            max_output_tokens: 8192,
            reasoning_effort: Some("medium".to_string()),
        };
        let body = request_body(&request, &CachePolicy::default());
        assert_eq!(body["thinking"]["type"].as_str(), Some("adaptive"));
        assert!(body["thinking"].get("budget_tokens").is_none());
    }

    #[test]
    fn legacy_claude_models_keep_the_budget_shape() {
        let request = ModelRequest {
            provider: "anthropic".to_string(),
            model: "claude-sonnet-4-20250514".to_string(),
            system: None,
            cache_boundary: None,
            messages: std::sync::Arc::new(Vec::new()),
            tools: Vec::new(),
            max_output_tokens: 8192,
            reasoning_effort: Some("medium".to_string()),
        };
        let body = request_body(&request, &CachePolicy::default());
        assert_eq!(body["thinking"]["type"].as_str(), Some("enabled"));
        assert_eq!(body["thinking"]["budget_tokens"].as_u64(), Some(4096));
    }

    #[test]
    fn non_claude_gateway_routes_do_not_send_thinking() {
        let request = ModelRequest {
            provider: "legacy-anthropic".to_string(),
            model: "mistral/deepseek-v4-1-flash-1017".to_string(),
            system: None,
            cache_boundary: None,
            messages: std::sync::Arc::new(Vec::new()),
            tools: Vec::new(),
            max_output_tokens: 8192,
            reasoning_effort: Some("medium".to_string()),
        };
        let body = request_body(&request, &CachePolicy::default());
        assert!(body.get("thinking").is_none());
    }

    #[test]
    fn empty_text_blocks_and_empty_tool_results_are_not_sent() {
        let call_id = ToolCallId::new("call-empty").unwrap();
        let mut assistant = Message::assistant("", "anthropic", "claude-sonnet-5-5");
        assistant.content = vec![
            ContentBlock::text(""),
            ContentBlock::ToolCall {
                id: call_id.clone(),
                name: "read_file".to_string(),
                arguments: "{}".to_string(),
            },
        ];
        let tool = Message::new(
            MessageRole::Tool,
            MessageSource::Tool { call_id },
            vec![ContentBlock::text("   ")],
        );
        let policy = CachePolicy {
            enabled: false,
            ..CachePolicy::default()
        };
        let api = api_messages(
            &[assistant, tool],
            &std::collections::BTreeMap::new(),
            &policy,
        );
        let assistant_blocks = api[0]["content"].as_array().unwrap();
        assert_eq!(assistant_blocks.len(), 1);
        assert_eq!(assistant_blocks[0]["type"].as_str(), Some("tool_use"));
        assert_eq!(
            api[1]["content"][0]["content"].as_str(),
            Some("(no output)")
        );
    }

    #[test]
    fn a_document_block_in_tool_result_serializes_as_anthropic_document() {
        let call_id = ToolCallId::new("call-pdf").unwrap();
        let message = Message::new(
            MessageRole::Tool,
            MessageSource::Tool { call_id },
            vec![
                ContentBlock::text("PDF summary"),
                ContentBlock::Document {
                    data: "JVBERi0xLjQK".to_string(),
                    media_type: "application/pdf".to_string(),
                    name: Some("doc.pdf".to_string()),
                },
            ],
        );
        let api = api_messages(
            &[message],
            &std::collections::BTreeMap::new(),
            &CachePolicy::default(),
        );
        let content = api[0]["content"][0]["content"].as_array().unwrap();
        assert_eq!(content[0]["type"].as_str(), Some("text"));
        assert_eq!(content[1]["type"].as_str(), Some("document"));
        assert_eq!(content[1]["source"]["type"].as_str(), Some("base64"));
        assert_eq!(
            content[1]["source"]["media_type"].as_str(),
            Some("application/pdf")
        );
        assert_eq!(content[1]["source"]["data"].as_str(), Some("JVBERi0xLjQK"));
    }
}
