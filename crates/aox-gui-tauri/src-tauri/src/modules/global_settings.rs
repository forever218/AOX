use std::collections::BTreeMap;

use aox_api::{ProviderCatalogView, ScannedModelView};
use aox_config::{AoxConfig, ConfigSources, ModelConfigPatch, ProviderAuth, ProviderConfigPatch};
use aox_credentials::CredentialRef;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize)]
pub struct ModelInput {
    pub key: Option<String>,
    pub model: String,
    pub display_name: Option<String>,
    pub context_window: Option<u64>,
    pub max_output_tokens: Option<u32>,
    pub image_input: Option<bool>,
    pub reasoning_efforts: Option<Vec<String>>,
    pub default_reasoning: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct AgentDefaultsView {
    pub max_steps: u32,
    pub max_retries: u32,
    pub idle_timeout_ms: u64,
    pub system_prompt: Option<String>,
    pub compaction_enabled: bool,
    pub compaction_trigger_tokens: Option<u64>,
    pub compaction_retain_percent: u8,
    pub compaction_max_summary_tokens: u32,
}

#[derive(Clone, Debug, Deserialize)]
pub struct AgentDefaultsInput {
    pub max_steps: u32,
    pub max_retries: u32,
    pub idle_timeout_ms: u64,
    pub system_prompt: Option<String>,
    pub compaction_enabled: bool,
    pub compaction_trigger_tokens: Option<u64>,
    pub compaction_retain_percent: u8,
    pub compaction_max_summary_tokens: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct McpConfigView {
    pub name: String,
    pub enabled: bool,
    pub command: String,
    pub url: Option<String>,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

fn user_config_path() -> Result<std::path::PathBuf, String> {
    aox_config::default_user_config_path()
        .ok_or_else(|| "no user config path is available".to_string())
}

fn load_global_config() -> Result<AoxConfig, String> {
    let user = aox_config::default_user_config_path().filter(|path| path.exists());
    let sources = ConfigSources {
        user,
        environment: std::env::vars().collect(),
        ..ConfigSources::default()
    };
    AoxConfig::load(&sources)
        .map(|(config, _)| config)
        .map_err(|error| error.to_string())
}

fn catalog(config: &AoxConfig) -> Result<ProviderCatalogView, String> {
    let credentials = aox_credentials::default_provider();
    aox_api::catalog_from_config(config, credentials.as_ref()).map_err(|error| error.to_string())
}

fn default_credential(kind: &str) -> Option<String> {
    match kind {
        "anthropic" => Some("ANTHROPIC_API_KEY".to_string()),
        "anthropic-oauth" => Some("ANTHROPIC_OAUTH_TOKEN".to_string()),
        "bedrock" => Some("AWS_BEARER_TOKEN_BEDROCK".to_string()),
        "vertex" => Some("VERTEX_ACCESS_TOKEN".to_string()),
        "openai" | "openai-compatible" => Some("OPENAI_API_KEY".to_string()),
        _ => None,
    }
}

fn credential_reference(config: &AoxConfig, provider_id: &str) -> Result<CredentialRef, String> {
    let plan = aox_config::resolve_catalog(config).map_err(|error| error.to_string())?;
    let provider = plan
        .providers
        .get(provider_id)
        .ok_or_else(|| format!("unknown provider: {provider_id}"))?;
    let reference = provider
        .credential
        .clone()
        .or_else(|| default_credential(&provider.kind))
        .ok_or_else(|| "the provider has no credential reference".to_string())?;
    CredentialRef::new(reference).map_err(|error| error.to_string())
}

fn normalize_protocol(protocol: &str, base_url: Option<&str>) -> Result<String, String> {
    let normalized = protocol.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "anthropic" | "anthropic-oauth" => Ok(normalized),
        "openai" => Ok(if base_url.is_some() {
            "openai-compatible".to_string()
        } else {
            "openai".to_string()
        }),
        "openai-compatible" => Ok("openai-compatible".to_string()),
        _ => Err(format!(
            "unsupported protocol: {protocol} (use anthropic or openai)"
        )),
    }
}

fn default_reasoning_efforts() -> Vec<String> {
    ["low", "medium", "high", "xhigh", "max"]
        .into_iter()
        .map(ToString::to_string)
        .collect()
}

fn normalize_effort_value(raw: &str) -> Option<String> {
    let normalized = raw.trim().to_ascii_lowercase();
    match normalized.as_str() {
        "low" | "medium" | "high" | "max" | "off" => Some(normalized),
        "xhigh" | "extra" => Some("xhigh".to_string()),
        _ => None,
    }
}

fn sanitize_slug(input: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_matches('-').chars().take(40).collect()
}

fn endpoint_host_label(base_url: Option<&str>) -> Option<String> {
    let raw = base_url?.trim();
    if raw.is_empty() {
        return None;
    }
    let without_scheme = raw.split_once("://").map_or(raw, |(_, rest)| rest);
    let authority = without_scheme.split('/').next().unwrap_or("");
    let cleaned = authority.trim();
    (!cleaned.is_empty()).then(|| cleaned.to_string())
}

fn derive_provider_id(
    existing: &AoxConfig,
    display_name: Option<&str>,
    kind: &str,
    base_url: Option<&str>,
) -> String {
    let seed = display_name
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(sanitize_slug)
        .filter(|slug| !slug.is_empty())
        .or_else(|| {
            endpoint_host_label(base_url)
                .map(|host| sanitize_slug(&host))
                .filter(|slug| !slug.is_empty())
        })
        .unwrap_or_else(|| sanitize_slug(kind));
    let base = if seed.is_empty() {
        "provider".to_string()
    } else {
        seed
    };
    if !existing.providers.contains_key(&base) {
        return base;
    }
    for index in 2.. {
        let candidate = format!("{base}-{index}");
        if !existing.providers.contains_key(&candidate) {
            return candidate;
        }
    }
    unreachable!()
}

fn provider_credential_ref(id: &str) -> String {
    let mut body = String::from("AOX_PROVIDER_");
    let mut prev_underscore = true;
    for ch in id.chars() {
        if ch.is_ascii_alphanumeric() {
            body.push(ch.to_ascii_uppercase());
            prev_underscore = false;
        } else if !prev_underscore {
            body.push('_');
            prev_underscore = true;
        }
    }
    let trimmed = body.trim_end_matches('_');
    format!("{trimmed}_KEY")
}

fn default_provider_display_name(kind: &str, base_url: Option<&str>, id: &str) -> String {
    if let Some(host) = endpoint_host_label(base_url) {
        return host;
    }
    match kind {
        "anthropic" => "Anthropic".to_string(),
        "openai" | "openai-compatible" => "OpenAI".to_string(),
        _ => id.to_string(),
    }
}

#[tauri::command(rename_all = "snake_case")]
pub fn global_providers() -> Result<ProviderCatalogView, String> {
    catalog(&load_global_config()?)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn global_provider_scan_models(
    protocol: String,
    base_url: Option<String>,
    api_key: Option<String>,
    provider_id: Option<String>,
) -> Result<Vec<ScannedModelView>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let kind = normalize_protocol(&protocol, base_url.as_deref())?;
        let trimmed_key = api_key
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        let resolved_key = match trimmed_key {
            Some(key) => Some(key),
            None => match provider_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(id) => {
                    let config = load_global_config()?;
                    if let Ok(reference) = credential_reference(&config, id) {
                        aox_credentials::default_provider()
                            .resolve(&reference)
                            .ok()
                            .flatten()
                            .map(|resolved| resolved.value.expose().to_string())
                    } else {
                        None
                    }
                }
                None => None,
            },
        };
        aox_api::scan_provider_models(&kind, base_url.as_deref(), resolved_key.as_deref())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
#[allow(clippy::too_many_arguments)]
pub fn global_provider_save(
    id: Option<String>,
    protocol: String,
    display_name: Option<String>,
    base_url: Option<String>,
    api_key: Option<String>,
    models: Vec<ModelInput>,
    make_default: bool,
) -> Result<ProviderCatalogView, String> {
    let normalized_url = aox_api::normalize_provider_base_url(&protocol, base_url.as_deref());
    let kind = normalize_protocol(&protocol, normalized_url.as_deref())?;
    let existing_config = load_global_config().unwrap_or_default();
    let explicit_id = id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string);
    let provider_id = match explicit_id {
        Some(value) => value,
        None => derive_provider_id(
            &existing_config,
            display_name.as_deref(),
            &kind,
            normalized_url.as_deref(),
        ),
    };
    let existing_provider = existing_config.providers.get(&provider_id);
    let trimmed_key = api_key
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string);

    let (auth, credential) = if let Some(secret) = trimmed_key {
        let ref_name = existing_provider
            .and_then(|provider| provider.credential.clone())
            .filter(|name| {
                !matches!(
                    name.as_str(),
                    "ANTHROPIC_API_KEY" | "OPENAI_API_KEY" | "ANTHROPIC_OAUTH_TOKEN"
                )
            })
            .unwrap_or_else(|| provider_credential_ref(&provider_id));
        let reference = CredentialRef::new(ref_name.clone()).map_err(|error| error.to_string())?;
        aox_credentials::default_provider()
            .set(&reference, &secret)
            .map_err(|error| error.to_string())?;
        (ProviderAuth::Credential, Some(ref_name))
    } else if let Some(provider) = existing_provider {
        (provider.auth, provider.credential.clone())
    } else if normalized_url.is_some() {
        (ProviderAuth::None, None)
    } else {
        (ProviderAuth::Credential, default_credential(&kind))
    };

    let resolved_display_name = display_name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
        .or_else(|| existing_provider.and_then(|provider| provider.display_name.clone()))
        .or_else(|| {
            Some(default_provider_display_name(
                &kind,
                normalized_url.as_deref(),
                &provider_id,
            ))
        });

    let mut seen_keys = std::collections::BTreeSet::new();
    let mut model_patches = Vec::with_capacity(models.len());
    for entry in models {
        let upstream = entry.model.trim().to_string();
        if upstream.is_empty() {
            continue;
        }
        let key = entry
            .key
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(&upstream)
            .to_string();
        if !seen_keys.insert(key.clone()) {
            continue;
        }
        let mut efforts = entry
            .reasoning_efforts
            .unwrap_or_else(default_reasoning_efforts)
            .into_iter()
            .filter_map(|raw| normalize_effort_value(&raw))
            .collect::<Vec<_>>();
        if efforts.is_empty() {
            efforts = default_reasoning_efforts();
        }
        let default_reasoning = entry
            .default_reasoning
            .as_deref()
            .and_then(normalize_effort_value)
            .or_else(|| {
                efforts
                    .iter()
                    .find(|value| value.as_str() == "high")
                    .cloned()
                    .or_else(|| efforts.first().cloned())
            });
        model_patches.push(ModelConfigPatch {
            provider: provider_id.clone(),
            key,
            model: upstream,
            display_name: entry
                .display_name
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty()),
            context_window: entry.context_window.filter(|&v| v > 0),
            max_output_tokens: entry.max_output_tokens.filter(|&v| v > 0),
            image_input: entry.image_input,
            reasoning_efforts: Some(efforts),
            default_reasoning: Some(default_reasoning),
        });
    }

    let default_route = if make_default {
        model_patches.first().map(|first| {
            Some(aox_config::RouteSelectionConfig {
                provider: provider_id.clone(),
                model: first.key.clone(),
                reasoning_effort: first.default_reasoning.clone().flatten(),
            })
        })
    } else {
        None
    };

    aox_config::update_user_config(
        &user_config_path()?,
        &aox_config::UserSettingsPatch {
            provider_upsert: Some(ProviderConfigPatch {
                id: provider_id,
                kind,
                display_name: resolved_display_name,
                auth,
                credential,
                base_url: normalized_url,
            }),
            models_upsert: model_patches,
            default_route,
            ..aox_config::UserSettingsPatch::default()
        },
    )
    .map_err(|error| error.to_string())?;
    global_providers()
}

#[tauri::command(rename_all = "snake_case")]
#[allow(clippy::too_many_arguments)]
pub fn global_provider_add(
    id: String,
    kind: String,
    display_name: Option<String>,
    base_url: Option<String>,
    credential: Option<String>,
    model_key: String,
    model: String,
    make_default: bool,
) -> Result<ProviderCatalogView, String> {
    let default_route = make_default.then(|| {
        Some(aox_config::RouteSelectionConfig {
            provider: id.clone(),
            model: model_key.clone(),
            reasoning_effort: None,
        })
    });
    aox_config::update_user_config(
        &user_config_path()?,
        &aox_config::UserSettingsPatch {
            provider_upsert: Some(ProviderConfigPatch {
                id: id.clone(),
                kind,
                display_name,
                auth: if credential.is_some() {
                    ProviderAuth::Credential
                } else {
                    ProviderAuth::None
                },
                credential,
                base_url,
            }),
            model_upsert: Some(ModelConfigPatch {
                provider: id,
                key: model_key,
                model,
                display_name: None,
                context_window: None,
                max_output_tokens: None,
                ..Default::default()
            }),
            default_route,
            ..aox_config::UserSettingsPatch::default()
        },
    )
    .map_err(|error| error.to_string())?;
    global_providers()
}

#[tauri::command(rename_all = "snake_case")]
pub fn global_provider_remove(id: String) -> Result<ProviderCatalogView, String> {
    aox_config::update_user_config(
        &user_config_path()?,
        &aox_config::UserSettingsPatch {
            provider_remove: Some(id),
            ..aox_config::UserSettingsPatch::default()
        },
    )
    .map_err(|error| error.to_string())?;
    global_providers()
}

#[tauri::command(rename_all = "snake_case")]
#[allow(clippy::too_many_arguments)]
pub fn global_model_update(
    provider: String,
    key: String,
    model: String,
    display_name: Option<String>,
    context_window: Option<u64>,
    max_output_tokens: Option<u32>,
    image_input: Option<bool>,
    reasoning_efforts: Option<Vec<String>>,
    default_reasoning: Option<String>,
) -> Result<ProviderCatalogView, String> {
    let reasoning_efforts = reasoning_efforts.map(|values| {
        values
            .into_iter()
            .filter_map(|raw| normalize_effort_value(&raw))
            .collect::<Vec<_>>()
    });
    let default_reasoning = default_reasoning.map(|value| {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            None
        } else {
            normalize_effort_value(trimmed)
        }
    });
    aox_config::update_user_config(
        &user_config_path()?,
        &aox_config::UserSettingsPatch {
            model_upsert: Some(ModelConfigPatch {
                provider,
                key,
                model,
                display_name,
                context_window,
                max_output_tokens,
                image_input,
                reasoning_efforts,
                default_reasoning,
            }),
            ..aox_config::UserSettingsPatch::default()
        },
    )
    .map_err(|error| error.to_string())?;
    global_providers()
}

#[tauri::command(rename_all = "snake_case")]
pub fn global_model_remove(provider: String, key: String) -> Result<ProviderCatalogView, String> {
    aox_config::update_user_config(
        &user_config_path()?,
        &aox_config::UserSettingsPatch {
            model_remove: Some((provider, key)),
            ..aox_config::UserSettingsPatch::default()
        },
    )
    .map_err(|error| error.to_string())?;
    global_providers()
}

#[tauri::command(rename_all = "snake_case")]
pub fn global_set_provider_credential(
    provider: String,
    secret: String,
) -> Result<ProviderCatalogView, String> {
    let config = load_global_config()?;
    let reference = credential_reference(&config, &provider)?;
    let credentials = aox_credentials::default_provider();
    credentials
        .set(&reference, &secret)
        .map_err(|error| error.to_string())?;
    catalog(&config)
}

#[tauri::command(rename_all = "snake_case")]
pub fn global_clear_provider_credential(provider: String) -> Result<ProviderCatalogView, String> {
    let config = load_global_config()?;
    let reference = credential_reference(&config, &provider)?;
    let credentials = aox_credentials::default_provider();
    credentials
        .unset(&reference)
        .map_err(|error| error.to_string())?;
    catalog(&config)
}

#[tauri::command(rename_all = "snake_case")]
pub fn global_set_default_model(
    provider: String,
    model: String,
    reasoning_effort: Option<String>,
) -> Result<(), String> {
    aox_config::update_user_config(
        &user_config_path()?,
        &aox_config::UserSettingsPatch {
            default_route: Some(Some(aox_config::RouteSelectionConfig {
                provider,
                model,
                reasoning_effort,
            })),
            ..aox_config::UserSettingsPatch::default()
        },
    )
    .map_err(|error| error.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub fn global_set_permission_mode(mode: aox_types::PermissionMode) -> Result<(), String> {
    aox_config::update_user_config(
        &user_config_path()?,
        &aox_config::UserSettingsPatch {
            permission_mode: Some(mode),
            ..aox_config::UserSettingsPatch::default()
        },
    )
    .map_err(|error| error.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub fn global_agent_defaults() -> Result<AgentDefaultsView, String> {
    let config = load_global_config()?;
    Ok(AgentDefaultsView {
        max_steps: config.agent.max_steps,
        max_retries: config.agent.max_retries,
        idle_timeout_ms: config.agent.idle_timeout_ms,
        system_prompt: config.agent.system_prompt.clone(),
        compaction_enabled: config.compaction.enabled,
        compaction_trigger_tokens: config.compaction.trigger_tokens,
        compaction_retain_percent: config.compaction.retain_percent,
        compaction_max_summary_tokens: config.compaction.max_summary_tokens,
    })
}

#[tauri::command(rename_all = "snake_case")]
pub fn global_save_agent_defaults(patch: AgentDefaultsInput) -> Result<AgentDefaultsView, String> {
    if patch.max_steps == 0 || patch.max_steps > 10_000 {
        return Err("max_steps must be between 1 and 10000".to_string());
    }
    if patch.max_retries > 100 {
        return Err("max_retries must be at most 100".to_string());
    }
    if patch.idle_timeout_ms == 0 {
        return Err("idle_timeout_ms must be positive".to_string());
    }
    if !(1..=99).contains(&patch.compaction_retain_percent) {
        return Err("compaction retain percent must be between 1 and 99".to_string());
    }
    if patch.compaction_max_summary_tokens == 0 {
        return Err("compaction summary tokens must be positive".to_string());
    }
    if patch.compaction_trigger_tokens == Some(0) {
        return Err("compaction trigger tokens must be positive".to_string());
    }
    aox_config::update_agent_defaults(
        &user_config_path()?,
        &aox_config::AgentDefaultsPatch {
            max_steps: patch.max_steps,
            max_retries: patch.max_retries,
            idle_timeout_ms: patch.idle_timeout_ms,
            system_prompt: patch.system_prompt,
            compaction_enabled: patch.compaction_enabled,
            compaction_trigger_tokens: patch.compaction_trigger_tokens,
            compaction_retain_percent: patch.compaction_retain_percent,
            compaction_max_summary_tokens: patch.compaction_max_summary_tokens,
        },
    )
    .map_err(|error| error.to_string())?;
    global_agent_defaults()
}

#[tauri::command(rename_all = "snake_case")]
pub fn global_mcp_servers() -> Result<Vec<McpConfigView>, String> {
    let config = load_global_config()?;
    Ok(config
        .mcp
        .servers
        .iter()
        .map(|(name, server)| McpConfigView {
            name: name.clone(),
            enabled: server.enabled,
            command: server.command.clone(),
            url: server.url.clone(),
            args: server.args.clone(),
            env: server.env.clone(),
        })
        .collect())
}

#[tauri::command(rename_all = "snake_case")]
pub fn global_mcp_upsert(
    name: String,
    enabled: bool,
    command: String,
    url: Option<String>,
    args: Vec<String>,
) -> Result<Vec<McpConfigView>, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("an MCP server name is required".to_string());
    }
    let command = command.trim().to_string();
    let url = url
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    if command.is_empty() && url.is_none() {
        return Err("configure a command or a URL".to_string());
    }
    if !command.is_empty() && url.is_some() {
        return Err("a server uses either a command or a URL, not both".to_string());
    }
    let mut server: aox_config::McpServerSettings =
        toml::from_str("").map_err(|error| format!("MCP settings defaults: {error}"))?;
    server.enabled = enabled;
    server.command = command;
    server.url = url;
    server.args = args;
    aox_config::update_mcp_server(&user_config_path()?, name, &server)
        .map_err(|error| error.to_string())?;
    global_mcp_servers()
}

#[tauri::command(rename_all = "snake_case")]
pub fn global_mcp_set_enabled(name: String, enabled: bool) -> Result<Vec<McpConfigView>, String> {
    aox_config::set_mcp_server_enabled(&user_config_path()?, &name, enabled)
        .map_err(|error| error.to_string())?;
    global_mcp_servers()
}

#[tauri::command(rename_all = "snake_case")]
pub fn global_mcp_remove(name: String) -> Result<Vec<McpConfigView>, String> {
    aox_config::remove_mcp_server(&user_config_path()?, &name)
        .map_err(|error| error.to_string())?;
    global_mcp_servers()
}
