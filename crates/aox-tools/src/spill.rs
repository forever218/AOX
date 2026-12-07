use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use aox_types::{ContentBlock, ToolCallId, ToolResult};
use serde_json::{json, Value};

pub const DEFAULT_RESULT_THRESHOLD: usize = 50_000;
pub const DEFAULT_PREVIEW_BYTES: usize = 2_000;
pub const DEFAULT_TAIL_BYTES: usize = 512;
pub const DEFAULT_AGGREGATE_BUDGET: usize = 200_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SpillPolicy {
    pub threshold_chars: usize,
    /// Leading bytes retained in the model-visible replacement.
    pub preview_bytes: usize,
    /// Trailing bytes retained in the model-visible replacement.
    pub tail_bytes: usize,
    pub aggregate_chars: usize,
}

impl Default for SpillPolicy {
    fn default() -> Self {
        Self {
            threshold_chars: DEFAULT_RESULT_THRESHOLD,
            preview_bytes: DEFAULT_PREVIEW_BYTES,
            tail_bytes: DEFAULT_TAIL_BYTES,
            aggregate_chars: DEFAULT_AGGREGATE_BUDGET,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpillOutcome {
    pub locator: String,
    pub preview: String,
    pub spilled: bool,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SpillError {
    #[error("invalid tool call id for spill: {0}")]
    InvalidCallId(String),
    #[error("tool result spill escaped the artifact root")]
    OutsideRoot,
    #[error("tool result spill target is a symlink")]
    Symlink,
    #[error("tool result spill failed: {0}")]
    Io(String),
}

pub struct ToolResultSpiller {
    root: PathBuf,
    policy: SpillPolicy,
}

impl ToolResultSpiller {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>, policy: SpillPolicy) -> Self {
        Self {
            root: root.into(),
            policy,
        }
    }

    #[must_use]
    pub fn with_defaults(root: impl Into<PathBuf>) -> Self {
        Self::new(root, SpillPolicy::default())
    }

    pub fn spill(&self, call_id: &ToolCallId, content: &str) -> Result<SpillOutcome, SpillError> {
        self.spill_retained(
            call_id,
            content,
            self.policy.preview_bytes,
            self.policy.tail_bytes,
        )
    }

    fn spill_retained(
        &self,
        call_id: &ToolCallId,
        content: &str,
        head_bytes: usize,
        tail_bytes: usize,
    ) -> Result<SpillOutcome, SpillError> {
        let file_name = safe_file_name(call_id)?;
        fs::create_dir_all(&self.root).map_err(io_error)?;
        let root = fs::canonicalize(&self.root).map_err(io_error)?;
        let target = root.join(&file_name);
        match fs::symlink_metadata(&target) {
            Ok(metadata) if metadata.file_type().is_symlink() => return Err(SpillError::Symlink),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(io_error(error)),
        }
        let parent = target.parent().ok_or(SpillError::OutsideRoot)?;
        let resolved_parent = fs::canonicalize(parent).map_err(io_error)?;
        if resolved_parent != root {
            return Err(SpillError::OutsideRoot);
        }
        fs::write(&target, content).map_err(io_error)?;
        Ok(SpillOutcome {
            locator: target.to_string_lossy().to_string(),
            preview: preview(content, head_bytes, tail_bytes),
            spilled: true,
        })
    }

    /// Best-effort retention: a failed spill keeps the original content.
    pub fn govern(&self, result: &mut ToolResult) -> bool {
        if result_text_chars(result) <= self.policy.threshold_chars {
            return false;
        }
        self.spill_result(result).is_ok()
    }

    /// Spills at `limit` when it is lower than the policy threshold. A tool
    /// can declare a smaller maximum result size than the global default.
    pub fn govern_limit(&self, result: &mut ToolResult, limit: usize) -> bool {
        let limit = limit.min(self.policy.threshold_chars);
        if limit == 0 || result_text_chars(result) <= limit {
            return false;
        }
        self.spill_result(result).is_ok()
    }

    /// Plans aggregate-budget replacements without mutating the inputs. Each
    /// returned result is the spilled replacement for the logged result at
    /// that index, so the agent can record a durable replacement event.
    #[must_use]
    pub fn plan_batch(&self, results: &[ToolResult]) -> Vec<(usize, ToolResult)> {
        self.plan_batch_with_state(results, &ContentReplacementState::default())
    }

    /// Plans aggregate-budget replacements, leaving results frozen by an
    /// earlier request untouched and skipping excluded indices (such as
    /// `read_file` whose own limit governs its output).
    #[must_use]
    pub fn plan_batch_with_state(
        &self,
        results: &[ToolResult],
        state: &ContentReplacementState,
    ) -> Vec<(usize, ToolResult)> {
        self.plan_batch_filtered(results, state, &BTreeSet::new())
    }

    /// Plans aggregate-budget replacements within a single message group while
    /// exempting `skip_indices` from both group budget summation and replacement.
    #[must_use]
    pub fn plan_batch_filtered(
        &self,
        results: &[ToolResult],
        state: &ContentReplacementState,
        skip_indices: &BTreeSet<usize>,
    ) -> Vec<(usize, ToolResult)> {
        let total: usize = results
            .iter()
            .enumerate()
            .filter(|(index, _)| !skip_indices.contains(index))
            .map(|(_, result)| result_text_chars(result))
            .sum();
        if total <= self.policy.aggregate_chars {
            return Vec::new();
        }
        let excess = total - self.policy.aggregate_chars;
        let mut rungs = vec![
            (self.policy.preview_bytes, self.policy.tail_bytes),
            (self.policy.preview_bytes / 2, self.policy.tail_bytes / 2),
            (self.policy.preview_bytes / 4, self.policy.tail_bytes / 4),
            (self.policy.preview_bytes / 8, self.policy.tail_bytes / 8),
            (1, 0),
        ];
        rungs.dedup();
        let mut candidates = Vec::new();
        for (index, result) in results.iter().enumerate() {
            if skip_indices.contains(&index)
                || state.is_frozen(&result.call_id)
                || is_spilled(result)
                || is_aggregate_replacement(result)
            {
                continue;
            }
            let before = result_text_chars(result);
            let text = result_text(result);
            let file_name = safe_file_name(&result.call_id).map_or(40, |name| name.len());
            // A pruned result has no artifact to point at, so it shrinks in
            // place without a locator. Otherwise estimate the wrapper with the
            // canonical root the spiller will actually write.
            let wrapper = if is_pruned(result) {
                0
            } else {
                let canonical = std::fs::canonicalize(&self.root)
                    .map(|path| path.to_string_lossy().chars().count())
                    .unwrap_or_else(|_| self.root.to_string_lossy().chars().count() + 8);
                18 + canonical + 1 + file_name
            };
            let sizes = rungs
                .iter()
                .map(|(head, tail)| preview(&text, *head, *tail).chars().count() + wrapper)
                .collect::<Vec<_>>();
            if sizes.iter().all(|size| *size >= before) {
                continue;
            }
            candidates.push((index, before, sizes));
        }
        if candidates.is_empty() {
            return Vec::new();
        }
        // Choose the least aggressive retention that can cover the excess,
        // then replace the largest results until the excess is covered.
        let mut rung = rungs.len() - 1;
        for (level, _) in rungs.iter().enumerate() {
            let saved: usize = candidates
                .iter()
                .map(|(_, before, sizes)| before.saturating_sub(sizes[level]))
                .sum();
            if saved >= excess {
                rung = level;
                break;
            }
        }
        candidates.sort_by_key(|(_, before, _)| std::cmp::Reverse(*before));
        let (head, tail) = rungs[rung];
        let mut replacements = Vec::new();
        let mut saved = 0usize;
        for (index, before, sizes) in &candidates {
            if saved >= excess {
                break;
            }
            if sizes[rung] >= *before {
                continue;
            }
            let mut replacement = results[*index].clone();
            let shrunk = if is_pruned(&results[*index]) {
                let text = result_text(&results[*index]);
                replacement.content = vec![ContentBlock::text(preview(&text, head, tail))];
                replacement.content.extend(
                    results[*index]
                        .content
                        .iter()
                        .filter(|block| !block.is_text())
                        .cloned(),
                );
                merge_meta(&mut replacement, json!({"aggregate": true}));
                true
            } else {
                self.spill_result_retained(&mut replacement, head, tail)
                    .is_ok()
            };
            if !shrunk {
                continue;
            }
            let after = result_text_chars(&replacement);
            if after >= *before {
                continue;
            }
            saved += before - after;
            replacements.push((*index, replacement));
        }
        replacements
    }

    /// Applies the aggregate plan in place. Result order is preserved.
    pub fn govern_batch(&self, results: &mut [ToolResult]) {
        for (index, replacement) in self.plan_batch(results) {
            results[index] = replacement;
        }
    }

    fn spill_result(&self, result: &mut ToolResult) -> Result<SpillOutcome, SpillError> {
        self.spill_result_retained(result, self.policy.preview_bytes, self.policy.tail_bytes)
    }

    fn spill_result_retained(
        &self,
        result: &mut ToolResult,
        head_bytes: usize,
        tail_bytes: usize,
    ) -> Result<SpillOutcome, SpillError> {
        let text = result_text(result);
        let outcome = self.spill_retained(&result.call_id, &text, head_bytes, tail_bytes)?;
        let mut content = vec![ContentBlock::text(format!(
            "{}\n\n[full result: {}]",
            outcome.preview, outcome.locator
        ))];
        content.extend(
            result
                .content
                .iter()
                .filter(|block| !block.is_text())
                .cloned(),
        );
        result.content = content;
        merge_meta(result, json!({"spilled": true, "locator": outcome.locator}));
        Ok(outcome)
    }
}

#[derive(Clone, Debug, Default)]
pub struct ContentReplacementState {
    replacements: BTreeMap<ToolCallId, ToolResult>,
    frozen: BTreeSet<ToolCallId>,
    initialized: bool,
}

impl ContentReplacementState {
    pub fn record(&mut self, result: ToolResult) {
        self.replacements.insert(result.call_id.clone(), result);
    }

    /// Whether a resumed or fresh conversation has seeded its frozen set.
    #[must_use]
    pub fn initialized(&self) -> bool {
        self.initialized
    }

    /// Seeds the frozen set once, from the results already dispatched.
    pub fn mark_initialized(&mut self) {
        self.initialized = true;
    }

    /// Marks a result as already visible to a dispatched request.
    pub fn freeze(&mut self, call_id: ToolCallId) {
        self.frozen.insert(call_id);
    }

    #[must_use]
    pub fn replacement(&self, call_id: &ToolCallId) -> Option<&ToolResult> {
        self.replacements.get(call_id)
    }

    #[must_use]
    pub fn is_frozen(&self, call_id: &ToolCallId) -> bool {
        self.frozen.contains(call_id) || self.replacements.contains_key(call_id)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.replacements.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.replacements.is_empty()
    }
}

fn merge_meta(result: &mut ToolResult, update: Value) {
    let mut meta = match result.meta.take() {
        Some(Value::Object(map)) => map,
        _ => serde_json::Map::new(),
    };
    if let Value::Object(update) = update {
        for (key, value) in update {
            meta.insert(key, value);
        }
    }
    result.meta = Some(Value::Object(meta));
}

fn safe_file_name(call_id: &ToolCallId) -> Result<String, SpillError> {
    let id = call_id.as_str();
    let invalid = id.is_empty()
        || id == "."
        || id == ".."
        || id.contains("..")
        || id.contains('/')
        || id.contains('\\')
        || id.contains(':')
        || id.contains('\0')
        || id.starts_with('.')
        || id.ends_with('.')
        || is_reserved_name(id)
        || !id.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.')
        });
    if invalid {
        return Err(SpillError::InvalidCallId(id.to_string()));
    }
    Ok(format!("{id}.txt"))
}

fn is_reserved_name(id: &str) -> bool {
    let upper = id.to_ascii_uppercase();
    matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || upper
            .strip_prefix("COM")
            .or_else(|| upper.strip_prefix("LPT"))
            .is_some_and(|digit| {
                matches!(digit, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9")
            })
}

fn result_text(result: &ToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(ContentBlock::as_text)
        .collect::<Vec<_>>()
        .join("")
}

fn result_text_chars(result: &ToolResult) -> usize {
    result_text(result).chars().count()
}

fn is_pruned(result: &ToolResult) -> bool {
    result
        .meta
        .as_ref()
        .and_then(|meta| meta.get("pruned"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn is_aggregate_replacement(result: &ToolResult) -> bool {
    result
        .meta
        .as_ref()
        .and_then(|meta| meta.get("aggregate"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn is_spilled(result: &ToolResult) -> bool {
    result
        .meta
        .as_ref()
        .and_then(|meta| meta.get("spilled"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn preview(content: &str, head_bytes: usize, tail_bytes: usize) -> String {
    if content.len() <= head_bytes.saturating_add(tail_bytes) {
        return content.to_string();
    }
    let head = char_prefix(content, head_bytes);
    let tail = char_suffix(content, tail_bytes);
    let omitted_bytes = content.len() - head.len() - tail.len();
    let omitted_chars = content.chars().count() - head.chars().count() - tail.chars().count();
    format!(
        "{head}\n\n[... {omitted_chars} characters ({omitted_bytes} bytes) omitted ...]\n\n{tail}"
    )
}

fn char_prefix(content: &str, mut end: usize) -> &str {
    if end >= content.len() {
        return content;
    }
    while end > 0 && !content.is_char_boundary(end) {
        end -= 1;
    }
    &content[..end]
}

fn char_suffix(content: &str, start: usize) -> &str {
    if start >= content.len() {
        return "";
    }
    let mut cut = content.len() - start;
    while cut < content.len() && !content.is_char_boundary(cut) {
        cut += 1;
    }
    &content[cut..]
}

fn io_error(error: std::io::Error) -> SpillError {
    SpillError::Io(error.to_string())
}
