//! JSONL session persistence with locking and crash recovery.
#![forbid(unsafe_code)]

mod header;
mod index;
mod migrations;
mod reader;
mod recovery;
mod writer;

use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aox_session::{
    try_derive_messages, try_derive_surface, Access, SessionEventData, SessionHandle,
    SessionHeader, SessionStore, SessionSummary, TurnEndReason, CURRENT_FORMAT_VERSION,
};
use aox_types::{ErrorCode, EventSeq, MessageId, SessionId};

pub use aox_session::{NewSessionEvent, SessionEvent, StoreError};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RecoveryReport {
    pub interrupted_turn: bool,
    pub closed_tool_calls: usize,
    pub closed_approvals: usize,
    pub closed_compaction: bool,
    pub truncated_tail_bytes: u64,
}

impl RecoveryReport {
    #[must_use]
    pub fn recovered(&self) -> bool {
        self.interrupted_turn
            || self.closed_tool_calls > 0
            || self.closed_approvals > 0
            || self.closed_compaction
            || self.truncated_tail_bytes > 0
    }

    fn from_closers(closers: &[NewSessionEvent], truncated_tail_bytes: u64) -> Self {
        let mut report = Self {
            truncated_tail_bytes,
            ..Self::default()
        };
        for event in closers {
            match &event.data {
                SessionEventData::TurnEnd {
                    reason: TurnEndReason::Interrupted,
                    ..
                } => report.interrupted_turn = true,
                SessionEventData::ToolResult { result, .. }
                    if result.error.as_ref().is_some_and(|error| {
                        matches!(
                            error.error_code(),
                            Some(ErrorCode::ToolNotStarted | ErrorCode::ToolOutcomeUnknown)
                        )
                    }) =>
                {
                    report.closed_tool_calls = report.closed_tool_calls.saturating_add(1);
                }
                SessionEventData::ApprovalDecided { .. } => {
                    report.closed_approvals = report.closed_approvals.saturating_add(1);
                }
                SessionEventData::CompactionEnd { error: Some(_), .. } => {
                    report.closed_compaction = true;
                }
                _ => {}
            }
        }
        report
    }
}

/// The released v1 generation keeps the original filename; every other
/// generation carries its format version so it can coexist with its source.
pub(crate) fn events_filename(version: u32) -> String {
    if version == 1 {
        "events.jsonl".to_string()
    } else {
        format!("events.v{version}.jsonl")
    }
}

fn events_path(dir: &Path, version: u32) -> PathBuf {
    dir.join(events_filename(version))
}

fn other_generation_exists(dir: &Path, version: u32) -> bool {
    let declared = events_filename(version);
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.filter_map(Result::ok).any(|entry| {
        entry.file_name().to_str().is_some_and(|name| {
            name.starts_with("events") && name.ends_with(".jsonl") && name != declared
        })
    })
}

fn read_header(dir: &Path, id: SessionId) -> Result<SessionHeader, StoreError> {
    let header = header::read(dir)?;
    if header.id != id {
        return Err(StoreError::Format(format!(
            "session header id {} does not match directory id {id} (session: {})",
            header.id,
            dir.display()
        )));
    }
    Ok(header)
}

#[derive(Clone, Debug)]
pub struct JsonlSessionStore {
    root: PathBuf,
    migrations: Arc<migrations::Migrations>,
}

impl JsonlSessionStore {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            migrations: Arc::new(migrations::Migrations::production()),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_migrations(
        root: impl Into<PathBuf>,
        migrations: migrations::Migrations,
    ) -> Self {
        Self {
            root: root.into(),
            migrations: Arc::new(migrations),
        }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Reads only the header, without locking or touching the event log. The
    /// session index is checked first; a changed or missing file falls back to
    /// the header itself and refreshes the entry.
    pub fn header(&self, id: SessionId) -> Result<SessionHeader, StoreError> {
        let dir = self.session_dir(id);
        if !dir.exists() {
            return Err(StoreError::NotFound(id));
        }
        let index = index::SessionIndex::load(&self.root);
        if let Some(header) = index.header(&dir, id) {
            return Ok(header);
        }
        read_header(&dir, id)
    }

    #[must_use]
    pub fn session_dir(&self, id: SessionId) -> PathBuf {
        self.root.join(id.to_string())
    }

    fn list_headers(
        &self,
        index: &mut index::SessionIndex,
    ) -> Result<Vec<SessionHeader>, StoreError> {
        let mut headers = Vec::new();
        if !self.root.exists() {
            return Ok(headers);
        }
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let dir = entry.path();
            let Some(name) = dir.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            let Ok(id) = name.parse::<SessionId>() else {
                continue;
            };
            if !dir.join("header.json").exists() || dir.join("deleting").exists() {
                continue;
            }
            let header = match index.header(&dir, id) {
                Some(header) => header,
                None => match header::read(&dir) {
                    Ok(header) if header.id == id => {
                        index.record_header(&dir, &header);
                        header
                    }
                    _ => continue,
                },
            };
            headers.push(header);
        }
        Ok(headers)
    }

    pub fn check_session(&self, id: SessionId) -> Result<(), StoreError> {
        self.check_session_with_access(id, Access::Write)
    }

    pub fn check_session_read_only(&self, id: SessionId) -> Result<(), StoreError> {
        self.check_session_with_access(id, Access::Read)
    }

    fn check_session_with_access(&self, id: SessionId, access: Access) -> Result<(), StoreError> {
        let dir = self.session_dir(id);
        if !dir.exists() {
            return Err(StoreError::NotFound(id));
        }
        let lock = match access {
            Access::Read => None,
            Access::Write => Some(LockGuard::acquire(&dir)?),
        };
        let header = read_header(&dir, id)?;
        self.migrations.ensure_supported(header.version, &dir)?;
        let events_path = events_path(&dir, header.version);
        if !events_path.exists()
            && (header.version != CURRENT_FORMAT_VERSION
                || other_generation_exists(&dir, header.version))
        {
            return Err(StoreError::Format(format!(
                "session generation {} is missing (session: {})",
                events_path.display(),
                dir.display()
            )));
        }
        if events_path.exists() {
            if header.version == CURRENT_FORMAT_VERSION {
                reader::read_events(&events_path)?;
            } else {
                reader::read_raw(&events_path)?;
            }
        }
        drop(lock);
        Ok(())
    }

    /// Forks the contiguous source prefix into a new session. Event bytes and
    /// sequence numbers are preserved; a seed marks the inherited cut and
    /// closers resolve an open tail with fork-specific wording.
    pub fn fork(&self, id: SessionId) -> Result<JsonlSessionHandle, StoreError> {
        self.fork_cut(id, None)
    }

    /// Forks the source prefix ending at the supplied surface message. The
    /// message must be visible on the derived surface; an open tail is closed
    /// with the same fork-specific recovery wording as [`Self::fork`].
    pub fn fork_at(
        &self,
        id: SessionId,
        message_id: MessageId,
    ) -> Result<JsonlSessionHandle, StoreError> {
        self.fork_cut(id, Some(message_id))
    }

    fn fork_cut(
        &self,
        id: SessionId,
        message_id: Option<MessageId>,
    ) -> Result<JsonlSessionHandle, StoreError> {
        let dir = self.session_dir(id);
        if !dir.exists() {
            return Err(StoreError::NotFound(id));
        }
        let lock = LockGuard::acquire(&dir)?;
        let mut header = read_header(&dir, id)?;
        self.migrations.ensure_supported(header.version, &dir)?;
        if header.version < CURRENT_FORMAT_VERSION {
            header = self.migrate_generation(&dir, header)?;
        }
        let events_path = events_path(&dir, header.version);
        if !events_path.exists() && other_generation_exists(&dir, header.version) {
            return Err(StoreError::Format(format!(
                "declared session generation {} is missing (session: {})",
                events_path.display(),
                dir.display()
            )));
        }
        let outcome = if events_path.exists() {
            reader::read_events(&events_path)?
        } else {
            reader::empty_outcome()
        };
        if outcome.discarded_bytes > 0 {
            return Err(StoreError::Format(
                "source session has a torn tail; resume it before forking".to_string(),
            ));
        }
        let bytes = fs::read(&events_path).unwrap_or_default();
        let (prefix_len, next_seq, copied_count) = if let Some(message_id) = message_id {
            let rows = try_derive_surface(&outcome.events)
                .map_err(|error| StoreError::Format(error.to_string()))?;
            let row = rows
                .iter()
                .rev()
                .find(|row| row.message.id == message_id)
                .ok_or_else(|| {
                    StoreError::Format(format!(
                        "message {message_id} is not visible in session {id}"
                    ))
                })?;
            let index = outcome
                .events
                .iter()
                .position(|event| event.seq == row.seq)
                .ok_or_else(|| {
                    StoreError::Format("the fork point event is missing from the log".to_string())
                })?;
            let offset = *outcome.event_offsets.get(index).ok_or_else(|| {
                StoreError::Format("the fork point has no byte offset".to_string())
            })?;
            (
                usize::try_from(offset)
                    .unwrap_or(bytes.len())
                    .min(bytes.len()),
                row.seq.next(),
                index + 1,
            )
        } else {
            (
                usize::try_from(outcome.valid_bytes)
                    .unwrap_or(bytes.len())
                    .min(bytes.len()),
                outcome
                    .last_seq
                    .map_or_else(|| EventSeq::new(0), |seq| seq.next()),
                outcome.events.len(),
            )
        };
        let prefix = &bytes[..prefix_len];
        drop(lock);

        let mut new_header = SessionHeader::new(header.cwd.clone());
        new_header.parent = Some(id);
        new_header.seeded = true;
        new_header.origin = aox_session::SessionOrigin::Fork;
        new_header.delegation_depth = header.delegation_depth;
        let mut handle = self.create_session(new_header)?;
        handle.write_prefix(prefix, next_seq)?;
        handle.append(&[NewSessionEvent::new(SessionEventData::SessionEndSeed {
            inherited: true,
        })])?;
        let closers = recovery::fork_closers(&outcome.events[..copied_count]);
        if !closers.is_empty() {
            handle.append(&closers)?;
        }
        handle.flush()?;
        Ok(handle)
    }

    fn create_session(&self, header: SessionHeader) -> Result<JsonlSessionHandle, StoreError> {
        if header.format != "aox-session" || header.version != CURRENT_FORMAT_VERSION {
            return Err(StoreError::Format(format!(
                "cannot create a session at format v{}; this build writes v{}",
                header.version, CURRENT_FORMAT_VERSION
            )));
        }
        fs::create_dir_all(&self.root)?;
        secure_dir(&self.root)?;
        let dir = self.session_dir(header.id);
        if dir.join("header.json").exists() {
            return Err(StoreError::AlreadyExists(header.id));
        }
        fs::create_dir_all(&dir)?;
        secure_dir(&dir)?;
        let lock = LockGuard::acquire(&dir)?;
        header::write(&dir, &header)?;
        let events_path = events_path(&dir, CURRENT_FORMAT_VERSION);
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&events_path)?;
        secure_file(&events_path)?;
        Ok(JsonlSessionHandle {
            header,
            events_path,
            access: Access::Write,
            writer: Some(BufWriter::new(file)),
            lock: Some(lock),
            next_seq: EventSeq::new(0),
            recovery: RecoveryReport::default(),
            closed: false,
            failed: None,
        })
    }

    fn open_session(
        &self,
        id: SessionId,
        access: Access,
    ) -> Result<JsonlSessionHandle, StoreError> {
        let dir = self.session_dir(id);
        if !dir.exists() {
            return Err(StoreError::NotFound(id));
        }
        let lock = match access {
            Access::Read => None,
            Access::Write => Some(LockGuard::acquire(&dir)?),
        };
        let mut header = read_header(&dir, id)?;
        self.migrations.ensure_supported(header.version, &dir)?;
        if header.version < CURRENT_FORMAT_VERSION {
            if access == Access::Read {
                return Err(StoreError::MigrationRequired {
                    version: header.version,
                    path: dir,
                });
            }
            header = self.migrate_generation(&dir, header)?;
        }
        let events_path = events_path(&dir, header.version);
        if !events_path.exists() {
            // A current-format directory with no generation at all is a
            // legitimate empty session (an interrupted create). A surviving
            // other generation means the declared or source generation was
            // lost and must not restart at 0.
            if other_generation_exists(&dir, header.version) {
                return Err(StoreError::Format(format!(
                    "declared session generation {} is missing; refusing to start empty (session: {})",
                    events_path.display(),
                    dir.display()
                )));
            }
            if access == Access::Write {
                let file = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&events_path)?;
                secure_file(&events_path)?;
                file.sync_all()?;
            }
        }
        let outcome = if events_path.exists() {
            reader::read_events(&events_path)?
        } else {
            reader::empty_outcome()
        };
        let next_seq = outcome
            .last_seq
            .map_or_else(|| EventSeq::new(0), |seq| seq.next());
        let writer = if access == Access::Write {
            if let Some(offset) = outcome.truncated_bytes {
                let truncate = OpenOptions::new().write(true).open(&events_path)?;
                truncate.set_len(offset)?;
            }
            let file = OpenOptions::new()
                .read(true)
                .append(true)
                .open(&events_path)?;
            let mut writer = BufWriter::new(file);
            if outcome.truncated_bytes.is_none() && !outcome.ends_with_newline {
                writer.write_all(b"\n")?;
            }
            Some(writer)
        } else {
            None
        };

        let mut handle = JsonlSessionHandle {
            header,
            events_path,
            access,
            writer,
            lock,
            next_seq,
            recovery: RecoveryReport::default(),
            closed: false,
            failed: None,
        };
        if access == Access::Write {
            let closers = recovery::recovery_events(&outcome.events);
            handle.recovery = RecoveryReport::from_closers(&closers, outcome.discarded_bytes);
            if !closers.is_empty() {
                handle.append(&closers)?;
                handle.flush()?;
            }
        }
        Ok(handle)
    }

    /// Writes the migrated events as a new generation and commits it by
    /// atomically replacing the header. The source generation is never
    /// modified, so a failure leaves it authoritative.
    fn migrate_generation(
        &self,
        dir: &Path,
        mut header: SessionHeader,
    ) -> Result<SessionHeader, StoreError> {
        let source_version = header.version;
        let source_id = header.id;
        let source_path = events_path(dir, source_version);
        if !source_path.exists() {
            return Err(StoreError::Migration {
                from: source_version,
                to: CURRENT_FORMAT_VERSION,
                message: "source generation is missing".to_string(),
                path: dir.to_path_buf(),
            });
        }
        let mut events = reader::read_raw(&source_path).map_err(|error| StoreError::Migration {
            from: source_version,
            to: CURRENT_FORMAT_VERSION,
            message: error.to_string(),
            path: dir.to_path_buf(),
        })?;
        self.migrations.migrate(&mut header, &mut events, dir)?;
        if header.format != "aox-session"
            || header.id != source_id
            || header.version != CURRENT_FORMAT_VERSION
        {
            return Err(StoreError::Migration {
                from: source_version,
                to: CURRENT_FORMAT_VERSION,
                message: "migration changed the session identity, format, or version".to_string(),
                path: dir.to_path_buf(),
            });
        }
        let target_path = events_path(dir, header.version);
        let temp = target_path.with_extension("jsonl.tmp");
        let result = (|| -> Result<(), StoreError> {
            let mut text = String::new();
            for event in &events {
                let line = serde_json::to_string(event).map_err(|error| StoreError::Migration {
                    from: source_version,
                    to: CURRENT_FORMAT_VERSION,
                    message: error.to_string(),
                    path: dir.to_path_buf(),
                })?;
                text.push_str(&line);
                text.push('\n');
            }
            if target_path.exists() {
                let existing = fs::read(&target_path)?;
                if existing != text.as_bytes() {
                    return Err(StoreError::Migration {
                        from: source_version,
                        to: CURRENT_FORMAT_VERSION,
                        message: "target generation already exists with different content"
                            .to_string(),
                        path: dir.to_path_buf(),
                    });
                }
            }
            let mut file = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&temp)?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            drop(file);
            reader::read_events(&temp).map_err(|error| StoreError::Migration {
                from: source_version,
                to: CURRENT_FORMAT_VERSION,
                message: format!("migrated events are invalid: {error}"),
                path: dir.to_path_buf(),
            })?;
            fs::rename(&temp, &target_path)?;
            secure_file(&target_path)?;
            sync_dir(dir);
            header::write_atomic(dir, &header)?;
            sync_dir(dir);
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result.map(|()| header)
    }
}

fn compute_summary(dir: &Path, header: &SessionHeader) -> (SessionSummary, bool, Vec<String>) {
    let events_path = events_path(dir, header.version);
    // Activity time comes from the durable events, not a mutable file
    // mtime; a future format is read only for its envelope time. An
    // unreadable log falls back to its file time for display/sort only
    // and is never prunable.
    let (events, last_time, mut interpretable) = if !events_path.exists() {
        (
            Vec::new(),
            None,
            header.version == CURRENT_FORMAT_VERSION
                && !other_generation_exists(dir, header.version),
        )
    } else if header.version == CURRENT_FORMAT_VERSION {
        match reader::read_events(&events_path) {
            Ok(outcome) => {
                let last = outcome.max_time.unwrap_or(header.created_at);
                (outcome.events, Some(last), true)
            }
            Err(_) => {
                let fallback = fs::metadata(&events_path)
                    .and_then(|metadata| metadata.modified())
                    .ok()
                    .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|duration| duration.as_millis() as i64);
                (Vec::new(), fallback, false)
            }
        }
    } else {
        // An older generation is envelope-only until it is migrated; an
        // unreadable envelope falls back to its file time.
        let last = match reader::read_raw(&events_path) {
            Ok(values) => values
                .iter()
                .filter_map(|value| value.get("time").and_then(serde_json::Value::as_i64))
                .max()
                .or(Some(header.created_at)),
            Err(_) => fs::metadata(&events_path)
                .and_then(|metadata| metadata.modified())
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_millis() as i64),
        };
        (Vec::new(), last, false)
    };
    let surface = try_derive_surface(&events);
    interpretable &= surface.is_ok();
    let message_count = surface.map_or(0, |rows| rows.len());
    let updated_at = last_time
        .unwrap_or(header.created_at)
        .max(header.created_at);
    let has_error = session_has_error(&events);
    let tools = session_tool_names(&events);
    let summary = SessionSummary {
        id: header.id,
        created_at: header.created_at,
        updated_at,
        cwd: header.cwd.clone(),
        parent: header.parent,
        title: title_for(&events),
        message_count,
        bytes: dir_bytes(dir),
        origin: header.origin,
        format_version: header.version,
        delegation_depth: header.delegation_depth,
        interpretable,
        model: aox_session::session_model_selection(&events),
        archived: false,
        pinned: false,
    };
    (summary, has_error, tools)
}

/// A cross-session filter. Empty fields match everything.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionQuery {
    pub text: Option<String>,
    pub cwd: Option<String>,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub title: Option<String>,
    pub tool: Option<String>,
    pub since_ms: Option<i64>,
    pub until_ms: Option<i64>,
    pub errors_only: bool,
    pub origin: Option<aox_session::SessionOrigin>,
    /// Maximum hits; zero uses the default of 20.
    pub limit: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SessionQueryHit {
    pub summary: SessionSummary,
    pub snippet: Option<String>,
}

impl JsonlSessionStore {
    fn list_indexed(&self) -> Result<(Vec<SessionSummary>, index::SessionIndex), StoreError> {
        let mut index = index::SessionIndex::load(&self.root);
        let headers = self.list_headers(&mut index)?;
        let mut sessions = Vec::with_capacity(headers.len());
        let mut seen = Vec::with_capacity(headers.len());
        for header in headers {
            seen.push(header.id);
            let dir = self.session_dir(header.id);
            let summary = match index.summary(&dir, &header) {
                Some(summary) => summary,
                None => {
                    let (summary, has_error, tools) = compute_summary(&dir, &header);
                    index.record(&dir, &header, &summary, has_error, tools);
                    summary
                }
            };
            sessions.push(summary);
        }
        index.retain(&seen);
        index.save();
        sessions.sort_by_key(|session| session.updated_at);
        sessions.reverse();
        Ok((sessions, index))
    }

    /// Filters durable session summaries and, when `text`, `tool`, or
    /// `errors_only` is set, inspects derived session events and messages.
    /// Uses the session index to pre-filter `errors_only` and `tool` queries
    /// before reading full event logs.
    pub fn query(&self, query: &SessionQuery) -> Result<Vec<SessionQueryHit>, StoreError> {
        let limit = if query.limit == 0 {
            20
        } else {
            query.limit.min(200)
        };
        let text = non_empty_lower(query.text.as_deref());
        let cwd = query.cwd.as_deref().map(normalize_path_filter);
        let model = non_empty_lower(query.model.as_deref());
        let provider = non_empty_lower(query.provider.as_deref());
        let title = non_empty_lower(query.title.as_deref());
        let tool = non_empty_lower(query.tool.as_deref());
        let needs_events = text.is_some() || tool.is_some() || query.errors_only;
        let (summaries, index) = self.list_indexed()?;
        let mut hits = Vec::new();
        for summary in summaries {
            if !summary.interpretable {
                continue;
            }
            if let Some(origin) = query.origin {
                if summary.origin != origin {
                    continue;
                }
            }
            if let Some(since_ms) = query.since_ms {
                if summary.updated_at < since_ms {
                    continue;
                }
            }
            if let Some(until_ms) = query.until_ms {
                if summary.updated_at > until_ms {
                    continue;
                }
            }
            if let Some(cwd) = &cwd {
                if !normalize_path_filter(&summary.cwd).starts_with(cwd.as_str()) {
                    continue;
                }
            }
            if let Some(title_filter) = &title {
                let matched = summary.title.as_deref().is_some_and(|value| {
                    value.to_ascii_lowercase().contains(title_filter.as_str())
                });
                if !matched {
                    continue;
                }
            }
            if let Some(model) = &model {
                let Some(selected) = &summary.model else {
                    continue;
                };
                if !selected
                    .model_key
                    .to_ascii_lowercase()
                    .contains(model.as_str())
                    && !selected
                        .upstream_model
                        .to_ascii_lowercase()
                        .contains(model.as_str())
                {
                    continue;
                }
            }
            if let Some(provider) = &provider {
                let Some(selected) = &summary.model else {
                    continue;
                };
                if !selected
                    .provider_id
                    .to_ascii_lowercase()
                    .contains(provider.as_str())
                    && !selected
                        .provider_kind
                        .to_ascii_lowercase()
                        .contains(provider.as_str())
                {
                    continue;
                }
            }
            if !needs_events {
                hits.push(SessionQueryHit {
                    summary,
                    snippet: None,
                });
                if hits.len() >= limit {
                    break;
                }
                continue;
            }
            let mut need_error_check = query.errors_only;
            let mut need_tool_check = tool.is_some();
            if let Some((indexed_error, indexed_tools)) =
                index.query_hints(&self.session_dir(summary.id), &summary)
            {
                if query.errors_only {
                    match indexed_error {
                        Some(false) => continue,
                        Some(true) => need_error_check = false,
                        None => {}
                    }
                }
                if let (Some(tool_filter), Some(tools)) = (&tool, indexed_tools) {
                    if !tools.iter().any(|name| name.contains(tool_filter.as_str())) {
                        continue;
                    }
                    need_tool_check = false;
                }
            }
            if !need_error_check && !need_tool_check && text.is_none() {
                hits.push(SessionQueryHit {
                    summary,
                    snippet: None,
                });
                if hits.len() >= limit {
                    break;
                }
                continue;
            }
            let Ok(events) = self
                .open_session(summary.id, Access::Read)
                .and_then(|mut handle| handle.read_outcome())
                .map(|outcome| outcome.events)
            else {
                continue;
            };
            if need_error_check && !session_has_error(&events) {
                continue;
            }
            if need_tool_check {
                if let Some(tool_filter) = &tool {
                    let matched_tool = events.iter().any(|event| {
                        matches!(
                            &event.data,
                            aox_session::SessionEventData::ToolCall { name, .. }
                                if name.to_ascii_lowercase().contains(tool_filter.as_str())
                        )
                    });
                    if !matched_tool {
                        continue;
                    }
                }
            }
            let snippet = if let Some(text) = &text {
                let snippet = try_derive_messages(&events).ok().and_then(|messages| {
                    messages.iter().find_map(|message| {
                        let body = message.text();
                        let lower = body.to_ascii_lowercase();
                        lower.find(text.as_str()).map(|index| {
                            let start = floor_char_boundary(&body, index.saturating_sub(60));
                            let end = ceil_char_boundary(&body, index + text.len() + 140);
                            body[start..end].trim().to_string()
                        })
                    })
                });
                let title_match = summary
                    .title
                    .as_deref()
                    .is_some_and(|title| title.to_ascii_lowercase().contains(text.as_str()));
                if snippet.is_none() && !title_match {
                    continue;
                }
                snippet
            } else {
                None
            };
            hits.push(SessionQueryHit { summary, snippet });
            if hits.len() >= limit {
                break;
            }
        }
        Ok(hits)
    }
}

fn non_empty_lower(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_ascii_lowercase)
}

fn session_tool_names(events: &[SessionEvent]) -> Vec<String> {
    let mut names = std::collections::BTreeSet::new();
    for event in events {
        if let aox_session::SessionEventData::ToolCall { name, .. } = &event.data {
            names.insert(name.to_ascii_lowercase());
        }
    }
    names.into_iter().collect()
}

fn session_has_error(events: &[SessionEvent]) -> bool {
    events.iter().any(|event| match &event.data {
        aox_session::SessionEventData::TurnEnd { reason, .. } => matches!(
            reason,
            aox_session::TurnEndReason::Error { .. } | aox_session::TurnEndReason::Blocked { .. }
        ),
        aox_session::SessionEventData::ToolResult { result, .. } => result.is_error,
        aox_session::SessionEventData::CompactionEnd { error, .. } => error.is_some(),
        _ => false,
    })
}

fn normalize_path_filter(path: &str) -> String {
    let mut normalized = path.replace('\\', "/").to_ascii_lowercase();
    while normalized.ends_with('/') {
        normalized.pop();
    }
    normalized
}

fn floor_char_boundary(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn ceil_char_boundary(text: &str, mut index: usize) -> usize {
    index = index.min(text.len());
    while index < text.len() && !text.is_char_boundary(index) {
        index += 1;
    }
    index
}

impl SessionStore for JsonlSessionStore {
    type Handle = JsonlSessionHandle;

    fn create(&self, header: SessionHeader) -> Result<Self::Handle, StoreError> {
        self.create_session(header)
    }

    fn open(&self, id: SessionId, access: Access) -> Result<Self::Handle, StoreError> {
        self.open_session(id, access)
    }

    fn list(&self) -> Result<Vec<SessionSummary>, StoreError> {
        self.list_indexed().map(|(sessions, _)| sessions)
    }

    fn delete(&self, id: SessionId) -> Result<(), StoreError> {
        let dir = self.session_dir(id);
        if !dir.exists() {
            return Err(StoreError::NotFound(id));
        }
        let lock = LockGuard::acquire(&dir)?;
        // Mark first so a failed deletion is never listed or resumed; the
        // marker is removed with the directory (or by a later delete(id) retry).
        fs::write(dir.join("deleting"), b"")?;
        sync_dir(&dir);
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name();
            if name == "header.json" || name == "writer.lock" || name == "deleting" {
                continue;
            }
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                fs::remove_dir_all(path)?;
            } else {
                fs::remove_file(path)?;
            }
        }
        let header = dir.join("header.json");
        if header.exists() {
            fs::remove_file(&header)?;
        }
        drop(lock);
        // A failure here leaves only the marker, lock file, and an empty
        // directory, which a later delete(id) can finish.
        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    fn is_locked(&self, id: SessionId) -> bool {
        let path = self.session_dir(id).join("writer.lock");
        if !path.exists() {
            return false;
        }
        let Ok(file) = OpenOptions::new().read(true).write(true).open(&path) else {
            return true;
        };
        match fs2::FileExt::try_lock_exclusive(&file) {
            Ok(()) => {
                let _ = fs2::FileExt::unlock(&file);
                false
            }
            Err(_) => true,
        }
    }
}

fn title_for(events: &[SessionEvent]) -> Option<String> {
    events.iter().find_map(|event| match &event.data {
        SessionEventData::UserMessage { message }
            if matches!(message.source, aox_types::MessageSource::User) =>
        {
            let text = message
                .text()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            (!text.is_empty()).then(|| text.chars().take(80).collect())
        }
        _ => None,
    })
}

#[cfg(unix)]
fn sync_dir(dir: &Path) {
    if let Ok(file) = File::open(dir) {
        let _ = file.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_dir(_dir: &Path) {}

fn dir_bytes(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| {
            let Ok(file_type) = entry.file_type() else {
                return 0;
            };
            if file_type.is_dir() {
                dir_bytes(&entry.path())
            } else if file_type.is_file() {
                entry.metadata().map_or(0, |metadata| metadata.len())
            } else {
                0
            }
        })
        .fold(0u64, u64::saturating_add)
}

pub struct JsonlSessionHandle {
    header: SessionHeader,
    events_path: PathBuf,
    access: Access,
    writer: Option<BufWriter<File>>,
    lock: Option<LockGuard>,
    next_seq: EventSeq,
    recovery: RecoveryReport,
    closed: bool,
    failed: Option<String>,
}

impl JsonlSessionHandle {
    #[must_use]
    pub fn recovery(&self) -> &RecoveryReport {
        &self.recovery
    }
}

impl JsonlSessionHandle {
    fn check_health(&self) -> Result<(), StoreError> {
        if self.closed {
            return Err(StoreError::Closed);
        }
        if let Some(reason) = &self.failed {
            return Err(StoreError::Broken(reason.clone()));
        }
        Ok(())
    }

    // A failed write can leave a partial line or an ambiguous buffered tail.
    // The handle refuses further use so no later append can reuse a sequence.
    fn fail(&mut self, error: StoreError) -> StoreError {
        let reason = error.to_string();
        if self.failed.is_none() {
            self.failed = Some(reason.clone());
        }
        StoreError::Broken(reason)
    }

    pub(crate) fn read_outcome(&mut self) -> Result<reader::ReadOutcome, StoreError> {
        self.check_health()?;
        if self.access == Access::Write {
            let flushed = self.writer.as_mut().map(|writer| writer.flush());
            if let Some(Err(error)) = flushed {
                return Err(self.fail(StoreError::Io(error)));
            }
        }
        if self.events_path.exists() {
            reader::read_events(&self.events_path)
        } else {
            Ok(reader::empty_outcome())
        }
    }

    /// Writes a raw event prefix from a fork source and continues numbering.
    pub(crate) fn write_prefix(
        &mut self,
        bytes: &[u8],
        next_seq: EventSeq,
    ) -> Result<(), StoreError> {
        self.check_health()?;
        if self.access != Access::Write {
            return Err(StoreError::ReadOnly);
        }
        let result = (|| -> Result<(), StoreError> {
            let writer = self.writer.as_mut().ok_or(StoreError::ReadOnly)?;
            writer.write_all(bytes)?;
            if !bytes.is_empty() && !bytes.ends_with(b"\n") {
                writer.write_all(b"\n")?;
            }
            self.next_seq = next_seq;
            Ok(())
        })();
        result.map_err(|error| self.fail(error))
    }
}

impl SessionHandle for JsonlSessionHandle {
    fn header(&self) -> &SessionHeader {
        &self.header
    }

    fn path(&self) -> &Path {
        &self.events_path
    }

    fn read_all(&mut self) -> Result<Vec<SessionEvent>, StoreError> {
        self.read_outcome().map(|outcome| outcome.events)
    }

    fn append(&mut self, events: &[NewSessionEvent]) -> Result<Vec<SessionEvent>, StoreError> {
        self.check_health()?;
        if self.access != Access::Write {
            return Err(StoreError::ReadOnly);
        }
        let mut out = Vec::with_capacity(events.len());
        let mut failure = None;
        {
            let writer = self.writer.as_mut().ok_or(StoreError::ReadOnly)?;
            for input in events {
                let event = SessionEvent::materialize(input.clone(), self.next_seq);
                if let Err(error) = writer::write_event(writer, &event) {
                    failure = Some(error);
                    break;
                }
                out.push(event);
                // Advance per event: a mid-batch failure must not let the next
                // append reuse a sequence number already written or buffered.
                self.next_seq = self.next_seq.next();
            }
        }
        match failure {
            Some(error) => Err(self.fail(error)),
            None => Ok(out),
        }
    }

    fn flush(&mut self) -> Result<(), StoreError> {
        self.check_health()?;
        let result = match self.writer.as_mut() {
            Some(writer) => writer
                .flush()
                .and_then(|()| writer.get_ref().sync_all())
                .map_err(StoreError::Io),
            None => Err(StoreError::ReadOnly),
        };
        result.map_err(|error| self.fail(error))
    }

    fn close(&mut self) -> Result<(), StoreError> {
        if self.closed {
            return Ok(());
        }
        let failure = self.writer.as_mut().and_then(|writer| {
            writer
                .flush()
                .and_then(|()| writer.get_ref().sync_all())
                .err()
                .map(StoreError::Io)
        });
        self.writer.take();
        self.lock.take();
        self.closed = true;
        match failure {
            Some(error) => Err(self.fail(error)),
            None => Ok(()),
        }
    }

    fn next_seq(&self) -> EventSeq {
        self.next_seq
    }
}

impl Drop for JsonlSessionHandle {
    fn drop(&mut self) {
        if !self.closed {
            if let Some(mut writer) = self.writer.take() {
                let _ = writer.flush();
                let _ = writer.get_ref().sync_all();
            }
        }
        self.lock.take();
    }
}

struct LockGuard {
    file: File,
}

impl LockGuard {
    fn acquire(dir: &Path) -> Result<Self, StoreError> {
        let path = dir.join("writer.lock");
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path)?;
        if fs2::FileExt::try_lock_exclusive(&file).is_err() {
            return Err(StoreError::Locked(path));
        }
        let _ = file.set_len(0);
        let _ = writeln!(file, "pid={}", std::process::id());
        secure_file(&path)?;
        Ok(Self { file })
    }
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        let _ = fs2::FileExt::unlock(&self.file);
    }
}

#[cfg(unix)]
fn secure_file(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = fs::metadata(path)?.permissions();
    permissions.set_mode(0o600);
    fs::set_permissions(path, permissions)
}

#[cfg(unix)]
fn secure_dir(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = fs::metadata(path)?.permissions();
    permissions.set_mode(0o700);
    fs::set_permissions(path, permissions)
}

#[cfg(not(unix))]
fn secure_file(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(not(unix))]
fn secure_dir(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generation_filenames_keep_the_released_name_for_v1() {
        assert_eq!(events_filename(1), "events.jsonl");
        assert_eq!(events_filename(0), "events.v0.jsonl");
        assert_eq!(events_filename(2), "events.v2.jsonl");
    }

    #[test]
    fn broken_handle_refuses_reads_and_appends() {
        let mut handle = JsonlSessionHandle {
            header: SessionHeader::new("E:/work"),
            events_path: PathBuf::from("events.jsonl"),
            access: Access::Write,
            writer: None,
            lock: None,
            next_seq: EventSeq::new(7),
            recovery: RecoveryReport::default(),
            closed: false,
            failed: Some("previous write failed".to_string()),
        };
        assert!(matches!(handle.read_all(), Err(StoreError::Broken(_))));
        assert!(matches!(
            handle.append(&[NewSessionEvent::new(SessionEventData::TurnStart {
                turn: aox_types::TurnId::new(1),
            })]),
            Err(StoreError::Broken(_))
        ));
        assert!(matches!(handle.flush(), Err(StoreError::Broken(_))));
        assert_eq!(handle.next_seq(), EventSeq::new(7));
        handle.close().expect("close still succeeds");
        assert!(matches!(handle.read_all(), Err(StoreError::Closed)));
    }

    #[test]
    fn query_filters_metadata_and_searches_message_text() {
        let temp = tempfile::TempDir::new().unwrap();
        let store = JsonlSessionStore::new(temp.path());
        let mut handle = store.create_session(SessionHeader::new("E:/work")).unwrap();
        handle
            .append(&[NewSessionEvent::visible(SessionEventData::UserMessage {
                message: aox_types::Message::user("the migration plan is ready"),
            })])
            .unwrap();
        handle.flush().unwrap();
        handle.close().unwrap();

        assert_eq!(store.query(&SessionQuery::default()).unwrap().len(), 1);
        let hits = store
            .query(&SessionQuery {
                text: Some("MIGRATION".to_string()),
                ..SessionQuery::default()
            })
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0]
            .snippet
            .as_deref()
            .is_some_and(|snippet| snippet.contains("migration")));
        assert!(store
            .query(&SessionQuery {
                text: Some("absent".to_string()),
                ..SessionQuery::default()
            })
            .unwrap()
            .is_empty());
        assert!(store
            .query(&SessionQuery {
                cwd: Some("E:/other".to_string()),
                ..SessionQuery::default()
            })
            .unwrap()
            .is_empty());
    }

    #[test]
    fn d4_query_filters_by_time_provider_title_tool_origin_and_errors() {
        use aox_session::SelectionReason;
        let temp = tempfile::TempDir::new().unwrap();
        let store = JsonlSessionStore::new(temp.path());

        let mut ok_header = SessionHeader::new("E:/work/one");
        ok_header.origin = aox_session::SessionOrigin::Fork;
        let mut h1 = store.create_session(ok_header).unwrap();
        h1.append(&[
            NewSessionEvent::visible(SessionEventData::UserMessage {
                message: aox_types::Message::user("Refactor auth"),
            }),
            NewSessionEvent::new(SessionEventData::ModelSelectionChanged {
                from: None,
                to: aox_session::ModelSelectionRecord {
                    provider_id: "anthropic-work".to_string(),
                    provider_kind: "anthropic".to_string(),
                    model_key: "claude-sonnet-5-5".to_string(),
                    upstream_model: "claude-sonnet-5-5".to_string(),
                    reasoning_effort: None,
                },
                reason: SelectionReason::User,
                source: aox_session::SelectionSource::Tui,
            }),
            NewSessionEvent::new(SessionEventData::ToolCall {
                turn: aox_types::TurnId::new(1),
                step: aox_types::StepId::new(1),
                call_id: aox_types::ToolCallId::new("c1").unwrap(),
                name: "read_file".to_string(),
                arguments: "{}".to_string(),
            }),
        ])
        .unwrap();
        h1.flush().unwrap();
        let id1 = h1.header().id;
        h1.close().unwrap();

        let mut err_header = SessionHeader::new("E:/work/two");
        err_header.origin = aox_session::SessionOrigin::User;
        let mut h2 = store.create_session(err_header).unwrap();
        h2.append(&[
            NewSessionEvent::visible(SessionEventData::UserMessage {
                message: aox_types::Message::user("Debug build"),
            }),
            NewSessionEvent::new(SessionEventData::TurnEnd {
                turn: aox_types::TurnId::new(1),
                reason: aox_session::TurnEndReason::Error {
                    code: "io_error".to_string(),
                    message: "disk full".to_string(),
                },
            }),
        ])
        .unwrap();
        h2.flush().unwrap();
        let id2 = h2.header().id;
        h2.close().unwrap();

        let by_provider = store
            .query(&SessionQuery {
                provider: Some("ANTHROPIC".to_string()),
                title: Some("auth".to_string()),
                tool: Some("read_file".to_string()),
                origin: Some(aox_session::SessionOrigin::Fork),
                ..SessionQuery::default()
            })
            .unwrap();
        assert_eq!(by_provider.len(), 1);
        assert_eq!(by_provider[0].summary.id, id1);

        let by_err = store
            .query(&SessionQuery {
                errors_only: true,
                since_ms: Some(0),
                until_ms: Some(i64::MAX),
                ..SessionQuery::default()
            })
            .unwrap();
        assert_eq!(by_err.len(), 1);
        assert_eq!(by_err[0].summary.id, id2);
    }
}
