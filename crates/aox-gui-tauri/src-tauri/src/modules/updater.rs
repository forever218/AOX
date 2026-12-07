use serde::Serialize;
use tauri_plugin_updater::{Update, UpdaterExt};

#[derive(Clone, Debug, Serialize)]
pub struct UpdateInfoView {
    pub current_version: String,
    pub version: String,
    pub body: Option<String>,
    pub date: Option<String>,
    pub download_url: String,
}

impl From<&Update> for UpdateInfoView {
    fn from(update: &Update) -> Self {
        Self {
            current_version: update.current_version.clone(),
            version: update.version.clone(),
            body: update.body.clone(),
            date: update.date.map(|date| date.to_string()),
            download_url: update.download_url.to_string(),
        }
    }
}

fn build_updater(
    app: &tauri::AppHandle,
    endpoint: &str,
    pubkey: &str,
) -> Result<tauri_plugin_updater::Updater, String> {
    let endpoint = endpoint.trim();
    let pubkey = pubkey.trim();
    if endpoint.is_empty() {
        return Err("configure an HTTPS update endpoint first".to_string());
    }
    if pubkey.is_empty() {
        return Err("configure the updater public key first".to_string());
    }
    let urls = endpoint
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| tauri::Url::parse(value).map_err(|error| error.to_string()))
        .collect::<Result<Vec<_>, _>>()?;
    app.updater_builder()
        .endpoints(urls)
        .map_err(|error| error.to_string())?
        .pubkey(pubkey)
        .build()
        .map_err(|error| error.to_string())
}

/// Checks the configured release endpoint. A `None` result means the current
/// version is already up to date.
#[tauri::command(rename_all = "snake_case")]
pub async fn check_update(
    app: tauri::AppHandle,
    endpoint: String,
    pubkey: String,
) -> Result<Option<UpdateInfoView>, String> {
    let updater = build_updater(&app, &endpoint, &pubkey)?;
    let update = updater.check().await.map_err(|error| error.to_string())?;
    Ok(update.as_ref().map(UpdateInfoView::from))
}

/// Re-checks the endpoint and installs the announced release. The bytes are
/// verified against the configured public key before installation.
#[tauri::command(rename_all = "snake_case")]
pub async fn install_update(
    app: tauri::AppHandle,
    endpoint: String,
    pubkey: String,
) -> Result<(), String> {
    let updater = build_updater(&app, &endpoint, &pubkey)?;
    let Some(update) = updater.check().await.map_err(|error| error.to_string())? else {
        return Err("no update is available".to_string());
    };
    update
        .download_and_install(|_, _| {}, || {})
        .await
        .map_err(|error| error.to_string())
}
