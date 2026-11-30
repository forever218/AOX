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
        let cap = cap as u64;
        while self.retained_bytes > cap && self.chunks.len() > 1 {
            if let Some(dropped) = self.chunks.pop_front() {
                self.retained_bytes -= dropped.bytes;
            }
        }
        if self.chunks.len() == 1 && self.retained_bytes > cap {
            let chunk = self.chunks.front_mut().expect("one chunk");
            let (text, bytes) = utf8_tail(&chunk.text, cap as usize);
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
}
