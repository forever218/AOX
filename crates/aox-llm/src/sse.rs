//! Incremental Server-Sent Events (SSE) decoder that surfaces comment keep-alives.

use std::collections::VecDeque;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SseFrame {
    Comment(String),
    Event { event: String, data: String },
}

#[derive(Debug, Default)]
pub struct SseDecoder {
    bytes: Vec<u8>,
    saw_first_line: bool,
    pending_cr: bool,
    event_type: Option<String>,
    data: String,
    has_data: bool,
    queue: VecDeque<SseFrame>,
}

impl SseDecoder {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<SseFrame>, String> {
        self.bytes.extend_from_slice(chunk);
        if self.pending_cr && !self.bytes.is_empty() {
            self.pending_cr = false;
            if self.bytes[0] == b'\n' {
                self.bytes.drain(..1);
            }
        }
        while let Some((line, consumed)) = next_line(&self.bytes, &mut self.pending_cr)? {
            self.bytes.drain(..consumed);
            self.process_line(&line);
        }
        Ok(self.queue.drain(..).collect())
    }

    /// Flushes any trailing line without a newline at stream EOF and reports
    /// whether incomplete trailing UTF-8 bytes remain.
    pub fn finish(&mut self) -> Result<Vec<SseFrame>, String> {
        if self.pending_cr && !self.bytes.is_empty() {
            self.pending_cr = false;
            if self.bytes[0] == b'\n' {
                self.bytes.drain(..1);
            }
        }
        if !self.bytes.is_empty() {
            let line = std::str::from_utf8(&self.bytes)
                .map_err(|error| format!("invalid UTF-8 in SSE stream: {error}"))?
                .to_string();
            self.bytes.clear();
            self.process_line(&line);
        }
        Ok(self.queue.drain(..).collect())
    }

    fn process_line(&mut self, raw_line: &str) {
        let mut line = raw_line;
        if !self.saw_first_line {
            self.saw_first_line = true;
            line = line.strip_prefix('\u{feff}').unwrap_or(line);
        }
        if line.is_empty() {
            if self.has_data {
                if self.data.ends_with('\n') {
                    self.data.pop();
                }
                let event = self
                    .event_type
                    .take()
                    .unwrap_or_else(|| "message".to_string());
                let data = std::mem::take(&mut self.data);
                self.has_data = false;
                self.queue.push_back(SseFrame::Event { event, data });
            } else {
                self.event_type = None;
            }
            return;
        }
        if let Some(comment) = line.strip_prefix(':') {
            let comment = comment.strip_prefix(' ').unwrap_or(comment);
            self.queue.push_back(SseFrame::Comment(comment.to_string()));
            return;
        }
        let (field, value) = match line.split_once(':') {
            Some((field, rest)) => (field, rest.strip_prefix(' ').unwrap_or(rest)),
            None => (line, ""),
        };
        match field {
            "event" => {
                self.event_type = Some(value.to_string());
            }
            "data" => {
                self.data.push_str(value);
                self.data.push('\n');
                self.has_data = true;
            }
            "id" | "retry" => {}
            _ => {}
        }
    }
}

fn next_line(bytes: &[u8], pending_cr: &mut bool) -> Result<Option<(String, usize)>, String> {
    if bytes.is_empty() {
        return Ok(None);
    }
    for (idx, &byte) in bytes.iter().enumerate() {
        if byte == b'\n' || byte == b'\r' {
            let line = std::str::from_utf8(&bytes[..idx])
                .map_err(|error| format!("invalid UTF-8 in SSE stream: {error}"))?
                .to_string();
            let consumed = if byte == b'\r' {
                if idx + 1 < bytes.len() {
                    if bytes[idx + 1] == b'\n' {
                        idx + 2
                    } else {
                        idx + 1
                    }
                } else {
                    *pending_cr = true;
                    idx + 1
                }
            } else {
                idx + 1
            };
            return Ok(Some((line, consumed)));
        }
    }
    // Validate complete UTF-8 prefix; allow up to 3 trailing incomplete bytes.
    if let Err(error) = std::str::from_utf8(bytes) {
        if error.error_len().is_some() {
            return Err(format!("invalid UTF-8 in SSE stream: {error}"));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_comments_multiline_data_and_split_utf8() {
        let mut decoder = SseDecoder::new();
        let part1 = b"\xef\xbb\xbf: keep-alive\r\nevent: message_start\r\ndata: {\"a\":\xe4";
        let part2 = b"\xb8\xad}\r\ndata: more\r\n\r\n";
        let frames1 = decoder.push(part1).unwrap();
        assert_eq!(frames1, vec![SseFrame::Comment("keep-alive".to_string())]);
        let frames2 = decoder.push(part2).unwrap();
        assert_eq!(
            frames2,
            vec![SseFrame::Event {
                event: "message_start".to_string(),
                data: "{\"a\":中}\nmore".to_string(),
            }]
        );
    }

    #[test]
    fn handles_split_crlf_across_chunks() {
        let mut frames = Vec::new();
        let mut decoder = SseDecoder::new();
        frames.extend(decoder.push(b"data: one\r").unwrap());
        frames.extend(decoder.push(b"\n\r\n").unwrap());
        assert_eq!(
            frames,
            vec![SseFrame::Event {
                event: "message".to_string(),
                data: "one".to_string(),
            }]
        );

        let mut split_frames = Vec::new();
        let mut split_decoder = SseDecoder::new();
        split_frames.extend(split_decoder.push(b"data: one\r").unwrap());
        split_frames.extend(split_decoder.push(b"\n").unwrap());
        split_frames.extend(split_decoder.push(b"data: two\r\n\r\n").unwrap());
        assert_eq!(
            split_frames,
            vec![SseFrame::Event {
                event: "message".to_string(),
                data: "one\ntwo".to_string(),
            }]
        );
    }
}
