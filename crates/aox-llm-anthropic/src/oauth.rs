//! Bearer and OAuth token resolution with single-flight refresh.
#![forbid(unsafe_code)]

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aox_credentials::{CredentialKey, OAuthTokenGrant, SharedCredentials};
use aox_llm::{AdapterTelemetryEvent, LlmError, LlmTelemetryObserver};
use aox_types::{ApiErrorClass, ErrorCode};
use reqwest::header::RETRY_AFTER;
use serde_json::json;
use tokio::sync::Mutex;

pub const DEFAULT_OAUTH_TOKEN_URL: &str = "https://platform.claude.com/v1/oauth/token";
pub const OAUTH_BETA_HEADER: &str = "oauth-2025-04-20";
const EXPIRY_SKEW_MS: u64 = 60_000;

pub type TokenFuture<'a> = Pin<Box<dyn Future<Output = Result<String, LlmError>> + Send + 'a>>;

pub trait BearerTokenSource: Send + Sync + fmt::Debug {
    fn current_token(&self, force_refresh: bool) -> TokenFuture<'_>;

    fn set_telemetry_observer(&self, _observer: Arc<dyn LlmTelemetryObserver>) {}
}

#[derive(Clone)]
pub struct StaticBearerTokenSource {
    token: String,
}

impl StaticBearerTokenSource {
    #[must_use]
    pub fn new(token: impl Into<String>) -> Self {
        Self {
            token: token.into(),
        }
    }
}

impl fmt::Debug for StaticBearerTokenSource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("StaticBearerTokenSource")
            .field("token", &"[REDACTED]")
            .finish()
    }
}

impl BearerTokenSource for StaticBearerTokenSource {
    fn current_token(&self, _force_refresh: bool) -> TokenFuture<'_> {
        let token = self.token.clone();
        Box::pin(async move {
            if token.trim().is_empty() {
                return Err(LlmError::new(ApiErrorClass::Fatal, "bearer token is empty")
                    .with_code(ErrorCode::Auth));
            }
            Ok(token)
        })
    }
}

#[derive(Clone, Debug)]
struct OAuthState {
    grant: Option<OAuthTokenGrant>,
}

/// Manages an [`OAuthTokenGrant`] in memory and optionally in a
/// [`SharedCredentials`] record, refreshing via OAuth2 `refresh_token` grant
/// under an async mutex before expiry or on `401 Unauthorized`.
pub struct OAuthTokenManager {
    client: reqwest::Client,
    credentials: Option<SharedCredentials>,
    credential_key: Option<CredentialKey>,
    token_url: Option<String>,
    client_id: Option<String>,
    scopes: Vec<String>,
    state: Mutex<OAuthState>,
    telemetry: RwLock<Option<Arc<dyn LlmTelemetryObserver>>>,
}

impl OAuthTokenManager {
    pub fn new(grant: OAuthTokenGrant) -> Result<Self, LlmError> {
        let client = build_oauth_client()?;
        Ok(Self {
            client,
            credentials: None,
            credential_key: None,
            token_url: grant.token_url.clone(),
            client_id: grant.client_id.clone(),
            scopes: grant.scopes.clone(),
            state: Mutex::new(OAuthState { grant: Some(grant) }),
            telemetry: RwLock::new(None),
        })
    }

    pub fn from_credential_store(
        credentials: SharedCredentials,
        key: CredentialKey,
        token_url: Option<String>,
        client_id: Option<String>,
        scopes: Vec<String>,
    ) -> Result<Self, LlmError> {
        let client = build_oauth_client()?;
        Ok(Self {
            client,
            credentials: Some(credentials),
            credential_key: Some(key),
            token_url,
            client_id,
            scopes,
            state: Mutex::new(OAuthState { grant: None }),
            telemetry: RwLock::new(None),
        })
    }

    #[must_use]
    pub fn with_credential_store(
        mut self,
        credentials: SharedCredentials,
        key: CredentialKey,
    ) -> Self {
        self.credentials = Some(credentials);
        self.credential_key = Some(key);
        self
    }

    #[must_use]
    pub fn with_telemetry_observer(self, observer: Arc<dyn LlmTelemetryObserver>) -> Self {
        self.set_observer_inner(observer);
        self
    }

    fn set_observer_inner(&self, observer: Arc<dyn LlmTelemetryObserver>) {
        let mut guard = self
            .telemetry
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(observer);
    }

    fn emit_oauth_event(
        &self,
        succeeded: bool,
        status: Option<u16>,
        retryable: bool,
        detail: Option<String>,
    ) {
        let observer = self
            .telemetry
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        if let Some(observer) = observer {
            observer.on_event(AdapterTelemetryEvent::OAuthRefresh {
                provider: "anthropic".to_string(),
                succeeded,
                status,
                retryable,
                detail,
            });
        }
    }

    async fn resolve_token(&self, force_refresh: bool) -> Result<String, LlmError> {
        let mut guard = self.state.lock().await;
        if guard.grant.is_none() {
            if let (Some(store), Some(key)) = (&self.credentials, &self.credential_key) {
                let record = store.read_record(key).map_err(|error| {
                    LlmError::fatal(format!("failed to read OAuth grant {key}: {error}"))
                        .with_code(ErrorCode::Auth)
                })?;
                if let Some(record) = record {
                    guard.grant = Some(OAuthTokenGrant::from_record(&record).map_err(|error| {
                        LlmError::fatal(format!("invalid OAuth grant {key}: {error}"))
                            .with_code(ErrorCode::Auth)
                    })?);
                }
            }
        }
        let Some(current) = guard.grant.clone() else {
            return Err(
                LlmError::fatal("OAuth token grant is not configured").with_code(ErrorCode::Auth)
            );
        };
        let now = now_epoch_ms();
        let needs_refresh = force_refresh
            || current.access_token.trim().is_empty()
            || current.is_expiring(now, EXPIRY_SKEW_MS);
        if !needs_refresh {
            return Ok(current.access_token);
        }
        let Some(refresh_token) = current
            .refresh_token
            .as_deref()
            .filter(|token| !token.trim().is_empty())
        else {
            if !force_refresh && !current.access_token.trim().is_empty() {
                return Ok(current.access_token);
            }
            return Err(LlmError::fatal(
                "OAuth access token expired and no refresh_token is stored",
            )
            .with_code(ErrorCode::Auth));
        };
        let refreshed = self.refresh_grant(&current, refresh_token).await?;
        if let (Some(store), Some(key)) = (&self.credentials, &self.credential_key) {
            let record = refreshed.to_record().map_err(|error| {
                LlmError::fatal(format!("failed to encode OAuth grant: {error}"))
                    .with_code(ErrorCode::Auth)
            })?;
            store
                .modify_record(key, &mut |_| Ok(Some(record.clone())))
                .map_err(|error| {
                    LlmError::fatal(format!("failed to persist refreshed OAuth grant: {error}"))
                        .with_code(ErrorCode::Auth)
                })?;
        }
        let access_token = refreshed.access_token.clone();
        guard.grant = Some(refreshed);
        Ok(access_token)
    }

    async fn refresh_grant(
        &self,
        current: &OAuthTokenGrant,
        refresh_token: &str,
    ) -> Result<OAuthTokenGrant, LlmError> {
        let token_url = current
            .token_url
            .as_deref()
            .or(self.token_url.as_deref())
            .filter(|url| !url.trim().is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                std::env::var("ANTHROPIC_OAUTH_TOKEN_URL")
                    .ok()
                    .filter(|url| !url.trim().is_empty())
            })
            .unwrap_or_else(|| DEFAULT_OAUTH_TOKEN_URL.to_string());
        let client_id = current
            .client_id
            .as_deref()
            .or(self.client_id.as_deref())
            .filter(|id| !id.trim().is_empty())
            .map(ToOwned::to_owned);
        let scopes = if !current.scopes.is_empty() {
            &current.scopes
        } else {
            &self.scopes
        };
        let mut body = json!({
            "grant_type": "refresh_token",
            "refresh_token": refresh_token,
        });
        if let Some(client_id) = &client_id {
            body["client_id"] = json!(client_id);
        }
        if !scopes.is_empty() {
            body["scope"] = json!(scopes.join(" "));
        }
        let response = self
            .client
            .post(&token_url)
            .header("content-type", "application/json")
            .json(&body)
            .send()
            .await
            .map_err(|error| {
                let message = format!("OAuth refresh transport failed: {error}");
                self.emit_oauth_event(false, None, true, Some(message.clone()));
                LlmError::retryable(message).with_code(ErrorCode::Transport)
            })?;
        let status = response.status();
        let headers = response.headers().clone();
        let text = response.text().await.unwrap_or_default();
        if !status.is_success() {
            let (class, code) = match status.as_u16() {
                429 => (ApiErrorClass::Retryable, ErrorCode::RateLimit),
                529 => (ApiErrorClass::Retryable, ErrorCode::Overloaded),
                500..=599 => (ApiErrorClass::Retryable, ErrorCode::Server),
                408 => (ApiErrorClass::Retryable, ErrorCode::Timeout),
                409 => (ApiErrorClass::Retryable, ErrorCode::Conflict),
                _ => (ApiErrorClass::Fatal, ErrorCode::Auth),
            };
            let message = format!("OAuth token refresh failed ({status}): {text}");
            self.emit_oauth_event(
                false,
                Some(status.as_u16()),
                class == ApiErrorClass::Retryable,
                Some(message.clone()),
            );
            let mut err = LlmError::new(class, message)
                .with_code(code)
                .with_status(status.as_u16());
            if let Some(delay) = oauth_retry_after(&headers) {
                err = err.with_retry_after(delay);
            }
            return Err(err);
        }
        let value: serde_json::Value = serde_json::from_str(&text).map_err(|error| {
            let message = format!("invalid OAuth refresh response: {error}");
            self.emit_oauth_event(false, Some(status.as_u16()), false, Some(message.clone()));
            LlmError::fatal(message).with_code(ErrorCode::MalformedResponse)
        })?;
        let access_token = value
            .get("access_token")
            .and_then(serde_json::Value::as_str)
            .filter(|token| !token.trim().is_empty())
            .ok_or_else(|| {
                let message = "OAuth refresh response is missing access_token".to_string();
                self.emit_oauth_event(false, Some(status.as_u16()), false, Some(message.clone()));
                LlmError::fatal(message).with_code(ErrorCode::MalformedResponse)
            })?
            .to_string();
        self.emit_oauth_event(true, Some(status.as_u16()), false, None);
        let next_refresh = value
            .get("refresh_token")
            .and_then(serde_json::Value::as_str)
            .filter(|token| !token.trim().is_empty())
            .map_or_else(|| refresh_token.to_string(), ToOwned::to_owned);
        let expires_at_ms = value
            .get("expires_in")
            .and_then(serde_json::Value::as_u64)
            .map(|secs| now_epoch_ms().saturating_add(secs.saturating_mul(1000)));
        let parsed_scopes = value
            .get("scope")
            .and_then(serde_json::Value::as_str)
            .map(|scope| {
                scope
                    .split_whitespace()
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .collect::<Vec<_>>()
            })
            .filter(|list| !list.is_empty())
            .unwrap_or_else(|| scopes.clone());
        Ok(OAuthTokenGrant {
            access_token,
            refresh_token: Some(next_refresh),
            expires_at_ms: expires_at_ms.or(current.expires_at_ms),
            token_url: Some(token_url),
            client_id,
            scopes: parsed_scopes,
            token_type: value
                .get("token_type")
                .and_then(serde_json::Value::as_str)
                .map(ToOwned::to_owned)
                .or_else(|| current.token_type.clone()),
        })
    }
}

impl fmt::Debug for OAuthTokenManager {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OAuthTokenManager")
            .field("credential_key", &self.credential_key)
            .field("token_url", &self.token_url)
            .field("client_id", &self.client_id)
            .finish()
    }
}

impl BearerTokenSource for OAuthTokenManager {
    fn current_token(&self, force_refresh: bool) -> TokenFuture<'_> {
        Box::pin(self.resolve_token(force_refresh))
    }

    fn set_telemetry_observer(&self, observer: Arc<dyn LlmTelemetryObserver>) {
        self.set_observer_inner(observer);
    }
}

fn oauth_retry_after(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    let value = headers.get(RETRY_AFTER)?.to_str().ok()?;
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(seconds.saturating_mul(1000));
    }
    let date = httpdate::parse_http_date(value).ok()?;
    date.duration_since(SystemTime::now())
        .ok()
        .map(|duration| duration.as_millis() as u64)
}

fn build_oauth_client() -> Result<reqwest::Client, LlmError> {
    reqwest::Client::builder()
        .user_agent(format!("aox/{}", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|error| {
            LlmError::fatal(format!("failed to build OAuth HTTP client: {error}"))
                .with_code(ErrorCode::HttpClient)
        })
}

pub(crate) fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        })
}

pub(crate) fn merge_beta_header(existing: Option<&str>, extra: &str) -> String {
    let mut parts = existing
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(ToOwned::to_owned)
        .collect::<Vec<_>>();
    if !parts.iter().any(|part| part == extra) {
        parts.push(extra.to_string());
    }
    parts.join(",")
}
