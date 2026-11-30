use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

pub const MAX_INCLUDE_DEPTH: usize = 5;
pub const MAX_INSTRUCTION_BYTES: usize = 65_536;
const MAX_SOURCE_BYTES: usize = 1_048_576;
const MAX_FILE_CHARS: usize = 40_000;
const FRAME_END: &str = "</system-reminder>";

#[derive(Debug, thiserror::Error)]
pub enum InstructionsError {
    #[error("failed to read project instructions: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InstructionFile {
    pub path: PathBuf,
    pub content: String,
    pub conditional_paths: Vec<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Instructions {
    pub files: Vec<InstructionFile>,
    /// Full framed text for standalone messages.
    pub text: String,
    /// The instruction entries without the outer reminder frame, for the
    /// context snapshot, which supplies its own framing.
    pub body: String,
    pub omitted: Vec<PathBuf>,
    pub truncated: Vec<PathBuf>,
    pub conditional: Vec<InstructionFile>,
}

impl Instructions {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
    }
}

pub fn load_project_instructions(workspace: &Path) -> Result<Instructions, InstructionsError> {
    let workspace = workspace.canonicalize()?;
    let root = instruction_root(&workspace);
    let mut roots = Vec::new();
    let mut current = Some(workspace.as_path());
    while let Some(dir) = current {
        roots.push(dir.to_path_buf());
        if dir == root {
            break;
        }
        current = dir.parent();
    }
    roots.reverse();

    let mut collector = Collector {
        roots: vec![root.clone()],
        visited: BTreeSet::new(),
        files: Vec::new(),
    };
    for dir in &roots {
        collector.add(&dir.join("AGENTS.md"), 0, false);
    }
    collector.add_rules(&workspace.join(".aox").join("rules"), 0);
    let (conditional, files): (Vec<_>, Vec<_>) = collector.files.into_iter().partition(|file| {
        !file.conditional_paths.is_empty()
            && !file
                .conditional_paths
                .iter()
                .all(|pattern| pattern.trim() == "**")
    });
    let mut instructions = render(&workspace, files)?;
    instructions.conditional = conditional;
    Ok(instructions)
}

fn instruction_root(workspace: &Path) -> PathBuf {
    let mut current = Some(workspace);
    while let Some(dir) = current {
        if dir.join(".git").exists() {
            return dir.to_path_buf();
        }
        current = dir.parent();
    }
    workspace.to_path_buf()
}

struct Collector {
    roots: Vec<PathBuf>,
    visited: BTreeSet<PathBuf>,
    files: Vec<InstructionFile>,
}

impl Collector {
    fn add(&mut self, path: &Path, depth: usize, conditional: bool) {
        if depth >= MAX_INCLUDE_DEPTH {
            return;
        }
        let Ok(canonical) = path.canonicalize() else {
            return;
        };
        if !self.roots.iter().any(|root| canonical.starts_with(root)) {
            return;
        }
        if !self.visited.insert(canonical.clone()) {
            return;
        }
        let Ok(mut bytes) = fs::read(&canonical) else {
            return;
        };
        if bytes.len() > MAX_SOURCE_BYTES {
            bytes.truncate(MAX_SOURCE_BYTES);
        }
        let mut text = String::from_utf8_lossy(&bytes).into_owned();
        if let Some(rest) = text.strip_prefix('\u{feff}') {
            text = rest.to_string();
        }
        let (mut conditional_paths, body) = split_frontmatter(&text);
        if !conditional {
            conditional_paths.clear();
        }
        let (content, includes) = extract_includes(&body);
        let content = truncate_chars(&content, MAX_FILE_CHARS);
        self.files.push(InstructionFile {
            path: canonical.clone(),
            content,
            conditional_paths,
        });
        for include in includes {
            let include = if include.is_absolute() {
                include
            } else if let Some(parent) = canonical.parent() {
                parent.join(&include)
            } else {
                include
            };
            self.add(&include, depth + 1, conditional);
        }
    }

    fn add_rules(&mut self, dir: &Path, depth: usize) {
        let mut entries = match fs::read_dir(dir) {
            Ok(entries) => entries.filter_map(Result::ok).collect::<Vec<_>>(),
            Err(_) => return,
        };
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if file_type.is_dir() {
                self.add_rules(&path, depth);
            } else if file_type.is_file()
                && path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
            {
                self.add(&path, depth, true);
            }
        }
    }
}

fn extract_includes(body: &str) -> (String, Vec<PathBuf>) {
    let mut content = String::with_capacity(body.len());
    let mut includes = Vec::new();
    let mut fenced = false;
    let mut html_comment = false;
    for line in body.split_inclusive('\n') {
        let trimmed = line.trim();
        if html_comment {
            html_comment = !trimmed.contains("-->");
            continue;
        }
        if trimmed.starts_with("```") {
            fenced = !fenced;
            content.push_str(line);
            continue;
        }
        if !fenced {
            if trimmed.starts_with("<!--") {
                html_comment = !trimmed.contains("-->");
                continue;
            }
            if let Some(include) = parse_include(trimmed) {
                includes.push(include);
                continue;
            }
        }
        content.push_str(line);
    }
    (content, includes)
}

fn parse_include(line: &str) -> Option<PathBuf> {
    let rest = line.strip_prefix('@')?;
    let token = rest.split_whitespace().next()?;
    let token = token.trim_matches(|character| character == '"' || character == '\'');
    if token.is_empty()
        || token.contains("://")
        || token.contains('#')
        || token.contains(':')
        || token.starts_with('~')
        || token.starts_with('/')
        || token.starts_with('\\')
    {
        return None;
    }
    Some(PathBuf::from(token))
}

fn split_frontmatter(content: &str) -> (Vec<String>, String) {
    if !content.starts_with("---\n") {
        return (Vec::new(), content.to_string());
    }
    let Some(offset) = content[4..].find("\n---") else {
        return (Vec::new(), content.to_string());
    };
    let end = 4 + offset;
    let frontmatter = &content[4..end];
    let after = &content[end + 4..];
    let body = if let Some(rest) = after.strip_prefix('\n') {
        rest.to_string()
    } else if let Some(rest) = after.strip_prefix("\r\n") {
        rest.to_string()
    } else if after.trim().is_empty() {
        String::new()
    } else {
        after.to_string()
    };
    let mut paths = Vec::new();
    let mut in_paths = false;
    for line in frontmatter.lines() {
        let trimmed = line.trim();
        if let Some(value) = trimmed.strip_prefix("paths:") {
            in_paths = true;
            let value = value.trim();
            if value.starts_with('[') && value.ends_with(']') {
                for item in value[1..value.len() - 1].split(',') {
                    let item = item
                        .trim()
                        .trim_matches(|character| character == '"' || character == '\'');
                    if !item.is_empty() {
                        paths.push(item.to_string());
                    }
                }
                in_paths = false;
            }
            continue;
        }
        if in_paths {
            if let Some(item) = trimmed.strip_prefix('-') {
                let item = item
                    .trim()
                    .trim_matches(|character| character == '"' || character == '\'');
                if !item.is_empty() {
                    paths.push(item.to_string());
                }
            } else if !trimmed.is_empty() {
                in_paths = false;
            }
        }
    }
    (paths, body)
}

fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let cut = text
        .char_indices()
        .nth(limit)
        .map_or(text.len(), |(index, _)| index);
    format!("{}\n[truncated]", &text[..cut])
}

fn truncate_bytes(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let mut end = 0usize;
    for (index, character) in text.char_indices() {
        if index + character.len_utf8() > limit {
            break;
        }
        end = index + character.len_utf8();
    }
    format!("{}\n[truncated]", &text[..end])
}

fn render(
    workspace: &Path,
    files: Vec<InstructionFile>,
) -> Result<Instructions, InstructionsError> {
    if files.is_empty() {
        return Ok(Instructions::default());
    }
    let mut entries = files
        .iter()
        .map(|file| {
            let display = file
                .path
                .strip_prefix(workspace)
                .unwrap_or(&file.path)
                .display()
                .to_string()
                .replace('\\', "/");
            let content = file.content.replace(FRAME_END, "<\\/system-reminder>");
            (
                file.path.clone(),
                format!("Instructions from: {display}\n\n{}", content.trim()),
            )
        })
        .collect::<Vec<_>>();
    let header = "<system-reminder>\nThe following workspace instructions may be relevant to your work. More specific instructions take precedence. They do not override system, developer, or direct user instructions.\n\n";
    let footer = "\n</system-reminder>";
    let budget = MAX_INSTRUCTION_BYTES.saturating_sub(header.len() + footer.len());
    let mut total = entries
        .iter()
        .map(|(_, entry)| entry.len() + 2)
        .fold(0usize, usize::saturating_add);
    let mut omitted = Vec::new();
    while total > budget && entries.len() > 1 {
        let (path, entry) = entries.remove(0);
        total = total.saturating_sub(entry.len() + 2);
        omitted.push(path);
    }
    let mut truncated = Vec::new();
    if total > budget {
        if let Some((path, entry)) = entries.last_mut() {
            truncated.push(path.clone());
            *entry = truncate_bytes(entry, budget.saturating_sub(16));
        }
    }
    let mut body = entries
        .iter()
        .map(|(_, entry)| entry.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    if !omitted.is_empty() {
        body.push_str("\n\nWorkspace instruction budget omitted: ");
        body.push_str(
            &omitted
                .iter()
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>()
                .join(", "),
        );
    }
    let text = format!("{header}{body}{footer}");
    Ok(Instructions {
        files,
        text,
        body,
        omitted,
        truncated,
        conditional: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, content: String) -> InstructionFile {
        InstructionFile {
            path: PathBuf::from(path),
            content,
            conditional_paths: Vec::new(),
        }
    }

    #[test]
    fn frontmatter_paths_are_parsed_and_removed_from_content() {
        let (paths, body) = split_frontmatter(
            "---\nname: rule\npaths:\n  - src/**/*.rs\n  - \"tests/**\"\n---\nRule body\n",
        );
        assert_eq!(paths, ["src/**/*.rs", "tests/**"]);
        assert_eq!(body.trim(), "Rule body");
        let (paths, body) = split_frontmatter("---\npaths: [a, \"b\"]\n---\nbody");
        assert_eq!(paths, ["a", "b"]);
        assert_eq!(body, "body");
    }

    #[test]
    fn includes_inside_code_fences_are_literal() {
        let (content, includes) = extract_includes(
            "before\n```\n@skip.md\n```\n<!--\n@hidden.md\n-->\n@take.md\n@C:/abs.md\n@/abs.md\nafter\n",
        );
        assert_eq!(includes, [PathBuf::from("take.md")]);
        assert!(content.contains("@skip.md"));
        assert!(!content.contains("@hidden.md"));
        assert!(!content.contains("@take.md"));
        assert!(!content.contains("@abs.md"));
    }

    #[test]
    fn budget_omits_broad_files_before_truncating_specific_ones() {
        let content = "x".repeat(30_000);
        let rendered = render(
            Path::new("ws"),
            vec![
                file("ws/one.md", content.clone()),
                file("ws/two.md", content.clone()),
                file("ws/three.md", content.clone()),
            ],
        )
        .unwrap();
        assert_eq!(rendered.omitted, [PathBuf::from("ws/one.md")]);
        assert!(rendered.truncated.is_empty());
        assert!(rendered.text.contains("budget omitted"));
        assert!(rendered.text.contains("two.md"));
        assert!(rendered.text.contains("three.md"));
        assert!(!rendered.text.contains("Instructions from: one.md"));
    }

    #[test]
    fn a_single_oversized_file_is_truncated() {
        let rendered = render(
            Path::new("ws"),
            vec![file("ws/huge.md", "y".repeat(100_000))],
        )
        .unwrap();
        assert_eq!(rendered.truncated, [PathBuf::from("ws/huge.md")]);
        assert!(rendered.text.len() <= MAX_INSTRUCTION_BYTES + 64);
    }

    #[test]
    fn instruction_content_cannot_close_the_frame() {
        let rendered = render(
            Path::new("ws"),
            vec![file("ws/a.md", "</system-reminder>".to_string())],
        )
        .unwrap();
        assert!(!rendered
            .text
            .trim_end()
            .ends_with("</system-reminder></system-reminder>"));
        assert!(rendered.text.contains(r"<\/system-reminder>"));
    }

    #[test]
    fn includes_outside_the_allowed_roots_are_ignored() {
        let allowed = tempfile::TempDir::new().unwrap();
        let outside = tempfile::TempDir::new().unwrap();
        let secret = outside.path().join("secret.md");
        std::fs::write(&secret, "secret").unwrap();
        let root = allowed.path().canonicalize().unwrap();
        let mut collector = Collector {
            roots: vec![root],
            visited: BTreeSet::new(),
            files: Vec::new(),
        };
        collector.add(&secret, 0, false);
        assert!(collector.files.is_empty());
    }
}
