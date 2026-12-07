use std::collections::BTreeMap;
use std::path::PathBuf;

use aox_team::{BoardProjection, TeamError, TeamHandle, TeamMessage, TeamTask};
use serde::Serialize;

use crate::config;
use crate::state::canonical_project;

/// The GUI acts as the board operator. `parent` is the root team lead.
const LEAD: &str = "parent";

#[derive(Clone, Debug, Default, Serialize)]
pub struct TeamBoardView {
    pub version: u64,
    pub tasks: Vec<TeamTask>,
    pub messages: Vec<TeamMessage>,
    pub unread: BTreeMap<String, usize>,
    pub write_scope_warnings: BTreeMap<String, Vec<String>>,
    pub store_error: Option<String>,
}

fn board(project: &str, session_id: &str) -> Result<(TeamHandle, PathBuf), String> {
    let project_path = canonical_project(project)?;
    let loaded = config::load_for(&project_path)?;
    let root = config::session_root(&loaded.config, &project_path);
    let id = session_id
        .parse::<aox_types::SessionId>()
        .map_err(|error| error.to_string())?;
    let path = root.join(id.to_string()).join("team.json");
    Ok((TeamHandle::open(&path), path))
}

fn view(handle: &TeamHandle, projection: BoardProjection) -> TeamBoardView {
    TeamBoardView {
        version: projection.version,
        tasks: projection.tasks,
        messages: handle.messages(),
        unread: projection.unread,
        write_scope_warnings: projection.write_scope_warnings,
        store_error: handle.take_store_error(),
    }
}

fn task_error(error: TeamError) -> String {
    error.to_string()
}

#[tauri::command(rename_all = "snake_case")]
pub fn team_board(project: String, session_id: String) -> Result<TeamBoardView, String> {
    let (handle, path) = board(&project, &session_id)?;
    if !path.exists() {
        return Ok(TeamBoardView::default());
    }
    Ok(view(&handle, handle.projection()))
}

#[tauri::command(rename_all = "snake_case")]
pub fn team_task_add(
    project: String,
    session_id: String,
    id: String,
    subject: String,
    description: String,
    dependencies: Vec<String>,
    write_scopes: Vec<String>,
) -> Result<TeamBoardView, String> {
    let (handle, _) = board(&project, &session_id)?;
    handle
        .add_with_scopes(&id, &subject, &description, &dependencies, &write_scopes)
        .map_err(task_error)?;
    Ok(view(&handle, handle.projection()))
}

#[tauri::command(rename_all = "snake_case")]
pub fn team_task_claim(
    project: String,
    session_id: String,
    id: String,
    owner: String,
    expected_version: u64,
) -> Result<TeamBoardView, String> {
    let (handle, _) = board(&project, &session_id)?;
    handle
        .claim(&id, &owner, expected_version)
        .map_err(task_error)?;
    Ok(view(&handle, handle.projection()))
}

#[tauri::command(rename_all = "snake_case")]
pub fn team_task_complete(
    project: String,
    session_id: String,
    id: String,
    expected_version: u64,
) -> Result<TeamBoardView, String> {
    let (handle, _) = board(&project, &session_id)?;
    handle
        .complete(&id, LEAD, expected_version)
        .map_err(task_error)?;
    Ok(view(&handle, handle.projection()))
}

#[tauri::command(rename_all = "snake_case")]
pub fn team_task_reopen(
    project: String,
    session_id: String,
    id: String,
    expected_version: u64,
) -> Result<TeamBoardView, String> {
    let (handle, _) = board(&project, &session_id)?;
    handle
        .reopen(&id, LEAD, expected_version)
        .map_err(task_error)?;
    Ok(view(&handle, handle.projection()))
}

#[tauri::command(rename_all = "snake_case")]
pub fn team_task_reassign(
    project: String,
    session_id: String,
    id: String,
    owner: Option<String>,
    expected_version: u64,
) -> Result<TeamBoardView, String> {
    let (handle, _) = board(&project, &session_id)?;
    handle
        .reassign(&id, LEAD, owner.as_deref(), expected_version)
        .map_err(task_error)?;
    Ok(view(&handle, handle.projection()))
}

#[tauri::command(rename_all = "snake_case")]
pub fn team_task_edit(
    project: String,
    session_id: String,
    id: String,
    subject: Option<String>,
    description: Option<String>,
    write_scopes: Option<Vec<String>>,
    expected_version: u64,
) -> Result<TeamBoardView, String> {
    let (handle, _) = board(&project, &session_id)?;
    handle
        .edit(
            &id,
            LEAD,
            subject.as_deref(),
            description.as_deref(),
            write_scopes.as_deref(),
            expected_version,
        )
        .map_err(task_error)?;
    Ok(view(&handle, handle.projection()))
}

#[tauri::command(rename_all = "snake_case")]
pub fn team_send(
    project: String,
    session_id: String,
    from: String,
    to: String,
    body: String,
) -> Result<TeamBoardView, String> {
    let (handle, _) = board(&project, &session_id)?;
    handle.send(&from, &to, &body).map_err(task_error)?;
    Ok(view(&handle, handle.projection()))
}

#[tauri::command(rename_all = "snake_case")]
pub fn team_mark_read(
    project: String,
    session_id: String,
    owner: String,
    message_id: u64,
) -> Result<TeamBoardView, String> {
    let (handle, _) = board(&project, &session_id)?;
    handle.mark_read(&owner, message_id).map_err(task_error)?;
    Ok(view(&handle, handle.projection()))
}
