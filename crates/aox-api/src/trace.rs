//! Opt-in JSONL diagnostics with span-like timing.
//!
//! Current call sites pass only session ids, tool names, booleans, error
//! codes, and durations; they do not pass prompts, tool content, credentials,
//! or paths. Every value still passes through the shared secret redactor as
//! defense in depth. New callers must keep this metadata-only contract. A
//! missing or unwritable file disables tracing instead of failing the session.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use aox_types::redact_value;
use serde_json::{json, Value};

pub const TRACE_FILE_ENV: &str = "AOX_DIAGNOSTICS_FILE";
pub const TRACE_LEVEL_ENV: &str = "AOX_DIAGNOSTICS_LEVEL";
const DEFAULT_MAX_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Clone, Default)]
pub struct TraceSink {
    inner: Option<Arc<TraceInner>>,
}

struct TraceInner {
    path: PathBuf,
    file: Mutex<Option<File>>,
    min_level: u8,
    max_bytes: u64,
}

impl std::fmt::Debug for TraceSink {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TraceSink")
            .field("enabled", &self.inner.is_some())
            .finish()
    }
}

impl TraceSink {
    #[must_use]
    pub fn from_env(session_dir: Option<&Path>) -> Self {
        let Some(path) = std::env::var_os(TRACE_FILE_ENV).map(PathBuf::from) else {
            return Self::default();
        };
        let path = if path.is_relative() {
            session_dir.map_or(path.clone(), |dir| dir.join(&path))
        } else {
            path
        };
        let level = std::env::var(TRACE_LEVEL_ENV).unwrap_or_else(|_| "info".to_string());
        Self::open_with_limits(path, &level, DEFAULT_MAX_BYTES)
    }

    /// Opens an explicit trace path. A failure disables tracing.
    #[must_use]
    pub fn open(path: impl Into<PathBuf>) -> Self {
        Self::open_with_limits(path, "info", DEFAULT_MAX_BYTES)
    }

    fn open_with_limits(path: impl Into<PathBuf>, level: &str, max_bytes: u64) -> Self {
        let path = path.into();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() && fs::create_dir_all(parent).is_err() {
                return Self::default();
            }
        }
        let Ok(file) = OpenOptions::new().create(true).append(true).open(&path) else {
            return Self::default();
        };
        Self {
            inner: Some(Arc::new(TraceInner {
                path,
                file: Mutex::new(Some(file)),
                min_level: level_rank(level),
                max_bytes,
            })),
        }
    }

    #[must_use]
    pub fn enabled(&self) -> bool {
        self.inner.is_some()
    }

    #[must_use]
    pub fn path(&self) -> Option<PathBuf> {
        self.inner.as_ref().map(|inner| inner.path.clone())
    }

    pub fn record(&self, level: &str, event: &str, mut fields: Value) {
        let Some(inner) = &self.inner else {
            return;
        };
        if level_rank(level) > inner.min_level {
            return;
        }
        redact_value(&mut fields);
        let record = json!({
            "ts": now_millis(),
            "level": level,
            "event": event,
            "fields": fields,
        });
        let mut line = record.to_string();
        line.push('\n');
        let mut slot = inner
            .file
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        rotate_if_needed(inner, &mut slot, line.len());
        if let Some(file) = slot.as_mut() {
            if let Err(error) = file.write_all(line.as_bytes()).and_then(|()| file.flush()) {
                let _ = error;
                *slot = None;
            }
        }
    }

    #[must_use]
    pub fn span(&self, event: &'static str, fields: Value) -> TraceSpan {
        TraceSpan {
            sink: self.clone(),
            event,
            fields,
            start: Instant::now(),
            closed: false,
        }
    }
}

fn rotate_if_needed(inner: &TraceInner, slot: &mut Option<File>, incoming: usize) {
    let Some(file) = slot.as_mut() else {
        return;
    };
    let Ok(metadata) = file.metadata() else {
        return;
    };
    if metadata.len() + incoming as u64 <= inner.max_bytes {
        return;
    }
    let rotated = match inner.path.file_name() {
        Some(name) => {
            let mut name = name.to_os_string();
            name.push(".1");
            inner.path.with_file_name(name)
        }
        None => return,
    };
    let _ = fs::remove_file(&rotated);
    if fs::rename(&inner.path, &rotated).is_err() {
        return;
    }
    *slot = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&inner.path)
        .ok();
}

fn level_rank(level: &str) -> u8 {
    match level.to_ascii_lowercase().as_str() {
        "error" => 1,
        "warn" | "warning" => 2,
        "info" => 3,
        "debug" => 4,
        "trace" => 5,
        _ => 3,
    }
}

pub struct TraceSpan {
    sink: TraceSink,
    event: &'static str,
    fields: Value,
    start: Instant,
    closed: bool,
}

impl TraceSpan {
    pub fn end(mut self, level: &str, mut extra: Value) {
        let duration = self.start.elapsed().as_millis();
        if let (Some(fields), Some(extra)) = (self.fields.as_object_mut(), extra.as_object_mut()) {
            for (key, value) in extra.iter() {
                fields.insert(key.clone(), value.clone());
            }
            fields.insert("duration_ms".to_string(), json!(duration));
        }
        self.sink.record(level, self.event, self.fields.clone());
        self.closed = true;
    }
}

impl Drop for TraceSpan {
    fn drop(&mut self) {
        if self.closed {
            return;
        }
        if let Some(fields) = self.fields.as_object_mut() {
            fields.insert(
                "duration_ms".to_string(),
                json!(self.start.elapsed().as_millis()),
            );
        }
        self.sink.record("info", self.event, self.fields.clone());
    }
}

pub(crate) fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_records_are_jsonl_and_redacted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trace.jsonl");
        let sink = TraceSink::open(&path);
        assert!(sink.enabled());
        sink.record(
            "info",
            "tool.completed",
            json!({"name": "shell", "authorization": "Bearer sk-secret"}),
        );
        let span = sink.span("turn", json!({"session": "s"}));
        span.end("info", json!({"ok": true}));

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"event\":\"tool.completed\""));
        assert!(text.contains("\"event\":\"turn\""));
        assert!(text.contains("duration_ms"));
        assert!(!text.contains("sk-secret"));
        assert!(text
            .lines()
            .all(|line| serde_json::from_str::<Value>(line).is_ok()));
    }

    #[test]
    fn trace_level_filters_lower_levels() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trace.jsonl");
        let sink = TraceSink::open_with_limits(&path, "warn", DEFAULT_MAX_BYTES);
        sink.record("info", "hidden", json!({}));
        sink.record("warn", "visible", json!({}));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("hidden"));
        assert!(text.contains("visible"));
    }

    #[test]
    fn trace_rotates_when_the_file_reaches_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trace.jsonl");
        let sink = TraceSink::open_with_limits(&path, "info", 512);
        for index in 0..64 {
            sink.record("info", "tick", json!({"index": index}));
        }
        let rotated = dir.path().join("trace.jsonl.1");
        assert!(rotated.exists());
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("\"event\":\"tick\""));
    }
}
