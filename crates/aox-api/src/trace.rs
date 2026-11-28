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

#[derive(Clone, Default)]
pub struct TraceSink {
    inner: Option<Arc<TraceInner>>,
}

struct TraceInner {
    path: PathBuf,
    file: Mutex<Option<File>>,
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
        Self::open(path)
    }

    /// Opens an explicit trace path. A failure disables tracing.
    #[must_use]
    pub fn open(path: impl Into<PathBuf>) -> Self {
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
}
