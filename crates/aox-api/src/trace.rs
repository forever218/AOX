//! Opt-in JSONL diagnostics with span-like timing.
//!
//! Current call sites pass only session ids, tool names, booleans, error
//! codes, and durations; they do not pass prompts, tool content, credentials,
//! or paths. Every value still passes through the shared secret redactor as
//! defense in depth. New callers must keep this metadata-only contract. A
//! missing or unwritable file disables tracing instead of failing the session.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use aox_session::{SessionEvent, SessionEventData};
use aox_types::{redact_value, TokenUsage};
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
    spans: Mutex<TraceSpans>,
}

#[derive(Default)]
struct TraceSpans {
    llm_steps: BTreeMap<(u32, u32), Instant>,
    tool_names: BTreeMap<String, String>,
    tool_calls: BTreeMap<String, (String, Instant)>,
    compactions: BTreeMap<u32, Instant>,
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
                spans: Mutex::new(TraceSpans::default()),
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

    /// Observes committed session events and emits metadata-only span events
    /// (`llm.step`, `tool.call`, `compaction`) without prompts, paths, or
    /// tool arguments.
    pub fn observe_session_event(&self, event: &SessionEvent) {
        let Some(inner) = &self.inner else {
            return;
        };
        match &event.data {
            SessionEventData::StepStart { turn, step } => {
                inner
                    .spans
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .llm_steps
                    .insert((turn.get(), step.get()), Instant::now());
            }
            SessionEventData::Custom { type_name, payload } if type_name == "llm_timing" => {
                let turn = payload
                    .get("turn")
                    .and_then(Value::as_u64)
                    .and_then(|value| u32::try_from(value).ok())
                    .unwrap_or(0);
                let step = payload
                    .get("step")
                    .and_then(Value::as_u64)
                    .and_then(|value| u32::try_from(value).ok())
                    .unwrap_or(0);
                let started = inner
                    .spans
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .llm_steps
                    .remove(&(turn, step));
                let duration_ms = payload
                    .get("total_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or_else(|| {
                        started.map_or(0, |instant| {
                            u64::try_from(instant.elapsed().as_millis()).unwrap_or(u64::MAX)
                        })
                    });
                self.record(
                    "info",
                    "llm.step",
                    json!({
                        "turn": turn,
                        "step": step,
                        "ttft_ms": payload.get("ttft_ms").and_then(Value::as_u64).unwrap_or(0),
                        "decode_ms": payload.get("decode_ms").and_then(Value::as_u64).unwrap_or(0),
                        "duration_ms": duration_ms,
                    }),
                );
            }
            SessionEventData::ToolCall { call_id, name, .. } => {
                inner
                    .spans
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .tool_names
                    .insert(call_id.as_str().to_string(), name.clone());
            }
            SessionEventData::ToolStarted { call_id, .. } => {
                let mut spans = inner
                    .spans
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let name = spans
                    .tool_names
                    .get(call_id.as_str())
                    .cloned()
                    .unwrap_or_default();
                spans
                    .tool_calls
                    .insert(call_id.as_str().to_string(), (name, Instant::now()));
            }
            SessionEventData::ToolResult { turn, step, result } => {
                let mut spans = inner
                    .spans
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let tracked = spans.tool_calls.remove(result.call_id.as_str());
                let known_name = spans.tool_names.remove(result.call_id.as_str());
                drop(spans);
                let (name, duration_ms) = match tracked {
                    Some((name, started)) => (
                        name,
                        u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                    ),
                    None => (known_name.unwrap_or_default(), 0),
                };
                self.record(
                    if result.is_error { "warn" } else { "info" },
                    "tool.call",
                    json!({
                        "turn": turn.get(),
                        "step": step.get(),
                        "call_id": result.call_id.as_str(),
                        "name": name,
                        "ok": !result.is_error,
                        "code": result.error.as_ref().map(|error| error.code.as_str()).unwrap_or(""),
                        "duration_ms": duration_ms,
                    }),
                );
            }
            SessionEventData::CompactionStart { turn } => {
                inner
                    .spans
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .compactions
                    .insert(turn.get(), Instant::now());
            }
            SessionEventData::CompactionEnd { turn, error, usage } => {
                let started = inner
                    .spans
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .compactions
                    .remove(&turn.get());
                let duration_ms = started.map_or(0, |instant| {
                    u64::try_from(instant.elapsed().as_millis()).unwrap_or(u64::MAX)
                });
                self.record(
                    if error.is_some() { "warn" } else { "info" },
                    "compaction",
                    json!({
                        "turn": turn.get(),
                        "ok": error.is_none(),
                        "tokens": usage.as_ref().map_or(0, TokenUsage::total_tokens),
                        "duration_ms": duration_ms,
                    }),
                );
            }
            _ => {}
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

    #[test]
    fn d8_trace_observes_llm_tool_and_compaction_spans_without_payload_leaks() {
        use aox_session::NewSessionEvent;
        use aox_types::{ErrorCode, EventSeq, StepId, ToolCallId, ToolResult, TurnId};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trace.jsonl");
        let sink = TraceSink::open(&path);

        let events = vec![
            SessionEvent::materialize(
                NewSessionEvent::new(SessionEventData::StepStart {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                }),
                EventSeq::new(1),
            ),
            SessionEvent::materialize(
                NewSessionEvent::new(SessionEventData::Custom {
                    type_name: "llm_timing".to_string(),
                    payload: json!({"turn": 1, "step": 1, "ttft_ms": 12, "decode_ms": 18, "total_ms": 30}),
                }),
                EventSeq::new(2),
            ),
            SessionEvent::materialize(
                NewSessionEvent::new(SessionEventData::ToolCall {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    call_id: ToolCallId::new("c1").unwrap(),
                    name: "read_file".to_string(),
                    arguments: r#"{"file_path":"/secret/prompt/path.txt"}"#.to_string(),
                }),
                EventSeq::new(3),
            ),
            SessionEvent::materialize(
                NewSessionEvent::new(SessionEventData::ToolStarted {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    call_id: ToolCallId::new("c1").unwrap(),
                }),
                EventSeq::new(4),
            ),
            SessionEvent::materialize(
                NewSessionEvent::new(SessionEventData::ToolResult {
                    turn: TurnId::new(1),
                    step: StepId::new(1),
                    result: ToolResult::error(
                        ToolCallId::new("c1").unwrap(),
                        ErrorCode::ToolError,
                        "secret/path failure",
                    ),
                }),
                EventSeq::new(5),
            ),
            SessionEvent::materialize(
                NewSessionEvent::new(SessionEventData::CompactionStart {
                    turn: TurnId::new(1),
                }),
                EventSeq::new(6),
            ),
            SessionEvent::materialize(
                NewSessionEvent::new(SessionEventData::CompactionEnd {
                    turn: TurnId::new(1),
                    error: None,
                    usage: Some(TokenUsage {
                        input_tokens: 120,
                        output_tokens: 30,
                        ..TokenUsage::default()
                    }),
                }),
                EventSeq::new(7),
            ),
        ];
        for event in &events {
            sink.observe_session_event(event);
        }

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"event\":\"llm.step\""));
        assert!(text.contains("\"event\":\"tool.call\""));
        assert!(text.contains("\"event\":\"compaction\""));
        assert!(text.contains("\"duration_ms\":30"));
        assert!(!text.contains("/secret/prompt/path.txt"));
        assert!(!text.contains("secret/path failure"));
    }
}
