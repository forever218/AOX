use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

pub const MEMORY_DIR: &str = ".aox/memory";
pub const MEMORY_INDEX: &str = "MEMORY.md";
pub const MAX_MEMORY_FILES: usize = 200;
pub const MAX_INDEX_BYTES: usize = 25_000;
pub const MAX_INDEX_LINES: usize = 200;
pub const MAX_RECALL_FILES: usize = 5;
pub const MAX_RECALL_FILE_BYTES: usize = 4_000;
pub const MAX_RECALL_BYTES: usize = 20_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryType {
    User,
    Feedback,
    Project,
    Reference,
}

impl MemoryType {
    fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "user" => Some(Self::User),
            "feedback" => Some(Self::Feedback),
            "project" => Some(Self::Project),
            "reference" => Some(Self::Reference),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MemoryHeader {
    pub path: PathBuf,
    pub name: String,
    pub description: Option<String>,
    pub kind: Option<MemoryType>,
    pub modified: Option<SystemTime>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MemoryMatch {
    pub header: MemoryHeader,
    pub content: String,
}

#[derive(Clone, Debug)]
pub struct MemoryStore {
    workspace: PathBuf,
    root: PathBuf,
}

impl MemoryStore {
    #[must_use]
    pub fn new(workspace: impl Into<PathBuf>) -> Self {
        let workspace = workspace.into();
        let root = workspace.join(MEMORY_DIR);
        Self { workspace, root }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    #[must_use]
    pub fn index(&self) -> Option<String> {
        if !self.is_safe() {
            return None;
        }
        let text = fs::read_to_string(self.root.join(MEMORY_INDEX)).ok()?;
        if text.trim().is_empty() {
            return None;
        }
        let mut lines = text.lines().take(MAX_INDEX_LINES).collect::<Vec<_>>();
        let mut truncated = text.lines().count() > MAX_INDEX_LINES;
        if lines.join("\n").len() > MAX_INDEX_BYTES {
            while lines.join("\n").len() > MAX_INDEX_BYTES {
                lines.pop();
            }
            truncated = true;
        }
        let mut output = lines.join("\n");
        if truncated {
            output.push_str(&format!(
                "\n[memory index truncated: {} lines, {} bytes original]",
                text.lines().count(),
                text.len()
            ));
        }
        Some(output)
    }

    #[must_use]
    pub fn scan(&self) -> Vec<MemoryHeader> {
        if !self.is_safe() {
            return Vec::new();
        }
        let mut files = Vec::new();
        collect_markdown(&self.root, &mut files, 0);
        files.sort();
        files.truncate(MAX_MEMORY_FILES);
        files
            .into_iter()
            .filter_map(|path| self.header(&path))
            .collect()
    }

    #[must_use]
    pub fn recall(&self, query: &str) -> Vec<MemoryMatch> {
        let terms = query_terms(query);
        if terms.is_empty() {
            return Vec::new();
        }
        let mut scored = Vec::new();
        for header in self.scan() {
            let Ok(body) = fs::read_to_string(&header.path) else {
                continue;
            };
            let (_, body) = split_frontmatter(&body);
            let score = score_memory(&header, &body, &terms);
            if score > 0 {
                let content = crate::truncate_utf8(body.trim(), MAX_RECALL_FILE_BYTES);
                scored.push((score, header, content));
            }
        }
        scored.sort_by(|left, right| {
            right
                .0
                .cmp(&left.0)
                .then_with(|| left.1.path.cmp(&right.1.path))
        });
        let mut total = 0usize;
        let mut matches = Vec::new();
        for (_, header, mut content) in scored {
            if matches.len() >= MAX_RECALL_FILES {
                break;
            }
            let remaining = MAX_RECALL_BYTES.saturating_sub(total);
            if remaining < 128 {
                break;
            }
            if content.len() > remaining {
                content = crate::truncate_utf8(&content, remaining);
            }
            total += content.len();
            matches.push(MemoryMatch { header, content });
        }
        matches
    }

    fn is_safe(&self) -> bool {
        let Ok(root) = self.root.canonicalize() else {
            return false;
        };
        let Ok(workspace) = self.workspace.canonicalize() else {
            return false;
        };
        root.starts_with(&workspace)
    }

    fn header(&self, path: &Path) -> Option<MemoryHeader> {
        let text = fs::read_to_string(path).ok()?;
        let (frontmatter, _) = split_frontmatter(&text);
        let name = frontmatter.get("name").cloned().unwrap_or_else(|| {
            path.file_stem()
                .map_or_else(String::new, |stem| stem.to_string_lossy().to_string())
        });
        let description = frontmatter.get("description").cloned();
        let kind = frontmatter
            .get("type")
            .and_then(|value| MemoryType::parse(value));
        let modified = fs::metadata(path).and_then(|meta| meta.modified()).ok();
        Some(MemoryHeader {
            path: path.to_path_buf(),
            name,
            description,
            kind,
            modified,
        })
    }
}

fn collect_markdown(dir: &Path, files: &mut Vec<PathBuf>, depth: usize) {
    if depth > 4 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_dir() {
            collect_markdown(&path, files, depth + 1);
        } else if file_type.is_file()
            && path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
            && path.file_name().is_none_or(|name| name != MEMORY_INDEX)
        {
            files.push(path);
        }
    }
}

fn split_frontmatter(content: &str) -> (std::collections::BTreeMap<String, String>, String) {
    let mut values = std::collections::BTreeMap::new();
    if !content.starts_with("---\n") {
        return (values, content.to_string());
    }
    let Some(offset) = content[4..].find("\n---") else {
        return (values, content.to_string());
    };
    let end = 4 + offset;
    for line in content[4..end].lines() {
        if let Some((key, value)) = line.split_once(':') {
            let value = value
                .trim()
                .trim_matches(|character| character == '"' || character == '\'');
            if !key.trim().is_empty() && !value.is_empty() {
                values.insert(key.trim().to_string(), value.to_string());
            }
        }
    }
    let after = &content[end + 4..];
    let body = after
        .strip_prefix('\n')
        .or_else(|| after.strip_prefix("\r\n"))
        .unwrap_or(after)
        .to_string();
    (values, body)
}

fn query_terms(query: &str) -> Vec<String> {
    let lower = query.to_lowercase();
    let mut terms = Vec::new();
    for word in lower.split(|character: char| !character.is_alphanumeric()) {
        if word.len() < 2 || is_stop_word(word) {
            continue;
        }
        terms.push(word.to_string());
    }
    let cjk = lower
        .chars()
        .filter(|character| is_cjk(*character))
        .collect::<Vec<_>>();
    if cjk.len() >= 2 {
        for pair in cjk.windows(2) {
            terms.push(pair.iter().collect());
        }
    }
    terms.sort();
    terms.dedup();
    terms
}

fn is_cjk(character: char) -> bool {
    matches!(
        character as u32,
        0x3040..=0x30ff | 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xac00..=0xd7af
    )
}

fn is_stop_word(word: &str) -> bool {
    matches!(
        word,
        "the"
            | "and"
            | "for"
            | "with"
            | "that"
            | "this"
            | "from"
            | "have"
            | "what"
            | "your"
            | "you"
            | "are"
            | "not"
            | "but"
            | "all"
            | "can"
            | "use"
    )
}

fn score_memory(header: &MemoryHeader, body: &str, terms: &[String]) -> usize {
    let name = header.name.to_lowercase();
    let description = header
        .description
        .as_deref()
        .unwrap_or_default()
        .to_lowercase();
    let kind = match header.kind {
        Some(MemoryType::User) => "user",
        Some(MemoryType::Feedback) => "feedback",
        Some(MemoryType::Project) => "project",
        Some(MemoryType::Reference) => "reference",
        None => "",
    };
    let body = body.to_lowercase();
    let mut score = 0usize;
    for term in terms {
        if name.contains(term) {
            score += 8;
        }
        if description.contains(term) {
            score += 4;
        }
        if kind.contains(term) {
            score += 2;
        }
        score += body.matches(term.as_str()).count().min(8);
    }
    score
}
