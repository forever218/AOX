//! Optional session-event telemetry sinks. The session log remains the source
//! of truth; a sink receives copies and must never become a second store.

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aox_session::SessionEvent;
use serde_json::{json, Value};
use tokio::sync::mpsc;

pub trait TelemetrySink: Send + Sync {
    fn record(&self, event: &SessionEvent);
    fn flush(&self);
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

/// A bounded OTLP/HTTP logs exporter. Records are dropped when the queue is
/// full; the session log and local audit remain authoritative.
pub struct OtlpTelemetry {
    sender: mpsc::Sender<Value>,
}

impl OtlpTelemetry {
    /// Creates the exporter when `AOX_OTLP_ENDPOINT` is set and a Tokio
    /// runtime is available. Headers come from `AOX_OTLP_HEADERS`
    /// (`key=value,key2=value2`).
    #[must_use]
    pub fn from_env() -> Option<Self> {
        let endpoint = std::env::var("AOX_OTLP_ENDPOINT").ok()?;
        let endpoint = endpoint.trim().to_string();
        if !(endpoint.starts_with("http://") || endpoint.starts_with("https://")) {
            return None;
        }
        let headers = parse_headers(std::env::var("AOX_OTLP_HEADERS").ok().as_deref());
        let handle = tokio::runtime::Handle::try_current().ok()?;
        let (sender, receiver) = mpsc::channel(1024);
        handle.spawn(async move {
            run_otlp_worker(endpoint, headers, receiver).await;
        });
        Some(Self { sender })
    }
}

impl TelemetrySink for OtlpTelemetry {
    fn record(&self, event: &SessionEvent) {
        let Some(value) = redacted_event(event) else {
            return;
        };
        let _ = self.sender.try_send(value);
    }

    fn flush(&self) {
        // The worker batches on a timer; there is no synchronous ack without
        // blocking the core on the network.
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
    endpoint: String,
    headers: Vec<(String, String)>,
    mut receiver: mpsc::Receiver<Value>,
) {
    let client = reqwest::Client::new();
    let mut batch = Vec::new();
    let mut ticker = tokio::time::interval(Duration::from_millis(500));
    loop {
        tokio::select! {
            received = receiver.recv() => {
                match received {
                    Some(value) => {
                        batch.push(value);
                        if batch.len() >= 64 {
                            send_otlp_batch(&client, &endpoint, &headers, &batch).await;
                            batch.clear();
                        }
                    }
                    None => break,
                }
            }
            _ = ticker.tick() => {
                if !batch.is_empty() {
                    send_otlp_batch(&client, &endpoint, &headers, &batch).await;
                    batch.clear();
                }
            }
        }
    }
    if !batch.is_empty() {
        send_otlp_batch(&client, &endpoint, &headers, &batch).await;
    }
}

async fn send_otlp_batch(
    client: &reqwest::Client,
    endpoint: &str,
    headers: &[(String, String)],
    batch: &[Value],
) {
    let mut request = client
        .post(endpoint)
        .header("content-type", "application/json")
        .json(&otlp_payload(batch));
    for (name, value) in headers {
        request = request.header(name, value);
    }
    let _ = request.send().await;
}

fn otlp_payload(batch: &[Value]) -> Value {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos())
        .to_string();
    let records = batch
        .iter()
        .map(|event| {
            json!({
                "timeUnixNano": timestamp,
                "severityText": "INFO",
                "body": {"stringValue": event.to_string()},
            })
        })
        .collect::<Vec<_>>();
    json!({
        "resourceLogs": [{
            "resource": {
                "attributes": [{
                    "key": "service.name",
                    "value": {"stringValue": "aox"}
                }]
            },
            "scopeLogs": [{
                "scope": {"name": "aox.session"},
                "logRecords": records
            }]
        }]
    })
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
}
