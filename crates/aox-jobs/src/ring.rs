use std::collections::VecDeque;

use aox_types::{JobChannel, JobChunk};

pub(crate) struct RingChunk {
    at: u64,
    text: String,
    bytes: u64,
    channel: JobChannel,
    gap_before: bool,
}

/// Chunks at absolute byte offsets with head eviction. Assigned offsets never
/// move; a single oversized chunk keeps its UTF-8-safe tail and a gap marker.
#[derive(Default)]
pub(crate) struct OutputRing {
    chunks: VecDeque<RingChunk>,
    retained_bytes: u64,
    pub total: u64,
    pub earliest: u64,
}

impl OutputRing {
    pub fn append(&mut self, text: String, channel: JobChannel, cap: usize) {
        if text.is_empty() {
            return;
        }
        let bytes = text.len() as u64;
        self.chunks.push_back(RingChunk {
            at: self.total,
            text,
            bytes,
            channel,
            gap_before: false,
        });
        self.total += bytes;
        self.retained_bytes += bytes;
        self.trim(cap);
    }

    pub fn trim(&mut self, cap: usize) {
        let cap_u64 = cap as u64;
        while self.retained_bytes > cap_u64 && self.chunks.len() > 1 {
            let front_bytes = self.chunks.front().expect("front").bytes;
            let without_front = self.retained_bytes - front_bytes;
            if without_front < cap_u64 {
                let keep = (cap_u64 - without_front) as usize;
                let chunk = self.chunks.front_mut().expect("front");
                let (text, bytes) = utf8_tail(&chunk.text, keep);
                if bytes == 0 {
                    if let Some(dropped) = self.chunks.pop_front() {
                        self.retained_bytes -= dropped.bytes;
                    }
                } else {
                    chunk.at += chunk.bytes - bytes;
                    chunk.text = text;
                    chunk.bytes = bytes;
                    chunk.gap_before = true;
                    self.retained_bytes = without_front + bytes;
                }
                break;
            }
            if let Some(dropped) = self.chunks.pop_front() {
                self.retained_bytes -= dropped.bytes;
            }
        }
        if self.chunks.len() == 1 && self.retained_bytes > cap_u64 {
            let chunk = self.chunks.front_mut().expect("one chunk");
            let (text, bytes) = utf8_tail(&chunk.text, cap);
            chunk.at += chunk.bytes - bytes;
            chunk.text = text;
            chunk.bytes = bytes;
            chunk.gap_before = true;
            self.retained_bytes = bytes;
        }
        self.earliest = self.chunks.front().map_or(self.total, |chunk| chunk.at);
    }

    /// Retained chunks overlapping `[from, total)`, plus the resume offset.
    pub fn read_from(&self, from: u64) -> (Vec<JobChunk>, u64, bool) {
        let chunks = self
            .chunks
            .iter()
            .filter(|chunk| chunk.at + chunk.bytes > from)
            .map(|chunk| JobChunk {
                at: chunk.at,
                text: chunk.text.clone(),
                channel: chunk.channel,
                gap_before: chunk.gap_before,
            })
            .collect();
        (chunks, self.total, from < self.earliest)
    }

    /// Restores retained spill tails after host restart while preserving the
    /// persisted stream byte total so cursors remain valid.
    pub fn restore_spills(
        &mut self,
        persisted_total: u64,
        stdout_tail: String,
        stderr_tail: String,
        cap: usize,
    ) {
        self.chunks.clear();
        self.retained_bytes = 0;
        self.total = persisted_total;
        self.earliest = persisted_total;

        let effective_cap = cap.min(usize::try_from(persisted_total).unwrap_or(usize::MAX));
        if effective_cap == 0 || (stdout_tail.is_empty() && stderr_tail.is_empty()) {
            return;
        }

        let (stdout_text, stderr_text) = if stdout_tail.len() + stderr_tail.len() > effective_cap {
            let half = effective_cap / 2;
            let stdout_cap = if stderr_tail.len() <= half {
                effective_cap - stderr_tail.len()
            } else if stdout_tail.len() <= half {
                stdout_tail.len()
            } else {
                effective_cap - half
            };
            let stderr_cap = effective_cap - stdout_cap;
            (
                utf8_tail(&stdout_tail, stdout_cap).0,
                utf8_tail(&stderr_tail, stderr_cap).0,
            )
        } else {
            (stdout_tail, stderr_tail)
        };

        let combined_len = (stdout_text.len() + stderr_text.len()) as u64;
        if combined_len == 0 {
            return;
        }

        let mut cursor = persisted_total.saturating_sub(combined_len);
        for (text, channel) in [
            (stdout_text, JobChannel::Stdout),
            (stderr_text, JobChannel::Stderr),
        ] {
            if text.is_empty() {
                continue;
            }
            let bytes = text.len() as u64;
            let gap_before = cursor > 0 && self.chunks.is_empty();
            self.chunks.push_back(RingChunk {
                at: cursor,
                text,
                bytes,
                channel,
                gap_before,
            });
            cursor += bytes;
            self.retained_bytes += bytes;
        }
        self.total = persisted_total;
        self.earliest = self.chunks.front().map_or(self.total, |chunk| chunk.at);
    }
}

fn utf8_tail(text: &str, max_bytes: usize) -> (String, u64) {
    let raw = text.as_bytes();
    let mut start = raw.len().saturating_sub(max_bytes);
    while start < raw.len() && (raw[start] & 0xC0) == 0x80 {
        start += 1;
    }
    let tail = text[start..].to_string();
    let bytes = tail.len() as u64;
    (tail, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eviction_keeps_absolute_offsets_and_marks_loss() {
        let mut ring = OutputRing::default();
        ring.append("abcdef".to_string(), JobChannel::Stdout, 4);
        assert_eq!(ring.total, 6);
        assert_eq!(ring.earliest, 2);
        let (chunks, next, lossy) = ring.read_from(0);
        assert!(lossy);
        assert_eq!(next, 6);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].at, 2);
        assert_eq!(chunks[0].text, "cdef");
        assert!(chunks[0].gap_before);
        let (chunks, _, lossy) = ring.read_from(4);
        assert!(!lossy);
        assert_eq!(chunks[0].text, "cdef");
    }

    #[test]
    fn a_utf8_tail_never_starts_inside_a_code_point() {
        let mut ring = OutputRing::default();
        ring.append("日日日".to_string(), JobChannel::Stdout, 4);
        let (chunks, _, lossy) = ring.read_from(0);
        assert!(lossy);
        assert!(chunks[0].text.is_char_boundary(0));
        assert_eq!(chunks[0].text, "日");
    }

    #[test]
    fn restore_spills_preserves_dual_tails_utf8_boundaries_and_persisted_total() {
        let mut ring = OutputRing::default();
        ring.restore_spills(100, "日日日日".to_string(), "月月月月".to_string(), 10);
        assert_eq!(ring.total, 100);
        let (chunks, next, lossy) = ring.read_from(0);
        assert!(lossy);
        assert_eq!(next, 100);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].channel, JobChannel::Stdout);
        assert_eq!(chunks[0].text, "日");
        assert_eq!(chunks[1].channel, JobChannel::Stderr);
        assert_eq!(chunks[1].text, "月");
        assert_eq!(chunks[0].at, 94);
        assert_eq!(chunks[1].at, 97);
        assert!(chunks[0].gap_before);
        assert!(!chunks[1].gap_before);

        // Lossy UTF-8 expansion longer than persisted_total must never inflate total.
        ring.restore_spills(5, "日\u{FFFD}".to_string(), String::new(), 100);
        assert_eq!(ring.total, 5);
        let (chunks, next, _) = ring.read_from(0);
        assert_eq!(next, 5);
        assert_eq!(chunks[0].text, "\u{FFFD}");
        assert_eq!(chunks[0].at, 2);
    }
}
