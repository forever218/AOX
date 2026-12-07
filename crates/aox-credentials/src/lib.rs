//! Credential references, secure local storage, and record storage.
//!
//! Configuration names secrets through [`CredentialRef`] values and
//! `${credential:NAME}` placeholders; values resolve from the encrypted local
//! store first, then the process environment, then the project and home
//! `.env` files. Values never appear in Debug output, errors, or views.
#![forbid(unsafe_code)]

mod local;
mod platform;

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::sync::{Arc, RwLock};

pub use local::{default_home, default_path, LocalCredentialStore};

const MAX_REFERENCE_LEN: usize = 128;
const MAX_KEY_PART_LEN: usize = 64;
const MAX_VALUE_LEN: usize = 256 * 1024;
const REDACTED: &str = "[REDACTED]";

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CredentialError {
    #[error("invalid credential reference: {0}")]
    InvalidReference(String),
    #[error("invalid credential key: {0}")]
    InvalidKey(String),
    #[error("credential {0} is not configured")]
    Unconfigured(String),
    #[error("empty credential values cannot be stored")]
    EmptyValue,
    #[error("credential value is too large")]
    ValueTooLarge,
    #[error("credential value contains a NUL byte")]
    ValueHasNul,
    #[error("invalid credential record: {0}")]
    InvalidRecord(String),
    #[error("credential store is locked: {0}")]
    Lock(String),
    #[error("credential store error: {0}")]
    Io(String),
    #[error("credential store is corrupt: {0}")]
    Corrupt(String),
    #[error("credential storage is not available on this platform")]
    Unsupported,
}

/// One credential name, written as a POSIX-style environment-variable name.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CredentialRef(String);

impl CredentialRef {
    pub fn new(name: impl Into<String>) -> Result<Self, CredentialError> {
        let name = name.into();
        let mut characters = name.chars();
        let valid = !name.is_empty()
            && name.len() <= MAX_REFERENCE_LEN
            && characters
                .next()
                .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
            && characters.all(|character| character.is_ascii_alphanumeric() || character == '_');
        if !valid {
            return Err(CredentialError::InvalidReference(name));
        }
        Ok(Self(name))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for CredentialRef {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_tuple("CredentialRef")
            .field(&self.0)
            .finish()
    }
}

impl fmt::Display for CredentialRef {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// A credential record address: `<owner>/<id>`.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CredentialKey {
    owner: String,
    id: String,
}

impl CredentialKey {
    pub fn new(owner: impl Into<String>, id: impl Into<String>) -> Result<Self, CredentialError> {
        let owner = owner.into();
        let id = id.into();
        if !valid_key_part(&owner) || !valid_key_part(&id) {
            return Err(CredentialError::InvalidKey(format!("{owner}/{id}")));
        }
        Ok(Self { owner, id })
    }

    pub fn parse(value: &str) -> Result<Self, CredentialError> {
        let Some((owner, id)) = value.split_once('/') else {
            return Err(CredentialError::InvalidKey(value.to_string()));
        };
        if id.contains('/') {
            return Err(CredentialError::InvalidKey(value.to_string()));
        }
        Self::new(owner, id)
    }

    #[must_use]
    pub fn owner(&self) -> &str {
        &self.owner
    }

    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }
}

fn valid_key_part(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_KEY_PART_LEN
        && value.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.')
        })
}

impl fmt::Display for CredentialKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}/{}", self.owner, self.id)
    }
}

impl fmt::Debug for CredentialKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_tuple("CredentialKey")
            .field(&self.to_string())
            .finish()
    }
}

/// A secret value that prints as `REDACTED` everywhere.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretString(String);

impl SecretString {
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl Drop for SecretString {
    fn drop(&mut self) {
        let cap = self.0.capacity();
        if cap > 0 {
            self.0.clear();
            let zeros = "\0".repeat(cap);
            self.0.push_str(&zeros);
            std::hint::black_box(self.0.as_bytes());
            self.0.clear();
        }
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SecretString([REDACTED])")
    }
}

impl fmt::Display for SecretString {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(REDACTED)
    }
}

/// The layer that supplied a resolved reference.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CredentialSource {
    Stored,
    Env,
    ProjectEnv,
    UserEnv,
}

impl CredentialSource {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stored => "stored",
            Self::Env => "env",
            Self::ProjectEnv => "project-env",
            Self::UserEnv => "user-env",
        }
    }
}

impl fmt::Display for CredentialSource {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct ResolvedCredential {
    pub value: SecretString,
    pub source: CredentialSource,
}

impl fmt::Debug for ResolvedCredential {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ResolvedCredential")
            .field("source", &self.source)
            .field("value", &REDACTED)
            .finish()
    }
}

/// Configuration facts for one reference; never the full value.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CredentialInfo {
    pub configured: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<CredentialSource>,
    pub writable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub masked: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RecordKind {
    ApiKey,
    Grant,
}

impl RecordKind {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ApiKey => "api-key",
            Self::Grant => "grant",
        }
    }
}

/// One stored record owned by a plugin or subsystem. The payload is kept
/// verbatim and is never printed.
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialRecord {
    pub kind: RecordKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

impl CredentialRecord {
    #[must_use]
    pub fn grant(payload: serde_json::Value) -> Self {
        Self {
            kind: RecordKind::Grant,
            payload: Some(payload),
            env: BTreeMap::new(),
        }
    }

    pub(crate) fn validate(&self) -> Result<(), CredentialError> {
        match self.kind {
            RecordKind::Grant => {
                if !self
                    .payload
                    .as_ref()
                    .is_some_and(serde_json::Value::is_object)
                {
                    return Err(CredentialError::InvalidRecord(
                        "a grant record needs an object payload".to_string(),
                    ));
                }
                if !self.env.is_empty() {
                    return Err(CredentialError::InvalidRecord(
                        "a grant record cannot carry environment values".to_string(),
                    ));
                }
            }
            RecordKind::ApiKey => {
                if self.payload.is_some() {
                    return Err(CredentialError::InvalidRecord(
                        "an api-key record cannot carry a payload".to_string(),
                    ));
                }
            }
        }
        for (name, value) in &self.env {
            CredentialRef::new(name.clone())?;
            if value.is_empty() || value.contains('\0') {
                return Err(CredentialError::InvalidRecord(format!(
                    "invalid value for environment name {name}"
                )));
            }
        }
        if let Some(payload) = &self.payload {
            let size = serde_json::to_vec(payload)
                .map_err(|error| CredentialError::InvalidRecord(error.to_string()))?
                .len();
            if size > MAX_VALUE_LEN {
                return Err(CredentialError::ValueTooLarge);
            }
        }
        Ok(())
    }
}

impl fmt::Debug for CredentialRecord {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CredentialRecord")
            .field("kind", &self.kind)
            .field("payload", &self.payload.as_ref().map(|_| REDACTED))
            .field("env_keys", &self.env.keys().collect::<Vec<_>>())
            .finish()
    }
}

/// Structured OAuth bearer grant persisted inside a [`RecordKind::Grant`] record.
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OAuthTokenGrant {
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    /// Expiration timestamp in Unix epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_type: Option<String>,
}

impl OAuthTokenGrant {
    #[must_use]
    pub fn is_expiring(&self, now_ms: u64, skew_ms: u64) -> bool {
        self.expires_at_ms
            .is_some_and(|expires_at| expires_at <= now_ms.saturating_add(skew_ms))
    }

    pub fn from_record(record: &CredentialRecord) -> Result<Self, CredentialError> {
        let payload = record.payload.as_ref().ok_or_else(|| {
            CredentialError::InvalidRecord("oauth grant record is missing payload".to_string())
        })?;
        serde_json::from_value(payload.clone()).map_err(|error| {
            CredentialError::InvalidRecord(format!("invalid oauth grant: {error}"))
        })
    }

    pub fn to_record(&self) -> Result<CredentialRecord, CredentialError> {
        let payload = serde_json::to_value(self).map_err(|error| {
            CredentialError::InvalidRecord(format!("failed to encode oauth grant: {error}"))
        })?;
        Ok(CredentialRecord::grant(payload))
    }
}

impl fmt::Debug for OAuthTokenGrant {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OAuthTokenGrant")
            .field("access_token", &REDACTED)
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| REDACTED),
            )
            .field("expires_at_ms", &self.expires_at_ms)
            .field("token_url", &self.token_url)
            .field("client_id", &self.client_id)
            .field("scopes", &self.scopes)
            .field("token_type", &self.token_type)
            .finish()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CredentialRecordInfo {
    pub configured: bool,
    pub kind: Option<RecordKind>,
    pub writable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CredentialRecordEntry {
    pub key: CredentialKey,
    pub kind: RecordKind,
}

/// A serialized record mutation callback.
pub type RecordMutation<'a> =
    dyn FnMut(Option<&CredentialRecord>) -> Result<Option<CredentialRecord>, CredentialError> + 'a;

/// The credential seam. Resolution is per call so a rotated value reaches the
/// next consumer without restarting the process.
pub trait CredentialProvider: Send + Sync + fmt::Debug {
    fn resolve(
        &self,
        reference: &CredentialRef,
    ) -> Result<Option<ResolvedCredential>, CredentialError>;
    fn describe(&self, reference: &CredentialRef) -> Result<CredentialInfo, CredentialError>;
    fn set(&self, reference: &CredentialRef, value: &str) -> Result<(), CredentialError>;
    fn unset(&self, reference: &CredentialRef) -> Result<(), CredentialError>;
    fn read_record(&self, key: &CredentialKey)
        -> Result<Option<CredentialRecord>, CredentialError>;
    fn describe_record(&self, key: &CredentialKey)
        -> Result<CredentialRecordInfo, CredentialError>;
    fn list_records(&self) -> Result<Vec<CredentialRecordEntry>, CredentialError>;
    /// Serialized read-modify-write. Returning `None` leaves the record as is.
    fn modify_record(
        &self,
        key: &CredentialKey,
        mutate: &mut RecordMutation<'_>,
    ) -> Result<Option<CredentialRecord>, CredentialError>;
    fn delete_record(&self, key: &CredentialKey) -> Result<(), CredentialError>;
    /// Refreshes or clears the workspace `.env` fallback layer after trust
    /// checks or working-directory changes.
    fn refresh_project_env(&self, _workspace: Option<&Path>) {}
}

pub type SharedCredentials = Arc<dyn CredentialProvider>;

/// Returns a fresh local credential store handle without caching project `.env`.
#[must_use]
pub fn default_provider() -> SharedCredentials {
    Arc::new(LocalCredentialStore::default_local())
}

/// Expands every `${credential:NAME}` placeholder. A missing or empty
/// reference fails the whole value closed.
pub fn expand_references(
    input: &str,
    provider: &dyn CredentialProvider,
) -> Result<String, CredentialError> {
    const OPEN: &str = "${credential:";
    if !input.contains(OPEN) {
        return Ok(input.to_string());
    }
    let mut output = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find(OPEN) {
        output.push_str(&rest[..start]);
        let after = &rest[start + OPEN.len()..];
        let Some(end) = after.find('}') else {
            return Err(CredentialError::InvalidReference(
                "unterminated credential placeholder".to_string(),
            ));
        };
        let reference = CredentialRef::new(&after[..end])?;
        let Some(resolved) = provider.resolve(&reference)? else {
            return Err(CredentialError::Unconfigured(reference.to_string()));
        };
        let value = resolved.value.expose();
        if value.contains('\0') {
            return Err(CredentialError::ValueHasNul);
        }
        if value.is_empty() {
            return Err(CredentialError::Unconfigured(reference.to_string()));
        }
        output.push_str(value);
        rest = &after[end + 1..];
    }
    output.push_str(rest);
    Ok(output)
}

/// A preview that keeps an identifier and a bounded prefix/suffix only when at
/// least eight key characters stay hidden; otherwise the whole value is masked.
#[must_use]
pub fn mask_secret(value: &str) -> String {
    let characters: Vec<char> = value.chars().collect();
    let split = characters
        .iter()
        .position(|character| matches!(character, '-' | '_'));
    let (identifier, key) = match split {
        Some(index) if index > 0 => (
            characters[..=index].iter().collect::<String>(),
            characters[index + 1..].to_vec(),
        ),
        _ => (String::new(), characters),
    };
    if key.len() >= 17 {
        let prefix: String = key[..5].iter().collect();
        let suffix: String = key[key.len() - 4..].iter().collect();
        format!("{identifier}{prefix}...{suffix}")
    } else {
        "********".to_string()
    }
}

fn validate_value(value: &str) -> Result<(), CredentialError> {
    if value.is_empty() {
        return Err(CredentialError::EmptyValue);
    }
    if value.len() > MAX_VALUE_LEN {
        return Err(CredentialError::ValueTooLarge);
    }
    if value.contains('\0') {
        return Err(CredentialError::ValueHasNul);
    }
    Ok(())
}

/// An in-memory provider used by tests and embedding code.
#[derive(Default)]
pub struct MemoryCredentialStore {
    state: RwLock<MemoryState>,
}

#[derive(Default)]
struct MemoryState {
    refs: BTreeMap<String, String>,
    records: BTreeMap<String, CredentialRecord>,
}

impl MemoryCredentialStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, MemoryState> {
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write(&self) -> std::sync::RwLockWriteGuard<'_, MemoryState> {
        self.state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl fmt::Debug for MemoryCredentialStore {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.read();
        formatter
            .debug_struct("MemoryCredentialStore")
            .field("refs", &state.refs.keys().collect::<Vec<_>>())
            .field("records", &state.records.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl CredentialProvider for MemoryCredentialStore {
    fn resolve(
        &self,
        reference: &CredentialRef,
    ) -> Result<Option<ResolvedCredential>, CredentialError> {
        let state = self.read();
        Ok(state
            .refs
            .get(reference.as_str())
            .map(|value| ResolvedCredential {
                value: SecretString::new(value.clone()),
                source: CredentialSource::Stored,
            }))
    }

    fn describe(&self, reference: &CredentialRef) -> Result<CredentialInfo, CredentialError> {
        let state = self.read();
        Ok(match state.refs.get(reference.as_str()) {
            Some(value) => CredentialInfo {
                configured: true,
                source: Some(CredentialSource::Stored),
                writable: true,
                masked: Some(mask_secret(value)),
            },
            None => CredentialInfo::default(),
        })
    }

    fn set(&self, reference: &CredentialRef, value: &str) -> Result<(), CredentialError> {
        validate_value(value)?;
        self.write()
            .refs
            .insert(reference.as_str().to_string(), value.to_string());
        Ok(())
    }

    fn unset(&self, reference: &CredentialRef) -> Result<(), CredentialError> {
        self.write().refs.remove(reference.as_str());
        Ok(())
    }

    fn read_record(
        &self,
        key: &CredentialKey,
    ) -> Result<Option<CredentialRecord>, CredentialError> {
        Ok(self.read().records.get(&key.to_string()).cloned())
    }

    fn describe_record(
        &self,
        key: &CredentialKey,
    ) -> Result<CredentialRecordInfo, CredentialError> {
        let state = self.read();
        Ok(match state.records.get(&key.to_string()) {
            Some(record) => CredentialRecordInfo {
                configured: true,
                kind: Some(record.kind),
                writable: true,
            },
            None => CredentialRecordInfo::default(),
        })
    }

    fn list_records(&self) -> Result<Vec<CredentialRecordEntry>, CredentialError> {
        Ok(self
            .read()
            .records
            .iter()
            .filter_map(|(key, record)| {
                CredentialKey::parse(key)
                    .ok()
                    .map(|key| CredentialRecordEntry {
                        key,
                        kind: record.kind,
                    })
            })
            .collect())
    }

    fn modify_record(
        &self,
        key: &CredentialKey,
        mutate: &mut RecordMutation<'_>,
    ) -> Result<Option<CredentialRecord>, CredentialError> {
        let current = self.read().records.get(&key.to_string()).cloned();
        let next = mutate(current.as_ref())?;
        let mut state = self.write();
        match next {
            Some(record) => {
                record.validate()?;
                state.records.insert(key.to_string(), record.clone());
                Ok(Some(record))
            }
            None => Ok(current),
        }
    }

    fn delete_record(&self, key: &CredentialKey) -> Result<(), CredentialError> {
        self.write().records.remove(&key.to_string());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reference(name: &str) -> CredentialRef {
        CredentialRef::new(name).unwrap()
    }

    #[test]
    fn references_and_keys_validate_their_grammar() {
        assert!(CredentialRef::new("OPENAI_API_KEY").is_ok());
        assert!(CredentialRef::new("_private").is_ok());
        assert!(CredentialRef::new("").is_err());
        assert!(CredentialRef::new("1KEY").is_err());
        assert!(CredentialRef::new("with-dash").is_err());
        assert!(CredentialRef::new("x".repeat(129)).is_err());

        assert!(CredentialKey::new("mcp-oauth", "server_1").is_ok());
        assert!(CredentialKey::parse("owner/id").is_ok());
        assert!(CredentialKey::parse("missing").is_err());
        assert!(CredentialKey::parse("a/b/c").is_err());
        assert!(CredentialKey::new("", "id").is_err());
    }

    #[test]
    fn secret_values_never_print() {
        let secret = SecretString::new("sk-live-secret");
        assert_eq!(format!("{secret:?}"), "SecretString([REDACTED])");
        assert_eq!(secret.to_string(), REDACTED);
        let resolved = ResolvedCredential {
            value: secret,
            source: CredentialSource::Stored,
        };
        assert!(!format!("{resolved:?}").contains("sk-live-secret"));
        let record = CredentialRecord::grant(serde_json::json!({"access_token": "secret"}));
        assert!(!format!("{record:?}").contains("secret"));
        let info = CredentialInfo {
            configured: true,
            source: Some(CredentialSource::Stored),
            writable: true,
            masked: Some(mask_secret("sk-abcdefghijklmnopqrstuvwxyz")),
        };
        let json = serde_json::to_string(&info).unwrap();
        assert!(!json.contains("abcdefghijklmnopqrstuvwxyz"));
    }

    #[test]
    fn masking_keeps_a_bounded_preview_or_hides_everything() {
        assert_eq!(
            mask_secret("sk-abcdefghijklmnopqrstuvwxyz"),
            "sk-abcde...wxyz"
        );
        assert_eq!(mask_secret("abcdefghijklmnopqrstuvwxyz"), "abcde...wxyz");
        assert_eq!(mask_secret("sk-short"), "********");
        assert_eq!(mask_secret("abcdefghijklmnop"), "********");
        assert_eq!(mask_secret(""), "********");
    }

    #[test]
    fn expansion_replaces_every_reference_and_fails_closed() {
        let store = MemoryCredentialStore::new();
        store.set(&reference("TOKEN_A"), "one").unwrap();
        store.set(&reference("TOKEN_B"), "two").unwrap();
        assert_eq!(
            expand_references("x ${credential:TOKEN_A} ${credential:TOKEN_B} y", &store).unwrap(),
            "x one two y"
        );
        assert_eq!(expand_references("plain", &store).unwrap(), "plain");
        assert!(matches!(
            expand_references("${credential:MISSING}", &store),
            Err(CredentialError::Unconfigured(name)) if name == "MISSING"
        ));
        assert!(expand_references("${credential:TOKEN_A", &store).is_err());
        assert!(expand_references("${credential:bad-name}", &store).is_err());
        assert!(expand_references("${other:TOKEN_A}", &store).unwrap() == "${other:TOKEN_A}");
    }

    #[test]
    fn memory_records_round_trip_and_reject_invalid_shapes() {
        let store = MemoryCredentialStore::new();
        let key = CredentialKey::parse("aox-mcp/server").unwrap();
        let record = CredentialRecord::grant(serde_json::json!({"access_token": "a"}));
        let saved = store
            .modify_record(&key, &mut |_| Ok(Some(record.clone())))
            .unwrap();
        assert_eq!(saved, Some(record.clone()));
        assert_eq!(store.read_record(&key).unwrap(), Some(record));
        assert_eq!(store.list_records().unwrap().len(), 1);
        assert!(store
            .modify_record(&key, &mut |_| {
                Ok(Some(CredentialRecord {
                    kind: RecordKind::Grant,
                    payload: None,
                    env: BTreeMap::new(),
                }))
            })
            .is_err());
        store.delete_record(&key).unwrap();
        assert!(store.read_record(&key).unwrap().is_none());
    }

    #[test]
    fn empty_stored_values_are_refused() {
        let store = MemoryCredentialStore::new();
        assert!(matches!(
            store.set(&reference("EMPTY"), ""),
            Err(CredentialError::EmptyValue)
        ));
        assert!(matches!(
            store.set(&reference("NUL"), "a\0b"),
            Err(CredentialError::ValueHasNul)
        ));
    }
}
