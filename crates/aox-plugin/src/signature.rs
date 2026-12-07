//! Ed25519 publisher identity and signature verification for plugin markets.

use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use serde::{Deserialize, Serialize};

use crate::market::{MarketIndex, MarketPolicy, MarketVersion};
use crate::PluginError;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TrustedPublisherKey {
    pub key_id: String,
    pub publisher: String,
    /// Base64-encoded 32-byte raw Ed25519 public key.
    pub public_key: String,
    #[serde(default)]
    pub revoked: bool,
}

/// Deterministic Ed25519 signer over 32-byte seeds, primarily used by tests and
/// offline fixture generators.
pub struct Ed25519Signer {
    pair: Ed25519KeyPair,
}

impl Ed25519Signer {
    pub fn from_seed(seed: &[u8; 32]) -> Result<Self, PluginError> {
        let pair = Ed25519KeyPair::from_seed_unchecked(seed).map_err(|error| {
            PluginError::Install(format!("invalid Ed25519 publisher key seed: {error}"))
        })?;
        Ok(Self { pair })
    }

    #[must_use]
    pub fn public_key_base64(&self) -> String {
        STANDARD.encode(self.pair.public_key().as_ref())
    }

    #[must_use]
    pub fn sign_base64(&self, message: &[u8]) -> String {
        STANDARD.encode(self.pair.sign(message).as_ref())
    }
}

pub fn decode_base64_bytes(encoded: &str) -> Result<Vec<u8>, PluginError> {
    let trimmed = encoded.trim();
    STANDARD
        .decode(trimmed)
        .or_else(|_| URL_SAFE_NO_PAD.decode(trimmed))
        .map_err(|error| PluginError::Install(format!("invalid base64 key/signature: {error}")))
}

pub fn verify_ed25519(
    public_key_b64: &str,
    message: &[u8],
    signature_b64: &str,
) -> Result<(), PluginError> {
    let pk = decode_base64_bytes(public_key_b64)?;
    let sig = decode_base64_bytes(signature_b64)?;
    UnparsedPublicKey::new(&ED25519, &pk)
        .verify(message, &sig)
        .map_err(|_| PluginError::Install("invalid Ed25519 publisher signature".to_string()))
}

pub fn canonical_index_bytes(index: &MarketIndex) -> Result<Vec<u8>, PluginError> {
    let mut unsigned = index.clone();
    unsigned.signature = None;
    serde_json::to_vec(&unsigned)
        .map_err(|error| PluginError::Install(format!("cannot encode index payload: {error}")))
}

#[must_use]
pub fn canonical_version_bytes(id: &str, version: &MarketVersion) -> Vec<u8> {
    let mut files = version.files.clone();
    files.sort();
    let mut dependencies = version
        .dependencies
        .iter()
        .map(|dep| (&dep.id, &dep.version))
        .collect::<Vec<_>>();
    dependencies.sort();
    let deps_json = serde_json::to_string(&dependencies).unwrap_or_else(|_| "[]".to_string());
    let config_json =
        serde_json::to_string(&version.user_config).unwrap_or_else(|_| "{}".to_string());
    format!(
        "aox-plugin:release:v1\n{id}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n",
        version.version,
        version.path,
        version.publisher.as_deref().unwrap_or(""),
        version.key_id.as_deref().unwrap_or(""),
        version.manifest_sha256.as_deref().unwrap_or(""),
        version.entrypoint_sha256.as_deref().unwrap_or(""),
        version.tree_sha256.as_deref().unwrap_or(""),
        files.join(","),
        deps_json,
        config_json,
    )
    .into_bytes()
}

pub fn sign_market_index(
    index: &mut MarketIndex,
    publisher: impl Into<String>,
    key_id: impl Into<String>,
    signer: &Ed25519Signer,
) -> Result<(), PluginError> {
    index.publisher = Some(publisher.into());
    index.key_id = Some(key_id.into());
    index.signature = None;
    let payload = canonical_index_bytes(index)?;
    index.signature = Some(signer.sign_base64(&payload));
    Ok(())
}

pub fn sign_market_version(
    id: &str,
    version: &mut MarketVersion,
    publisher: impl Into<String>,
    key_id: impl Into<String>,
    signer: &Ed25519Signer,
) {
    version.publisher = Some(publisher.into());
    version.key_id = Some(key_id.into());
    let payload = canonical_version_bytes(id, version);
    version.signature = Some(signer.sign_base64(&payload));
}

pub(crate) fn verify_signed_payload(
    subject: &str,
    publisher: Option<&str>,
    key_id: Option<&str>,
    signature: Option<&str>,
    message: &[u8],
    policy: &MarketPolicy,
) -> Result<(), PluginError> {
    let required = policy.require_signature || (policy.strict && !policy.trusted_keys.is_empty());
    let Some(signature) = signature.map(str::trim).filter(|sig| !sig.is_empty()) else {
        if required {
            return Err(PluginError::Install(format!(
                "{subject} requires a valid publisher signature"
            )));
        }
        return Ok(());
    };

    let publisher = publisher
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| PluginError::Install(format!("{subject} signature is missing publisher")))?;
    let key_id = key_id
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| PluginError::Install(format!("{subject} signature is missing key_id")))?;

    if !policy.allowed_publishers.is_empty()
        && !policy
            .allowed_publishers
            .iter()
            .any(|allowed| allowed == publisher)
    {
        return Err(PluginError::Install(format!(
            "{subject} publisher `{publisher}` is not in allowed_publishers"
        )));
    }

    let key = policy
        .trusted_keys
        .iter()
        .find(|entry| entry.key_id == key_id && entry.publisher == publisher)
        .ok_or_else(|| {
            PluginError::Install(format!(
                "{subject} key `{key_id}` for publisher `{publisher}` is not trusted"
            ))
        })?;
    if key.revoked {
        return Err(PluginError::Install(format!(
            "{subject} publisher key `{key_id}` has been revoked"
        )));
    }

    verify_ed25519(&key.public_key, message, signature).map_err(|_| {
        PluginError::Install(format!("{subject} Ed25519 signature verification failed"))
    })
}
