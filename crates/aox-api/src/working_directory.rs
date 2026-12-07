//! One owner for a session's live directory: validation, the durable change,
//! and the model-visible notice. The project origin stays in the header; the
//! folded value lives in `RuntimeContext` and the session projection.

use std::path::{Path, PathBuf};

use aox_agent::{Agent, AgentSession};
use aox_session::{NewSessionEvent, SessionEventData};
use aox_types::{ContentBlock, Message, MessageRole, MessageSource};

use crate::{publish_appended, CoreIO, WorkingDirectoryError};

pub(crate) fn notice(previous: &str, cwd: &str) -> Message {
    // This message is model-visible; never show Windows' verbatim prefix.
    let previous = aox_types::display_path(Path::new(previous));
    let cwd = aox_types::display_path(Path::new(cwd));
    let quote =
        |value: &str| serde_json::to_string(value).unwrap_or_else(|_| format!("\"{value}\""));
    Message::new(
        MessageRole::User,
        MessageSource::WorkingDirectory,
        vec![ContentBlock::text(format!(
            "The working directory changed from {} to {}.",
            quote(&previous),
            quote(&cwd)
        ))],
    )
}

/// Commits a validated move at a turn boundary. `allow_outside` is set only
/// after the trust store accepted the target.
/// Commits a validated additional-directory list at a turn boundary. The
/// event records the full list, so folding is last-write-wins.
pub(crate) fn apply_additional_directories(
    session: &mut dyn AgentSession,
    agent: &Agent,
    io: &CoreIO<'_>,
    roots: &[PathBuf],
    allow_outside: bool,
) -> Result<Vec<String>, WorkingDirectoryError> {
    let origin = Path::new(&session.header().cwd)
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from(&session.header().cwd));
    let mut canonical = Vec::new();
    for root in roots {
        let root = root
            .canonicalize()
            .map_err(|_| WorkingDirectoryError::NotFound)?;
        if !root.is_dir() {
            return Err(WorkingDirectoryError::NotDirectory);
        }
        if root.parent().is_none() {
            return Err(WorkingDirectoryError::Invalid(
                "an additional directory cannot be a filesystem root".to_string(),
            ));
        }
        if !root.starts_with(&origin) && !allow_outside {
            return Err(WorkingDirectoryError::Untrusted);
        }
        if !canonical.contains(&root) {
            canonical.push(root);
        }
    }
    let roots = canonical
        .iter()
        .map(|root| root.to_string_lossy().to_string())
        .collect::<Vec<_>>();
    if session.additional_directories() != roots {
        let appended = session
            .append(&[NewSessionEvent::new(
                SessionEventData::AdditionalDirectoriesChanged {
                    roots: roots.clone(),
                },
            )])
            .map_err(|error| WorkingDirectoryError::Invalid(error.to_string()))?;
        session
            .flush()
            .map_err(|error| WorkingDirectoryError::Invalid(error.to_string()))?;
        publish_appended(io, &appended);
    }
    agent.set_additional_directories(&canonical);
    io.state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .additional_roots
        .clone_from(&roots);
    Ok(roots)
}

pub(crate) fn apply(
    session: &mut dyn AgentSession,
    agent: &Agent,
    io: &CoreIO<'_>,
    path: &Path,
    allow_outside: bool,
) -> Result<String, WorkingDirectoryError> {
    let canonical = path
        .canonicalize()
        .map_err(|_| WorkingDirectoryError::NotFound)?;
    if !canonical.is_dir() {
        return Err(WorkingDirectoryError::NotDirectory);
    }
    if canonical.parent().is_none() {
        return Err(WorkingDirectoryError::Invalid(
            "the working directory cannot be a filesystem root".to_string(),
        ));
    }
    let origin = Path::new(&session.header().cwd)
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from(&session.header().cwd));
    if !canonical.starts_with(&origin) && !allow_outside {
        return Err(WorkingDirectoryError::Untrusted);
    }
    let cwd = canonical.to_string_lossy().to_string();
    let new_trusted = if canonical.starts_with(&origin) {
        io.project_trusted
            .load(std::sync::atomic::Ordering::Acquire)
    } else {
        allow_outside
    };
    let refresh_env = || {
        if let Some(credentials) = io
            .selection
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .credentials
            .clone()
        {
            credentials.refresh_project_env(new_trusted.then_some(canonical.as_path()));
        }
    };
    let previous = session.working_directory();
    if previous == cwd {
        refresh_env();
        let mut state = io
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.working_directory.clone_from(&cwd);
        return Ok(cwd);
    }
    let message = notice(&previous, &cwd);
    let appended = session
        .append(&[
            NewSessionEvent::new(SessionEventData::WorkingDirectoryChanged { cwd: cwd.clone() }),
            NewSessionEvent::visible(SessionEventData::UserMessage { message }),
        ])
        .map_err(|error| WorkingDirectoryError::Invalid(error.to_string()))?;
    session
        .flush()
        .map_err(|error| WorkingDirectoryError::Invalid(error.to_string()))?;
    agent.set_working_directory(&canonical);
    refresh_env();
    if let Some(provider) = io.subagents {
        provider.set_working_directory(cwd.clone());
    }
    io.state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .working_directory
        .clone_from(&cwd);
    publish_appended(io, &appended);
    Ok(cwd)
}
