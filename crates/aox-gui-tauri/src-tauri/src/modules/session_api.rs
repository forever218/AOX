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
    read_only: Option<bool>,
) -> Result<OpenSessionResult, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        state.open_session(&project, session_id.as_deref(), read_only.unwrap_or(false))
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
pub async fn delete_session(
    state: State<'_, Arc<AppState>>,
    project: String,
    session_id: String,
) -> Result<Vec<aox_api::SessionSummary>, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || state.delete_session(&project, &session_id))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
pub async fn rename_session(
    state: State<'_, Arc<AppState>>,
    project: String,
    session_id: String,
    title: Option<String>,
) -> Result<Vec<aox_api::SessionSummary>, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || state.rename_session(&project, &session_id, title))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
pub async fn archive_session(
    state: State<'_, Arc<AppState>>,
    project: String,
    session_id: String,
    archived: bool,
) -> Result<Vec<aox_api::SessionSummary>, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        state.archive_session(&project, &session_id, archived)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
pub async fn pin_session(
    state: State<'_, Arc<AppState>>,
    project: String,
    session_id: String,
    pinned: bool,
) -> Result<Vec<aox_api::SessionSummary>, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || state.pin_session(&project, &session_id, pinned))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
pub async fn search_sessions(
    state: State<'_, Arc<AppState>>,
    project: String,
    query: String,
    limit: Option<usize>,
) -> Result<Vec<aox_api::SessionSearchHit>, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        state.search_sessions(&project, &query, limit.unwrap_or(20))
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
pub async fn prune_sessions(
    state: State<'_, Arc<AppState>>,
    project: String,
    keep: Option<String>,
    retention_days: u32,
    dry_run: bool,
) -> Result<aox_api::PrunePreview, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        state.prune_sessions(&project, keep, retention_days, dry_run)
    })
    .await
    .map_err(|error| error.to_string())?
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
pub async fn fork_session_at(
    state: State<'_, Arc<AppState>>,
    project: String,
    session_id: String,
    message_id: String,
) -> Result<aox_api::SessionSummary, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        state.fork_session_at(&project, &session_id, &message_id)
    })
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
    scope: Option<String>,
) -> Result<(), String> {
    let scope = match scope.as_deref() {
        Some("default") => aox_api::SelectionScope::Default,
        _ => aox_api::SelectionScope::Session,
    };
    state.select_model(&session_id, provider, model, reasoning_effort, scope)
}

#[tauri::command(rename_all = "snake_case")]
pub fn rewind_last_turn(
    state: State<'_, Arc<AppState>>,
    session_id: String,
) -> Result<usize, String> {
    state.rewind(&session_id)
}

#[tauri::command(rename_all = "snake_case")]
pub fn compact_session(state: State<'_, Arc<AppState>>, session_id: String) -> Result<(), String> {
    state.compact(&session_id)
}

#[tauri::command(rename_all = "snake_case")]
pub fn edit_queued(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    message_id: String,
    text: String,
) -> Result<(), String> {
    state.edit_queued(&session_id, &message_id, text)
}

#[tauri::command(rename_all = "snake_case")]
pub fn remove_queued(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    message_id: String,
) -> Result<(), String> {
    state.remove_queued(&session_id, &message_id)
}

#[tauri::command(rename_all = "snake_case")]
pub fn stop_task(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    task_id: String,
) -> Result<bool, String> {
    state.stop_task(&session_id, &task_id)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn continue_interrupted(
    state: State<'_, Arc<AppState>>,
    session_id: String,
) -> Result<Option<String>, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || state.continue_interrupted(&session_id))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
pub async fn export_diagnostics(
    state: State<'_, Arc<AppState>>,
    session_id: String,
) -> Result<String, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || state.export_diagnostics(&session_id))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
pub fn set_working_directory(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    path: String,
) -> Result<String, String> {
    state.set_working_directory(&session_id, path)
}

#[tauri::command(rename_all = "snake_case")]
pub fn set_additional_directories(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    roots: Vec<String>,
) -> Result<Vec<String>, String> {
    state.set_additional_directories(&session_id, roots)
}

#[tauri::command(rename_all = "snake_case")]
pub fn set_provider_credential(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    provider: String,
    secret: String,
) -> Result<(), String> {
    state.set_credential(&session_id, provider, secret)
}

#[tauri::command(rename_all = "snake_case")]
pub fn clear_provider_credential(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    provider: String,
) -> Result<(), String> {
    state.clear_credential(&session_id, provider)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn test_provider(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    provider: String,
) -> Result<aox_api::ProviderTestView, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || state.test_provider(&session_id, provider))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
pub async fn reload_catalog(
    state: State<'_, Arc<AppState>>,
    session_id: String,
) -> Result<Option<aox_api::ProviderCatalogView>, String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || state.reload_catalog(&session_id))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command(rename_all = "snake_case")]
pub fn leave_plan_mode(
    state: State<'_, Arc<AppState>>,
    session_id: String,
) -> Result<aox_api::PermissionMode, String> {
    state.leave_plan_mode(&session_id)
}

#[tauri::command(rename_all = "snake_case")]
pub fn jobs_list(
    state: State<'_, Arc<AppState>>,
    session_id: String,
) -> Result<Vec<aox_api::JobView>, String> {
    state.jobs(&session_id)
}

#[tauri::command(rename_all = "snake_case")]
pub fn job_kill(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    job_id: String,
) -> Result<(), String> {
    state.kill_job(&session_id, &job_id)
}

#[tauri::command(rename_all = "snake_case")]
pub fn schedules_list(
    state: State<'_, Arc<AppState>>,
    session_id: String,
) -> Result<Vec<aox_api::ScheduleView>, String> {
    state.schedules(&session_id)
}

#[tauri::command(rename_all = "snake_case")]
pub fn schedule_set_active(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    schedule_id: String,
    active: bool,
) -> Result<aox_api::ScheduleView, String> {
    state.set_schedule_active(&session_id, &schedule_id, active)
}

#[tauri::command(rename_all = "snake_case")]
pub fn schedule_run_now(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    schedule_id: String,
) -> Result<aox_api::ScheduleView, String> {
    state.run_schedule(&session_id, &schedule_id)
}

#[tauri::command(rename_all = "snake_case")]
pub fn schedule_delete(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    schedule_id: String,
) -> Result<(), String> {
    state.delete_schedule(&session_id, &schedule_id)
}

#[tauri::command(rename_all = "snake_case")]
pub fn schedule_create(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    title: String,
    prompt: String,
    after_seconds: Option<u64>,
    every_seconds: Option<u64>,
) -> Result<aox_api::ScheduleView, String> {
    state.create_schedule(&session_id, title, prompt, after_seconds, every_seconds)
}

#[tauri::command(rename_all = "snake_case")]
pub fn mcp_list(
    state: State<'_, Arc<AppState>>,
    session_id: String,
) -> Result<Vec<aox_api::McpServerView>, String> {
    state.mcp_servers(&session_id)
}

#[tauri::command(rename_all = "snake_case")]
pub fn mcp_set_enabled(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    name: String,
    enabled: bool,
) -> Result<(), String> {
    state.mcp_set_enabled(&session_id, name, enabled)
}

#[tauri::command(rename_all = "snake_case")]
pub fn mcp_restart(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    name: String,
) -> Result<(), String> {
    state.mcp_restart(&session_id, name)
}

#[tauri::command(rename_all = "snake_case")]
pub fn mcp_begin_oauth(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    name: String,
) -> Result<crate::events::McpOAuthView, String> {
    state.mcp_begin_oauth(&session_id, name)
}

#[tauri::command(rename_all = "snake_case")]
pub fn mcp_cancel_oauth(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    name: String,
) -> Result<(), String> {
    state.mcp_cancel_oauth(&session_id, name)
}

#[tauri::command(rename_all = "snake_case")]
pub fn mcp_approve(project: String, pending: aox_api::PendingMcpView) -> Result<(), String> {
    let path = std::fs::canonicalize(&project)
        .map_err(|error| format!("invalid project folder: {error}"))?;
    aox_api::approve_mcp_server(&path, &pending).map_err(|error| error.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub fn mcp_revoke(project: String, name: String) -> Result<(), String> {
    let path = std::fs::canonicalize(&project)
        .map_err(|error| format!("invalid project folder: {error}"))?;
    aox_api::revoke_mcp_server(&path, &name).map_err(|error| error.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub fn goal_command(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    action: String,
    objective: Option<String>,
    max_goal_rounds: Option<u32>,
) -> Result<Option<aox_api::GoalView>, String> {
    let command = match action.as_str() {
        "show" => aox_api::GoalCommand::Show,
        "create" => aox_api::GoalCommand::Create {
            objective: objective.unwrap_or_default(),
            max_goal_rounds,
        },
        "edit" => aox_api::GoalCommand::Edit {
            objective,
            max_goal_rounds,
        },
        "pause" => aox_api::GoalCommand::Pause,
        "resume" => aox_api::GoalCommand::Resume,
        "clear" => aox_api::GoalCommand::Clear,
        other => return Err(format!("unknown goal command: {other}")),
    };
    state.goal_command(&session_id, command)
}

#[tauri::command(rename_all = "snake_case")]
pub fn set_goal_round_driver(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    enabled: bool,
) -> Result<(), String> {
    state.set_goal_round_driver(&session_id, enabled)
}

#[tauri::command(rename_all = "snake_case")]
#[allow(clippy::too_many_arguments)]
pub fn provider_add(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    id: String,
    kind: String,
    display_name: Option<String>,
    base_url: Option<String>,
    credential: Option<String>,
    model_key: String,
    model: String,
    make_default: bool,
) -> Result<(), String> {
    state.add_provider(
        &session_id,
        id,
        kind,
        display_name,
        base_url,
        credential,
        model_key,
        model,
        make_default,
    )
}

#[tauri::command(rename_all = "snake_case")]
pub fn provider_remove(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    id: String,
) -> Result<(), String> {
    state.remove_provider(&session_id, id)
}

#[tauri::command(rename_all = "snake_case")]
#[allow(clippy::too_many_arguments)]
pub fn provider_model_update(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    provider: String,
    key: String,
    model: String,
    display_name: Option<String>,
    context_window: Option<u64>,
    max_output_tokens: Option<u32>,
) -> Result<(), String> {
    state.update_model(
        &session_id,
        provider,
        key,
        model,
        display_name,
        context_window,
        max_output_tokens,
    )
}

#[tauri::command(rename_all = "snake_case")]
pub fn plugin_configure(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    id: String,
    values: std::collections::BTreeMap<String, String>,
) -> Result<(), String> {
    state.configure_plugin(&session_id, id, values)
}

#[tauri::command(rename_all = "snake_case")]
pub fn plugin_market_search(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    query: String,
) -> Result<Vec<aox_api::MarketPluginView>, String> {
    state.market_search(&session_id, query)
}

#[tauri::command(rename_all = "snake_case")]
pub fn plugin_market_install(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    id: String,
    version: String,
) -> Result<Vec<aox_api::PluginView>, String> {
    state.market_install(&session_id, id, version)
}

#[tauri::command(rename_all = "snake_case")]
pub fn plugin_market_rollback(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    id: String,
) -> Result<aox_api::PluginView, String> {
    state.market_rollback(&session_id, id)
}

#[tauri::command(rename_all = "snake_case")]
pub fn plugin_install(manifest: String) -> Result<Vec<aox_api::PluginView>, String> {
    let path = std::path::PathBuf::from(manifest);
    aox_api::install_plugin(&path).map_err(|error| error.to_string())?;
    aox_api::plugin_views().map_err(|error| error.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub fn permission_rules(
    state: State<'_, Arc<AppState>>,
    session_id: String,
) -> Result<Vec<aox_api::PermissionRuleView>, String> {
    state.permission_rules(&session_id)
}

#[tauri::command(rename_all = "snake_case")]
pub fn add_permission_rule(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    behavior: String,
    text: String,
) -> Result<(), String> {
    let behavior = match behavior.as_str() {
        "allow" => aox_types::PermissionBehavior::Allow,
        "ask" => aox_types::PermissionBehavior::Ask,
        "deny" => aox_types::PermissionBehavior::Deny,
        other => return Err(format!("unknown permission behavior: {other}")),
    };
    state.add_permission_rule(&session_id, behavior, text)
}

#[tauri::command(rename_all = "snake_case")]
pub fn remove_permission_rule(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    text: String,
) -> Result<bool, String> {
    state.remove_permission_rule(&session_id, text)
}

#[tauri::command(rename_all = "snake_case")]
pub fn trust_project(project: String, trusted: bool) -> Result<(), String> {
    let path = std::fs::canonicalize(&project)
        .map_err(|error| format!("invalid project folder: {error}"))?;
    let store =
        aox_api::default_trust_store().ok_or_else(|| "no trust store is available".to_string())?;
    if trusted {
        store.grant(&path).map_err(|error| error.to_string())
    } else {
        store.revoke(&path).map_err(|error| error.to_string())
    }
}

#[tauri::command(rename_all = "snake_case")]
pub fn plugins_list() -> Result<Vec<aox_api::PluginView>, String> {
    aox_api::plugin_views().map_err(|error| error.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub fn plugin_enable(id: String) -> Result<Vec<aox_api::PluginView>, String> {
    aox_api::enable_plugin(&id).map_err(|error| error.to_string())?;
    aox_api::plugin_views().map_err(|error| error.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub fn plugin_disable(id: String) -> Result<Vec<aox_api::PluginView>, String> {
    aox_api::disable_plugin(&id).map_err(|error| error.to_string())?;
    aox_api::plugin_views().map_err(|error| error.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub fn plugin_uninstall(id: String) -> Result<Vec<aox_api::PluginView>, String> {
    aox_api::uninstall_plugin(&id).map_err(|error| error.to_string())?;
    aox_api::plugin_views().map_err(|error| error.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub fn set_permission_mode(
    state: State<'_, Arc<AppState>>,
    session_id: String,
    mode: PermissionMode,
    acknowledged: Option<bool>,
) -> Result<SettingsView, String> {
    state.set_permission_mode(&session_id, mode, acknowledged.unwrap_or(false))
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

#[tauri::command(rename_all = "snake_case")]
pub fn set_ui_locale(locale: String) -> Result<(), String> {
    let locale = match locale.as_str() {
        "en-US" | "zh-CN" => locale,
        _ => return Err("the locale must be en-US or zh-CN".to_string()),
    };
    let path = aox_config::default_user_config_path()
        .ok_or_else(|| "no user config path is available".to_string())?;
    aox_config::update_user_config(
        &path,
        &aox_config::UserSettingsPatch {
            locale: Some(locale),
            ..Default::default()
        },
    )
    .map_err(|error| error.to_string())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn save_agent_defaults(
    state: State<'_, Arc<AppState>>,
    session_id: String,
) -> Result<(), String> {
    let state = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || state.save_agent_defaults(&session_id))
        .await
        .map_err(|error| error.to_string())?
}
