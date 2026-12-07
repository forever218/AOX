//! MCP OAuth: discovery, dynamic registration, PKCE authorization, refresh,
//! and a loopback callback. Tokens are stored beside the MCP approval store.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use aox_credentials::{CredentialKey, CredentialRecord, RecordKind};

use crate::config::OAuthConfig;
use crate::transport::TokenSource;

const MAX_OAUTH_BODY: usize = 256 * 1024;
const MAX_CALLBACK_REQUEST: usize = 16 * 1024;
const EXPIRY_SKEW_SECONDS: i64 = 60;

#[derive(Clone, Debug, thiserror::Error, PartialEq, Eq)]
pub enum OAuthError {
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Network(String),
    #[error("the authorization server rejected the request: {0}")]
    Server(String),
    #[error("OAuth grant store error: {0}")]
    Store(String),
    #[error("OAuth authorization is required")]
    AuthorizationRequired,
    #[error("the saved OAuth grant expired and cannot be refreshed")]
    Expired,
}

impl OAuthError {
    #[must_use]
    pub fn code(&self) -> Option<&'static str> {
        match self {
            Self::AuthorizationRequired | Self::Expired => Some("MCP_AUTH"),
            _ => None,
        }
    }
}

/// Require HTTPS, or HTTP on a loopback host, for every OAuth URL.
pub fn validate_oauth_url(value: &str) -> Result<Url, String> {
    let url = Url::parse(value).map_err(|_| "invalid OAuth URL".to_string())?;
    let loopback = url.host_str().is_some_and(|host| {
        host.eq_ignore_ascii_case("localhost")
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|address| address.is_loopback())
    });
    if url.scheme() != "https" && !(url.scheme() == "http" && loopback) {
        return Err("OAuth requires HTTPS except for loopback HTTP".to_string());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("OAuth URLs must not contain credentials".to_string());
    }
    Ok(url)
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct OAuthGrant {
    pub server_url: String,
    pub issuer: String,
    pub client_id: String,
    pub client_secret: Option<String>,
    pub scopes: Vec<String>,
    pub resource: Option<String>,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub registration_endpoint: Option<String>,
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at: Option<i64>,
}

impl std::fmt::Debug for OAuthGrant {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OAuthGrant")
            .field("issuer", &self.issuer)
            .field("client_id", &self.client_id)
            .field("scopes", &self.scopes)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

#[derive(Serialize, Deserialize)]
struct LegacyStoreFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    servers: BTreeMap<String, OAuthGrant>,
}

const LEGACY_STORE_VERSION: u32 = 1;
const LEGACY_STORE_FILE: &str = "mcp-oauth.json";

/// Grants are stored as `mcp-oauth/<server>` records in the local credential
/// store, so the file is protected by the same backend as other secrets.
#[derive(Clone)]
pub struct OAuthStore {
    provider: aox_credentials::SharedCredentials,
}

impl OAuthStore {
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            provider: std::sync::Arc::new(aox_credentials::LocalCredentialStore::new(path)),
        }
    }

    #[must_use]
    pub fn with_provider(provider: aox_credentials::SharedCredentials) -> Self {
        Self { provider }
    }

    fn key(server: &str) -> Result<CredentialKey, OAuthError> {
        CredentialKey::new("mcp-oauth", server)
            .map_err(|error| OAuthError::Store(error.to_string()))
    }

    pub(crate) fn read(&self, server: &str) -> Result<Option<OAuthGrant>, OAuthError> {
        let key = Self::key(server)?;
        let Some(record) = self
            .provider
            .read_record(&key)
            .map_err(|error| OAuthError::Store(error.to_string()))?
        else {
            return Ok(None);
        };
        if record.kind != RecordKind::Grant {
            return Err(OAuthError::Store(
                "the stored OAuth record is not a grant".to_string(),
            ));
        }
        let payload = record.payload.ok_or_else(|| {
            OAuthError::Store("the stored OAuth record has no payload".to_string())
        })?;
        serde_json::from_value(payload)
            .map(Some)
            .map_err(|_| OAuthError::Store("the stored OAuth grant is invalid".to_string()))
    }

    pub(crate) fn save(&self, server: &str, grant: &OAuthGrant) -> Result<(), OAuthError> {
        let key = Self::key(server)?;
        let payload =
            serde_json::to_value(grant).map_err(|error| OAuthError::Store(error.to_string()))?;
        let record = CredentialRecord::grant(payload);
        self.provider
            .modify_record(&key, &mut |_| Ok(Some(record.clone())))
            .map(|_| ())
            .map_err(|error| OAuthError::Store(error.to_string()))
    }

    /// Reports whether a stored grant exists without returning its values.
    pub fn has_grant(&self, server: &str) -> Result<bool, OAuthError> {
        Ok(self.read(server)?.is_some())
    }

    #[cfg(test)]
    pub(crate) fn clear(&self, server: &str) -> Result<(), OAuthError> {
        let key = Self::key(server)?;
        self.provider
            .delete_record(&key)
            .map_err(|error| OAuthError::Store(error.to_string()))
    }
}

impl std::fmt::Debug for OAuthStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OAuthStore")
            .field("provider", &self.provider)
            .finish()
    }
}

#[must_use]
pub fn default_oauth_store() -> Option<OAuthStore> {
    let path = aox_credentials::default_path()?;
    let store = OAuthStore::new(path);
    if let Some(home) = aox_credentials::default_home() {
        migrate_legacy_store(
            &store,
            &home.join(".config").join("aox").join(LEGACY_STORE_FILE),
        );
    }
    Some(store)
}

/// Imports grants from the pre-credential plaintext store and removes that
/// file once every grant is committed.
fn migrate_legacy_store(store: &OAuthStore, path: &std::path::Path) {
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    let Ok(file) = serde_json::from_str::<LegacyStoreFile>(&text) else {
        return;
    };
    if file.version != LEGACY_STORE_VERSION {
        return;
    }
    for (server, grant) in &file.servers {
        if store.save(server, grant).is_err() {
            return;
        }
    }
    let _ = std::fs::remove_file(path);
}

/// Passive token source for the HTTP transport. It never opens a browser;
/// callers start an explicit authorization attempt through the manager.
pub(crate) struct OAuthTokenProvider {
    store: OAuthStore,
    server: String,
    server_url: String,
    config: OAuthConfig,
    cache: Mutex<Option<OAuthGrant>>,
    refresh_lock: tokio::sync::Mutex<()>,
    required_scopes: Mutex<Vec<String>>,
}

impl OAuthTokenProvider {
    pub(crate) fn new(
        store: OAuthStore,
        server: String,
        server_url: String,
        config: OAuthConfig,
    ) -> Result<Self, OAuthError> {
        let provider = Self {
            store,
            server,
            server_url,
            config,
            cache: Mutex::new(None),
            refresh_lock: tokio::sync::Mutex::new(()),
            required_scopes: Mutex::new(Vec::new()),
        };
        provider.load_grant()?;
        Ok(provider)
    }

    pub(crate) fn set_required_scopes(&self, scopes: Vec<String>) {
        *self
            .required_scopes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = scopes;
    }

    fn load_grant(&self) -> Result<Option<OAuthGrant>, OAuthError> {
        let grant = self.store.read(&self.server)?;
        let grant = grant.filter(|grant| self.binding_matches(grant));
        *self
            .cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = grant.clone();
        Ok(grant)
    }

    fn binding_matches(&self, grant: &OAuthGrant) -> bool {
        grant.server_url == self.server_url
            && self
                .config
                .client_id
                .as_ref()
                .is_none_or(|client_id| client_id == &grant.client_id)
            && self
                .config
                .resource
                .as_ref()
                .is_none_or(|resource| grant.resource.as_deref() == Some(resource.as_str()))
            && self
                .config
                .scopes
                .iter()
                .all(|scope| grant.scopes.contains(scope))
    }

    fn cached(&self) -> Option<OAuthGrant> {
        self.cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn store_grant(&self, grant: &OAuthGrant) -> Result<(), OAuthError> {
        self.store.save(&self.server, grant)?;
        *self
            .cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(grant.clone());
        Ok(())
    }

    async fn access_token(&self, force_refresh: bool) -> Result<Option<String>, OAuthError> {
        let Some(grant) = self.cached().or(self.load_grant()?) else {
            return Err(OAuthError::AuthorizationRequired);
        };
        let expired = grant
            .expires_at
            .is_some_and(|expires_at| expires_at <= now_seconds() + EXPIRY_SKEW_SECONDS);
        if !force_refresh && !expired {
            return Ok(Some(grant.access_token));
        }
        self.refresh_grant().await.map(Some)
    }

    async fn refresh_grant(&self) -> Result<String, OAuthError> {
        let _guard = self.refresh_lock.lock().await;
        let Some(grant) = self.load_grant()? else {
            return Err(OAuthError::AuthorizationRequired);
        };
        let Some(refresh_token) = grant.refresh_token.clone() else {
            return Err(OAuthError::Expired);
        };
        let mut scopes = Vec::new();
        let required_scopes = self
            .required_scopes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        for scope in grant
            .scopes
            .iter()
            .chain(self.config.scopes.iter())
            .chain(required_scopes.iter())
        {
            if !scopes.contains(scope) {
                scopes.push(scope.clone());
            }
        }
        let client = oauth_client(&self.config)?;
        let mut form = vec![
            ("grant_type", "refresh_token".to_string()),
            ("refresh_token", refresh_token.clone()),
            ("client_id", grant.client_id.clone()),
        ];
        if !scopes.is_empty() {
            form.push(("scope", scopes.join(" ")));
        }
        if let Some(secret) = &grant.client_secret {
            form.push(("client_secret", secret.clone()));
        }
        if let Some(resource) = &grant.resource {
            form.push(("resource", resource.clone()));
        }
        let value = post_form(
            &client,
            &grant.token_endpoint,
            &form,
            self.config.request_timeout,
        )
        .await?;
        let Tokens {
            access_token,
            refresh_token: new_refresh,
            expires_at,
            scope: token_scopes,
        } = Tokens::parse(&value)?;
        let updated = OAuthGrant {
            access_token,
            refresh_token: new_refresh.or(Some(refresh_token)),
            expires_at,
            scopes: if token_scopes.is_empty() {
                scopes
            } else {
                token_scopes
            },
            ..grant
        };
        self.store_grant(&updated)?;
        Ok(updated.access_token)
    }
}

impl TokenSource for OAuthTokenProvider {
    fn token(&self) -> futures_util::future::BoxFuture<'_, Result<Option<String>, String>> {
        Box::pin(async move {
            self.access_token(false)
                .await
                .map_err(|error| error.to_string())
        })
    }

    fn has_grant(&self) -> bool {
        self.cached().is_some()
    }

    fn refresh(
        &self,
        challenge: &str,
    ) -> futures_util::future::BoxFuture<'_, Result<Option<String>, String>> {
        let scopes = challenge_scopes(challenge);
        if !scopes.is_empty() {
            self.set_required_scopes(scopes);
        }
        Box::pin(async move {
            self.access_token(true)
                .await
                .map_err(|error| error.to_string())
        })
    }
}

impl std::fmt::Debug for OAuthTokenProvider {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OAuthTokenProvider")
            .field("server", &self.server)
            .field("has_grant", &self.cached().is_some())
            .finish()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OAuthPhase {
    Starting,
    WaitingBrowser,
    Exchanging,
    Committing,
    Authorized,
    Cancelled,
    Failed,
}

impl OAuthPhase {
    #[must_use]
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::WaitingBrowser => "waiting-browser",
            Self::Exchanging => "exchanging",
            Self::Committing => "committing",
            Self::Authorized => "authorized",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
        }
    }

    #[must_use]
    pub fn is_final(&self) -> bool {
        matches!(self, Self::Authorized | Self::Cancelled | Self::Failed)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OAuthAttempt {
    pub id: String,
    pub phase: OAuthPhase,
    pub authorization_url: Option<String>,
    pub last_error: Option<String>,
}

/// A redacted OAuth attempt view safe to expose to clients.
pub type OAuthAttemptView = OAuthAttempt;

impl OAuthAttempt {
    fn starting(id: String) -> Self {
        Self {
            id,
            phase: OAuthPhase::Starting,
            authorization_url: None,
            last_error: None,
        }
    }

    fn set(&mut self, phase: OAuthPhase) {
        self.phase = phase;
        self.authorization_url = None;
        if phase != OAuthPhase::Failed {
            self.last_error = None;
        }
    }

    fn fail(&mut self, error: &OAuthError) {
        self.phase = OAuthPhase::Failed;
        self.authorization_url = None;
        self.last_error = Some(aox_types::redact_secrets(&error.to_string()));
    }
}

pub(crate) struct OAuthFlow {
    pub attempt: watch::Receiver<OAuthAttempt>,
    pub cancel: CancellationToken,
    pub handle: tokio::task::JoinHandle<()>,
}

impl OAuthFlow {
    pub(crate) fn current(&self) -> OAuthAttempt {
        self.attempt.borrow().clone()
    }

    pub(crate) fn cancel(&self) {
        self.cancel.cancel();
    }
}

impl Drop for OAuthFlow {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.handle.abort();
    }
}

/// Start an explicit authorization attempt. Discovery, registration, and the
/// callback run in a background task; the returned receiver reports phases.
pub(crate) fn start_flow(
    server: String,
    server_url: String,
    mut config: OAuthConfig,
    store: OAuthStore,
    extra_scopes: Vec<String>,
) -> OAuthFlow {
    for scope in extra_scopes {
        if !config.scopes.contains(&scope) {
            config.scopes.push(scope);
        }
    }
    let id = Uuid::new_v4().to_string();
    let (tx, rx) = watch::channel(OAuthAttempt::starting(id.clone()));
    let cancel = CancellationToken::new();
    let handle = tokio::spawn(run_flow(
        id,
        server,
        server_url,
        config,
        store,
        tx,
        cancel.clone(),
    ));
    OAuthFlow {
        attempt: rx,
        cancel,
        handle,
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_flow(
    _id: String,
    server: String,
    server_url: String,
    mut config: OAuthConfig,
    store: OAuthStore,
    tx: watch::Sender<OAuthAttempt>,
    cancel: CancellationToken,
) {
    let result = run_flow_inner(server, server_url, &mut config, &store, &tx, &cancel).await;
    let mut attempt = tx.borrow().clone();
    match result {
        Ok(()) => attempt.set(OAuthPhase::Authorized),
        Err(_) if cancel.is_cancelled() => attempt.set(OAuthPhase::Cancelled),
        Err(error) => attempt.fail(&error),
    }
    let _ = tx.send(attempt);
}

async fn run_flow_inner(
    server: String,
    server_url: String,
    config: &mut OAuthConfig,
    store: &OAuthStore,
    tx: &watch::Sender<OAuthAttempt>,
    cancel: &CancellationToken,
) -> Result<(), OAuthError> {
    let client = oauth_client(config)?;
    let port = config.redirect_port.unwrap_or(0);
    let listener = TcpListener::bind(("127.0.0.1", port))
        .await
        .map_err(|error| OAuthError::Network(error.to_string()))?;
    let port = listener
        .local_addr()
        .map_err(|error| OAuthError::Network(error.to_string()))?
        .port();
    let redirect = format!("http://127.0.0.1:{port}/callback");

    let metadata = discover(&client, &server_url, config).await?;
    let (client_id, client_secret, registration_endpoint) = if let Some(client_id) =
        config.client_id.clone()
    {
        let secret = match &config.client_secret_env {
            Some(variable) => Some(
                crate::credentials::resolve_variable(variable)
                    .map_err(OAuthError::Invalid)?
                    .trim()
                    .to_string(),
            ),
            None => None,
        };
        (client_id, secret, metadata.registration_endpoint.clone())
    } else {
        let endpoint = metadata.registration_endpoint.clone().ok_or_else(|| {
                OAuthError::Invalid(
                    "the authorization server does not support dynamic client registration; set a client id"
                        .to_string(),
                )
            })?;
        let registration = register_client(&client, &endpoint, &redirect, config).await?;
        (
            registration.client_id,
            registration.client_secret,
            Some(endpoint),
        )
    };

    let verifier = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let challenge = pkce_challenge(&verifier);
    let state = Uuid::new_v4().to_string();
    let scopes = config.scopes.join(" ");
    let mut url = Url::parse(&metadata.authorization_endpoint)
        .map_err(|_| OAuthError::Invalid("invalid authorization endpoint".to_string()))?;
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("response_type", "code");
        query.append_pair("client_id", &client_id);
        query.append_pair("redirect_uri", &redirect);
        query.append_pair("code_challenge", &challenge);
        query.append_pair("code_challenge_method", "S256");
        query.append_pair("state", &state);
        if !scopes.is_empty() {
            query.append_pair("scope", &scopes);
        }
        if let Some(resource) = config.resource.as_deref().or(Some(server_url.as_str())) {
            query.append_pair("resource", resource);
        }
    }
    {
        let mut attempt = tx.borrow().clone();
        attempt.phase = OAuthPhase::WaitingBrowser;
        attempt.authorization_url = Some(url.to_string());
        attempt.last_error = None;
        let _ = tx.send(attempt);
    }

    let callback = tokio::select! {
        _ = cancel.cancelled() => return Err(OAuthError::AuthorizationRequired),
        _ = tokio::time::sleep(config.authorization_timeout) => {
            return Err(OAuthError::Network("authorization timed out".to_string()));
        }
        accepted = listener.accept() => accepted,
    };
    let (mut stream, _) = callback.map_err(|error| OAuthError::Network(error.to_string()))?;
    let mut buffer = vec![0u8; MAX_CALLBACK_REQUEST];
    let mut read = 0usize;
    let read_deadline = tokio::time::Instant::now() + config.request_timeout;
    loop {
        if read == buffer.len() {
            return Err(OAuthError::Invalid(
                "OAuth callback is too large".to_string(),
            ));
        }
        let remaining = read_deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(OAuthError::Network(
                "OAuth callback read timed out".to_string(),
            ));
        }
        let count = tokio::select! {
            _ = cancel.cancelled() => return Err(OAuthError::AuthorizationRequired),
            res = tokio::time::timeout(remaining, stream.read(&mut buffer[read..])) => {
                match res {
                    Ok(read_res) => read_res.map_err(|error| OAuthError::Network(error.to_string()))?,
                    Err(_) => {
                        return Err(OAuthError::Network(
                            "OAuth callback read timed out".to_string(),
                        ))
                    }
                }
            }
        };
        if count == 0 {
            break;
        }
        read += count;
        if buffer[..read]
            .windows(4)
            .any(|window| window == b"\r\n\r\n")
            || buffer[..read].windows(2).any(|window| window == b"\n\n")
        {
            break;
        }
    }
    let request = String::from_utf8_lossy(&buffer[..read]);
    let path = request
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .ok_or_else(|| OAuthError::Invalid("invalid OAuth callback".to_string()))?;
    let callback_url = Url::parse(&format!("http://127.0.0.1{path}"))
        .map_err(|_| OAuthError::Invalid("invalid OAuth callback".to_string()))?;
    let page_failed = callback_page(false);
    let page_ok = callback_page(true);
    if callback_url.path() != "/callback" {
        let _ = stream
            .write_all(
                format!(
                    "HTTP/1.1 404 Not Found\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    page_failed.len(),
                    page_failed
                )
                .as_bytes(),
            )
            .await;
        return Err(OAuthError::Invalid(
            "unexpected OAuth callback path".to_string(),
        ));
    }
    let mut code = None;
    let mut returned_state = None;
    let mut returned_issuer = None;
    let mut error = None;
    for (key, value) in callback_url.query_pairs() {
        match key.as_ref() {
            "code" => code = Some(value.into_owned()),
            "state" => returned_state = Some(value.into_owned()),
            "iss" => returned_issuer = Some(value.into_owned()),
            "error" => error = Some(value.into_owned()),
            _ => {}
        }
    }
    let callback_ok =
        error.is_none() && code.is_some() && returned_state.as_deref() == Some(state.as_str());
    let _ = stream
        .write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                if callback_ok { page_ok.len() } else { page_failed.len() },
                if callback_ok { &page_ok } else { &page_failed }
            )
            .as_bytes(),
        )
        .await;
    if let Some(error) = error {
        return Err(OAuthError::Server(aox_types::redact_secrets(&error)));
    }
    if returned_state.as_deref() != Some(state.as_str()) {
        return Err(OAuthError::Invalid(
            "OAuth callback state did not match".to_string(),
        ));
    }
    if let Some(issuer) = returned_issuer {
        if issuer != metadata.issuer {
            return Err(OAuthError::Invalid(
                "OAuth callback issuer did not match".to_string(),
            ));
        }
    }
    let code = code.ok_or_else(|| OAuthError::Invalid("OAuth callback has no code".to_string()))?;
    {
        let mut attempt = tx.borrow().clone();
        attempt.set(OAuthPhase::Exchanging);
        let _ = tx.send(attempt);
    }
    let mut form = vec![
        ("grant_type", "authorization_code".to_string()),
        ("code", code),
        ("redirect_uri", redirect),
        ("client_id", client_id.clone()),
        ("code_verifier", verifier),
    ];
    if let Some(secret) = &client_secret {
        form.push(("client_secret", secret.clone()));
    }
    if let Some(resource) = config.resource.as_deref().or(Some(server_url.as_str())) {
        form.push(("resource", resource.to_string()));
    }
    let value = post_form(
        &client,
        &metadata.token_endpoint,
        &form,
        config.request_timeout,
    )
    .await?;
    let Tokens {
        access_token,
        refresh_token,
        expires_at,
        scope: token_scopes,
    } = Tokens::parse(&value)?;
    {
        let mut attempt = tx.borrow().clone();
        attempt.set(OAuthPhase::Committing);
        let _ = tx.send(attempt);
    }
    let grant = OAuthGrant {
        server_url: server_url.clone(),
        issuer: metadata.issuer.clone(),
        client_id,
        client_secret,
        scopes: if token_scopes.is_empty() {
            config.scopes.clone()
        } else {
            token_scopes
        },
        resource: config.resource.clone().or(Some(server_url)),
        authorization_endpoint: metadata.authorization_endpoint,
        token_endpoint: metadata.token_endpoint,
        registration_endpoint,
        access_token,
        refresh_token,
        expires_at,
    };
    store.save(&server, &grant)?;
    Ok(())
}

#[derive(Clone, Debug)]
struct OAuthMetadata {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    registration_endpoint: Option<String>,
}

#[derive(Debug)]
struct ClientRegistration {
    client_id: String,
    client_secret: Option<String>,
}

#[derive(Debug)]
struct Tokens {
    access_token: String,
    refresh_token: Option<String>,
    expires_at: Option<i64>,
    scope: Vec<String>,
}

impl Tokens {
    fn parse(value: &serde_json::Value) -> Result<Self, OAuthError> {
        let access_token = value
            .get("access_token")
            .and_then(serde_json::Value::as_str)
            .filter(|token| !token.is_empty())
            .ok_or_else(|| OAuthError::Server("token response has no access token".to_string()))?
            .to_string();
        let refresh_token = value
            .get("refresh_token")
            .and_then(serde_json::Value::as_str)
            .filter(|token| !token.is_empty())
            .map(str::to_string);
        let expires_in = value
            .get("expires_in")
            .and_then(serde_json::Value::as_i64)
            .filter(|seconds| *seconds > 0);
        let scope = value
            .get("scope")
            .and_then(serde_json::Value::as_str)
            .map(|scope| {
                scope
                    .split_whitespace()
                    .filter(|scope| !scope.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        Ok(Self {
            access_token,
            refresh_token,
            expires_at: expires_in.map(|seconds| now_seconds() + seconds),
            scope,
        })
    }
}

async fn discover(
    client: &Client,
    server_url: &str,
    config: &OAuthConfig,
) -> Result<OAuthMetadata, OAuthError> {
    let server = validate_oauth_url(server_url).map_err(OAuthError::Invalid)?;
    let origin = scheme_host_port(&server);
    let authorization_base = match &config.authorization_server {
        Some(base) => validate_oauth_url(base).map_err(OAuthError::Invalid)?,
        None => match protected_resource_metadata(client, &server, config).await? {
            Some(servers) if !servers.is_empty() => {
                validate_oauth_url(&servers[0]).map_err(OAuthError::Invalid)?
            }
            _ => Url::parse(&origin).map_err(|error| OAuthError::Invalid(error.to_string()))?,
        },
    };
    let base = origin_of(&authorization_base);
    let auth_origin = scheme_host_port(&authorization_base);
    let auth_path = authorization_base.path().trim_matches('/');
    let mut candidates = Vec::new();
    if !auth_path.is_empty() {
        candidates.push(format!(
            "{auth_origin}/.well-known/oauth-authorization-server/{auth_path}"
        ));
        candidates.push(format!(
            "{auth_origin}/.well-known/openid-configuration/{auth_path}"
        ));
        candidates.push(format!("{base}/.well-known/openid-configuration"));
        candidates.push(format!("{base}/.well-known/oauth-authorization-server"));
    }
    candidates.push(format!(
        "{auth_origin}/.well-known/oauth-authorization-server"
    ));
    candidates.push(format!("{auth_origin}/.well-known/openid-configuration"));
    if origin != auth_origin {
        candidates.push(format!("{origin}/.well-known/oauth-authorization-server"));
    }
    let mut last = None;
    for candidate in candidates {
        match get_json(client, &candidate, config.request_timeout).await {
            Ok(value) => {
                let issuer = value
                    .get("issuer")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or(base.as_str())
                    .to_string();
                let authorization_endpoint = value
                    .get("authorization_endpoint")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| {
                        OAuthError::Server(
                            "authorization metadata has no authorization endpoint".to_string(),
                        )
                    })?;
                let token_endpoint = value
                    .get("token_endpoint")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| {
                        OAuthError::Server(
                            "authorization metadata has no token endpoint".to_string(),
                        )
                    })?;
                validate_oauth_url(authorization_endpoint).map_err(OAuthError::Invalid)?;
                validate_oauth_url(token_endpoint).map_err(OAuthError::Invalid)?;
                let registration_endpoint = value
                    .get("registration_endpoint")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string);
                return Ok(OAuthMetadata {
                    issuer,
                    authorization_endpoint: authorization_endpoint.to_string(),
                    token_endpoint: token_endpoint.to_string(),
                    registration_endpoint,
                });
            }
            Err(error) => last = Some(error),
        }
    }
    Err(last.unwrap_or_else(|| {
        OAuthError::Server("no OAuth authorization metadata was found".to_string())
    }))
}

async fn protected_resource_metadata(
    client: &Client,
    server: &Url,
    config: &OAuthConfig,
) -> Result<Option<Vec<String>>, OAuthError> {
    let origin = scheme_host_port(server);
    let path = server.path().trim_matches('/');
    let mut candidates = vec![format!("{origin}/.well-known/oauth-protected-resource")];
    if !path.is_empty() {
        candidates.push(format!(
            "{origin}/.well-known/oauth-protected-resource/{path}"
        ));
    }
    for candidate in candidates {
        if let Ok(value) = get_json(client, &candidate, config.request_timeout).await {
            let servers = value
                .get("authorization_servers")
                .and_then(serde_json::Value::as_array)
                .map(|servers| {
                    servers
                        .iter()
                        .filter_map(serde_json::Value::as_str)
                        .map(str::to_string)
                        .collect()
                });
            return Ok(servers);
        }
    }
    Ok(None)
}

async fn register_client(
    client: &Client,
    endpoint: &str,
    redirect: &str,
    config: &OAuthConfig,
) -> Result<ClientRegistration, OAuthError> {
    validate_oauth_url(endpoint).map_err(OAuthError::Invalid)?;
    let body = serde_json::json!({
        "client_name": "AOX",
        "redirect_uris": [redirect],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
        "scope": config.scopes.join(" "),
    });
    let response = client
        .post(endpoint)
        .timeout(config.request_timeout)
        .header(ACCEPT, "application/json")
        .header(CONTENT_TYPE, "application/json")
        .json(&body)
        .send()
        .await
        .map_err(|error| OAuthError::Network(safe_network(&error)))?;
    let status = response.status();
    let text = bounded_text(response).await?;
    if !status.is_success() {
        return Err(OAuthError::Server(format!(
            "client registration failed with HTTP {status}: {}",
            aox_types::redact_secrets(&text)
        )));
    }
    let value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|_| OAuthError::Server("invalid client registration response".to_string()))?;
    let client_id = value
        .get("client_id")
        .and_then(serde_json::Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| OAuthError::Server("registration response has no client id".to_string()))?
        .to_string();
    let client_secret = value
        .get("client_secret")
        .and_then(serde_json::Value::as_str)
        .filter(|secret| !secret.is_empty())
        .map(str::to_string);
    Ok(ClientRegistration {
        client_id,
        client_secret,
    })
}

async fn get_json(
    client: &Client,
    url: &str,
    timeout: Duration,
) -> Result<serde_json::Value, OAuthError> {
    validate_oauth_url(url).map_err(OAuthError::Invalid)?;
    let response = client
        .get(url)
        .timeout(timeout)
        .header(ACCEPT, "application/json")
        .send()
        .await
        .map_err(|error| OAuthError::Network(safe_network(&error)))?;
    let status = response.status();
    let text = bounded_text(response).await?;
    if !status.is_success() {
        return Err(OAuthError::Server(format!("HTTP {status} for {url}")));
    }
    serde_json::from_str(&text).map_err(|_| OAuthError::Server(format!("invalid JSON from {url}")))
}

async fn post_form(
    client: &Client,
    endpoint: &str,
    form: &[(&str, String)],
    timeout: Duration,
) -> Result<serde_json::Value, OAuthError> {
    validate_oauth_url(endpoint).map_err(OAuthError::Invalid)?;
    let body = form
        .iter()
        .map(|(key, value)| format!("{}={}", key, urlencode(value)))
        .collect::<Vec<_>>()
        .join("&");
    let response = client
        .post(endpoint)
        .timeout(timeout)
        .header(ACCEPT, "application/json")
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .map_err(|error| OAuthError::Network(safe_network(&error)))?;
    let status = response.status();
    let text = bounded_text(response).await?;
    if !status.is_success() {
        return Err(OAuthError::Server(format!(
            "token request failed with HTTP {status}: {}",
            aox_types::redact_secrets(&text)
        )));
    }
    serde_json::from_str(&text)
        .map_err(|_| OAuthError::Server("invalid token response".to_string()))
}

async fn bounded_text(mut response: reqwest::Response) -> Result<String, OAuthError> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| OAuthError::Network(safe_network(&error)))?
    {
        if bytes.len().saturating_add(chunk.len()) > MAX_OAUTH_BODY {
            return Err(OAuthError::Server(
                "OAuth response is too large".to_string(),
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn oauth_client(config: &OAuthConfig) -> Result<Client, OAuthError> {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(config.request_timeout)
        .build()
        .map_err(|error| OAuthError::Network(safe_network(&error)))
}

fn scheme_host_port(url: &Url) -> String {
    let mut origin = url.clone();
    origin.set_path("");
    origin.set_query(None);
    origin.set_fragment(None);
    origin.to_string().trim_end_matches('/').to_string()
}

fn origin_of(url: &Url) -> String {
    let mut origin = url.clone();
    origin.set_query(None);
    origin.set_fragment(None);
    let path = origin.path().trim_end_matches('/').to_string();
    origin.set_path(&path);
    origin.to_string().trim_end_matches('/').to_string()
}

fn pkce_challenge(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest)
}

fn urlencode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                encoded.push(byte as char)
            }
            b' ' => encoded.push_str("%20"),
            other => encoded.push_str(&format!("%{other:02X}")),
        }
    }
    encoded
}

fn safe_network(error: &reqwest::Error) -> String {
    if error.is_timeout() {
        "OAuth request timed out".to_string()
    } else if error.is_connect() {
        "OAuth connection failed".to_string()
    } else {
        "OAuth request failed".to_string()
    }
}

fn now_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or_default()
}

fn callback_page(success: bool) -> String {
    let (title, message) = if success {
        (
            "Authorized",
            "Authorization received. You can close this page and return to AOX.",
        )
    } else {
        (
            "Not authorized",
            "Authorization was not completed. Return to AOX and try again.",
        )
    };
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>{title}</title></head><body><h1>{title}</h1><p>{message}</p></body></html>"
    )
}

/// Extract scopes from a `WWW-Authenticate` challenge without trusting other text.
#[must_use]
pub fn challenge_scopes(challenge: &str) -> Vec<String> {
    let lower = challenge.to_ascii_lowercase();
    let Some(index) = lower.find("scope=") else {
        return Vec::new();
    };
    let rest = &challenge[index + "scope=".len()..];
    let rest = rest.strip_prefix('"').unwrap_or(rest);
    let end = rest.find('"').unwrap_or(rest.len());
    rest[..end]
        .split_whitespace()
        .filter(|scope| {
            !scope.is_empty() && scope.len() <= 256 && !scope.chars().any(char::is_control)
        })
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_challenge_is_s256_base64url() {
        // RFC 7636 appendix B.
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn oauth_urls_require_https_or_loopback() {
        assert!(validate_oauth_url("https://example.com/auth").is_ok());
        assert!(validate_oauth_url("http://127.0.0.1:8080/auth").is_ok());
        assert!(validate_oauth_url("http://localhost:8080/auth").is_ok());
        assert!(validate_oauth_url("http://example.com/auth").is_err());
        assert!(validate_oauth_url("https://user:secret@example.com").is_err());
    }

    #[test]
    fn challenge_scopes_are_bounded() {
        assert_eq!(
            challenge_scopes("Bearer error=\"insufficient_scope\", scope=\"read write\""),
            vec!["read".to_string(), "write".to_string()]
        );
        assert!(challenge_scopes("Bearer realm=\"mcp\"").is_empty());
    }

    fn grant(access_token: &str) -> OAuthGrant {
        OAuthGrant {
            server_url: "https://example.com/mcp".to_string(),
            issuer: "https://example.com".to_string(),
            client_id: "client".to_string(),
            client_secret: None,
            scopes: vec!["read".to_string()],
            resource: Some("https://example.com/mcp".to_string()),
            authorization_endpoint: "https://example.com/auth".to_string(),
            token_endpoint: "https://example.com/token".to_string(),
            registration_endpoint: None,
            access_token: access_token.to_string(),
            refresh_token: Some("refresh".to_string()),
            expires_at: Some(1),
        }
    }

    #[test]
    fn the_store_round_trips_and_rejects_a_corrupt_file() {
        let temp = tempfile::TempDir::new().unwrap();
        let path = temp.path().join("credentials.bin");
        {
            let store = OAuthStore::new(&path);
            store.save("server", &grant("access")).unwrap();
            assert_eq!(
                store.read("server").unwrap().unwrap().access_token,
                "access"
            );
        }
        let reopened = OAuthStore::new(&path);
        assert_eq!(
            reopened.read("server").unwrap().unwrap().access_token,
            "access"
        );
        if cfg!(windows) {
            let raw = std::fs::read(&path).unwrap();
            assert!(!raw.windows(6).any(|window| window == b"access"));
        }
        reopened.clear("server").unwrap();
        assert!(reopened.read("server").unwrap().is_none());

        std::fs::write(&path, b"not a credential store").unwrap();
        assert!(matches!(
            OAuthStore::new(&path).read("server"),
            Err(OAuthError::Store(_))
        ));
    }

    #[test]
    fn legacy_plaintext_grants_migrate_into_the_credential_store() {
        let temp = tempfile::TempDir::new().unwrap();
        let legacy = temp.path().join("mcp-oauth.json");
        let document = serde_json::json!({
            "version": 1,
            "servers": {"fixture": serde_json::to_value(grant("legacy-access")).unwrap()}
        });
        std::fs::write(&legacy, document.to_string()).unwrap();
        let store = OAuthStore::new(temp.path().join("credentials.bin"));
        migrate_legacy_store(&store, &legacy);
        assert!(!legacy.exists());
        assert_eq!(
            store.read("fixture").unwrap().unwrap().access_token,
            "legacy-access"
        );
    }
}

#[cfg(test)]
mod refresh_tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn an_expired_grant_refreshes_and_persists() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "access_token": "two",
                "expires_in": 3600
            })))
            .mount(&server)
            .await;
        let temp = tempfile::TempDir::new().unwrap();
        let store = OAuthStore::new(temp.path().join("oauth.json"));
        store
            .save(
                "fixture",
                &OAuthGrant {
                    server_url: "https://example.com/mcp".to_string(),
                    issuer: "https://example.com".to_string(),
                    client_id: "client".to_string(),
                    client_secret: None,
                    scopes: Vec::new(),
                    resource: Some("https://example.com/mcp".to_string()),
                    authorization_endpoint: "https://example.com/auth".to_string(),
                    token_endpoint: format!("{}/token", server.uri()),
                    registration_endpoint: None,
                    access_token: "one".to_string(),
                    refresh_token: Some("refresh".to_string()),
                    expires_at: Some(now_seconds() - 10),
                },
            )
            .unwrap();
        let provider = OAuthTokenProvider::new(
            store.clone(),
            "fixture".to_string(),
            "https://example.com/mcp".to_string(),
            OAuthConfig::default(),
        )
        .unwrap();
        let token = provider.token().await.unwrap();
        assert_eq!(token.as_deref(), Some("two"));
        let saved = store.read("fixture").unwrap().unwrap();
        assert_eq!(saved.access_token, "two");
        assert_eq!(saved.refresh_token.as_deref(), Some("refresh"));
        let requests = server.received_requests().await.unwrap();
        let body = String::from_utf8_lossy(&requests[0].body);
        assert!(body.contains("grant_type=refresh_token"));
        assert!(body.contains("refresh_token=refresh"));
    }

    #[tokio::test]
    async fn refresh_preserves_step_up_scopes_and_origin_preserves_issuer_path() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "access_token": "stepped-up",
                "expires_in": 3600
            })))
            .mount(&server)
            .await;
        let temp = tempfile::TempDir::new().unwrap();
        let store = OAuthStore::new(temp.path().join("oauth.json"));
        store
            .save(
                "fixture",
                &OAuthGrant {
                    server_url: "https://example.com/mcp".to_string(),
                    issuer: "https://example.com/tenants/acme".to_string(),
                    client_id: "client".to_string(),
                    client_secret: None,
                    scopes: vec!["read".to_string()],
                    resource: Some("https://example.com/mcp".to_string()),
                    authorization_endpoint: "https://example.com/tenants/acme/auth".to_string(),
                    token_endpoint: format!("{}/token", server.uri()),
                    registration_endpoint: None,
                    access_token: "one".to_string(),
                    refresh_token: Some("refresh".to_string()),
                    expires_at: Some(now_seconds() + 3600),
                },
            )
            .unwrap();
        let provider = OAuthTokenProvider::new(
            store.clone(),
            "fixture".to_string(),
            "https://example.com/mcp".to_string(),
            OAuthConfig::default(),
        )
        .unwrap();
        let token = provider
            .refresh("Bearer error=\"insufficient_scope\", scope=\"write admin\"")
            .await
            .unwrap();
        assert_eq!(token.as_deref(), Some("stepped-up"));
        let saved = store.read("fixture").unwrap().unwrap();
        assert_eq!(saved.scopes, vec!["read", "write", "admin"]);
        let requests = server.received_requests().await.unwrap();
        let body = String::from_utf8_lossy(&requests[0].body);
        assert!(body.contains("scope=read%20write%20admin"), "{body}");

        let url = Url::parse("https://auth.example.com/tenants/acme/").unwrap();
        assert_eq!(origin_of(&url), "https://auth.example.com/tenants/acme");
    }
}
