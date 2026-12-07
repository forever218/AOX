//! Composer input helpers: paste folding, @file matching, and the kill ring.

use std::path::Path;

pub const MAX_PASTE_CHARS: usize = 100_000;
const PASTE_FOLD_CHARS: usize = 500;
const PASTE_FOLD_LINES: usize = 6;
pub const MAX_MENTION_FILES: usize = 2_000;
pub const MAX_MENTION_CANDIDATES: usize = 12;
const MAX_MENTION_DEPTH: usize = 6;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PasteBlock {
    pub id: usize,
    pub text: String,
    pub lines: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Pasted {
    blocks: Vec<PasteBlock>,
    next: usize,
}

impl Pasted {
    /// Stores a large paste and returns the placeholder to insert.
    pub fn fold(&mut self, text: &str) -> String {
        let text = text.chars().take(MAX_PASTE_CHARS).collect::<String>();
        let lines = text.lines().count().max(1);
        if text.chars().count() <= PASTE_FOLD_CHARS && lines <= PASTE_FOLD_LINES {
            return text;
        }
        self.next = self.next.saturating_add(1);
        let id = self.next;
        self.blocks.push(PasteBlock { id, text, lines });
        format!("[paste #{id}: {lines} lines]")
    }

    /// Replaces placeholders with their stored text for submission.
    #[must_use]
    pub fn expand(&self, input: &str) -> String {
        let mut output = input.to_string();
        for block in &self.blocks {
            let placeholder = format!("[paste #{}: {} lines]", block.id, block.lines);
            output = output.replace(&placeholder, &block.text);
        }
        output
    }

    #[must_use]
    pub fn blocks(&self) -> &[PasteBlock] {
        &self.blocks
    }

    pub fn clear(&mut self) {
        self.blocks.clear();
    }
}

/// Case-insensitive subsequence score. Consecutive matches and a basename
/// match rank higher, matching the usual fuzzy-file feel.
#[must_use]
pub fn fuzzy_score(query: &str, candidate: &str) -> Option<i32> {
    if query.is_empty() {
        return Some(0);
    }
    let query = query.to_lowercase();
    let candidate_lower = candidate.to_lowercase();
    let mut score = 0i32;
    let mut matched = 0usize;
    let mut previous = None;
    for (index, character) in candidate_lower.chars().enumerate() {
        let Some(wanted) = query.chars().nth(matched) else {
            break;
        };
        if character == wanted {
            score += if previous == Some(index.saturating_sub(1)) {
                6
            } else {
                2
            };
            if index == 0
                || candidate_lower
                    .chars()
                    .nth(index.saturating_sub(1))
                    .is_some_and(|previous| previous == '/' || previous == '\\')
            {
                score += 4;
            }
            previous = Some(index);
            matched += 1;
        }
    }
    (matched == query.chars().count()).then_some(score)
}

/// Collects workspace-relative file paths for `@mention` completion.
#[must_use]
pub fn collect_workspace_files(root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    collect_files(root, root, 0, &mut files);
    files
}

/// Ranks pre-collected workspace files for an `@query`.
#[must_use]
pub fn rank_mention_candidates(files: &[String], query: &str) -> Vec<String> {
    let mut matches = files
        .iter()
        .filter_map(|path| fuzzy_score(query, path).map(|score| (path.clone(), score)))
        .collect::<Vec<_>>();
    matches.sort_by(|left, right| {
        right
            .1
            .cmp(&left.1)
            .then_with(|| left.0.len().cmp(&right.0.len()))
            .then_with(|| left.0.cmp(&right.0))
    });
    matches
        .into_iter()
        .take(MAX_MENTION_CANDIDATES)
        .map(|(path, _)| path)
        .collect()
}

/// Ranked workspace files for an `@query`.
#[must_use]
pub fn mention_candidates(root: &Path, query: &str) -> Vec<String> {
    let files = collect_workspace_files(root);
    rank_mention_candidates(&files, query)
}

fn collect_files(root: &Path, directory: &Path, depth: usize, files: &mut Vec<String>) {
    if files.len() >= MAX_MENTION_FILES || depth > MAX_MENTION_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    let mut paths = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect::<Vec<_>>();
    paths.sort();
    for path in paths {
        if files.len() >= MAX_MENTION_FILES {
            return;
        }
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        if matches!(
            name.as_str(),
            ".git" | "target" | "node_modules" | ".aox" | "dist" | "build"
        ) {
            continue;
        }
        if path.is_dir() {
            collect_files(root, &path, depth + 1, files);
        } else if let Ok(relative) = path.strip_prefix(root) {
            files.push(relative.to_string_lossy().replace('\\', "/"));
        }
    }
}

/// The `@query` token ending at `cursor`, when one is open.
#[must_use]
pub fn mention_query(input: &str, cursor: usize) -> Option<(usize, String)> {
    let cursor = cursor.min(input.len());
    let prefix = &input[..cursor];
    let start = prefix
        .char_indices()
        .rev()
        .find(|(_, character)| *character == '@' || character.is_whitespace())
        .and_then(|(index, character)| (character == '@').then_some(index))?;
    if start > 0 {
        let before = prefix[..start].chars().next_back();
        if before.is_some_and(|character| !character.is_whitespace()) {
            return None;
        }
    }
    let query = &prefix[start + 1..];
    if query.chars().any(char::is_whitespace) {
        return None;
    }
    Some((start, query.to_string()))
}

/// Replaces an open `@query` with `@path `.
#[must_use]
pub fn replace_mention(input: &str, start: usize, cursor: usize, path: &str) -> String {
    let cursor = cursor.min(input.len());
    let mut output = String::with_capacity(input.len() + path.len());
    output.push_str(&input[..start]);
    output.push('@');
    output.push_str(path);
    output.push(' ');
    output.push_str(&input[cursor..]);
    output
}

/// Image chip label for an `@path` token, when the path ends in an image
/// extension.
#[must_use]
pub fn image_chip(path: &str) -> Option<&str> {
    let extension = path.rsplit('.').next()?.to_ascii_lowercase();
    matches!(
        extension.as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp"
    )
    .then(|| {
        path.rsplit(['/', '\\'])
            .next()
            .filter(|name| !name.is_empty())
            .unwrap_or(path)
    })
}

/// The composer's image chips, in input order.
#[must_use]
pub fn image_chips(input: &str) -> Vec<&str> {
    input
        .split_whitespace()
        .filter_map(|token| token.strip_prefix('@'))
        .filter_map(image_chip)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_pastes_fold_and_expand() {
        let mut pasted = Pasted::default();
        let text = (0..20)
            .map(|line| format!("line {line}\n"))
            .collect::<String>();
        let placeholder = pasted.fold(&text);
        assert_eq!(placeholder, "[paste #1: 20 lines]");
        assert_eq!(
            pasted.expand(&format!("before {placeholder} after")),
            format!("before {text} after")
        );
        assert_eq!(pasted.fold("small"), "small");
    }

    #[test]
    fn fuzzy_matching_ranks_basename_prefixes() {
        assert!(fuzzy_score("ap", "src/app.rs").is_some());
        assert!(fuzzy_score("ap", "src/lib.rs").is_none());
        let candidates = mention_candidates(Path::new("."), "cargo");
        assert!(candidates.iter().any(|path| path.ends_with("Cargo.toml")));
    }

    #[test]
    fn mention_tokens_are_detected_and_replaced() {
        assert_eq!(
            mention_query("look at @src/ap", "look at @src/ap".len()),
            Some((8, "src/ap".to_string()))
        );
        assert_eq!(mention_query("email@host", "email@host".len()), None);
        assert_eq!(mention_query("@src/ap more", "@src/ap more".len()), None);
        assert_eq!(
            replace_mention("look at @src/ap", 8, "look at @src/ap".len(), "src/app.rs"),
            "look at @src/app.rs "
        );
    }

    #[test]
    fn image_tokens_become_chips() {
        assert_eq!(image_chip("shots/screen.PNG"), Some("screen.PNG"));
        assert_eq!(image_chip("notes.md"), None);
        assert_eq!(image_chips("@a.png notes @b.jpg"), vec!["a.png", "b.jpg"]);
    }
}
