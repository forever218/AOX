//! Provider/model catalog views built from the authorized configuration plan.
//!
//! The catalog is a read-only projection: it contains no secrets and no
//! adapter handles. Runtime routing resolves the same plan, so the TUI and a
//! future GUI never build a second provider list.

use aox_config::{CatalogPlan, ModelDefinition, ProviderAuth, ProviderDefinition};
use aox_credentials::{CredentialInfo, CredentialProvider, CredentialRef};
use aox_types::{
    model_info, model_price, ModelPrice, ModelSelection, DEFAULT_CONTEXT_WINDOW,
    DEFAULT_MAX_OUTPUT_TOKENS,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderStatus {
    #[default]
    Ready,
    CredentialMissing,
    Invalid,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelStatus {
    #[default]
    Available,
    Unverified,
    Unavailable,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelSource {
    #[default]
    Config,
    Builtin,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelPriceView {
    pub input: f64,
    pub output: f64,
    pub cache_write: f64,
    pub cache_read: f64,
}

impl From<ModelPrice> for ModelPriceView {
    fn from(price: ModelPrice) -> Self {
        Self {
            input: price.input_per_million,
            output: price.output_per_million,
            cache_write: price.cache_write_per_million,
            cache_read: price.cache_read_per_million,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelView {
    pub key: String,
    pub model: String,
    pub display_name: String,
    pub context_window: u64,
    pub max_output_tokens: u32,
    pub image_input: bool,
    pub reasoning_efforts: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_reasoning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<ModelPriceView>,
    pub status: ModelStatus,
    pub source: ModelSource,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProviderView {
    pub id: String,
    pub display_name: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    pub auth: ProviderAuth,
    pub status: ProviderStatus,
    pub credential: CredentialInfo,
    pub models: Vec<ModelView>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogFailure {
    pub provider: String,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ProviderCatalogView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<ModelSelection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<ModelSelection>,
    pub providers: Vec<ProviderView>,
    pub failures: Vec<CatalogFailure>,
}

impl ProviderCatalogView {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.providers.is_empty()
    }

    #[must_use]
    pub fn model(&self, selection: &ModelSelection) -> Option<&ModelView> {
        self.providers
            .iter()
            .find(|provider| provider.id == selection.provider)?
            .models
            .iter()
            .find(|model| model.key == selection.model)
    }

    #[must_use]
    pub fn available(&self, selection: &ModelSelection) -> bool {
        self.model(selection)
            .is_some_and(|model| model.status != ModelStatus::Unavailable)
    }
}

#[must_use]
pub fn build_catalog(
    plan: &CatalogPlan,
    credentials: &dyn CredentialProvider,
) -> ProviderCatalogView {
    let mut failures = Vec::new();
    let mut providers = Vec::new();
    for (id, definition) in &plan.providers {
        let (credential, status) = credential_status(id, definition, credentials, &mut failures);
        let models = definition
            .models
            .iter()
            .map(|(key, model)| {
                let status = if status == ProviderStatus::Ready {
                    model_status(model)
                } else {
                    ModelStatus::Unavailable
                };
                model_view(key, model, status)
            })
            .collect();
        providers.push(ProviderView {
            id: id.clone(),
            display_name: display_name(id, definition),
            kind: definition.kind.clone(),
            base_url: definition.base_url.clone(),
            auth: definition.auth,
            status,
            credential,
            models,
        });
    }
    ProviderCatalogView {
        default: Some(selection(&plan.default)),
        fallback: plan.fallback.as_ref().map(selection),
        providers,
        failures,
    }
}

fn selection(route: &aox_config::RouteSelectionConfig) -> ModelSelection {
    ModelSelection {
        provider: route.provider.clone(),
        model: route.model.clone(),
        reasoning_effort: route.reasoning_effort.clone(),
    }
}

fn credential_status(
    id: &str,
    provider: &ProviderDefinition,
    credentials: &dyn CredentialProvider,
    failures: &mut Vec<CatalogFailure>,
) -> (CredentialInfo, ProviderStatus) {
    if provider.auth == ProviderAuth::None {
        return (
            CredentialInfo {
                configured: true,
                source: None,
                writable: false,
                masked: None,
            },
            ProviderStatus::Ready,
        );
    }
    if provider.auth == ProviderAuth::Oauth || provider.kind == "anthropic-oauth" {
        if let Ok(key) = aox_credentials::CredentialKey::new("aox-oauth", id) {
            match credentials.describe_record(&key) {
                Ok(info) if info.configured => {
                    return (
                        CredentialInfo {
                            configured: true,
                            source: Some(aox_credentials::CredentialSource::Stored),
                            writable: info.writable,
                            masked: None,
                        },
                        ProviderStatus::Ready,
                    );
                }
                Ok(_) => {}
                Err(error) => {
                    failures.push(CatalogFailure {
                        provider: id.to_string(),
                        message: format!("OAuth grant lookup failed: {error}"),
                    });
                    return (CredentialInfo::default(), ProviderStatus::Invalid);
                }
            }
        }
    }
    if provider.kind == "bedrock" && provider.credential.is_none() {
        if let Some(info) = resolve_first_credential(
            credentials,
            &["AWS_BEARER_TOKEN_BEDROCK", "AWS_ACCESS_KEY_ID"],
        ) {
            return (info, ProviderStatus::Ready);
        }
        return (CredentialInfo::default(), ProviderStatus::CredentialMissing);
    }
    if provider.kind == "vertex" && provider.credential.is_none() {
        if let Some(info) = resolve_first_credential(
            credentials,
            &["VERTEX_ACCESS_TOKEN", "GOOGLE_CLOUD_ACCESS_TOKEN"],
        ) {
            return (info, ProviderStatus::Ready);
        }
        return (CredentialInfo::default(), ProviderStatus::CredentialMissing);
    }
    let reference = provider
        .credential
        .clone()
        .or_else(|| default_credential(&provider.kind));
    let Some(reference) = reference else {
        return (CredentialInfo::default(), ProviderStatus::CredentialMissing);
    };
    let Ok(reference) = CredentialRef::new(reference) else {
        failures.push(CatalogFailure {
            provider: id.to_string(),
            message: "invalid credential reference".to_string(),
        });
        return (CredentialInfo::default(), ProviderStatus::Invalid);
    };
    match credentials.describe(&reference) {
        Ok(info) if info.configured => (info, ProviderStatus::Ready),
        Ok(info) => (info, ProviderStatus::CredentialMissing),
        Err(error) => {
            failures.push(CatalogFailure {
                provider: id.to_string(),
                message: format!("credential lookup failed: {error}"),
            });
            (CredentialInfo::default(), ProviderStatus::Invalid)
        }
    }
}

fn resolve_first_credential(
    credentials: &dyn CredentialProvider,
    names: &[&str],
) -> Option<CredentialInfo> {
    for name in names {
        if let Ok(reference) = CredentialRef::new(*name) {
            if let Ok(info) = credentials.describe(&reference) {
                if info.configured {
                    return Some(info);
                }
            }
        }
    }
    None
}

pub(crate) fn default_credential(kind: &str) -> Option<String> {
    match kind {
        "anthropic" => Some("ANTHROPIC_API_KEY".to_string()),
        "anthropic-oauth" => Some("ANTHROPIC_OAUTH_TOKEN".to_string()),
        "bedrock" => Some("AWS_BEARER_TOKEN_BEDROCK".to_string()),
        "vertex" => Some("VERTEX_ACCESS_TOKEN".to_string()),
        "openai" | "openai-compatible" => Some("OPENAI_API_KEY".to_string()),
        _ => None,
    }
}

fn display_name(id: &str, provider: &ProviderDefinition) -> String {
    provider
        .display_name
        .clone()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| id.to_string())
}

fn model_view(key: &str, definition: &ModelDefinition, status: ModelStatus) -> ModelView {
    let info = model_info(&definition.model);
    let context_window = definition
        .context_window
        .or_else(|| info.map(|info| info.context_window))
        .unwrap_or(DEFAULT_CONTEXT_WINDOW);
    let max_output_tokens = definition
        .max_output_tokens
        .or_else(|| info.map(|info| info.max_output_tokens))
        .unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS);
    let image_input = definition
        .image_input
        .or_else(|| info.map(|info| info.image_input))
        .unwrap_or(true);
    let reasoning_efforts = if definition.reasoning_efforts.is_empty() {
        info.map_or_else(Vec::new, |info| {
            info.reasoning_efforts
                .iter()
                .map(|effort| (*effort).to_string())
                .collect()
        })
    } else {
        definition.reasoning_efforts.clone()
    };
    let default_reasoning = definition
        .default_reasoning
        .clone()
        .or_else(|| info.and_then(|info| info.default_reasoning.map(str::to_string)));
    let price = definition
        .price
        .map(|price| ModelPriceView {
            input: price.input,
            output: price.output,
            cache_write: price.cache_write,
            cache_read: price.cache_read,
        })
        .or_else(|| model_price(&definition.model).map(ModelPriceView::from));
    let source = if info.is_some() {
        ModelSource::Builtin
    } else {
        ModelSource::Config
    };
    ModelView {
        key: key.to_string(),
        model: definition.model.clone(),
        display_name: definition
            .display_name
            .clone()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| key.to_string()),
        context_window,
        max_output_tokens,
        image_input,
        reasoning_efforts,
        default_reasoning,
        price,
        status,
        source,
    }
}

fn model_status(definition: &ModelDefinition) -> ModelStatus {
    if model_info(&definition.model).is_some() {
        ModelStatus::Available
    } else {
        ModelStatus::Unverified
    }
}

/// Resolves one plan route to the runtime descriptor without reading secrets.
#[must_use]
pub fn route_for(
    plan: &CatalogPlan,
    selection: &aox_config::RouteSelectionConfig,
    configured_effort: Option<&str>,
) -> Option<aox_agent::ActiveRoute> {
    let provider = plan.providers.get(&selection.provider)?;
    let model = provider.models.get(&selection.model)?;
    let info = model_info(&model.model);
    let context_window = model
        .context_window
        .or_else(|| info.map(|info| info.context_window))
        .unwrap_or(DEFAULT_CONTEXT_WINDOW);
    let max_output_tokens = model
        .max_output_tokens
        .or_else(|| info.map(|info| info.max_output_tokens))
        .unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS);
    let image_input = model
        .image_input
        .or_else(|| info.map(|info| info.image_input))
        .unwrap_or(true);
    let default_effort = model
        .default_reasoning
        .clone()
        .or_else(|| info.and_then(|info| info.default_reasoning.map(str::to_string)));
    let price = model
        .price
        .map(|price| ModelPrice {
            input_per_million: price.input,
            output_per_million: price.output,
            cache_write_per_million: price.cache_write,
            cache_read_per_million: price.cache_read,
        })
        .or_else(|| model_price(&model.model));
    Some(aox_agent::ActiveRoute {
        provider_id: selection.provider.clone(),
        provider_kind: provider.kind.clone(),
        model_key: selection.model.clone(),
        upstream_model: model.model.clone(),
        context_window,
        max_output_tokens,
        image_input,
        reasoning_effort: selection
            .reasoning_effort
            .clone()
            .or_else(|| configured_effort.map(str::to_string))
            .or(default_effort),
        price,
    })
}

/// Reports whether a provider has the credential its definition requires.
pub fn provider_ready(
    plan: &CatalogPlan,
    id: &str,
    credentials: &dyn CredentialProvider,
) -> Result<bool, String> {
    let Some(provider) = plan.providers.get(id) else {
        return Err("provider is not configured".to_string());
    };
    if provider.auth == ProviderAuth::None {
        return Ok(true);
    }
    if provider.auth == ProviderAuth::Oauth || provider.kind == "anthropic-oauth" {
        if let Ok(key) = aox_credentials::CredentialKey::new("aox-oauth", id) {
            if let Ok(info) = credentials.describe_record(&key) {
                if info.configured {
                    return Ok(true);
                }
            }
        }
    }
    if provider.kind == "bedrock" && provider.credential.is_none() {
        return Ok(resolve_first_credential(
            credentials,
            &["AWS_BEARER_TOKEN_BEDROCK", "AWS_ACCESS_KEY_ID"],
        )
        .is_some());
    }
    if provider.kind == "vertex" && provider.credential.is_none() {
        return Ok(resolve_first_credential(
            credentials,
            &["VERTEX_ACCESS_TOKEN", "GOOGLE_CLOUD_ACCESS_TOKEN"],
        )
        .is_some());
    }
    let Some(reference) = provider
        .credential
        .clone()
        .or_else(|| default_credential(&provider.kind))
    else {
        return Ok(false);
    };
    let reference = CredentialRef::new(reference)
        .map_err(|error| format!("invalid credential reference: {error}"))?;
    credentials
        .describe(&reference)
        .map(|info| info.configured)
        .map_err(|error| format!("credential lookup failed: {error}"))
}

/// Builds a catalog from an explicit plan for tests and embedding hosts.
pub fn catalog_from_config(
    config: &aox_config::AoxConfig,
    credentials: &dyn CredentialProvider,
) -> Result<ProviderCatalogView, aox_config::ConfigError> {
    let plan = aox_config::resolve_catalog(config)?;
    Ok(build_catalog(&plan, credentials))
}

/// Normalizes a user-supplied provider endpoint by trimming trailing slashes
/// and stripping accidental request-path suffixes such as `/v1/messages` or
/// `/chat/completions`.
#[must_use]
pub fn normalize_provider_base_url(kind: &str, raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let lowered = trimmed.to_ascii_lowercase();
    let stripped = if matches!(kind, "anthropic" | "anthropic-oauth") {
        lowered
            .strip_suffix("/v1/messages")
            .or_else(|| lowered.strip_suffix("/messages"))
            .map(|prefix| &trimmed[..prefix.len()])
            .unwrap_or(trimmed)
    } else {
        lowered
            .strip_suffix("/chat/completions")
            .or_else(|| lowered.strip_suffix("/responses"))
            .or_else(|| lowered.strip_suffix("/completions"))
            .map(|prefix| &trimmed[..prefix.len()])
            .unwrap_or(trimmed)
    };
    let normalized = stripped.trim_end_matches('/');
    (!normalized.is_empty()).then(|| normalized.to_string())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScannedModelView {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_input: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasoning_efforts: Vec<String>,
}

fn model_scan_urls(kind: &str, base_url: Option<&str>) -> Vec<String> {
    let is_anthropic = matches!(kind, "anthropic" | "anthropic-oauth");
    let default_base = if is_anthropic {
        "https://api.anthropic.com"
    } else {
        "https://api.openai.com/v1"
    };
    let base =
        normalize_provider_base_url(kind, base_url).unwrap_or_else(|| default_base.to_string());
    let base = base.trim_end_matches('/');
    if base.ends_with("/v1") {
        vec![format!("{base}/models")]
    } else {
        vec![format!("{base}/v1/models"), format!("{base}/models")]
    }
}

fn parse_scanned_models(body: &str) -> Result<Vec<ScannedModelView>, String> {
    let value: serde_json::Value =
        serde_json::from_str(body).map_err(|error| format!("invalid models response: {error}"))?;
    let items = if let Some(arr) = value.as_array() {
        arr
    } else if let Some(arr) = value.get("data").and_then(serde_json::Value::as_array) {
        arr
    } else if let Some(arr) = value.get("models").and_then(serde_json::Value::as_array) {
        arr
    } else {
        return Err("models endpoint did not return a model list".to_string());
    };

    let mut seen = std::collections::BTreeSet::new();
    let mut models = Vec::new();
    for item in items {
        let Some(id) = item
            .get("id")
            .or_else(|| item.get("name"))
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        let id = id.strip_prefix("models/").unwrap_or(id);
        if !seen.insert(id.to_string()) {
            continue;
        }
        let info = model_info(id);
        let display_name = item
            .get("display_name")
            .or_else(|| item.get("displayName"))
            .or_else(|| item.get("name"))
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty() && *name != id)
            .map(ToString::to_string);
        let context_window = item
            .get("context_window")
            .or_else(|| item.get("context_length"))
            .or_else(|| item.get("max_input_tokens"))
            .or_else(|| item.get("input_token_limit"))
            .and_then(serde_json::Value::as_u64)
            .filter(|&v| v > 0)
            .or_else(|| info.map(|meta| meta.context_window));
        let max_output_tokens = item
            .get("max_output_tokens")
            .or_else(|| item.get("max_completion_tokens"))
            .or_else(|| item.get("output_token_limit"))
            .and_then(serde_json::Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .filter(|&v| v > 0)
            .or_else(|| info.map(|meta| meta.max_output_tokens));
        let image_input =
            parse_image_capability(item).or_else(|| info.map(|meta| meta.image_input));
        let reasoning_efforts = parse_reasoning_efforts(item).unwrap_or_else(|| {
            info.map_or_else(Vec::new, |meta| {
                meta.reasoning_efforts
                    .iter()
                    .map(|effort| (*effort).to_string())
                    .collect()
            })
        });
        models.push(ScannedModelView {
            id: id.to_string(),
            display_name,
            context_window,
            max_output_tokens,
            image_input,
            reasoning_efforts,
        });
    }
    models.sort_by(|left, right| left.id.cmp(&right.id));
    Ok(models)
}

fn parse_image_capability(item: &serde_json::Value) -> Option<bool> {
    let inputs = item
        .pointer("/modalities/input")
        .or_else(|| item.pointer("/architecture/input_modalities"))
        .and_then(serde_json::Value::as_array)?;
    Some(inputs.iter().any(|entry| {
        entry
            .as_str()
            .is_some_and(|value| value.eq_ignore_ascii_case("image"))
    }))
}

fn parse_reasoning_efforts(item: &serde_json::Value) -> Option<Vec<String>> {
    let levels = item
        .get("reasoning_levels")
        .or_else(|| item.get("reasoning_efforts"))
        .and_then(serde_json::Value::as_array)?;
    let mut out = Vec::new();
    for entry in levels {
        let Some(raw) = entry.as_str() else {
            continue;
        };
        let normalized = match raw.trim().to_ascii_lowercase().as_str() {
            "low" => "low",
            "medium" => "medium",
            "high" => "high",
            "xhigh" | "extra" => "xhigh",
            "max" => "max",
            _ => continue,
        };
        if !out.iter().any(|existing| existing == normalized) {
            out.push(normalized.to_string());
        }
    }
    (!out.is_empty()).then_some(out)
}

/// Scans an Anthropic or OpenAI-compatible provider `/models` endpoint without
/// modifying any saved configuration.
pub fn scan_provider_models(
    kind: &str,
    base_url: Option<&str>,
    api_key: Option<&str>,
) -> Result<Vec<ScannedModelView>, String> {
    let is_anthropic = matches!(kind, "anthropic" | "anthropic-oauth");
    let key = api_key.map(str::trim).filter(|value| !value.is_empty());
    let urls = model_scan_urls(kind, base_url);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("runtime error: {error}"))?;
    runtime.block_on(async {
        let client = reqwest::Client::builder()
            .user_agent(format!("aox/{}", env!("CARGO_PKG_VERSION")))
            .timeout(std::time::Duration::from_secs(12))
            .build()
            .map_err(|error| format!("http client error: {error}"))?;
        let mut last_error = String::new();
        for (url_index, url) in urls.iter().enumerate() {
            let auth_modes: &[bool] = if is_anthropic && key.is_some() {
                &[false, true]
            } else {
                &[true]
            };
            for &use_bearer in auth_modes {
                let mut request = client.get(url);
                if is_anthropic {
                    request = request.header("anthropic-version", "2023-06-01");
                    if let Some(secret) = key {
                        request = if use_bearer {
                            request.bearer_auth(secret)
                        } else {
                            request.header("x-api-key", secret)
                        };
                    }
                } else if let Some(secret) = key {
                    request = request.bearer_auth(secret);
                }
                let response = match request.send().await {
                    Ok(response) => response,
                    Err(error) => {
                        last_error = format!("connection failed: {error}");
                        break;
                    }
                };
                let status = response.status();
                let body = response.text().await.unwrap_or_default();
                if status.is_success() {
                    return parse_scanned_models(&body);
                }
                let snippet = aox_types::redact_secrets(&body)
                    .chars()
                    .take(200)
                    .collect::<String>();
                last_error = format!("HTTP {}: {snippet}", status.as_u16());
                if is_anthropic
                    && !use_bearer
                    && matches!(
                        status,
                        reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN
                    )
                {
                    continue;
                }
                if status == reqwest::StatusCode::NOT_FOUND && url_index + 1 < urls.len() {
                    break;
                }
                return Err(aox_types::redact_secrets(&last_error));
            }
        }
        Err(aox_types::redact_secrets(&last_error))
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use aox_config::{ProviderDefinition, RouteSelectionConfig};

    #[derive(Debug)]
    struct EmptyCredentials;

    impl CredentialProvider for EmptyCredentials {
        fn resolve(
            &self,
            _reference: &CredentialRef,
        ) -> Result<Option<aox_credentials::ResolvedCredential>, aox_credentials::CredentialError>
        {
            Ok(None)
        }

        fn describe(
            &self,
            _reference: &CredentialRef,
        ) -> Result<CredentialInfo, aox_credentials::CredentialError> {
            Ok(CredentialInfo::default())
        }

        fn set(
            &self,
            _reference: &CredentialRef,
            _value: &str,
        ) -> Result<(), aox_credentials::CredentialError> {
            Ok(())
        }

        fn unset(
            &self,
            _reference: &CredentialRef,
        ) -> Result<(), aox_credentials::CredentialError> {
            Ok(())
        }

        fn read_record(
            &self,
            _key: &aox_credentials::CredentialKey,
        ) -> Result<Option<aox_credentials::CredentialRecord>, aox_credentials::CredentialError>
        {
            Ok(None)
        }

        fn describe_record(
            &self,
            _key: &aox_credentials::CredentialKey,
        ) -> Result<aox_credentials::CredentialRecordInfo, aox_credentials::CredentialError>
        {
            Ok(aox_credentials::CredentialRecordInfo::default())
        }

        fn list_records(
            &self,
        ) -> Result<Vec<aox_credentials::CredentialRecordEntry>, aox_credentials::CredentialError>
        {
            Ok(Vec::new())
        }

        fn modify_record(
            &self,
            _key: &aox_credentials::CredentialKey,
            _mutate: &mut aox_credentials::RecordMutation<'_>,
        ) -> Result<Option<aox_credentials::CredentialRecord>, aox_credentials::CredentialError>
        {
            Ok(None)
        }

        fn delete_record(
            &self,
            _key: &aox_credentials::CredentialKey,
        ) -> Result<(), aox_credentials::CredentialError> {
            Ok(())
        }
    }

    fn plan() -> CatalogPlan {
        let mut providers = BTreeMap::new();
        providers.insert(
            "work".to_string(),
            ProviderDefinition {
                kind: "anthropic".to_string(),
                display_name: Some("Work".to_string()),
                auth: ProviderAuth::None,
                credential: None,
                base_url: None,
                region: None,
                project_id: None,
                oauth: None,
                headers: BTreeMap::new(),
                request_timeout_ms: None,
                models: BTreeMap::from([(
                    "sonnet".to_string(),
                    ModelDefinition {
                        model: "claude-sonnet-5-5".to_string(),
                        display_name: Some("Sonnet".to_string()),
                        context_window: Some(200_000),
                        max_output_tokens: Some(16_000),
                        image_input: Some(true),
                        reasoning_efforts: vec!["low".to_string(), "high".to_string()],
                        default_reasoning: Some("low".to_string()),
                        price: None,
                        tags: Vec::new(),
                    },
                )]),
            },
        );
        CatalogPlan {
            providers,
            default: RouteSelectionConfig {
                provider: "work".to_string(),
                model: "sonnet".to_string(),
                reasoning_effort: Some("low".to_string()),
            },
            fallback: None,
            legacy: false,
        }
    }

    #[test]
    fn catalog_reports_models_and_capabilities_without_secrets() {
        let catalog = build_catalog(&plan(), &EmptyCredentials);
        assert_eq!(catalog.providers.len(), 1);
        let provider = &catalog.providers[0];
        assert_eq!(provider.status, ProviderStatus::Ready);
        assert_eq!(provider.models[0].context_window, 200_000);
        assert_eq!(provider.models[0].display_name, "Sonnet");
        assert_eq!(catalog.default.as_ref().unwrap().model, "sonnet");
        assert!(catalog.available(catalog.default.as_ref().unwrap()));
    }

    #[test]
    fn missing_credentials_are_a_typed_provider_state() {
        let mut plan = plan();
        plan.providers.get_mut("work").unwrap().auth = ProviderAuth::Credential;
        plan.providers.get_mut("work").unwrap().credential = Some("WORK_KEY".to_string());
        let catalog = build_catalog(&plan, &EmptyCredentials);
        assert_eq!(
            catalog.providers[0].status,
            ProviderStatus::CredentialMissing
        );
        assert_eq!(
            catalog.providers[0].models[0].status,
            ModelStatus::Unavailable
        );
        assert!(!catalog.available(catalog.default.as_ref().unwrap()));
    }

    #[test]
    fn normalize_base_url_and_scan_parser_handle_proxy_models_payload() {
        assert_eq!(
            normalize_provider_base_url("anthropic", Some(" http://127.0.0.1:3425/v1/messages/ ")),
            Some("http://127.0.0.1:3425".to_string())
        );
        assert_eq!(
            normalize_provider_base_url(
                "openai",
                Some("https://api.example.com/v1/chat/completions")
            ),
            Some("https://api.example.com/v1".to_string())
        );
        assert_eq!(
            model_scan_urls("anthropic", Some("http://127.0.0.1:3425")),
            vec![
                "http://127.0.0.1:3425/v1/models".to_string(),
                "http://127.0.0.1:3425/models".to_string()
            ]
        );
        assert_eq!(
            model_scan_urls("openai", Some("https://api.example.com/v1")),
            vec!["https://api.example.com/v1/models".to_string()]
        );

        let payload = r#"{
            "data": [
                {
                    "id": "auto/deepseek-v4.1-flash-1017",
                    "display_name": "DeepSeek V4.1 Flash 1017",
                    "context_window": 1000000,
                    "max_output_tokens": 131072,
                    "modalities": { "input": ["text", "image"] },
                    "reasoning_levels": ["none", "low", "high", "max"]
                }
            ]
        }"#;
        let models = parse_scanned_models(payload).unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "auto/deepseek-v4.1-flash-1017");
        assert_eq!(models[0].context_window, Some(1_000_000));
        assert_eq!(models[0].max_output_tokens, Some(131_072));
        assert_eq!(models[0].image_input, Some(true));
        assert_eq!(
            models[0].reasoning_efforts,
            vec!["low".to_string(), "high".to_string(), "max".to_string()]
        );
    }
}
