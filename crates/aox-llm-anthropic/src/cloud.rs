//! AWS Bedrock and Google Vertex AI transport adapters for Claude models.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use std::time::SystemTime;

use aox_llm::LlmError;
use aox_types::{ApiErrorClass, ErrorCode};
use aws_lc_rs::{digest, hmac};
use base64::Engine as _;
use serde_json::{json, Value};

use crate::oauth::BearerTokenSource;

pub const BEDROCK_ANTHROPIC_VERSION: &str = "bedrock-2023-05-31";
pub const VERTEX_ANTHROPIC_VERSION: &str = "vertex-2023-10-16";
const MAX_EVENTSTREAM_FRAME_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone)]
pub struct BedrockConfig {
    pub region: String,
    pub aws_access_key: Option<String>,
    pub aws_secret_key: Option<String>,
    pub aws_session_token: Option<String>,
    pub bearer_token: Option<Arc<dyn BearerTokenSource>>,
    pub skip_auth: bool,
    pub anthropic_version: String,
}

impl BedrockConfig {
    #[must_use]
    pub fn with_aws_keys(
        region: impl Into<String>,
        access_key: impl Into<String>,
        secret_key: impl Into<String>,
    ) -> Self {
        Self {
            region: region.into(),
            aws_access_key: Some(access_key.into()),
            aws_secret_key: Some(secret_key.into()),
            aws_session_token: None,
            bearer_token: None,
            skip_auth: false,
            anthropic_version: BEDROCK_ANTHROPIC_VERSION.to_string(),
        }
    }

    #[must_use]
    pub fn with_bearer(region: impl Into<String>, bearer: Arc<dyn BearerTokenSource>) -> Self {
        Self {
            region: region.into(),
            aws_access_key: None,
            aws_secret_key: None,
            aws_session_token: None,
            bearer_token: Some(bearer),
            skip_auth: false,
            anthropic_version: BEDROCK_ANTHROPIC_VERSION.to_string(),
        }
    }

    #[must_use]
    pub fn with_session_token(mut self, session_token: impl Into<String>) -> Self {
        self.aws_session_token = Some(session_token.into());
        self
    }

    #[must_use]
    pub fn without_auth(region: impl Into<String>) -> Self {
        Self {
            region: region.into(),
            aws_access_key: None,
            aws_secret_key: None,
            aws_session_token: None,
            bearer_token: None,
            skip_auth: true,
            anthropic_version: BEDROCK_ANTHROPIC_VERSION.to_string(),
        }
    }
}

impl fmt::Debug for BedrockConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("BedrockConfig")
            .field("region", &self.region)
            .field(
                "aws_access_key",
                &self.aws_access_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "aws_secret_key",
                &self.aws_secret_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "aws_session_token",
                &self.aws_session_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("bearer_token", &self.bearer_token.is_some())
            .field("skip_auth", &self.skip_auth)
            .field("anthropic_version", &self.anthropic_version)
            .finish()
    }
}

#[derive(Clone, Debug)]
pub struct VertexConfig {
    pub project_id: String,
    pub region: String,
    pub bearer_token: Option<Arc<dyn BearerTokenSource>>,
    pub skip_auth: bool,
    pub anthropic_version: String,
}

impl VertexConfig {
    #[must_use]
    pub fn new(
        project_id: impl Into<String>,
        region: impl Into<String>,
        bearer: Arc<dyn BearerTokenSource>,
    ) -> Self {
        Self {
            project_id: project_id.into(),
            region: region.into(),
            bearer_token: Some(bearer),
            skip_auth: false,
            anthropic_version: VERTEX_ANTHROPIC_VERSION.to_string(),
        }
    }

    #[must_use]
    pub fn without_auth(project_id: impl Into<String>, region: impl Into<String>) -> Self {
        Self {
            project_id: project_id.into(),
            region: region.into(),
            bearer_token: None,
            skip_auth: true,
            anthropic_version: VERTEX_ANTHROPIC_VERSION.to_string(),
        }
    }
}

pub(crate) fn bedrock_base_url(configured: &str, region: &str) -> String {
    let trimmed = configured.trim();
    if trimmed.is_empty() || trimmed == crate::DEFAULT_BASE_URL {
        format!("https://bedrock-runtime.{region}.amazonaws.com")
    } else {
        trimmed.trim_end_matches('/').to_string()
    }
}

pub(crate) fn vertex_base_url(configured: &str, region: &str) -> String {
    let trimmed = configured.trim();
    if trimmed.is_empty() || trimmed == crate::DEFAULT_BASE_URL {
        if region == "global" {
            "https://aiplatform.googleapis.com".to_string()
        } else {
            format!("https://{region}-aiplatform.googleapis.com")
        }
    } else {
        trimmed.trim_end_matches('/').to_string()
    }
}

pub(crate) fn bedrock_endpoint(base_url: &str, model: &str) -> Result<reqwest::Url, LlmError> {
    let base = base_url.trim_end_matches('/');
    let encoded_model = encode_uri_component(model);
    let url = format!("{base}/model/{encoded_model}/invoke-with-response-stream");
    reqwest::Url::parse(&url).map_err(|error| {
        LlmError::fatal(format!("invalid Bedrock endpoint URL: {error}"))
            .with_code(ErrorCode::InvalidBaseUrl)
    })
}

pub(crate) fn vertex_endpoint(
    base_url: &str,
    project_id: &str,
    region: &str,
    model: &str,
) -> Result<reqwest::Url, LlmError> {
    let base = base_url.trim_end_matches('/');
    let project = encode_uri_component(project_id);
    let location = encode_uri_component(region);
    let encoded_model = encode_vertex_model(model);
    let url = format!(
        "{base}/v1/projects/{project}/locations/{location}/publishers/anthropic/models/{encoded_model}:streamRawPredict"
    );
    reqwest::Url::parse(&url).map_err(|error| {
        LlmError::fatal(format!("invalid Vertex endpoint URL: {error}"))
            .with_code(ErrorCode::InvalidBaseUrl)
    })
}

fn encode_vertex_model(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'_' | b'.' | b'~' | b'@') {
            out.push(char::from(*byte));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
    out
}

pub(crate) fn bedrock_body(mut body: Value, anthropic_version: &str, beta: Option<&str>) -> Value {
    if let Some(map) = body.as_object_mut() {
        map.remove("model");
        map.remove("stream");
        map.insert("anthropic_version".to_string(), json!(anthropic_version));
        if let Some(beta) = beta {
            let betas = beta
                .split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(|item| json!(item))
                .collect::<Vec<_>>();
            if !betas.is_empty() {
                map.insert("anthropic_beta".to_string(), Value::Array(betas));
            }
        }
    }
    body
}

pub(crate) fn vertex_body(mut body: Value, anthropic_version: &str) -> Value {
    if let Some(map) = body.as_object_mut() {
        map.remove("model");
        map.insert("anthropic_version".to_string(), json!(anthropic_version));
        map.insert("stream".to_string(), Value::Bool(true));
    }
    body
}

pub(crate) fn sign_bedrock_request(
    url: &reqwest::Url,
    body_bytes: &[u8],
    bedrock: &BedrockConfig,
    now: SystemTime,
) -> Result<BTreeMap<String, String>, LlmError> {
    let access_key = bedrock
        .aws_access_key
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            LlmError::fatal("AWS Bedrock access key is not configured").with_code(ErrorCode::Auth)
        })?;
    let secret_key = bedrock
        .aws_secret_key
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            LlmError::fatal("AWS Bedrock secret key is not configured").with_code(ErrorCode::Auth)
        })?;
    let timestamp = jiff::Timestamp::try_from(now).map_err(|error| {
        LlmError::fatal(format!("system time error during SigV4 signing: {error}"))
            .with_code(ErrorCode::Auth)
    })?;
    let amz_date = timestamp.strftime("%Y%m%dT%H%M%SZ").to_string();
    let date_stamp = timestamp.strftime("%Y%m%d").to_string();

    let host = url
        .host_str()
        .map(|host| match url.port() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_string(),
        })
        .ok_or_else(|| {
            LlmError::fatal("Bedrock URL is missing a host").with_code(ErrorCode::InvalidBaseUrl)
        })?;
    let canonical_uri = sigv4_canonical_uri(url.path());
    let canonical_query = sigv4_canonical_query(url.query());
    let payload_hash = sha256_hex(body_bytes);

    let mut headers_to_sign: BTreeMap<String, String> = BTreeMap::new();
    headers_to_sign.insert("host".to_string(), host);
    headers_to_sign.insert("x-amz-content-sha256".to_string(), payload_hash.clone());
    headers_to_sign.insert("x-amz-date".to_string(), amz_date.clone());
    if let Some(session_token) = bedrock
        .aws_session_token
        .as_deref()
        .filter(|token| !token.trim().is_empty())
    {
        headers_to_sign.insert(
            "x-amz-security-token".to_string(),
            session_token.to_string(),
        );
    }

    let signed_headers = headers_to_sign
        .keys()
        .cloned()
        .collect::<Vec<_>>()
        .join(";");
    let canonical_headers = headers_to_sign
        .iter()
        .map(|(name, value)| format!("{name}:{value}\n"))
        .collect::<String>();
    let canonical_request =
        format!("POST\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{payload_hash}");
    let canonical_hash = sha256_hex(canonical_request.as_bytes());
    let scope = format!("{date_stamp}/{}/bedrock/aws4_request", bedrock.region);
    let string_to_sign = format!("AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{canonical_hash}");

    let k_date = hmac_sha256(
        format!("AWS4{secret_key}").as_bytes(),
        date_stamp.as_bytes(),
    );
    let k_region = hmac_sha256(&k_date, bedrock.region.as_bytes());
    let k_service = hmac_sha256(&k_region, b"bedrock");
    let k_signing = hmac_sha256(&k_service, b"aws4_request");
    let signature = hex_lower(&hmac_sha256(&k_signing, string_to_sign.as_bytes()));

    let mut out = BTreeMap::new();
    out.insert("x-amz-date".to_string(), amz_date);
    out.insert("x-amz-content-sha256".to_string(), payload_hash);
    if let Some(token) = headers_to_sign.get("x-amz-security-token") {
        out.insert("x-amz-security-token".to_string(), token.clone());
    }
    out.insert(
        "authorization".to_string(),
        format!(
            "AWS4-HMAC-SHA256 Credential={access_key}/{scope}, SignedHeaders={signed_headers}, Signature={signature}"
        ),
    );
    Ok(out)
}

fn sigv4_canonical_uri(path: &str) -> String {
    if path.is_empty() || path == "/" {
        return "/".to_string();
    }
    path.split('/')
        .map(|segment| {
            // URL paths passed into reqwest::Url may already have percent-encoded
            // colons/slashes inside one segment; decode once then canonical-encode.
            let decoded = percent_decode(segment);
            encode_uri_component(&decoded)
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn sigv4_canonical_query(query: Option<&str>) -> String {
    let Some(query) = query.filter(|query| !query.is_empty()) else {
        return String::new();
    };
    let mut pairs = query
        .split('&')
        .filter(|part| !part.is_empty())
        .map(|part| match part.split_once('=') {
            Some((k, v)) => (
                encode_uri_component(&percent_decode(k)),
                encode_uri_component(&percent_decode(v)),
            ),
            None => (encode_uri_component(&percent_decode(part)), String::new()),
        })
        .collect::<Vec<_>>();
    pairs.sort();
    pairs
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&")
}

pub(crate) fn encode_uri_component(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(*byte));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
    out
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) =
                (hex_nibble(bytes[index + 1]), hex_nibble(bytes[index + 2]))
            {
                out.push((hi << 4) | lo);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let sum = digest::digest(&digest::SHA256, bytes);
    hex_lower(sum.as_ref())
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    let key = hmac::Key::new(hmac::HMAC_SHA256, key);
    hmac::sign(&key, data).as_ref().to_vec()
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    out
}

/// Decodes binary `application/vnd.amazon.eventstream` chunks into standard
/// Anthropic JSON stream event values (`{"bytes": "<base64 JSON>"}`).
#[derive(Default)]
pub(crate) struct BedrockEventStreamDecoder {
    buffer: Vec<u8>,
}

impl BedrockEventStreamDecoder {
    pub(crate) fn push(&mut self, bytes: &[u8]) -> Result<Vec<Value>, LlmError> {
        self.buffer.extend_from_slice(bytes);
        let mut out = Vec::new();
        while self.buffer.len() >= 12 {
            let total_len = u32::from_be_bytes([
                self.buffer[0],
                self.buffer[1],
                self.buffer[2],
                self.buffer[3],
            ]) as usize;
            let headers_len = u32::from_be_bytes([
                self.buffer[4],
                self.buffer[5],
                self.buffer[6],
                self.buffer[7],
            ]) as usize;
            if !(16..=MAX_EVENTSTREAM_FRAME_BYTES).contains(&total_len)
                || headers_len + 16 > total_len
            {
                return Err(LlmError::new(
                    ApiErrorClass::Fatal,
                    "malformed AWS EventStream frame length",
                )
                .with_code(ErrorCode::MalformedResponse));
            }
            if self.buffer.len() < total_len {
                break;
            }
            let frame = self.buffer.drain(..total_len).collect::<Vec<u8>>();
            let headers = parse_eventstream_headers(&frame[12..12 + headers_len])?;
            let payload = &frame[12 + headers_len..total_len - 4];
            let message_type = headers.get(":message-type").map(String::as_str);
            if message_type == Some("exception") || headers.contains_key(":exception-type") {
                let err_json: Value = serde_json::from_slice(payload).unwrap_or(Value::Null);
                let msg = err_json
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Bedrock stream exception");
                let err = match headers.get(":exception-type").map(String::as_str) {
                    Some("throttlingException") => {
                        LlmError::retryable(msg.to_string()).with_code(ErrorCode::RateLimit)
                    }
                    Some("modelTimeoutException") => {
                        LlmError::retryable(msg.to_string()).with_code(ErrorCode::IdleTimeout)
                    }
                    Some("modelNotReadyException") => {
                        LlmError::retryable(msg.to_string()).with_code(ErrorCode::Overloaded)
                    }
                    Some("validationException") => {
                        LlmError::fatal(msg.to_string()).with_code(ErrorCode::InvalidRequest)
                    }
                    Some("accessDeniedException") => {
                        LlmError::fatal(msg.to_string()).with_code(ErrorCode::Auth)
                    }
                    _ => LlmError::retryable(msg.to_string()).with_code(ErrorCode::Server),
                };
                return Err(err);
            }
            if payload.is_empty() {
                continue;
            }
            let envelope: Value = serde_json::from_slice(payload).map_err(|error| {
                LlmError::fatal(format!("invalid Bedrock EventStream payload JSON: {error}"))
                    .with_code(ErrorCode::MalformedResponse)
            })?;
            let encoded = envelope
                .get("bytes")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    LlmError::fatal("Bedrock EventStream payload missing base64 'bytes'")
                        .with_code(ErrorCode::MalformedResponse)
                })?;
            let raw = base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .map_err(|error| {
                    LlmError::fatal(format!("invalid Bedrock chunk base64: {error}"))
                        .with_code(ErrorCode::MalformedResponse)
                })?;
            let value: Value = serde_json::from_slice(&raw).map_err(|error| {
                LlmError::fatal(format!(
                    "invalid Anthropic chunk JSON inside Bedrock frame: {error}"
                ))
                .with_code(ErrorCode::MalformedResponse)
            })?;
            out.push(value);
        }
        Ok(out)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.buffer.is_empty()
    }
}

fn parse_eventstream_headers(bytes: &[u8]) -> Result<BTreeMap<String, String>, LlmError> {
    let mut headers = BTreeMap::new();
    let mut pos = 0usize;
    while pos < bytes.len() {
        let name_len = usize::from(*bytes.get(pos).ok_or_else(bad_frame)?);
        pos += 1;
        let name_end = pos + name_len;
        let name = std::str::from_utf8(bytes.get(pos..name_end).ok_or_else(bad_frame)?)
            .map_err(|_| bad_frame())?
            .to_string();
        pos = name_end;
        let value_type = *bytes.get(pos).ok_or_else(bad_frame)?;
        pos += 1;
        match value_type {
            0 | 1 => {} // bool
            2 => pos += 1,
            3 => pos += 2,
            4 | 8 => pos += 4,
            5 | 9 => pos += 8,
            6 => {
                let len = u16::from_be_bytes([
                    *bytes.get(pos).ok_or_else(bad_frame)?,
                    *bytes.get(pos + 1).ok_or_else(bad_frame)?,
                ]) as usize;
                pos += 2 + len;
            }
            7 => {
                let len = u16::from_be_bytes([
                    *bytes.get(pos).ok_or_else(bad_frame)?,
                    *bytes.get(pos + 1).ok_or_else(bad_frame)?,
                ]) as usize;
                pos += 2;
                let value = std::str::from_utf8(bytes.get(pos..pos + len).ok_or_else(bad_frame)?)
                    .map_err(|_| bad_frame())?
                    .to_string();
                pos += len;
                headers.insert(name, value);
            }
            10 => pos += 16,
            _ => return Err(bad_frame()),
        }
    }
    Ok(headers)
}

fn bad_frame() -> LlmError {
    LlmError::fatal("malformed AWS EventStream header").with_code(ErrorCode::MalformedResponse)
}
