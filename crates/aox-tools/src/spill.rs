use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use aox_types::{ContentBlock, ToolCallId, ToolResult};
use serde_json::{json, Value};

pub const DEFAULT_RESULT_THRESHOLD: usize = 50_000;
pub const DEFAULT_PREVIEW_BYTES: usize = 2_000;
pub const DEFAULT_AGGREGATE_BUDGET: usize = 200_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SpillPolicy {
    pub threshold_chars: usize,
    pub preview_bytes: usize,
    pub aggregate_chars: usize,
}

impl Default for SpillPolicy {
    fn default() -> Self {
        Self {
            threshold_chars: DEFAULT_RESULT_THRESHOLD,
            preview_bytes: DEFAULT_PREVIEW_BYTES,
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
            preview: preview(content, self.policy.preview_bytes),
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

    /// Best-effort aggregate budget. Result order is preserved.
    pub fn govern_batch(&self, results: &mut [ToolResult]) {
        let mut total: usize = results.iter().map(result_text_chars).sum();
        if total <= self.policy.aggregate_chars {
            return;
        }
        let mut order = (0..results.len()).collect::<Vec<_>>();
        order.sort_by_key(|&index| std::cmp::Reverse(result_text_chars(&results[index])));
        for index in order {
            if total <= self.policy.aggregate_chars {
                break;
            }
            if is_spilled(&results[index])
                || result_text_chars(&results[index]) <= self.policy.preview_bytes
            {
                continue;
            }
            let before = result_text_chars(&results[index]);
            if self.spill_result(&mut results[index]).is_ok() {
                let after = result_text_chars(&results[index]);
                total = total.saturating_sub(before).saturating_add(after);
            }
        }
    }

    fn spill_result(&self, result: &mut ToolResult) -> Result<SpillOutcome, SpillError> {
        let text = result_text(result);
        let outcome = self.spill(&result.call_id, &text)?;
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
}

impl ContentReplacementState {
    pub fn record(&mut self, result: ToolResult) {
        self.replacements.insert(result.call_id.clone(), result);
    }

    #[must_use]
    pub fn replacement(&self, call_id: &ToolCallId) -> Option<&ToolResult> {
        self.replacements.get(call_id)
    }

    #[must_use]
    pub fn is_frozen(&self, call_id: &ToolCallId) -> bool {
        self.replacements.contains_key(call_id)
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

fn is_spilled(result: &ToolResult) -> bool {
    result
        .meta
        .as_ref()
        .and_then(|meta| meta.get("spilled"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn preview(content: &str, limit: usize) -> String {
    if content.len() <= limit {
        return content.to_string();
    }
    let half = limit / 2;
    let head = char_prefix(content, half);
    let tail = char_suffix(content, half);
    format!("{head}\n\n[...]\n\n{tail}")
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
