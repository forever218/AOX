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

pub(crate) fn default_credential(kind: &str) -> Option<String> {
    match kind {
        "anthropic" => Some("ANTHROPIC_API_KEY".to_string()),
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
        .unwrap_or(false);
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
        .unwrap_or(false);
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
}
