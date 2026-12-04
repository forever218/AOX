use std::sync::Arc;

use aox_api::{PermissionMode, SettingValue, SettingsView, UserAnswer};
use tauri::ipc::Channel;
use tauri::State;

use crate::events::{GuiEvent, GuiSnapshot};
use crate::state::{AppState, Bootstrap, OpenSessionResult};

#[tauri::command(rename_all = "snake_case")]
pub async fn bootstrap(
    state: State<'_, Arc<AppState>>,
    known_projects: Vec<String>,
) -> Result<Bootstrap, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || state.bootstrap(&known_projects))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
pub async fn list_project_sessions(
    state: State<'_, Arc<AppState>>,
    project: String,
) -> Result<Vec<aox_api::SessionSummary>, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || state.list_project_sessions(&project))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
pub async fn open_session(
    state: State<'_, Arc<AppState>>,
    project: String,
    session_id: Option<String>,
) -> Result<OpenSessionResult, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        state.open_session(&project, session_id.as_deref())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
pub async fn close_session(
    state: State<'_, Arc<AppState>>,
    session_id: String,
) -> Result<(), String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || state.close_session(&session_id))
        .await
        .map_err(|error| error.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn fork_session(
    state: State<'_, Arc<AppState>>,
    project: String,
    session_id: String,
) -> Result<aox_api::SessionSummary, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || state.fork_session(&project, &session_id))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
pub fn subscribe_events(state: State<'_, Arc<AppState>>, channel: Channel<GuiEvent>) {
    state.sink.set(channel);
}

#[tauri::command(rename_all = "snake_case")]
pub fn send_message(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    text: String,
    mode: String,
    attachments: Vec<String>,
) -> Result<(), String> {
    state.send_message(&session_id, text, &mode, attachments)
}

#[tauri::command(rename_all = "snake_case")]
pub fn interrupt_session(
    state: State<'_, Arc<AppState>>,
    session_id: String,
) -> Result<(), String> {
    state.interrupt(&session_id)
}

#[tauri::command(rename_all = "snake_case")]
pub fn respond_approval(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    request_id: String,
    decision: String,
) -> Result<(), String> {
    state.respond_approval(&session_id, &request_id, &decision)
}

#[tauri::command(rename_all = "snake_case")]
pub fn respond_question(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    call_id: String,
    answers: Option<Vec<UserAnswer>>,
) -> Result<(), String> {
    state.respond_question(&session_id, &call_id, answers)
}

#[tauri::command(rename_all = "snake_case")]
pub fn select_model(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    provider: String,
    model: String,
    reasoning_effort: Option<String>,
) -> Result<(), String> {
    state.select_model(&session_id, provider, model, reasoning_effort)
}

#[tauri::command(rename_all = "snake_case")]
pub fn set_permission_mode(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    mode: PermissionMode,
) -> Result<(), String> {
    state.set_permission_mode(&session_id, mode)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn get_snapshot(
    state: State<'_, Arc<AppState>>,
    session_id: String,
) -> Result<GuiSnapshot, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || state.snapshot(&session_id))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
pub async fn get_settings(
    state: State<'_, Arc<AppState>>,
    session_id: String,
) -> Result<SettingsView, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || state.settings(&session_id))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
pub async fn update_setting(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    key: String,
    value: SettingValue,
) -> Result<SettingsView, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || state.update_setting(&session_id, key, value))
        .await
        .map_err(|error| error.to_string())?
}
