use std::fs;
use std::path::Path;

use aox_session::SessionEvent;
use aox_types::EventSeq;
use serde_json::Value;

use crate::StoreError;

pub(crate) struct ReadOutcome {
    pub events: Vec<SessionEvent>,
    pub truncated_bytes: Option<u64>,
    pub discarded_bytes: u64,
    pub ends_with_newline: bool,
    pub last_seq: Option<EventSeq>,
    /// Latest timestamp of any parsed row, including ignorable rows.
    pub max_time: Option<i64>,
    /// Byte length of the contiguous valid prefix, suitable for a raw copy.
    pub valid_bytes: u64,
}

pub(crate) fn empty_outcome() -> ReadOutcome {
    ReadOutcome {
        events: Vec::new(),
        truncated_bytes: None,
        discarded_bytes: 0,
        ends_with_newline: true,
        last_seq: None,
        max_time: None,
        valid_bytes: 0,
    }
}

pub(crate) fn read_events(path: &Path) -> Result<ReadOutcome, StoreError> {
    let bytes = fs::read(path)?;
    let mut events: Vec<SessionEvent> = Vec::new();
    let mut last_seq: Option<EventSeq> = None;
    let mut max_time: Option<i64> = None;
    let mut line_start = 0usize;
    let mut line_no = 0usize;
    let mut valid_bytes = 0u64;

    while line_start < bytes.len() {
        let newline = bytes[line_start..].iter().position(|byte| *byte == b'\n');
        let (content_end, next_start) = match newline {
            Some(offset) => (line_start + offset, line_start + offset + 1),
            None => (bytes.len(), bytes.len()),
        };
        let mut content = &bytes[line_start..content_end];
        if content.last() == Some(&b'\r') {
            content = &content[..content.len() - 1];
        }
        if content.iter().all(u8::is_ascii_whitespace) {
            valid_bytes = next_start as u64;
            line_start = next_start;
            continue;
        }

        line_no += 1;
        match serde_json::from_slice::<SessionEvent>(content) {
            Ok(event) => {
                if let Some(previous) = last_seq {
                    if event.seq != previous.next() {
                        return Err(StoreError::Corrupt {
                            line: line_no,
                            message: format!(
                                "event sequence {} is not contiguous after {}",
                                event.seq, previous
                            ),
                        });
                    }
                } else if event.seq != EventSeq::new(0) {
                    return Err(StoreError::Corrupt {
                        line: line_no,
                        message: format!("first event sequence is {}, expected 0", event.seq),
                    });
                }
                last_seq = Some(event.seq);
                max_time = Some(max_time.map_or(event.time, |time| time.max(event.time)));
                events.push(event);
            }
            Err(error) => {
                let Ok(value) = serde_json::from_slice::<Value>(content) else {
                    if newline.is_none() {
                        return Ok(ReadOutcome {
                            events,
                            truncated_bytes: Some(line_start as u64),
                            discarded_bytes: (bytes.len() - line_start) as u64,
                            ends_with_newline: false,
                            last_seq,
                            max_time,
                            valid_bytes,
                        });
                    }
                    return Err(StoreError::Corrupt {
                        line: line_no,
                        message: error.to_string(),
                    });
                };
                if value.get("ignorable").and_then(Value::as_bool) != Some(true) {
                    return Err(StoreError::Corrupt {
                        line: line_no,
                        message: format!("unknown or invalid session event: {error}"),
                    });
                }
                let Some(seq) = value.get("seq").and_then(Value::as_u64) else {
                    return Err(StoreError::Corrupt {
                        line: line_no,
                        message: "ignorable event has no sequence".to_string(),
                    });
                };
                if let Some(time) = value.get("time").and_then(Value::as_i64) {
                    max_time = Some(max_time.map_or(time, |current| current.max(time)));
                }
                let seq = EventSeq::new(seq);
                if let Some(previous) = last_seq {
                    if seq != previous.next() {
                        return Err(StoreError::Corrupt {
                            line: line_no,
                            message: format!(
                                "event sequence {} is not contiguous after {}",
                                seq, previous
                            ),
                        });
                    }
                } else if seq != EventSeq::new(0) {
                    return Err(StoreError::Corrupt {
                        line: line_no,
                        message: format!("first event sequence is {}, expected 0", seq),
                    });
                }
                last_seq = Some(seq);
            }
        }
        valid_bytes = next_start as u64;
        line_start = next_start;
    }

    Ok(ReadOutcome {
        events,
        truncated_bytes: None,
        discarded_bytes: 0,
        ends_with_newline: bytes.last().is_none_or(|byte| *byte == b'\n'),
        last_seq,
        max_time,
        valid_bytes,
    })
}

/// Reads a historic generation as raw objects. The typed reader cannot decode
/// event or payload shapes that a migration is meant to transform, so only the
/// envelope invariants (object + contiguous sequence) are checked here.
pub(crate) fn read_raw(path: &Path) -> Result<Vec<Value>, StoreError> {
    let bytes = fs::read(path)?;
    let mut values = Vec::new();
    let mut last_seq: Option<u64> = None;
    let mut line_start = 0usize;
    let mut line_no = 0usize;

    while line_start < bytes.len() {
        let newline = bytes[line_start..].iter().position(|byte| *byte == b'\n');
        let (content_end, next_start) = match newline {
            Some(offset) => (line_start + offset, line_start + offset + 1),
            None => (bytes.len(), bytes.len()),
        };
        let mut content = &bytes[line_start..content_end];
        if content.last() == Some(&b'\r') {
            content = &content[..content.len() - 1];
        }
        if content.iter().all(u8::is_ascii_whitespace) {
            line_start = next_start;
            continue;
        }

        line_no += 1;
        let value: Value = match serde_json::from_slice(content) {
            Ok(value) => value,
            Err(error) => {
                if newline.is_none() {
                    break;
                }
                return Err(StoreError::Corrupt {
                    line: line_no,
                    message: error.to_string(),
                });
            }
        };
        if !value.is_object() {
            return Err(StoreError::Corrupt {
                line: line_no,
                message: "session event is not a JSON object".to_string(),
            });
        }
        let seq = value
            .get("seq")
            .and_then(Value::as_u64)
            .ok_or_else(|| StoreError::Corrupt {
                line: line_no,
                message: "session event has no numeric sequence".to_string(),
            })?;
        match last_seq {
            Some(previous) if seq != previous.saturating_add(1) => {
                return Err(StoreError::Corrupt {
                    line: line_no,
                    message: format!("event sequence {seq} is not contiguous after {previous}"),
                });
            }
            None if seq != 0 => {
                return Err(StoreError::Corrupt {
                    line: line_no,
                    message: format!("first event sequence is {seq}, expected 0"),
                });
            }
            _ => {}
        }
        last_seq = Some(seq);
        values.push(value);
        line_start = next_start;
    }

    Ok(values)
}
