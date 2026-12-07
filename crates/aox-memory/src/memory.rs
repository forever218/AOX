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

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryLevel {
    Managed,
    User,
    Project,
}

impl MemoryLevel {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Managed => "managed",
            Self::User => "user",
            Self::Project => "project",
        }
    }

    fn bonus(self) -> usize {
        match self {
            Self::Managed => 30,
            Self::User => 20,
            Self::Project => 10,
        }
    }
}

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
    pub level: MemoryLevel,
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
    user_root: Option<PathBuf>,
    managed_root: Option<PathBuf>,
    project_trusted: bool,
}

impl MemoryStore {
    #[must_use]
    pub fn new(workspace: impl Into<PathBuf>) -> Self {
        let workspace = workspace.into();
        let root = workspace.join(MEMORY_DIR);
        Self {
            workspace,
            root,
            user_root: default_user_memory_root(),
            managed_root: default_managed_memory_root(),
            project_trusted: true,
        }
    }

    /// Explicit level roots, for embedders and tests.
    #[must_use]
    pub fn with_roots(
        workspace: impl Into<PathBuf>,
        user_root: Option<PathBuf>,
        managed_root: Option<PathBuf>,
    ) -> Self {
        let workspace = workspace.into();
        let root = workspace.join(MEMORY_DIR);
        Self {
            workspace,
            root,
            user_root: user_root.filter(|path| path.is_dir()),
            managed_root: managed_root.filter(|path| path.is_dir()),
            project_trusted: true,
        }
    }

    /// Controls whether project-level `.aox/memory` entries may load. Managed
    /// and user memory remain available even when an opened repository is
    /// untrusted.
    #[must_use]
    pub fn with_project_trust(mut self, trusted: bool) -> Self {
        self.project_trusted = trusted;
        self
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn roots(&self) -> Vec<(MemoryLevel, &Path)> {
        let mut roots = Vec::new();
        if let Some(root) = self.managed_root.as_deref() {
            if is_safe_root(root) {
                roots.push((MemoryLevel::Managed, root));
            }
        }
        if let Some(root) = self.user_root.as_deref() {
            if is_safe_root(root) {
                roots.push((MemoryLevel::User, root));
            }
        }
        if self.project_trusted && self.is_safe() {
            roots.push((MemoryLevel::Project, &self.root));
        }
        roots
    }

    #[must_use]
    pub fn index(&self) -> Option<String> {
        let sections = self
            .roots()
            .into_iter()
            .filter_map(|(level, root)| {
                read_index(root).map(|text| (level, text, index_age_days(root)))
            })
            .collect::<Vec<_>>();
        if sections.is_empty() {
            return None;
        }
        if sections.len() == 1 {
            return Some(sections[0].1.clone());
        }
        let mut output = String::new();
        for (level, text, age) in sections {
            if !output.is_empty() {
                output.push_str("\n\n");
            }
            output.push_str(&format!(
                "## {} memory (updated {} day(s) ago)\n{}",
                level.label(),
                age,
                text
            ));
        }
        Some(output)
    }

    #[must_use]
    pub fn scan(&self) -> Vec<MemoryHeader> {
        let mut headers = Vec::new();
        for (level, root) in self.roots() {
            let Ok(canonical_root) = root.canonicalize() else {
                continue;
            };
            let mut files = Vec::new();
            collect_markdown(&canonical_root, &canonical_root, &mut files, 0);
            files.sort();
            headers.extend(
                files
                    .into_iter()
                    .filter_map(|path| self.header(&path, level)),
            );
        }
        headers.sort_by(|left, right| {
            left.level
                .cmp(&right.level)
                .then_with(|| left.path.cmp(&right.path))
        });
        headers.truncate(MAX_MEMORY_FILES);
        headers
    }

    #[must_use]
    pub fn recall(&self, query: &str) -> Vec<MemoryMatch> {
        self.recall_excluding(query, &std::collections::BTreeSet::new())
    }

    #[must_use]
    pub fn recall_excluding(
        &self,
        query: &str,
        already_surfaced: &std::collections::BTreeSet<String>,
    ) -> Vec<MemoryMatch> {
        let terms = query_terms(query);
        if terms.is_empty() {
            return Vec::new();
        }
        let lower_query = query.trim().to_lowercase();
        let candidates = self
            .scan()
            .into_iter()
            .filter(|header| !is_already_surfaced(header, already_surfaced))
            .collect::<Vec<_>>();
        let mut corpus = Vec::new();
        let mut doc_freq = vec![0usize; terms.len()];
        for header in candidates {
            let Ok(raw) = fs::read_to_string(&header.path) else {
                continue;
            };
            let (_, body) = split_frontmatter(&raw);
            let combined = format!(
                "{}\n{}\n{}",
                header.name,
                header.description.as_deref().unwrap_or_default(),
                body
            )
            .to_lowercase();
            for (idx, term) in terms.iter().enumerate() {
                if combined.contains(term.as_str()) {
                    doc_freq[idx] += 1;
                }
            }
            corpus.push((header, body));
        }
        let doc_count = corpus.len().max(1);
        let now = SystemTime::now();
        let mut scored = Vec::new();
        for (header, body) in corpus {
            let relevance = score_memory(
                &header,
                &body,
                &lower_query,
                &terms,
                &doc_freq,
                doc_count,
                now,
            );
            if relevance > 0 {
                let score = relevance.saturating_add(header.level.bonus() * 10);
                let content = crate::truncate_utf8(body.trim(), MAX_RECALL_FILE_BYTES);
                scored.push((score, header, content));
            }
        }
        scored.sort_by(|left, right| {
            right
                .0
                .cmp(&left.0)
                .then_with(|| left.1.level.cmp(&right.1.level))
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

    fn header(&self, path: &Path, level: MemoryLevel) -> Option<MemoryHeader> {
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
            level,
            name,
            description,
            kind,
            modified,
        })
    }
}

fn default_user_memory_root() -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
    let root = PathBuf::from(home)
        .join(".config")
        .join("aox")
        .join("memory");
    root.is_dir().then_some(root)
}

fn default_managed_memory_root() -> Option<PathBuf> {
    let root = std::env::var_os("PROGRAMDATA")
        .map(PathBuf::from)
        .map(|root| root.join("AOX").join("memory"))
        .or_else(|| Some(PathBuf::from("/etc/aox/memory")))?;
    root.is_dir().then_some(root)
}

fn read_index(root: &Path) -> Option<String> {
    let text = fs::read_to_string(root.join(MEMORY_INDEX)).ok()?;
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

fn index_age_days(root: &Path) -> u64 {
    fs::metadata(root.join(MEMORY_INDEX))
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .map_or(0, |elapsed| elapsed.as_secs() / 86_400)
}

fn is_safe_root(root: &Path) -> bool {
    fs::symlink_metadata(root).is_ok_and(|meta| meta.is_dir() && !meta.file_type().is_symlink())
}

fn is_already_surfaced(
    header: &MemoryHeader,
    already_surfaced: &std::collections::BTreeSet<String>,
) -> bool {
    if already_surfaced.is_empty() {
        return false;
    }
    let path_str = header.path.to_string_lossy().replace('\\', "/");
    if already_surfaced.contains(&path_str) {
        return true;
    }
    if let Some(file_name) = header.path.file_name().and_then(|name| name.to_str()) {
        let scoped = format!("{}:{}", header.level.label(), file_name);
        if already_surfaced.contains(&scoped) || already_surfaced.contains(file_name) {
            return true;
        }
    }
    false
}

fn collect_markdown(root: &Path, dir: &Path, files: &mut Vec<PathBuf>, depth: usize) {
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
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if file_type.is_dir() {
            collect_markdown(root, &path, files, depth + 1);
        } else if file_type.is_file()
            && path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
            && path.file_name().is_none_or(|name| name != MEMORY_INDEX)
            && path
                .canonicalize()
                .is_ok_and(|canonical| canonical.starts_with(root))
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

fn score_memory(
    header: &MemoryHeader,
    body: &str,
    lower_query: &str,
    terms: &[String],
    doc_freq: &[usize],
    doc_count: usize,
    now: SystemTime,
) -> usize {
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
    for (idx, term) in terms.iter().enumerate() {
        let df = doc_freq.get(idx).copied().unwrap_or(1).max(1);
        let idf = ((doc_count * 100) / df).clamp(100, 500) / 25;
        let mut field_hits = 0usize;
        if name.contains(term.as_str()) {
            field_hits += 10;
        }
        if description.contains(term.as_str()) {
            field_hits += 6;
        }
        if kind.contains(term.as_str()) {
            field_hits += 3;
        }
        let tf = body.matches(term.as_str()).count();
        let tf_sat = (tf * 10) / (tf + 2).max(1);
        let contribution = (field_hits + tf_sat).saturating_mul(idf);
        score = score.saturating_add(contribution);
    }
    if score == 0 {
        return 0;
    }
    if lower_query.len() >= 6 && (description.contains(lower_query) || body.contains(lower_query)) {
        score = score.saturating_add(40);
    }
    if matches!(header.kind, Some(MemoryType::Feedback | MemoryType::User)) {
        score = score.saturating_add(15);
    }
    if let Some(modified) = header.modified {
        if let Ok(age) = now.duration_since(modified) {
            let days = age.as_secs() / 86_400;
            if days <= 7 {
                score = score.saturating_add(12);
            } else if days <= 30 {
                score = score.saturating_add(4);
            }
        }
    }
    score
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn write_memory(root: &Path, label: &str) {
        std::fs::create_dir_all(root).unwrap();
        std::fs::write(root.join(MEMORY_INDEX), format!("{label} index\n")).unwrap();
        std::fs::write(
            root.join("note.md"),
            format!(
                "---\nname: {label}\ndescription: deployment policy\n---\n{label} deployment policy.\n"
            ),
        )
        .unwrap();
    }

    #[test]
    fn memory_levels_merge_in_precedence_order() {
        let temp = TempDir::new().unwrap();
        let workspace = temp.path().join("workspace");
        let project = workspace.join(MEMORY_DIR);
        let user = temp.path().join("user");
        let managed = temp.path().join("managed");
        write_memory(&project, "project");
        write_memory(&user, "user");
        write_memory(&managed, "managed");
        let store = MemoryStore::with_roots(&workspace, Some(user), Some(managed));
        let index = store.index().unwrap();
        let managed_at = index.find("## managed memory").unwrap();
        let user_at = index.find("## user memory").unwrap();
        let project_at = index.find("## project memory").unwrap();
        assert!(managed_at < user_at && user_at < project_at, "{index}");
        let levels = store
            .scan()
            .into_iter()
            .map(|header| header.level)
            .collect::<Vec<_>>();
        assert_eq!(
            levels,
            vec![
                MemoryLevel::Managed,
                MemoryLevel::User,
                MemoryLevel::Project
            ]
        );
        let recall = store.recall("deployment policy");
        assert_eq!(recall[0].header.level, MemoryLevel::Managed);
    }

    #[test]
    fn b6_untrusted_project_gate_keeps_managed_and_user_while_blocking_project() {
        let temp = TempDir::new().unwrap();
        let workspace = temp.path().join("workspace");
        let project = workspace.join(MEMORY_DIR);
        let user = temp.path().join("user");
        let managed = temp.path().join("managed");
        write_memory(&project, "secret_project");
        write_memory(&user, "trusted_user");
        write_memory(&managed, "trusted_managed");
        let untrusted = MemoryStore::with_roots(&workspace, Some(user), Some(managed))
            .with_project_trust(false);
        let index = untrusted.index().unwrap();
        assert!(index.contains("managed"));
        assert!(index.contains("user"));
        assert!(!index.contains("secret_project"));
        assert!(untrusted
            .recall("secret_project deployment policy")
            .iter()
            .all(|m| m.header.level != MemoryLevel::Project));
    }

    #[test]
    fn b6_recall_excluding_filters_already_surfaced_and_prefers_specific_terms() {
        let temp = TempDir::new().unwrap();
        let workspace = temp.path().join("workspace");
        let project = workspace.join(MEMORY_DIR);
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join("common.md"),
            "---\nname: common\ndescription: database guide\n---\ndatabase database database\n",
        )
        .unwrap();
        std::fs::write(
            project.join("rare.md"),
            "---\nname: rare\ndescription: deadlock triage\n---\ndatabase deadlock triage steps\n",
        )
        .unwrap();
        let store = MemoryStore::with_roots(&workspace, None, None);
        let first = store.recall("database deadlock");
        assert_eq!(first[0].header.name, "rare");

        let mut seen = std::collections::BTreeSet::new();
        seen.insert("project:rare.md".to_string());
        let second = store.recall_excluding("database deadlock", &seen);
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].header.name, "common");
    }
}
