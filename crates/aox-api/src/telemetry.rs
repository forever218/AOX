//! Optional session-event telemetry sinks. The session log remains the source
//! of truth; a sink receives copies and must never become a second store.

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aox_session::SessionEvent;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::TraceSink;

pub const MAX_OTLP_BATCH_BYTES: usize = 4_000_000;

pub trait TelemetrySink: Send + Sync {
    fn record(&self, event: &SessionEvent);
    fn record_custom(&self, _level: &str, _event_type: &str, _payload: Value) {}
    fn flush(&self);
    fn shutdown(&self) {
        self.flush();
    }
}

/// A bounded, redacted JSONL sink for a local collector.
pub struct JsonlTelemetry {
    path: PathBuf,
    writer: Mutex<BufWriter<File>>,
}

impl JsonlTelemetry {
    pub fn open(path: impl Into<PathBuf>) -> std::io::Result<Self> {
        let path = path.into();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        Ok(Self {
            path,
            writer: Mutex::new(BufWriter::new(file)),
        })
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl TelemetrySink for JsonlTelemetry {
    fn record(&self, event: &SessionEvent) {
        let Ok(mut value) = serde_json::to_value(event) else {
            return;
        };
        aox_types::redact_value(&mut value);
        let Ok(mut writer) = self.writer.lock() else {
            return;
        };
        if serde_json::to_writer(&mut *writer, &value).is_ok() {
            let _ = writer.write_all(b"\n");
            // A local telemetry stream is small and diagnostic; flushing per
            // record keeps a crash from losing the last few events.
            let _ = writer.flush();
        }
    }

    fn flush(&self) {
        if let Ok(mut writer) = self.writer.lock() {
            let _ = writer.flush();
        }
    }
}

/// Configuration for the bounded OTLP/HTTP logs exporter.
#[derive(Clone, Debug)]
pub struct OtlpConfig {
    pub endpoint: String,
    pub headers: Vec<(String, String)>,
    pub batch_size: usize,
    pub flush_interval: Duration,
    pub timeout: Duration,
    pub max_retries: u32,
    pub service_name: String,
    pub trace: Option<TraceSink>,
}

impl OtlpConfig {
    #[must_use]
    pub fn new(endpoint: impl Into<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
            headers: Vec::new(),
            batch_size: 64,
            flush_interval: Duration::from_millis(500),
            timeout: Duration::from_secs(5),
            max_retries: 2,
            service_name: "aox".to_string(),
            trace: None,
        }
    }

    #[must_use]
    pub fn with_trace(mut self, trace: TraceSink) -> Self {
        self.trace = Some(trace);
        self
    }
}

struct OtlpEntry {
    severity: String,
    event_type: String,
    payload: Value,
}

enum TelemetryCommand {
    Record(OtlpEntry),
    Flush(std::sync::mpsc::SyncSender<()>),
    Shutdown(std::sync::mpsc::SyncSender<()>),
}

#[derive(Default)]
struct OtlpDiagnostics {
    last_error: Mutex<Option<String>>,
    failed_batches: AtomicU64,
    dropped_records: AtomicU64,
    truncated_records: AtomicU64,
}

impl OtlpDiagnostics {
    fn record_error(
        &self,
        trace: Option<&TraceSink>,
        endpoint: &str,
        status: Option<u16>,
        message: &str,
    ) {
        let safe_endpoint = crate::redact_url_userinfo(endpoint);
        let safe_message = aox_types::redact_secrets(message);
        let summary = match status {
            Some(code) => {
                format!("OTLP export to {safe_endpoint} failed with HTTP {code}: {safe_message}")
            }
            None => format!("OTLP export to {safe_endpoint} failed: {safe_message}"),
        };
        *self
            .last_error
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(summary.clone());
        self.failed_batches.fetch_add(1, Ordering::Relaxed);
        if let Some(trace) = trace {
            trace.record(
                "warn",
                "telemetry.otlp_error",
                json!({
                    "endpoint": safe_endpoint,
                    "status": status,
                    "error": safe_message,
                }),
            );
        }
    }

    fn record_truncated(&self, trace: Option<&TraceSink>, event_type: &str, original_bytes: usize) {
        self.truncated_records.fetch_add(1, Ordering::Relaxed);
        if let Some(trace) = trace {
            trace.record(
                "warn",
                "telemetry.otlp_truncated",
                json!({
                    "event_type": event_type,
                    "original_bytes": original_bytes,
                    "limit_bytes": MAX_OTLP_BATCH_BYTES,
                }),
            );
        }
    }

    fn record_dropped(&self, trace: Option<&TraceSink>, event_type: &str, bytes: usize) {
        self.dropped_records.fetch_add(1, Ordering::Relaxed);
        if let Some(trace) = trace {
            trace.record(
                "warn",
                "telemetry.otlp_dropped",
                json!({
                    "event_type": event_type,
                    "bytes": bytes,
                    "limit_bytes": MAX_OTLP_BATCH_BYTES,
                }),
            );
        }
    }
}

/// A bounded OTLP/HTTP logs exporter. Records are dropped when the queue is
/// full; the session log and local audit remain authoritative.
pub struct OtlpTelemetry {
    sender: mpsc::Sender<TelemetryCommand>,
    worker_thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    diagnostics: Arc<OtlpDiagnostics>,
}

impl OtlpTelemetry {
    /// Creates the exporter when `AOX_OTLP_ENDPOINT` is set. When called
    /// outside a Tokio runtime (such as the TUI main thread), a dedicated
    /// background thread owns a `current_thread` runtime. Headers come from
    /// `AOX_OTLP_HEADERS` (`key=value,key2=value2`).
    #[must_use]
    pub fn from_env() -> Option<Self> {
        Self::from_env_internal(None)
    }

    #[must_use]
    pub fn from_env_with_trace(trace: TraceSink) -> Option<Self> {
        Self::from_env_internal(Some(trace))
    }

    fn from_env_internal(trace: Option<TraceSink>) -> Option<Self> {
        let endpoint = std::env::var("AOX_OTLP_ENDPOINT").ok()?;
        let mut config = OtlpConfig::new(endpoint);
        config.trace = trace;
        config.headers = parse_headers(std::env::var("AOX_OTLP_HEADERS").ok().as_deref());
        if let Some(batch) = std::env::var("AOX_OTLP_BATCH_SIZE")
            .ok()
            .and_then(|raw| raw.trim().parse::<usize>().ok())
            .filter(|size| *size > 0)
        {
            config.batch_size = batch.min(1024);
        }
        if let Some(ms) = std::env::var("AOX_OTLP_FLUSH_MS")
            .ok()
            .and_then(|raw| raw.trim().parse::<u64>().ok())
            .filter(|ms| *ms >= 10)
        {
            config.flush_interval = Duration::from_millis(ms);
        }
        if let Some(retries) = std::env::var("AOX_OTLP_RETRIES")
            .ok()
            .and_then(|raw| raw.trim().parse::<u32>().ok())
        {
            config.max_retries = retries.min(5);
        }
        if let Ok(service) = std::env::var("AOX_SERVICE_NAME") {
            let trimmed = service.trim();
            if !trimmed.is_empty() {
                config.service_name = trimmed.to_string();
            }
        }
        Self::with_config(config)
    }

    /// Creates the exporter with an explicit configuration, validating the
    /// endpoint URL scheme and starting a Tokio task or fallback thread.
    #[must_use]
    pub fn with_config(mut config: OtlpConfig) -> Option<Self> {
        config.endpoint = config.endpoint.trim().to_string();
        if !(config.endpoint.starts_with("http://") || config.endpoint.starts_with("https://")) {
            return None;
        }
        config.batch_size = config.batch_size.clamp(1, 1024);
        if config.service_name.trim().is_empty() {
            config.service_name = "aox".to_string();
        }
        let diagnostics = Arc::new(OtlpDiagnostics::default());
        let worker_diagnostics = diagnostics.clone();
        let (sender, receiver) = mpsc::channel(1024);
        let worker_thread = std::thread::Builder::new()
            .name("aox-otlp".to_string())
            .spawn(move || {
                if let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    runtime.block_on(run_otlp_worker(config, receiver, worker_diagnostics));
                }
            })
            .ok();
        Some(Self {
            sender,
            worker_thread: Mutex::new(worker_thread),
            diagnostics,
        })
    }

    #[must_use]
    pub fn last_error(&self) -> Option<String> {
        self.diagnostics
            .last_error
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    #[must_use]
    pub fn failed_batches(&self) -> u64 {
        self.diagnostics.failed_batches.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn dropped_records(&self) -> u64 {
        self.diagnostics.dropped_records.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn truncated_records(&self) -> u64 {
        self.diagnostics.truncated_records.load(Ordering::Relaxed)
    }

    /// Flushes all pending records and waits for the background worker to finish.
    pub fn shutdown(&self) {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        if self.sender.try_send(TelemetryCommand::Shutdown(tx)).is_ok()
            || self
                .sender
                .blocking_send(TelemetryCommand::Shutdown(tx_fallback()))
                .is_ok()
        {
            let _ = rx.recv_timeout(Duration::from_secs(5));
        }
        let handle = self
            .worker_thread
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }
}

fn tx_fallback() -> std::sync::mpsc::SyncSender<()> {
    let (tx, _) = std::sync::mpsc::sync_channel(1);
    tx
}

impl TelemetrySink for OtlpTelemetry {
    fn record(&self, event: &SessionEvent) {
        let Some(value) = redacted_event(event) else {
            return;
        };
        let event_type = value
            .get("data")
            .and_then(|data| data.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("session.event")
            .to_string();
        let _ = self.sender.try_send(TelemetryCommand::Record(OtlpEntry {
            severity: "INFO".to_string(),
            event_type,
            payload: value,
        }));
    }

    fn record_custom(&self, level: &str, event_type: &str, mut payload: Value) {
        aox_types::redact_value(&mut payload);
        let severity = match level.to_ascii_lowercase().as_str() {
            "error" => "ERROR",
            "warn" | "warning" => "WARN",
            "debug" => "DEBUG",
            "trace" => "TRACE",
            _ => "INFO",
        }
        .to_string();
        let _ = self.sender.try_send(TelemetryCommand::Record(OtlpEntry {
            severity,
            event_type: event_type.to_string(),
            payload,
        }));
    }

    fn flush(&self) {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        if self.sender.try_send(TelemetryCommand::Flush(tx)).is_ok() {
            let _ = rx.recv_timeout(Duration::from_secs(2));
        }
    }

    fn shutdown(&self) {
        OtlpTelemetry::shutdown(self);
    }
}

fn redacted_event(event: &SessionEvent) -> Option<Value> {
    let mut value = serde_json::to_value(event).ok()?;
    aox_types::redact_value(&mut value);
    Some(value)
}

fn parse_headers(raw: Option<&str>) -> Vec<(String, String)> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    raw.split(',')
        .filter_map(|entry| {
            let (name, value) = entry.split_once('=')?;
            let name = name.trim();
            let value = value.trim();
            if name.is_empty() || value.contains(['\r', '\n']) {
                return None;
            }
            Some((name.to_string(), value.to_string()))
        })
        .collect()
}

async fn run_otlp_worker(
    config: OtlpConfig,
    mut receiver: mpsc::Receiver<TelemetryCommand>,
    diagnostics: Arc<OtlpDiagnostics>,
) {
    let client = reqwest::Client::builder()
        .timeout(config.timeout)
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    let mut batch = Vec::new();
    let mut ticker = tokio::time::interval(config.flush_interval);
    let mut shutdown_ack: Option<std::sync::mpsc::SyncSender<()>> = None;
    loop {
        tokio::select! {
            received = receiver.recv() => {
                match received {
                    Some(TelemetryCommand::Record(entry)) => {
                        batch.push(entry);
                        if batch.len() >= config.batch_size {
                            send_otlp_batches(&client, &config, &batch, &diagnostics).await;
                            batch.clear();
                        }
                    }
                    Some(TelemetryCommand::Flush(ack)) => {
                        if !batch.is_empty() {
                            send_otlp_batches(&client, &config, &batch, &diagnostics).await;
                            batch.clear();
                        }
                        let _ = ack.send(());
                    }
                    Some(TelemetryCommand::Shutdown(ack)) => {
                        while let Ok(pending) = receiver.try_recv() {
                            match pending {
                                TelemetryCommand::Record(entry) => batch.push(entry),
                                TelemetryCommand::Flush(flush_ack) => {
                                    if !batch.is_empty() {
                                        send_otlp_batches(&client, &config, &batch, &diagnostics).await;
                                        batch.clear();
                                    }
                                    let _ = flush_ack.send(());
                                }
                                TelemetryCommand::Shutdown(extra_ack) => {
                                    let _ = extra_ack.send(());
                                }
                            }
                        }
                        shutdown_ack = Some(ack);
                        break;
                    }
                    None => break,
                }
            }
            _ = ticker.tick() => {
                if !batch.is_empty() {
                    send_otlp_batches(&client, &config, &batch, &diagnostics).await;
                    batch.clear();
                }
            }
        }
    }
    if !batch.is_empty() {
        send_otlp_batches(&client, &config, &batch, &diagnostics).await;
    }
    if let Some(ack) = shutdown_ack {
        let _ = ack.send(());
    }
}

fn build_log_record(entry: &OtlpEntry, timestamp: &str) -> Value {
    let mut sanitized = entry.payload.clone();
    aox_types::redact_value(&mut sanitized);
    json!({
        "timeUnixNano": timestamp,
        "severityText": entry.severity,
        "attributes": [{
            "key": "aox.event.type",
            "value": {"stringValue": entry.event_type}
        }],
        "body": {"stringValue": sanitized.to_string()},
    })
}

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let suffix = "...[truncated]";
    let keep = max_bytes.saturating_sub(suffix.len());
    let mut end = keep.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{suffix}", &text[..end])
}

fn otlp_envelope_with_records(service_name: &str, records: Vec<Value>) -> Value {
    json!({
        "resourceLogs": [{
            "resource": {
                "attributes": [
                    {
                        "key": "service.name",
                        "value": {"stringValue": service_name}
                    },
                    {
                        "key": "telemetry.sdk.language",
                        "value": {"stringValue": "rust"}
                    }
                ]
            },
            "scopeLogs": [{
                "scope": {
                    "name": "aox.session",
                    "version": env!("CARGO_PKG_VERSION")
                },
                "logRecords": records
            }]
        }]
    })
}

fn split_otlp_payloads(
    service_name: &str,
    batch: &[OtlpEntry],
    trace: Option<&TraceSink>,
    diagnostics: &OtlpDiagnostics,
) -> Vec<Vec<u8>> {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos())
        .to_string();
    let empty_bytes = otlp_envelope_with_records(service_name, Vec::new())
        .to_string()
        .len();
    let mut payloads = Vec::new();
    let mut current: Vec<Value> = Vec::new();
    let mut current_bytes = empty_bytes;

    for entry in batch {
        let mut record = build_log_record(entry, &timestamp);
        let mut serialized_len = record.to_string().len();
        let single_total = empty_bytes.saturating_add(serialized_len);
        if single_total > MAX_OTLP_BATCH_BYTES {
            let body_str = record
                .get("body")
                .and_then(|b| b.get("stringValue"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let raw_overhead = single_total.saturating_sub(body_str.len());
            if MAX_OTLP_BATCH_BYTES > raw_overhead + 64 {
                // Leave generous headroom for JSON string escaping of quotes/backslashes.
                let allowed_raw = (MAX_OTLP_BATCH_BYTES - raw_overhead) / 2;
                let truncated = truncate_utf8(&body_str, allowed_raw.max(32));
                if let Some(body) = record.get_mut("body").and_then(Value::as_object_mut) {
                    body.insert("stringValue".to_string(), Value::String(truncated));
                }
                serialized_len = record.to_string().len();
                if empty_bytes.saturating_add(serialized_len) <= MAX_OTLP_BATCH_BYTES {
                    diagnostics.record_truncated(trace, &entry.event_type, single_total);
                } else {
                    diagnostics.record_dropped(trace, &entry.event_type, single_total);
                    continue;
                }
            } else {
                diagnostics.record_dropped(trace, &entry.event_type, single_total);
                continue;
            }
        }
        let added = serialized_len + usize::from(!current.is_empty());
        if !current.is_empty() && current_bytes.saturating_add(added) > MAX_OTLP_BATCH_BYTES {
            let bytes = otlp_envelope_with_records(service_name, std::mem::take(&mut current))
                .to_string()
                .into_bytes();
            payloads.push(bytes);
            current_bytes = empty_bytes;
        }
        current_bytes =
            current_bytes.saturating_add(serialized_len + usize::from(!current.is_empty()));
        current.push(record);
    }

    if !current.is_empty() {
        let bytes = otlp_envelope_with_records(service_name, current)
            .to_string()
            .into_bytes();
        payloads.push(bytes);
    }
    payloads
}

async fn send_otlp_batches(
    client: &reqwest::Client,
    config: &OtlpConfig,
    batch: &[OtlpEntry],
    diagnostics: &OtlpDiagnostics,
) {
    let payloads = split_otlp_payloads(
        &config.service_name,
        batch,
        config.trace.as_ref(),
        diagnostics,
    );
    for payload_bytes in payloads {
        if payload_bytes.len() > MAX_OTLP_BATCH_BYTES {
            diagnostics.record_dropped(config.trace.as_ref(), "batch", payload_bytes.len());
            continue;
        }
        send_one_otlp_payload(client, config, payload_bytes, diagnostics).await;
    }
}

async fn send_one_otlp_payload(
    client: &reqwest::Client,
    config: &OtlpConfig,
    payload_bytes: Vec<u8>,
    diagnostics: &OtlpDiagnostics,
) {
    let mut attempt = 0u32;
    loop {
        let mut request = client
            .post(&config.endpoint)
            .header("content-type", "application/json")
            .body(payload_bytes.clone());
        for (name, value) in &config.headers {
            request = request.header(name, value);
        }
        let outcome: Result<(), (Option<u16>, String, bool)> = match request.send().await {
            Ok(response) => {
                let status = response.status();
                if status.is_success() {
                    Ok(())
                } else {
                    let code = status.as_u16();
                    let retry = code == 429 || code >= 500;
                    let detail = response.text().await.unwrap_or_default();
                    let detail: String = detail.chars().take(200).collect();
                    Err((Some(code), detail, retry))
                }
            }
            Err(error) => Err((None, error.to_string(), true)),
        };
        let Err((status, detail, retry)) = outcome else {
            return;
        };
        if !retry || attempt >= config.max_retries {
            diagnostics.record_error(config.trace.as_ref(), &config.endpoint, status, &detail);
            return;
        }
        attempt = attempt.saturating_add(1);
        tokio::time::sleep(Duration::from_millis(25 * u64::from(attempt))).await;
    }
}

#[cfg(test)]
fn otlp_payload(batch: &[Value]) -> Value {
    let entries = batch
        .iter()
        .map(|value| OtlpEntry {
            severity: "INFO".to_string(),
            event_type: value
                .get("data")
                .and_then(|data| data.get("type"))
                .and_then(Value::as_str)
                .unwrap_or("session.event")
                .to_string(),
            payload: value.clone(),
        })
        .collect::<Vec<_>>();
    otlp_payload_with_service("aox", &entries)
}

#[cfg(test)]
fn otlp_payload_with_service(service_name: &str, batch: &[OtlpEntry]) -> Value {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos())
        .to_string();
    let records = batch
        .iter()
        .map(|entry| build_log_record(entry, &timestamp))
        .collect::<Vec<_>>();
    otlp_envelope_with_records(service_name, records)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aox_session::SessionEventData;
    use aox_types::EventSeq;
    use tempfile::TempDir;

    #[test]
    fn jsonl_telemetry_redacts_secret_shaped_fields() {
        let temp = TempDir::new().unwrap();
        let sink = JsonlTelemetry::open(temp.path().join("telemetry.jsonl")).unwrap();
        let event = SessionEvent {
            seq: EventSeq::new(1),
            time: 0,
            data: SessionEventData::Custom {
                type_name: "probe".to_string(),
                payload: serde_json::json!({"api_key": "sk-secret", "ok": true}),
            },
            surface: None,
            ignorable: false,
        };
        sink.record(&event);
        sink.flush();
        let text = std::fs::read_to_string(sink.path()).unwrap();
        assert!(text.contains("[REDACTED]"));
        assert!(!text.contains("sk-secret"));
    }

    #[test]
    fn otlp_payload_uses_the_logs_shape() {
        let payload = otlp_payload(&[json!({"event": "tool.finished"})]);
        let text = payload.to_string();
        assert!(text.contains("resourceLogs"));
        assert!(text.contains("service.name"));
        assert!(text.contains("logRecords"));
        assert!(text.contains("tool.finished"));
    }

    #[test]
    fn otlp_records_are_redacted_before_the_queue() {
        let event = SessionEvent {
            seq: EventSeq::new(2),
            time: 0,
            data: SessionEventData::Custom {
                type_name: "probe".to_string(),
                payload: serde_json::json!({"api_key": "sk-secret"}),
            },
            surface: None,
            ignorable: false,
        };
        let value = redacted_event(&event).unwrap();
        let text = value.to_string();
        assert!(text.contains("[REDACTED]"));
        assert!(!text.contains("sk-secret"));
    }

    #[test]
    fn otlp_header_parsing_rejects_injection() {
        let headers = parse_headers(Some("Authorization=Bearer x,X-Bad=a\r\nInjected: y"));
        assert_eq!(
            headers,
            vec![("Authorization".to_string(), "Bearer x".to_string())]
        );
    }

    #[tokio::test]
    async fn d3_otlp_batches_redacts_and_retries_off_runtime() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        use wiremock::matchers::{header, method, path};
        use wiremock::{Mock, MockServer, Request, ResponseTemplate};

        let server = MockServer::start().await;
        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_cb = attempts.clone();
        Mock::given(method("POST"))
            .and(path("/v1/logs"))
            .and(header("x-api-token", "header-val"))
            .respond_with(move |_req: &Request| {
                if attempts_cb.fetch_add(1, Ordering::SeqCst) == 0 {
                    ResponseTemplate::new(503)
                } else {
                    ResponseTemplate::new(200)
                }
            })
            .mount(&server)
            .await;

        let url = format!("{}/v1/logs", server.uri());
        std::thread::spawn(move || {
            let mut config = OtlpConfig::new(url);
            config.headers = vec![("x-api-token".to_string(), "header-val".to_string())];
            config.batch_size = 16;
            config.max_retries = 2;
            config.service_name = "aox-test".to_string();
            let sink = OtlpTelemetry::with_config(config).expect("worker starts without tokio");
            let event = SessionEvent {
                seq: EventSeq::new(1),
                time: 42,
                data: SessionEventData::Custom {
                    type_name: "probe".to_string(),
                    payload: json!({"api_key": "sk-secret-value", "status": "ok"}),
                },
                surface: None,
                ignorable: false,
            };
            sink.record(&event);
            sink.flush();
        })
        .join()
        .expect("otlp thread");

        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 2);
        let body: Value = requests.last().unwrap().body_json().unwrap();
        let text = body.to_string();
        assert!(text.contains("aox-test"));
        assert!(text.contains("[REDACTED]"));
        assert!(!text.contains("sk-secret-value"));
    }

    #[test]
    fn otlp_splits_oversized_batches_and_truncates_huge_records_under_4mb() {
        let diag = OtlpDiagnostics::default();
        let dir = tempfile::tempdir().unwrap();
        let trace = TraceSink::open(dir.path().join("trace.jsonl"));

        // Three 1.6 MB entries must split into multiple batches each <= 4,000,000 bytes.
        let chunk = "a".repeat(1_600_000);
        let entries = (0..3)
            .map(|i| OtlpEntry {
                severity: "INFO".to_string(),
                event_type: format!("big.{i}"),
                payload: json!({"data": chunk}),
            })
            .collect::<Vec<_>>();
        let payloads = split_otlp_payloads("aox-test", &entries, Some(&trace), &diag);
        assert!(payloads.len() >= 2);
        for payload in &payloads {
            assert!(payload.len() <= MAX_OTLP_BATCH_BYTES);
        }

        // A single >4 MB record is safely truncated rather than exceeding the cap.
        let huge = OtlpEntry {
            severity: "INFO".to_string(),
            event_type: "huge".to_string(),
            payload: json!({"data": "z".repeat(4_500_000)}),
        };
        let huge_payloads = split_otlp_payloads("aox-test", &[huge], Some(&trace), &diag);
        assert_eq!(huge_payloads.len(), 1);
        assert!(huge_payloads[0].len() <= MAX_OTLP_BATCH_BYTES);
        assert_eq!(diag.truncated_records.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn otlp_surfaces_http_errors_to_trace_and_flushes_on_shutdown() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/fail"))
            .respond_with(ResponseTemplate::new(500).set_body_string("collector down"))
            .mount(&server)
            .await;

        let dir = tempfile::tempdir().unwrap();
        let trace_path = dir.path().join("trace.jsonl");
        let trace = TraceSink::open(&trace_path);

        let endpoint = format!("{}/v1/fail", server.uri());
        let mut config = OtlpConfig::new(endpoint);
        config.max_retries = 0;
        config.batch_size = 64;
        config.flush_interval = Duration::from_secs(60);
        config.trace = Some(trace);

        let sink = OtlpTelemetry::with_config(config).unwrap();
        let event = SessionEvent {
            seq: EventSeq::new(1),
            time: 1,
            data: SessionEventData::Custom {
                type_name: "probe".to_string(),
                payload: json!({"ok": true}),
            },
            surface: None,
            ignorable: false,
        };
        sink.record(&event);
        // Shutdown must flush the buffered record without waiting 60s for the ticker.
        let sink = tokio::task::spawn_blocking(move || {
            sink.shutdown();
            sink
        })
        .await
        .unwrap();

        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(sink.failed_batches(), 1);
        assert!(sink.last_error().unwrap().contains("HTTP 500"));
        let trace_text = std::fs::read_to_string(&trace_path).unwrap();
        assert!(trace_text.contains("telemetry.otlp_error"));
    }
}
